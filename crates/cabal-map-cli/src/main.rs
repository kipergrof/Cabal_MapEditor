//! `cabal-map` CLI: headless inspection/conversion of CABAL `.mcl` maps plus the MCP server (`cabal-map mcp`).
mod bake;
mod autofill;
mod mcp;
mod minimap;
mod patterns;
mod spawns;
mod style;
mod terrain;

use cabal_map::edit::Rect;
use cabal_map::mcl::{client_block_md5, md5_field, Mcl};
use cabal_map::render::{self, ViewOptions};
use cabal_map::check::{text_lines, CheckOptions, ModelStatus};
use cabal_map::validate::{validate, validate_with, Severity};
use cabal_map_tools::problems::{findings_json, ModelProbe};
use cabal_map::Tmap;
use cabal_map_tools::settings::{self, Settings};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "cabal-map <command>
  new --out <file.mcl> [--version 0x3EF] [--height H] [--texture <png|bmp|dds>]... [--texture-size N] [--donor <map.mcl> [--donor-textures 1,2] [--no-donor-env]] [--base N] [--border] [--tmap-out <file>] [--overwrite]
  info <mcl>
  roundtrip <mcl...> | --all <dir>
  validate <mcl> [--tmap <file>] [--json] [--no-models]   (model files are checked when the Data folder is known)
  render <mcl> [--rect x0,z0,x1,z1 | --block N] [--overlay blocked,grid,entities,npcs,warps,spawns,server_npcs,server_warps] [--world N] [--ground] [--size N] [--kind view|heightmap|attr] -o out.png
  spawns --world N [--map <mcl>] [--species S] [--rect x0,z0,x1,z1] [--limit N]   monster spawn table of a world (server data)
  minimap <mcl> [--out <dir>] [--world N] [--preset match-originals|plain] [--format dxt3|dxt1|argb] [--size N] [--no-objects] [--no-water] [--no-mips] [--height-shade F] [--overwrite]   write UI/Map/<N>_Max.dds + preview
  minimap <mcl> --compare <original.dds> [--search] [--side-by-side out.png]   correlation with an original
  minimap --survey <Data dir> [--worlds 1,2] [--search] [--fit-tone]   compare every original minimap of a client with a render
  export-tmap <mcl> --base <tmap> -o <out>
  to-map <mcl> [--out <dir>] [--data <original-editor Data dir>] [--textures <dir>] [--samples <dir>] [--keep-shop] [--overwrite] [--world N]
  from-map <world.map> -o <out.mcl> [--version 0x3ED] [--textures <MapTexture dir>] [--overwrite]   (.m/.ms/.msr beside the .map are read; models need the client Data folder: --data-dir)
  autofill <mcl> [--rect|--block|--entities] [--mode add|replace] [--band lo,hi] [--min-cover F] [-o out.mcl] [--compare] [--sweep] [--render prefix]   (cabal-map autofill --help)
  terrain-gen <mcl> -o <out.mcl> [--preset NAME] [--seed N] [--plan plan.json] [--settings s.json] [--region x0,z0,x1,z1] [--preview out.png] ...   (cabal-map terrain-gen --help)
  mcp [--attach | --headless] [--allow-overwrite]
  bake <mcl> -o <out.mcl> [--before <old.mcl>] [--mode relight|full] [--scope changes|whole|rect|entities] [--dry-run] [--preview out.png] ...   (cabal-map bake --help)
  style model|find|map|themes|eval|stats ...   model colours, roles, themes, map colour schemes (cabal-map style)
  patterns <scan|profile|similar|score|validate> ...   learn placement patterns from the maps, score maps (cabal-map patterns --help)
  settings                       print the effective settings and the config file location

Shared flags (override the environment and the config file): --workspace <dir>, --data-dir <client Data dir>,
  --serpent-data <dir>, --server-data <server Data dir>, --textures <dir>, --samples <dir>, --protect <dir>
Environment: CABAL_DATA, CABAL_MAP_WORKSPACE, CABAL_SERPENT_DATA, CABAL_SERVER_DATA, CABAL_MAP_TEXTURES, CABAL_MAP_SAMPLES, CABAL_MAP_PROTECTED (; separated), CABAL_MAP_CONFIG
Config file: %APPDATA%/cabal-map-editor/config.toml";

struct Args {
    pos: Vec<String>,
    opts: Vec<(String, Option<String>)>,
}

