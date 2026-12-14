//! `.mcl -> .map` export (original editor source format): shared by the `map_export_map` tool, `cabal-map to-map` and the GUI.
//! Works on an in-memory `Mcl`; never writes the source file, protected folders or existing files without `overwrite`.
use crate::{check_write_target, normalize, same_path, Config};
use cabal_map::mcl::Mcl;
use cabal_mapfile::convert::{mcl_to_map, Options};
use cabal_mapfile::forward::{compare_with_mcl, map_to_mcl_sections, ForwardAux};
use cabal_mapfile::texture::{SampleLookup, TextureLibrary};
use cabal_mapfile::validate::{check_with_paths, counts, DataPaths, Severity};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub struct ExportArgs {
    /// folder for the `.map/.m/.ms/.msr` files; omitted: `<data_dir>/Map`, else `<workspace>/map_export`
    pub out_dir: Option<PathBuf>,
    pub textures_dir: Option<PathBuf>,
    pub samples_dir: Option<PathBuf>,
    /// Original-editor workspace `Data` folder: new textures go to `<data_dir>/MapTexture` (unless protected), the open check reads it
    pub data_dir: Option<PathBuf>,
    pub keep_shop: bool,
    pub overwrite: bool,
    pub world: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct ExportOutput {
    pub summary: String,
    pub open_errors: usize,
    pub map_path: PathBuf,
    pub files: Vec<PathBuf>,
}

/// Tool arguments (JSON) -> `ExportArgs`; relative `out_dir` resolves against the workspace.
pub fn args_from_json(v: &serde_json::Value, cfg: &Config) -> Result<ExportArgs, String> {
    let path = |k: &str| v.get(k).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(PathBuf::from);
    let flag = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
    Ok(ExportArgs {
        out_dir: path("out_dir").map(|p| if p.is_absolute() { p } else { cfg.workspace.join(p) }),
        textures_dir: path("textures_dir"),
        samples_dir: path("samples_dir"),
        data_dir: path("data_dir"),
        keep_shop: flag("keep_shop"),
        overwrite: flag("overwrite"),
        world: match v.get("world") {
            None | Some(serde_json::Value::Null) => None,
            Some(w) => Some(w.as_u64().ok_or("'world' must be a non-negative integer")? as u32),
        },
    })
}

pub fn world_of_path(p: &Path) -> Option<u32> {
    p.file_stem()?.to_string_lossy().to_lowercase().strip_prefix("world_")?.parse().ok()
}

fn key(p: &Path) -> String {
    normalize(p).to_string_lossy().trim_start_matches(r"\\?\").to_lowercase()
}

static TEX_CACHE: Mutex<Vec<(String, Arc<TextureLibrary>)>> = Mutex::new(Vec::new());
static SAMPLE_CACHE: Mutex<Vec<(String, Arc<SampleLookup>)>> = Mutex::new(Vec::new());

fn textures_cached(dir: &Path, progress: &dyn Fn(&str)) -> Arc<TextureLibrary> {
    let mut c = TEX_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, l)) = c.iter().find(|(k, _)| *k == key(dir)) {
        return l.clone();
    }
    progress(&format!("scanning texture library {} (first export only)", dir.display()));
    let l = Arc::new(TextureLibrary::scan(dir));
    c.push((key(dir), l.clone()));
    l
}

fn samples_cached(dir: &Path, progress: &dyn Fn(&str)) -> Arc<SampleLookup> {
    let mut c = SAMPLE_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, l)) = c.iter().find(|(k, _)| *k == key(dir)) {
        return l.clone();
    }
    progress(&format!("scanning sample maps {} (first export only, slow on a HDD)", dir.display()));
    let l = Arc::new(SampleLookup::scan(dir));
    c.push((key(dir), l.clone()));
    l
}

fn dir_if(p: Option<PathBuf>) -> Option<PathBuf> {
    p.filter(|d| d.is_dir())
}

