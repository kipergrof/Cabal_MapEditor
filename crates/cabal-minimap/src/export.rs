//! One-call export: render, lay out, style, encode, write `UI/Map/<N>_Max.dds` and a PNG preview below the output folder.
use crate::dds::{self, Format};
use crate::layout::{self, Layout};
use crate::models::{DirModels, ModelSource};
use crate::raster::{self, RenderOptions};
use crate::style::{self, Preset, Style};
use crate::Canvas;
use cabal_map::mcl::Mcl;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub world: u32,
    pub preset: Preset,
    pub format: Format,
    /// Output edge (512 like most client files, 1024 like a few EP39 ones).
    pub size: usize,
    pub mips: bool,
    pub objects: bool,
    pub water: bool,
    /// Height shading strength; `None` = the preset's default.
    pub height_shade: Option<f32>,
    /// Client `Data` folder for the object models (`Object/...`); without it the objects are skipped.
    pub data_dir: Option<PathBuf>,
    /// `key=value,...` overrides of the preset's render and style parameters (see `tune`).
    pub tune: String,
}

impl ExportOptions {
    pub fn new(world: u32) -> ExportOptions {
        ExportOptions { world, preset: Preset::MatchOriginals, format: Format::Dxt3, size: 512, mips: true, objects: true, water: true, height_shade: None, data_dir: None, tune: String::new() }
    }
}

pub struct ExportResult {
    pub image: Canvas,
    pub dds: Vec<u8>,
    pub dds_path: Option<PathBuf>,
    pub png_path: Option<PathBuf>,
    pub notes: Vec<String>,
}

/// Client file name of a world's minimap.
pub fn file_name(world: u32) -> String {
    format!("{world}_Max.dds")
}

/// Render parameters of a preset.
pub fn preset_render(p: Preset) -> RenderOptions {
    match p {
        Preset::Plain => RenderOptions::default(),
        // the originals show objects subtly (they correlate best with the bare ground): foliage translucent, solid objects as rendered
        Preset::MatchOriginals => RenderOptions { object_opacity: 0.6, object_gain: 1.0, ..RenderOptions::default() },
    }
}

/// Applies `key=value,...` to the parameters. Keys: light_map, object_opacity, object_gain, object_light, height_shade, ppc;
/// brightness, offset, gamma, contrast, saturation, margin_cells, edge_darken, outline, fringe, shape_to_walkable (0/1).
pub fn tune(ro: &mut RenderOptions, st: &mut Style, spec: &str) -> Result<(), String> {
    for kv in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').ok_or_else(|| format!("bad tuning '{kv}' (want key=value)"))?;
        let v: f32 = v.trim().parse().map_err(|_| format!("bad number in '{kv}'"))?;
        match k.trim() {
            "light_map" => ro.light_map = v,
            "object_opacity" => ro.object_opacity = v,
            "object_gain" => ro.object_gain = v,
            "object_light" => ro.object_light = v,
            "height_shade" => ro.height_shade = v,
            "ppc" => ro.ppc = v as usize,
            "brightness" => st.brightness = v,
            "offset" => st.offset = v,
            "gamma" => st.gamma = v,
            "contrast" => st.contrast = v,
            "saturation" => st.saturation = v,
            "margin_cells" => st.margin_cells = v,
            "edge_darken" => st.edge_darken = v,
            "outline" => st.outline = v,
            "fringe" => st.fringe = v,
            "shape_to_walkable" => st.shape_to_walkable = v != 0.0,
            other => return Err(format!("unknown tuning key '{other}'")),
        }
    }
    Ok(())
}

/// Renders the finished minimap image without touching the disk.
pub fn render_image(mcl: &Mcl, o: &ExportOptions) -> (Canvas, Vec<String>) {
    let mut notes = Vec::new();
    let mut st: Style = Style::of(o.preset);
    let mut ro = preset_render(o.preset);
    ro.water = o.water;
    ro.objects = o.objects;
    if let Some(h) = o.height_shade {
        ro.height_shade = h;
    }
    if let Err(e) = tune(&mut ro, &mut st, &o.tune) {
        notes.push(e);
    }
    let models = if o.objects {
        match &o.data_dir {
            Some(d) => {
                let names: Vec<String> = mcl.stuffs.iter().map(|s| cabal_map::mcl::decode_cp949(&s.name)).collect();
                let m = DirModels::load(d, &names, crate::objects::threads());
                notes.push(format!("models: {} of {} names loaded", m.loaded(), m.requested()));
                Some(m)
            }
            None => {
                notes.push("no Data folder given: objects skipped".into());
                None
            }
        }
    } else {
        None
    };
    let r = raster::render(mcl, models.as_ref().map(|m| m as &dyn ModelSource), &ro);
    notes.extend(r.notes.iter().cloned());
    let l = Layout::client(o.size);
    let mut img = layout::place(&r, &l, st.fringe * o.size as f32 / 512.0);
    style::apply(&mut img, &r, &l, &st);
    (img, notes)
}

pub fn encode(img: &Canvas, o: &ExportOptions) -> Vec<u8> {
    dds::encode(img, o.format, o.mips)
}

/// Writes `<out>/UI/Map/<N>_Max.dds` and `<out>/UI/Map/<N>_Max.preview.png`.
pub fn export(mcl: &Mcl, o: &ExportOptions, out: &Path) -> Result<ExportResult, String> {
    let (image, notes) = render_image(mcl, o);
    let dds = encode(&image, o);
    let dir = out.join("UI").join("Map");
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let dds_path = dir.join(file_name(o.world));
    std::fs::write(&dds_path, &dds).map_err(|e| format!("{}: {e}", dds_path.display()))?;
    let png_path = dir.join(format!("{}_Max.preview.png", o.world));
    std::fs::write(&png_path, image.png()?).map_err(|e| format!("{}: {e}", png_path.display()))?;
    Ok(ExportResult { image, dds, dds_path: Some(dds_path), png_path: Some(png_path), notes })
}