impl Args {
    fn parse(raw: &[String], flags: &[&str]) -> Args {
        let (mut pos, mut opts) = (Vec::new(), Vec::new());
        let mut i = 0;
        while i < raw.len() {
            let a = &raw[i];
            if a.starts_with('-') && a.len() > 1 {
                if flags.contains(&a.as_str()) {
                    opts.push((a.clone(), None));
                } else {
                    opts.push((a.clone(), raw.get(i + 1).cloned()));
                    i += 1;
                }
            } else {
                pos.push(a.clone());
            }
            i += 1;
        }
        Args { pos, opts }
    }
    fn get(&self, names: &[&str]) -> Option<&str> {
        self.opts.iter().find(|(k, _)| names.contains(&k.as_str())).and_then(|(_, v)| v.as_deref())
    }
    fn has(&self, name: &str) -> bool {
        self.opts.iter().any(|(k, _)| k == name)
    }
}

/// Config file + environment, then the command-line flags on top.
fn settings_from(a: &Args) -> Settings {
    let mut s = Settings::resolved();
    let p = |names: &[&str]| a.get(names).map(PathBuf::from);
    if let Some(v) = p(&["--data-dir"]) {
        s.data_dir = Some(v);
    }
    if let Some(v) = p(&["--workspace"]) {
        s.workspace = Some(v);
    }
    if let Some(v) = p(&["--serpent-data"]) {
        s.serpent_data_dir = Some(v);
    }
    if let Some(v) = p(&["--server-data"]) {
        s.server_data_dir = Some(v);
    }
    if let Some(v) = p(&["--textures"]) {
        s.map_texture_dir = Some(v);
    }
    if let Some(v) = p(&["--samples"]) {
        s.map_samples_dir = Some(v);
    }
    s.protected_dirs.extend(a.opts.iter().filter(|(k, _)| k == "--protect").filter_map(|(_, v)| v.clone()).map(PathBuf::from));
    s
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = raw.first() else {
        eprintln!("{}", USAGE);
        return ExitCode::from(2);
    };
    let rest = &raw[1..];
    let r = match cmd.as_str() {
        "new" => cmd_new(rest),
        "info" => cmd_info(rest),
        "roundtrip" => cmd_roundtrip(rest),
        "validate" => cmd_validate(rest),
        "render" => cmd_render(rest),
        "spawns" => spawns::run(rest),
        "style" => style::run(rest),
        "minimap" if rest.iter().any(|a| a == "--survey") => minimap::survey(rest),
        "minimap" => minimap::run(rest),
        "export-tmap" => cmd_export_tmap(rest),
        "to-map" => cmd_to_map(rest),
        "from-map" => cmd_from_map(rest),
        "bake" if rest.iter().any(|a| a == "--help") => {
            println!("{}", bake::USAGE);
            Ok(true)
        }
        "bake" => bake::run(rest, |r, f| { let a = Args::parse(r, f); (a.pos, a.opts) }, |o| settings_from(&Args { pos: Vec::new(), opts: o.to_vec() })),
        "autofill" if rest.iter().any(|a| a == "--help") => {
            println!("{}", autofill::USAGE);
            Ok(true)
        }
        "autofill" => autofill::run(rest),
        "patterns" => patterns::run(rest),
        "terrain-gen" if rest.iter().any(|a| a == "--survey") => terrain::survey_cmd(rest),
        "terrain-gen" if rest.iter().any(|a| a == "--help") => {
            println!("{}", terrain::USAGE);
            Ok(true)
        }
        "terrain-gen" => terrain::run(rest),
        "settings" => {
            let a = Args::parse(rest, &[]);
            let st = settings_from(&a);
            println!("config file: {}{}", settings::config_path().display(), if settings::config_path().is_file() { "" } else { " (not created yet)" });
            println!("effective workspace: {}", st.workspace_or_default().display());
            println!("{}", toml_text(&st));
            Ok(true)
        }
        "mcp" => {
            let a = Args::parse(rest, &["--allow-overwrite", "--attach", "--headless"]);
            let mode = if a.has("--headless") {
                mcp::Mode::Headless
            } else if a.has("--attach") {
                mcp::Mode::Attach
            } else {
                mcp::Mode::Auto
            };
            mcp::serve(settings_from(&a).to_config(a.has("--allow-overwrite")), mode);
            Ok(true)
        }
        "-h" | "--help" | "help" => {
            println!("{}", USAGE);
            Ok(true)
        }
        _ => Err(format!("unknown command '{}'\n{}", cmd, USAGE)),
    };
    match r {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("error: {}", e);
            ExitCode::from(2)
        }
    }
}

