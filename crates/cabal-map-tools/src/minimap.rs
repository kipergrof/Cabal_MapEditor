//! Minimap export shared by the `map_export_minimap` tool, `cabal-map minimap` and the GUI dialog. Works on an in-memory
//! `Mcl`; writes only below the output folder, never the source map, the Data folder or protected folders.
use super::{check_write_target, tool, Config, Out, Sessions, ToolResult, A};
use cabal_map::mcl::Mcl;
use cabal_minimap::dds::{self, Format};
use cabal_minimap::{export as mm, Canvas, ExportOptions, Preset};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const OWNS: [&str; 1] = ["map_export_minimap"];
/// Does not change the open document.
pub const READ_ONLY: [&str; 1] = ["map_export_minimap"];

#[derive(Clone, Debug)]
pub struct MinimapArgs {
    /// Output folder; the files go to `<out>/UI/Map/`. Default `<workspace>/minimap`.
    pub out_dir: Option<PathBuf>,
    pub world: Option<u32>,
    pub preset: Preset,
    pub format: Format,
    pub size: usize,
    pub mips: bool,
    pub objects: bool,
    pub water: bool,
    pub height_shade: Option<f32>,
    /// Game `Data` folder for the object models; default: the configured one, else the folder the map lies in.
    pub data_dir: Option<PathBuf>,
    pub overwrite: bool,
    /// `key=value,...` parameter overrides (`cabal_minimap::export::tune`).
    pub tune: String,
}

impl Default for MinimapArgs {
    fn default() -> Self {
        MinimapArgs { out_dir: None, world: None, preset: Preset::MatchOriginals, format: Format::Dxt3, size: 512, mips: true, objects: true, water: true, height_shade: None, data_dir: None, overwrite: false, tune: String::new() }
    }
}

pub struct MinimapOutput {
    pub summary: String,
    pub dds_path: PathBuf,
    pub png_path: PathBuf,
    pub image: Canvas,
}

