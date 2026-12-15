//! `.map` -> editor document: used by `map_open` on a `.map` path, `cabal-map from-map` and the GUI (File > Open).
//! The `.map` is never written; the opened document is an in-memory `.mcl` model (see `cabal_mapfile::import`).
use crate::{info_text, is_under, settings, Config, Out, Session, Sessions, ToolResult, A};
use cabal_map::edit::Editor;
use cabal_map::mcl::{decode_cp949, f32_at, Mcl};
use cabal_mapfile::import::{load_map_as_mcl, ImportOptions};
use std::path::{Path, PathBuf};

pub fn is_map_file(p: &Path) -> bool {
    p.extension().map_or(false, |e| e.eq_ignore_ascii_case("map"))
}

/// `world_NN.map` -> `world_NN.mcl`: the name a saved import gets by default (also feeds the header md5 field).
pub fn mcl_name(p: &Path) -> String {
    format!("{}.mcl", p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "world".into()))
}

#[derive(Clone, Debug, Default)]
pub struct ImportArgs {
    pub textures_dir: Option<PathBuf>,
    pub version: Option<u32>,
}

/// Where the ground texture images are looked for, first hit wins.
fn texture_dirs(map: &Path, cfg: &Config, explicit: &Option<PathBuf>) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    v.extend(explicit.clone());
    v.extend(cfg.map_texture_dir.clone());
    v.extend(cfg.serpent_data_dir.as_ref().map(|d| d.join("MapTexture")));
    if let Some(dir) = map.parent() {
        v.push(dir.join("MapTexture"));
        if let Some(up) = dir.parent() {
            v.push(up.join("MapTexture"));
        }
    }
    v.retain(|d| d.is_dir());
    v.dedup();
    v
}

/// Reads the model bounding box from the `.ebm` header (offset 10: vMin, vMax), like `Editor::add_entity` does.
fn model_bounds(dirs: &[PathBuf], name: &[u8]) -> Option<([f32; 3], [f32; 3])> {
    let given = decode_cp949(name).replace('/', "\\");
    for dir in dirs {
        for cand in [given.clone(), format!("Object\\{given}")] {
            if let Ok(b) = std::fs::read(dir.join("Object").join(cand.replace('\\', "/"))) {
                if b.len() >= 34 {
                    let f = |i: usize| f32_at(&b, 10 + 4 * i);
                    return Some(([f(0), f(1), f(2)], [f(3), f(4), f(5)]));
                }
            }
        }
    }
    None
}

pub struct Opened {
    pub mcl: Mcl,
    pub summary: String,
    /// Client `Data` folder found for the file (model lookup), if any.
    pub data_dir: Option<PathBuf>,
}

/// Imports a `.map` (+ `.m/.ms/.msr` beside it). Errors are plain text; a damaged file is an error, never a panic.
pub fn import_map_file(path: &Path, cfg: &Config, args: &ImportArgs) -> Result<Opened, String> {
    let detected = settings::detect_data_dir(path);
    let mut model_dirs: Vec<PathBuf> = detected.iter().cloned().collect();
    model_dirs.extend(cfg.data_dir.clone());
    model_dirs.extend(cfg.serpent_data_dir.clone());
    let bounds = move |n: &[u8]| model_bounds(&model_dirs, n);
    let mut o = ImportOptions { texture_dirs: texture_dirs(path, cfg, &args.textures_dir), bounds: Some(&bounds), file_name: mcl_name(path), ..Default::default() };
    if let Some(v) = args.version {
        o.version = v;
    }
    let dirs = o.texture_dirs.clone();
    let imp = load_map_as_mcl(path, &mut o).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut summary = imp.summary();
    summary += &format!("texture folders: {}\n", if dirs.is_empty() { "none found".into() } else { dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>().join("; ") });
    Ok(Opened { mcl: imp.mcl, summary, data_dir: detected.or_else(|| cfg.data_dir.clone()) })
}

/// Shown for imported documents until they are saved as `.mcl`.
pub const CAVEAT: &str = "imported from a .map: Save writes a new .mcl (the .map is never changed); terrain meshes are regenerated, lightmap merged into the colour map, model bounds need the client Data folder";

impl Sessions {
    pub(crate) fn open_map(&mut self, a: &A, p: &Path) -> ToolResult {
        let args = ImportArgs { textures_dir: a.str("textures_dir").map(PathBuf::from), version: a.u("version")?.map(|v| v as u32) };
        let o = import_map_file(p, &self.cfg, &args)?;
        let orig_bytes = o.mcl.to_bytes(&mcl_name(p));
        let mut ed = Editor::new(Mcl::parse(&orig_bytes).map_err(|e| e.0)?);
        ed.data_dir = o.data_dir.clone();
        if let Some(d) = settings::detect_data_dir(p) {
            if !self.cfg.protected_dirs.iter().any(|x| is_under(&d, x) && is_under(x, &d)) {
                self.cfg.protected_dirs.push(d);
            }
        }
        self.counter += 1;
        let id = format!("m{}", self.counter);
        let sess = Session { ed, source: p.to_path_buf(), orig_bytes, server: None, bake: Default::default(), plan: None };
        let s = format!("opened {} as session '{}'\n{}{}\n{}", p.display(), id, o.summary, info_text(&sess), CAVEAT);
        self.sessions.insert(id.clone(), sess);
        self.last = Some(id);
        Ok(vec![Out::Text(s)])
    }
}