fn toml_text(s: &Settings) -> String {
    let c = s.to_config(false);
    format!(
        "data_dir = {:?}\nserpent_data_dir = {:?}\nserver_data_dir = {:?}\nmap_texture_dir = {:?}\nmap_samples_dir = {:?}\nprotected_dirs = {:?}",
        c.data_dir, c.serpent_data_dir, c.server_data_dir, c.map_texture_dir, c.map_samples_dir, c.protected_dirs
    )
}

fn need<'a>(a: &'a Args, what: &str) -> Result<&'a str, String> {
    a.pos.first().map(|s| s.as_str()).ok_or_else(|| format!("missing {}\n{}", what, USAGE))
}

fn cmd_new(rest: &[String]) -> Result<bool, String> {
    use cabal_map_tools::new_map::{parse_id_list, parse_version, NewMapArgs, CAVEAT};
    let a = Args::parse(rest, &["--border", "--overwrite", "--no-donor-env"]);
    let out = PathBuf::from(a.get(&["--out", "-o"]).ok_or("missing --out <file.mcl>")?);
    let mut n = NewMapArgs::default();
    if let Some(v) = a.get(&["--version"]) {
        n.version = parse_version(v)?;
    }
    if let Some(h) = a.get(&["--height"]) {
        n.height = h.parse().map_err(|_| "bad --height".to_string())?;
    }
    n.border = a.has("--border");
    n.donor_env = !a.has("--no-donor-env");
    n.textures = a.opts.iter().filter(|(k, _)| k == "--texture").filter_map(|(_, v)| v.clone()).map(PathBuf::from).collect();
    n.texture_size = a.get(&["--texture-size"]).map(|s| s.parse().map_err(|_| "bad --texture-size".to_string())).transpose()?;
    n.donor = a.get(&["--donor"]).map(PathBuf::from);
    n.donor_textures = a.get(&["--donor-textures"]).map(parse_id_list).transpose()?;
    n.base_texture = a.get(&["--base"]).map(|s| s.parse().map_err(|_| "bad --base".to_string())).transpose()?;
    let st = settings_from(&a);
    let cfg = st.to_config(false);
    let tmap_out = a.get(&["--tmap-out"]).map(PathBuf::from);
    for t in std::iter::once(&out).chain(tmap_out.iter()) {
        cabal_map_tools::check_write_target(&cfg, t, &n.donor.iter().map(|p| p.as_path()).collect::<Vec<_>>())?;
        if t.exists() && !a.has("--overwrite") {
            return Err(format!("{} exists (use --overwrite)", t.display()));
        }
    }
    let m = n.build()?;
    let name = out.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let bytes = m.to_bytes(&name);
    std::fs::write(&out, &bytes).map_err(|e| format!("{}: {}", out.display(), e))?;
    let errs = validate(&m, None, None).iter().filter(|i| i.severity == Severity::Error).count();
    println!("wrote {} ({} bytes, version 0x{:x}, {} textures, validation errors {})", out.display(), bytes.len(), m.header.version, m.textures.len(), errs);
    if let Some(t) = tmap_out {
        Tmap::new_empty(&m.attr).save(&t).map_err(|e| e.to_string())?;
        println!("wrote {}", t.display());
    }
    println!("{CAVEAT}");
    Ok(errs == 0)
}

fn cmd_info(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &[]);
    let path = need(&a, "<mcl>")?;
    let raw = std::fs::read(path).map_err(|e| format!("{}: {}", path, e))?;
    let m = Mcl::parse(&raw).map_err(|e| e.to_string())?;
    let h = &m.header;
    println!(
        "version 0x{:x}  md5field 0x{:08x}  mapstyle {}  reflect {:.1}  fog {:.0}..{:.0} colour 0x{:08x}  index ({},{})",
        h.version, h.md5, h.map_style, h.reflect_level, h.fog_start, h.fog_end, h.fog_color, m.index_x, m.index_z
    );
    println!("{:<20} {:>10} {:>10} count", "section", "offset", "size");
    for s in &m.sections {
        println!("{:<20} 0x{:08x} {:>10} {}", s.name, s.offset, s.size, s.count.map(|c| c.to_string()).unwrap_or_default());
    }
    let name = Path::new(path).file_name().unwrap().to_string_lossy().into_owned();
    let f = md5_field(&raw, &name);
    println!(
        "file size {}; md5 field {} (editor formula {:08x}); client xdata block md5 [40,552) = {}; entities {} stuffs {} npcs {} warps {} textures {}",
        raw.len(),
        if f == h.md5 { "OK" } else { "MISMATCH" },
        f,
        client_block_md5(&raw),
        m.entities.len(),
        m.stuffs.len(),
        m.npcs.len(),
        m.warps.len(),
        m.textures.len()
    );
    println!("{}", cabal_map::ground::GroundDiag::of(&cabal_map::ground::all_blocks(&m)).text());
    Ok(true)
}