/// World number from `world_NN.mcl` (also `world_NN_something.mcl`).
pub fn world_from_name(path: &Path) -> Option<u32> {
    let n = path.file_name()?.to_string_lossy().to_lowercase();
    let rest = n.strip_prefix("world_")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

pub fn export_minimap(mcl: &Mcl, source: &Path, a: &MinimapArgs, cfg: &Config) -> Result<MinimapOutput, String> {
    let world = a.world.or_else(|| world_from_name(source)).ok_or("cannot infer the world number from the map file name: pass the world")?;
    if !(a.size.is_power_of_two() && (64..=2048).contains(&a.size)) {
        return Err("size must be a power of two between 64 and 2048".into());
    }
    let out = a.out_dir.clone().map(|p| if p.is_absolute() { p } else { cfg.workspace.join(p) }).unwrap_or_else(|| cfg.workspace.join("minimap"));
    let dds_path = out.join("UI").join("Map").join(mm::file_name(world));
    let png_path = out.join("UI").join("Map").join(format!("{world}_Max.preview.png"));
    for p in [&dds_path, &png_path] {
        check_write_target(cfg, p, &[source])?;
    }
    let data_dir = a.data_dir.clone().or_else(|| cfg.data_dir.clone()).or_else(|| super::settings::detect_data_dir(source));
    let mut o = ExportOptions::new(world);
    o.preset = a.preset;
    o.format = a.format;
    o.size = a.size;
    o.mips = a.mips;
    o.objects = a.objects;
    o.water = a.water;
    o.height_shade = a.height_shade;
    o.data_dir = data_dir;
    o.tune = a.tune.clone();
    let (image, notes) = mm::render_image(mcl, &o);
    let bytes = mm::encode(&image, &o);
    let png = image.png()?;
    if !a.overwrite {
        for (p, new) in [(&dds_path, &bytes), (&png_path, &png)] {
            if let Ok(old) = std::fs::read(p) {
                if &old != new {
                    return Err(format!("{} exists with different content (overwrite=true replaces it)", p.display()));
                }
            }
        }
    }
    std::fs::create_dir_all(dds_path.parent().unwrap()).map_err(|e| e.to_string())?;
    std::fs::write(&dds_path, &bytes).map_err(|e| format!("{}: {e}", dds_path.display()))?;
    std::fs::write(&png_path, &png).map_err(|e| format!("{}: {e}", png_path.display()))?;
    let info = dds::info(&bytes).map(|i| format!("{}x{} {} mips {} ({} bytes)", i.w, i.h, i.format, i.mips, i.size)).unwrap_or_default();
    let mut summary = format!("world {world}: {}\n  {}\n  preview {}\npreset {}", dds_path.display(), info, png_path.display(), a.preset.name());
    for n in notes {
        summary += &format!("\nnote: {n}");
    }
    Ok(MinimapOutput { summary, dds_path, png_path, image })
}

/// Small flattened preview (alpha over mid grey) for tool results.
pub fn preview_png(img: &Canvas, edge: usize) -> Result<Vec<u8>, String> {
    img.scaled(edge).flattened([70, 70, 70]).png()
}

pub fn args_from_json(v: &Value) -> Result<MinimapArgs, String> {
    let a = A(v);
    let mut m = MinimapArgs::default();
    m.out_dir = a.str("out_dir").filter(|s| !s.is_empty()).map(PathBuf::from);
    m.world = a.u("world")?.map(|w| w as u32);
    if let Some(p) = a.str("preset") {
        m.preset = Preset::parse(p).ok_or("preset must be 'match-originals' or 'plain'")?;
    }
    if let Some(f) = a.str("format") {
        m.format = Format::parse(f).ok_or("format must be dxt1, dxt3 or argb")?;
    }
    if let Some(s) = a.u("size")? {
        m.size = s;
    }
    m.mips = a.bool("mips", true);
    m.objects = a.bool("objects", true);
    m.water = a.bool("water", true);
    m.height_shade = a.f("height_shade")?;
    m.data_dir = a.str("data_dir").filter(|s| !s.is_empty()).map(PathBuf::from);
    m.overwrite = a.bool("overwrite", false);
    Ok(m)
}

pub(super) fn call(s: &mut Sessions, name: &str, a: &A) -> ToolResult {
    debug_assert_eq!(name, "map_export_minimap");
    let args = args_from_json(a.0)?;
    let cfg = s.cfg.clone();
    let sess = s.session_a(a)?;
    let o = export_minimap(&sess.ed.mcl, &sess.source, &args, &cfg)?;
    Ok(vec![Out::Text(o.summary), Out::Image(preview_png(&o.image, 384)?)])
}

pub fn tool_defs() -> Vec<Value> {
    vec![tool(
        "map_export_minimap",
        "Render the CURRENT in-memory map top-down (ground, water, objects) and write the client's minimap file <out_dir>/UI/Map/<world>_Max.dds (512x512 DXT3 with mips, transparent margin, north up) plus a PNG preview; returns the paths and a small preview image. Never writes the Data folder or the opened file; existing different files need overwrite=true. Objects need the game Data folder (setting data_dir or the data_dir argument).",
        json!({
            "out_dir": {"type": "string", "description": "output folder (relative: workspace); default <workspace>/minimap"},
            "world": {"type": "integer", "description": "world number for the file name (default: from world_NN.mcl)"},
            "preset": {"type": "string", "enum": ["match-originals", "plain"]},
            "format": {"type": "string", "enum": ["dxt3", "dxt1", "argb"], "description": "default dxt3 (what most client files use)"},
            "size": {"type": "integer", "description": "edge in pixels, power of two, default 512"},
            "mips": {"type": "boolean", "description": "default true"},
            "objects": {"type": "boolean", "description": "draw the placed models (default true; needs the Data folder)"},
            "water": {"type": "boolean", "description": "tint the water (default true)"},
            "height_shade": {"type": "number", "description": "soft height shading strength, 0 = off"},
            "data_dir": {"type": "string", "description": "game Data folder for the models"},
            "overwrite": {"type": "boolean"}
        }),
        &[],
        true,
    )]
}