/// Converts `mcl` (the current in-memory document) and writes the result. `source` is the opened `.mcl` path (never touched).
pub fn export_map(mcl: &Mcl, source: &Path, args: &ExportArgs, cfg: &Config, progress: &dyn Fn(&str)) -> Result<ExportOutput, String> {
    let world = args.world.or_else(|| world_of_path(source)).ok_or("world number unknown: name the file world_NN.mcl or pass 'world'")?;

    // write locations
    let data_write = args.data_dir.clone().filter(|d| cfg.allow_overwrite || check_write_target(cfg, &d.join("MapTexture"), &[]).is_ok());
    let out_dir = match (&args.out_dir, &data_write) {
        (Some(o), _) => o.clone(),
        (None, Some(d)) => d.join("Map"),
        (None, None) => cfg.workspace.join("map_export"),
    };
    let tex_out = data_write.as_ref().map_or_else(|| out_dir.join("MapTexture"), |d| d.join("MapTexture"));
    let base = format!("world_{world:02}");
    let map_path = out_dir.join(format!("{base}.map"));
    for p in [&map_path, &tex_out.join("x")] {
        check_write_target(cfg, p, &[source])?;
    }

    // inputs
    let tex_dir = dir_if(args.textures_dir.clone().or_else(|| cfg.map_texture_dir.clone()));
    let sample_dir = dir_if(args.samples_dir.clone().or_else(|| cfg.map_samples_dir.clone()));
    let lib = tex_dir.as_ref().map(|d| textures_cached(d, progress));
    let samples = sample_dir.as_ref().map(|d| samples_cached(d, progress));
    progress("converting");
    let mut o = Options::new(world);
    o.textures = lib.as_deref();
    o.samples = samples.as_deref();
    o.keep_runtime_npc = args.keep_shop;
    let conv = mcl_to_map(mcl, &o).map_err(|e| e.to_string())?;

    // collect all files first so a conflict aborts before anything is written
    progress("encoding");
    let mut files: Vec<(PathBuf, Vec<u8>)> = vec![
        (map_path.clone(), conv.map.to_bytes()),
        (out_dir.join(format!("{base}.m")), conv.m.to_bytes()),
        (out_dir.join(format!("{base}.ms")), conv.ms.to_bytes()),
        (out_dir.join(format!("{base}.msr")), conv.msr.to_text().into_bytes()),
    ];
    for t in &conv.new_textures {
        files.push((tex_out.join(t.rel.replace('\\', "/")), t.bmp.clone()));
    }
    let mut conflicts = Vec::new();
    for (p, b) in &files {
        if same_path(p, source) {
            return Err(format!("refusing to overwrite the opened file {}", p.display()));
        }
        if let Ok(old) = std::fs::read(p) {
            if &old != b {
                conflicts.push(p.display().to_string());
            }
        }
    }
    if !conflicts.is_empty() && !args.overwrite {
        return Err(format!("{} file(s) already exist with different content, pass overwrite=true to replace them:\n{}", conflicts.len(), conflicts.iter().take(8).cloned().collect::<Vec<_>>().join("\n")));
    }
    progress("writing");
    let mut written = Vec::new();
    for (p, b) in &files {
        if std::fs::read(p).map_or(false, |old| &old == b) {
            continue;
        }
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {}", parent.display(), e))?;
        }
        std::fs::write(p, b).map_err(|e| format!("{}: {}", p.display(), e))?;
        written.push(p.clone());
    }

    // closed loop + open check
    progress("verifying");
    let fwd = map_to_mcl_sections(&conv.map, &ForwardAux { heights2: Some(&mcl.height), ms: Some(&conv.ms), msr: Some(&conv.msr), m: Some(&conv.m) }).map_err(|e| e.to_string())?;
    let cmp = compare_with_mcl(&fwd, mcl);
    let check_data = args.data_dir.clone().or_else(|| cfg.serpent_data_dir.clone()).filter(|d| d.is_dir());
    let (mut open_errors, mut open_warnings, mut check_text) = (0, 0, String::from("skipped (no original-editor Data folder configured; pass data_dir)"));
    let mut issues_short = String::new();
    if let Some(data) = &check_data {
        let mut paths = DataPaths::from_data(data);
        paths.extra_texture = Some(tex_out.clone());
        if !paths.map_texture.is_dir() {
            if let Some(t) = &tex_dir {
                paths.map_texture = t.clone();
            }
        }
        let issues = check_with_paths(&map_path, &paths).map_err(|e| e.to_string())?;
        let (e, w, _) = counts(&issues);
        (open_errors, open_warnings) = (e, w);
        check_text = format!("{}\n{}", data.display(), cabal_mapfile::validate::issues_text(&issues));
        for i in issues.iter().filter(|i| i.severity >= Severity::Warning).take(10) {
            issues_short += &format!("  {:?} [{}] {}\n", i.severity, i.area, i.message);
        }
    }

    // report next to the maps (replaced on every export), or in the workspace when exporting into a Data folder
    let report_path = if args.out_dir.is_some() { out_dir.join("conversion-report.txt") } else { cfg.workspace.join(format!("conversion-report-{base}.txt")) };
    let full = format!("world {world}: {} -> {}\n\n{}\n== closed loop: forward(converted) vs source .mcl ==\n{}\n== open check ==\n{}", source.display(), map_path.display(), conv.report.to_text(), cmp.to_text(), check_text);
    if let Some(parent) = report_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let report_note = match std::fs::write(&report_path, &full) {
        Ok(()) => report_path.display().to_string(),
        Err(e) => format!("not written ({e})"),
    };

    let n = |h: &str| conv.report.textures.iter().filter(|t| t.how == h).count();
    let mut s = format!("exported world {world} -> {}\n", map_path.display());
    s += &format!("files: .map {} B, .m, .ms, .msr; {} new texture(s) under {}; {} file(s) written, {} unchanged\n", files[0].1.len(), conv.new_textures.len(), tex_out.display(), written.len(), files.len() - written.len());
    s += &format!("textures: {} matched to library files, {} new (w{world:02}_ BMPs), {} missing, {} null; library {}, samples {}\n", n("matched"), n("new"), n("missing"), n("null"), tex_dir.as_ref().map_or("none".into(), |d| d.display().to_string()), sample_dir.as_ref().map_or("none".into(), |d| d.display().to_string()));
    s += &format!("conversion warnings: {}\n", conv.report.warnings.len());
    for w in conv.report.warnings.iter().take(8) {
        s += &format!("  {w}\n");
    }
    s += &format!("open check: {open_errors} error(s), {open_warnings} warning(s)");
    if check_data.is_none() {
        s += " (skipped: no Data folder)";
    }
    s += &format!("\n{issues_short}report: {report_note}\n");
    s += "caveats: lightmaps are regenerated by the editor on open (double shadows if the baked light is kept), mob rectangles are lost, the runtime shop NPC is dropped unless keep_shop, texture names are content matches";
    Ok(ExportOutput { summary: s, open_errors, map_path, files: written })
}