fn cmd_roundtrip(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &[]);
    let mut files: Vec<PathBuf> = a.pos.iter().map(PathBuf::from).collect();
    if let Some(d) = a.get(&["--all"]) {
        let mut v: Vec<PathBuf> = std::fs::read_dir(d).map_err(|e| format!("{}: {}", d, e))?.filter_map(|e| e.ok().map(|e| e.path())).filter(|p| p.extension().map_or(false, |x| x == "mcl")).collect();
        v.sort();
        files.extend(v);
    }
    if files.is_empty() {
        return Err("no files".into());
    }
    let (mut ok, mut fail) = (0, 0);
    for f in &files {
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        let res = std::fs::read(f).map_err(|e| e.to_string()).and_then(|raw| {
            let m = Mcl::parse(&raw).map_err(|e| format!("parse error: {}", e))?;
            let out = m.to_bytes(&name);
            if out == raw {
                Ok(format!("v{:x}", m.header.version))
            } else {
                let d = out.iter().zip(raw.iter()).position(|(x, y)| x != y).unwrap_or(out.len().min(raw.len()));
                Err(format!("first diff at 0x{:x}, sizes {} vs {}", d, raw.len(), out.len()))
            }
        });
        match res {
            Ok(v) => {
                ok += 1;
                println!("{:<14} {} OK", name, v);
            }
            Err(e) => {
                fail += 1;
                println!("{:<14} FAIL {}", name, e);
            }
        }
    }
    println!("total OK={} FAIL={}", ok, fail);
    Ok(fail == 0)
}

fn cmd_validate(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--json", "--no-models"]);
    let path = need(&a, "<mcl>")?;
    let raw = std::fs::read(path).map_err(|e| format!("{}: {}", path, e))?;
    let m = Mcl::parse(&raw).map_err(|e| e.to_string())?;
    let t = match a.get(&["--tmap"]) {
        Some(p) => Some(Tmap::load(p).map_err(|e| e.to_string())?),
        None => None,
    };
    // Data folder: flag/env/config, else found next to the map
    let data = settings_from(&a).data_dir.or_else(|| settings::detect_data_dir(Path::new(path))).filter(|_| !a.has("--no-models"));
    let probe = data.as_deref().map(ModelProbe::shared);
    let f = |n: &str| probe.as_ref().map_or(ModelStatus::Skipped, |p| p.status(n));
    let opts = CheckOptions { tmap: t.as_ref(), original: Some(&raw), probe: probe.as_ref().map(|_| &f as &dyn Fn(&str) -> ModelStatus), extra: None };
    let issues = validate_with(&m, &opts);
    let errs = issues.iter().filter(|i| i.severity == Severity::Error).count();
    if a.has("--json") {
        let findings: Vec<_> = issues.into_iter().filter(|i| i.code != "fact").collect();
        println!("{}", serde_json::to_string_pretty(&findings_json(&findings)).map_err(|e| e.to_string())?);
        return Ok(errs == 0);
    }
    for l in text_lines(&issues) {
        println!("{}", l);
    }
    println!("{} error(s), {} warning(s)", errs, issues.iter().filter(|i| i.severity == Severity::Warning).count());
    Ok(errs == 0)
}

fn cmd_render(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--ground"]);
    let path = need(&a, "<mcl>")?;
    let m = Mcl::load(path).map_err(|e| e.to_string())?;
    let rect = if let Some(r) = a.get(&["--rect"]) {
        Rect::parse(r)
    } else if let Some(b) = a.get(&["--block"]) {
        Rect::block(b.parse().map_err(|_| "bad --block".to_string())?)
    } else {
        Ok(Rect::new(0, 0, 255, 255))
    }
    .map_err(|e| e.to_string())?;
    let size: u32 = a.get(&["--size"]).map(|s| s.parse().map_err(|_| "bad --size".to_string())).transpose()?.unwrap_or(768);
    let out = a.get(&["-o"]).ok_or("missing -o out.png")?;
    let png = match a.get(&["--kind"]).unwrap_or("view") {
        "view" => {
            let (ov, marks) = spawns::overlay_marks(&a, path, a.get(&["--overlay"]).unwrap_or(""))?;
            let mut o = ViewOptions { size, ground: a.has("--ground"), marks, ..Default::default() }.with_overlays(&ov).map_err(|e| e.to_string())?;
            match a.get(&["--ground-combine"]) {
                Some("modulate") => o.combine = cabal_map::ground::Combine::Modulate,
                Some("modulate2x") => o.combine = cabal_map::ground::Combine::Modulate2x,
                Some("addsigned") => o.combine = cabal_map::ground::Combine::AddSigned,
                None => {}
                Some(c) => return Err(format!("--ground-combine '{c}' (addsigned|modulate2x|modulate)")),
            }
            let v = render::render_view(&m, rect, &o).map_err(|e| e.to_string())?;
            for (n, c, k) in &v.legend {
                println!("rgb({},{},{}) x{} {}", c[0], c[1], c[2], k, n);
            }
            println!("{}x{} px, {:.2} px/cell", v.width, v.height, v.px_per_cell);
            v.png
        }
        "heightmap" => {
            let (p, lo, hi) = render::render_heightmap(&m, rect, size).map_err(|e| e.to_string())?;
            println!("height {:.1} (black) .. {:.1} (white)", lo, hi);
            p
        }
        "attr" => render::render_attr(&m, rect, size).map_err(|e| e.to_string())?,
        k => return Err(format!("unknown --kind '{}'", k)),
    };
    std::fs::write(out, png).map_err(|e| format!("{}: {}", out, e))?;
    println!("wrote {}", out);
    Ok(true)
}

fn cmd_export_tmap(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &[]);
    let path = need(&a, "<mcl>")?;
    let m = Mcl::load(path).map_err(|e| e.to_string())?;
    let base = a.get(&["--base"]).ok_or("missing --base <tmap>")?;
    let out = a.get(&["-o"]).ok_or("missing -o <out>")?;
    if Path::new(base) == Path::new(out) {
        return Err("refusing to overwrite the base tmap".into());
    }
    let mut t = Tmap::load(base).map_err(|e| e.to_string())?;
    let before = t.diff_blocked(&m.attr).len();
    let n = t.sync_from_attr(&m.attr);
    t.save(out).map_err(|e| e.to_string())?;
    println!("tmap blocked-bit mismatches before: {}, dwords written: {}, wrote {}", before, n, out);
    Ok(true)
}

fn cmd_to_map(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--keep-shop", "--overwrite"]);
    let path = need(&a, "<mcl>")?;
    let mut st = settings_from(&a);
    if st.data_dir.is_none() {
        st.data_dir = settings::detect_data_dir(Path::new(path));
    }
    let mcl = Mcl::load(path).map_err(|e| e.to_string())?;
    let args = cabal_map_tools::export::ExportArgs {
        out_dir: a.get(&["--out", "-o"]).map(PathBuf::from),
        textures_dir: None,
        samples_dir: None,
        data_dir: a.get(&["--data"]).map(PathBuf::from),
        keep_shop: a.has("--keep-shop"),
        overwrite: a.has("--overwrite"),
        world: a.get(&["--world"]).map(|w| w.parse().map_err(|_| "bad --world".to_string())).transpose()?,
    };
    let mut cfg = st.to_config(false);
    cfg.protected_dirs.extend(settings::detect_data_dir(Path::new(path)));
    let o = cabal_map_tools::export::export_map(&mcl, Path::new(path), &args, &cfg, &|m| eprintln!("... {}", m))?;
    println!("{}", o.summary);
    Ok(o.open_errors == 0)
}

fn cmd_from_map(rest: &[String]) -> Result<bool, String> {
    use cabal_map_tools::import::{import_map_file, ImportArgs};
    let a = Args::parse(rest, &["--overwrite"]);
    let path = Path::new(need(&a, "<map>")?);
    let out = PathBuf::from(a.get(&["--out", "-o"]).ok_or("missing --out <file.mcl>")?);
    let cfg = settings_from(&a).to_config(false);
    cabal_map_tools::check_write_target(&cfg, &out, &[path])?;
    if out.exists() && !a.has("--overwrite") {
        return Err(format!("{} exists (use --overwrite)", out.display()));
    }
    let version = a.get(&["--version"]).map(cabal_map_tools::new_map::parse_version).transpose()?;
    let o = import_map_file(path, &cfg, &ImportArgs { textures_dir: None, version })?;
    let name = out.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    let bytes = o.mcl.to_bytes(&name);
    std::fs::write(&out, &bytes).map_err(|e| format!("{}: {}", out.display(), e))?;
    let errs = validate(&o.mcl, None, None).iter().filter(|i| i.severity == Severity::Error).count();
    print!("{}", o.summary);
    println!("wrote {} ({} bytes, version 0x{:x}, validation errors {})", out.display(), bytes.len(), o.mcl.header.version, errs);
    println!("{}", cabal_map_tools::import::CAVEAT);
    Ok(errs == 0)
}
