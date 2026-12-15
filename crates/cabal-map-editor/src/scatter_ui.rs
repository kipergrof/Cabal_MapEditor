//! Scatter tool (model brush): palette with weights, named presets, the stroke through the shared press / hold / release
//! handlers (3D and 2D view alike), live preview and the options panel. The placing logic is `cabal_map::scatter`.
use crate::app::App;
use crate::brush::Tool;
use crate::thumbs::Thumb;
use cabal_ebm::index;
use cabal_map::group::Snap;
use cabal_map::mcl::*;
use cabal_map::place::client_height;
use cabal_map::scatter::*;
use cabal_map_tools::modeldb;
use eframe::egui::{self, vec2, Color32, RichText};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Instant;

const PREVIEW_MARKERS: usize = 300;
const DAB_LOG_CAP: usize = 4096;
/// Distance between dabs of one stroke, in brush radii.
const DAB_STEP: f32 = 0.3;

pub struct StrokeRt {
    env: Env,
    seed: u64,
    dab: u32,
    last: [f32; 2],
    erase: bool,
    first_new: usize,
    pub placed: usize,
    pub removed: usize,
}

#[derive(Default)]
pub struct Preview {
    key: u64,
    pub count: usize,
    pub wanted: usize,
    pub erase: bool,
    pub note: String,
    /// World positions of the objects that would appear (or go).
    pub markers: Vec<[f32; 3]>,
}

/// Timings of the dabs of the running session (the self-test reports them).
#[derive(Default, Clone)]
pub struct DabLog {
    /// (plan + apply ms, objects placed or removed)
    pub dabs: Vec<(f64, usize)>,
}

pub struct ScatterUi {
    pub palette: Vec<PaletteItem>,
    /// Brush radius in cells.
    pub radius_cells: f32,
    pub density: f32,
    pub cluster_on: bool,
    pub cluster_spacing: f32,
    pub cluster_radius: f32,
    pub cluster_seed: u64,
    pub masks: Masks,
    pub slope_on: bool,
    pub slope: [f32; 2],
    pub height_on: bool,
    pub height: [f32; 2],
    pub path_on: bool,
    pub path: [f32; 2],
    /// Ground texture ids, comma separated; empty = no texture mask.
    pub textures: String,
    pub textures_only: bool,
    pub erase: bool,
    pub erase_all: bool,
    pub mark_blocked: bool,
    pub seed: u64,
    pub presets: BTreeMap<String, Value>,
    pub preset_name: String,
    presets_loaded: bool,
    pub stroke: Option<StrokeRt>,
    pub preview: Option<Preview>,
    env_cache: Option<(u64, Env)>,
    pub log: DabLog,
    /// Test mode: acts as if the pointer were at this world point (x, z).
    pub pointer_override: Option<[f32; 2]>,
}

impl Default for ScatterUi {
    fn default() -> ScatterUi {
        ScatterUi {
            palette: Vec::new(),
            radius_cells: 8.0,
            density: 4.0,
            cluster_on: false,
            cluster_spacing: 1200.0,
            cluster_radius: 250.0,
            cluster_seed: 1,
            masks: Masks::default(),
            slope_on: false,
            slope: [0.0, 25.0],
            height_on: false,
            height: [0.0, 1000.0],
            path_on: false,
            path: [0.0, 1000.0],
            textures: String::new(),
            textures_only: true,
            erase: false,
            erase_all: false,
            mark_blocked: false,
            seed: 1,
            presets: BTreeMap::new(),
            preset_name: String::new(),
            presets_loaded: false,
            stroke: None,
            preview: None,
            env_cache: None,
            log: DabLog::default(),
            pointer_override: None,
        }
    }
}

fn presets_file() -> std::path::PathBuf {
    modeldb::config_dir().join("scatter_presets.json")
}

fn hash_str(s: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

fn splitmix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn yaw_json(y: YawMode) -> Value {
    match y {
        YawMode::Random => json!("random"),
        YawMode::Fixed(d) => json!(d),
        YawMode::Range(a, b) => json!([a, b]),
    }
}

fn item_json(it: &PaletteItem) -> Value {
    json!({"model": it.model, "weight": it.weight, "scale": it.scale, "yaw": yaw_json(it.yaw), "spacing": it.spacing, "y_offset": it.y_offset,
        "snap": if it.snap == Snap::Bottom { "bottom" } else { "origin" }, "max_tilt": it.max_tilt, "bounds": it.bounds.map(|b| json!([b.0, b.1]))})
}

fn item_from(v: &Value) -> Option<PaletteItem> {
    let mut it = PaletteItem::new(v.get("model")?.as_str()?);
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).map(|x| x as f32);
    it.weight = f("weight").unwrap_or(1.0).max(0.01);
    it.spacing = f("spacing").unwrap_or(100.0).max(0.0);
    it.y_offset = f("y_offset").unwrap_or(0.0);
    it.max_tilt = f("max_tilt").unwrap_or(0.0).max(0.0);
    if let Some([a, b]) = v.get("scale").and_then(|s| s.as_array()).map(|a| [a.first().and_then(|x| x.as_f64()), a.get(1).and_then(|x| x.as_f64())]) {
        if let (Some(a), Some(b)) = (a, b) {
            it.scale = [a as f32, (b as f32).max(a as f32)];
        }
    }
    it.yaw = match v.get("yaw") {
        Some(Value::Number(n)) => YawMode::Fixed(n.as_f64().unwrap_or(0.0) as f32),
        Some(Value::Array(a)) if a.len() == 2 => YawMode::Range(a[0].as_f64().unwrap_or(0.0) as f32, a[1].as_f64().unwrap_or(360.0) as f32),
        _ => YawMode::Random,
    };
    it.snap = if v.get("snap").and_then(|s| s.as_str()) == Some("bottom") { Snap::Bottom } else { Snap::Origin };
    if let Some(b) = v.get("bounds").and_then(|b| b.as_array()).filter(|b| b.len() == 2) {
        let v3 = |x: &Value| x.as_array().filter(|a| a.len() == 3).map(|a| [0, 1, 2].map(|i| a[i].as_f64().unwrap_or(0.0) as f32));
        if let (Some(lo), Some(hi)) = (v3(&b[0]), v3(&b[1])) {
            it.bounds = Some((lo, hi));
        }
    }
    Some(it)
}

impl ScatterUi {
    fn radius(&self) -> f32 {
        self.radius_cells * CELL
    }

    /// Masks as the panel has them.
    pub fn build_masks(&self) -> Masks {
        let mut m = self.masks.clone();
        m.slope = self.slope_on.then_some(self.slope);
        m.height = self.height_on.then_some(self.height);
        m.path_dist = self.path_on.then_some(self.path);
        let ids: Vec<u32> = self.textures.split([',', ' ']).filter_map(|t| t.trim().parse().ok()).collect();
        m.texture = (!ids.is_empty()).then(|| TextureMask { textures: ids, only: self.textures_only });
        m
    }

    pub fn build(&self, region: Region, seed: u64) -> Scatter {
        let mut s = Scatter::new(region, self.palette.clone(), self.density, seed);
        s.masks = self.build_masks();
        s.cluster = self.cluster_on.then_some(Cluster { spacing: self.cluster_spacing, radius: self.cluster_radius, seed: self.cluster_seed });
        s
    }

    fn erase_models(&self) -> Option<Vec<String>> {
        (!self.erase_all).then(|| self.palette.iter().map(|p| p.model.clone()).collect())
    }

    /// Adds a model with the default look; false when it is already in the palette.
    pub fn add_model(&mut self, rel: &str, bounds: Option<(V3, V3)>) -> bool {
        if self.palette.iter().any(|p| p.model.eq_ignore_ascii_case(rel)) {
            return false;
        }
        let mut it = PaletteItem::new(rel);
        it.bounds = bounds;
        it.scale = [0.9, 1.15];
        if let Some((lo, hi)) = bounds {
            // default spacing: about the model's footprint
            it.spacing = ((hi[0] - lo[0]).max(hi[2] - lo[2]) * 0.6).clamp(40.0, 800.0);
        }
        self.palette.push(it);
        true
    }

    pub fn load_presets(&mut self) {
        self.presets_loaded = true;
        if let Some(Value::Object(o)) = std::fs::read(presets_file()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) {
            self.presets = o.into_iter().collect();
        }
    }

    pub fn save_presets(&self) {
        let f = presets_file();
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let obj: serde_json::Map<String, Value> = self.presets.clone().into_iter().collect();
        let _ = std::fs::write(f, serde_json::to_vec_pretty(&Value::Object(obj)).unwrap_or_default());
    }

    pub fn preset_json(&self) -> Value {
        json!({
            "palette": self.palette.iter().map(item_json).collect::<Vec<_>>(),
            "radius_cells": self.radius_cells, "density": self.density,
            "cluster": {"on": self.cluster_on, "spacing": self.cluster_spacing, "radius": self.cluster_radius},
            "masks": {"skip_walkable": self.masks.skip_walkable, "skip_blocked": self.masks.skip_blocked, "water": match self.masks.water { WaterMask::Any => "any", WaterMask::SkipUnder => "skip", WaterMask::OnlyUnder => "only" },
                "npc_clearance": self.masks.npc_clearance, "warp_clearance": self.masks.warp_clearance, "skip_stepable": self.masks.skip_stepable,
                "slope": [self.slope_on, self.slope[0], self.slope[1]], "height": [self.height_on, self.height[0], self.height[1]], "path": [self.path_on, self.path[0], self.path[1]],
                "textures": self.textures, "textures_only": self.textures_only},
            "mark_blocked": self.mark_blocked,
        })
    }

    pub fn apply_preset(&mut self, v: &Value) {
        if let Some(a) = v.get("palette").and_then(|p| p.as_array()) {
            self.palette = a.iter().filter_map(item_from).collect();
        }
        let f = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_f64()).map(|x| x as f32);
        if let Some(x) = f(v, "radius_cells") {
            self.radius_cells = x.clamp(0.5, 80.0);
        }
        if let Some(x) = f(v, "density") {
            self.density = x.clamp(0.0, 400.0);
        }
        if let Some(c) = v.get("cluster") {
            self.cluster_on = c.get("on").and_then(|b| b.as_bool()).unwrap_or(false);
            self.cluster_spacing = f(c, "spacing").unwrap_or(1200.0).max(50.0);
            self.cluster_radius = f(c, "radius").unwrap_or(250.0).max(10.0);
        }
        if let Some(m) = v.get("masks") {
            let b = |k: &str| m.get(k).and_then(|x| x.as_bool());
            self.masks.skip_walkable = b("skip_walkable").unwrap_or(false);
            self.masks.skip_blocked = b("skip_blocked").unwrap_or(false);
            self.masks.skip_stepable = b("skip_stepable").unwrap_or(true);
            self.masks.water = match m.get("water").and_then(|w| w.as_str()) {
                Some("skip") => WaterMask::SkipUnder,
                Some("only") => WaterMask::OnlyUnder,
                _ => WaterMask::Any,
            };
            self.masks.npc_clearance = f(m, "npc_clearance").unwrap_or(0.0);
            self.masks.warp_clearance = f(m, "warp_clearance").unwrap_or(0.0);
            let tri = |k: &str| m.get(k).and_then(|x| x.as_array()).filter(|a| a.len() == 3).map(|a| (a[0].as_bool().unwrap_or(false), [a[1].as_f64().unwrap_or(0.0) as f32, a[2].as_f64().unwrap_or(0.0) as f32]));
            if let Some((on, r)) = tri("slope") {
                (self.slope_on, self.slope) = (on, r);
            }
            if let Some((on, r)) = tri("height") {
                (self.height_on, self.height) = (on, r);
            }
            if let Some((on, r)) = tri("path") {
                (self.path_on, self.path) = (on, r);
            }
            self.textures = m.get("textures").and_then(|t| t.as_str()).unwrap_or("").to_string();
            self.textures_only = b("textures_only").unwrap_or(true);
        }
        self.mark_blocked = v.get("mark_blocked").and_then(|b| b.as_bool()).unwrap_or(false);
        self.preview = None;
    }
}

impl App {
    fn scatter_thumb(&mut self, rel: &str) -> Option<egui::TextureId> {
        let idx = self.browser.index.clone()?;
        let e = idx.find(rel)?;
        let key = index::thumb_key(&idx.data_dir, e);
        match self.browser.thumbs.as_mut()?.get(&key) {
            Some(Thumb::Ready(t)) => Some(t.id()),
            _ => None,
        }
    }

    /// Browser requests ("Add to brush"), the first load of presets, and the preview, once a frame.
    pub fn scatter_tick(&mut self) {
        if !self.scatter.presets_loaded {
            self.scatter.load_presets();
        }
        let queued: Vec<String> = std::mem::take(&mut self.browser.brush_queue);
        for rel in queued {
            let b = self.browser.index.as_ref().and_then(|i| i.find(&rel)).map(|e| (e.rel.clone(), (e.lo, e.hi)));
            let (rel, bounds) = match b {
                Some((r, bd)) => (r, Some(bd)),
                None => (rel, None),
            };
            let added = self.scatter.add_model(&rel, bounds);
            self.say(if added { format!("{rel} added to the scatter brush") } else { format!("{rel} is already in the scatter brush") }, false);
        }
        self.scatter_update_preview();
    }

    fn scatter_active(&self) -> bool {
        self.tools.tool == Tool::Scatter && !self.walk.active && self.doc.is_some()
    }

    /// World position (x, z) under the pointer.
    fn scatter_hover(&self) -> Option<[f32; 2]> {
        self.scatter.pointer_override.or_else(|| self.hover.filter(|(x, z, _)| (0..256).contains(x) && (0..256).contains(z)).map(|h| h.2))
    }

    fn scatter_update_preview(&mut self) {
        if !self.scatter_active() || self.scatter.stroke.is_some() {
            return;
        }
        let Some(at) = self.scatter_hover() else {
            self.scatter.preview = None;
            return;
        };
        let Some(doc) = self.doc.as_ref() else { return };
        let ui = &mut self.scatter;
        let erase = ui.erase;
        let masks = ui.build_masks();
        let sc = ui.build(Region::Stroke { points: vec![[(at[0] / 25.0).round() * 25.0, (at[1] / 25.0).round() * 25.0]], radius: ui.radius() }, ui.seed);
        let key = hash_str(&format!("{:?}{}{}{}", sc, erase, ui.erase_all, doc.ver));
        if ui.preview.as_ref().map_or(false, |p| p.key == key) {
            return;
        }
        let m = doc.mcl();
        let mut pv = Preview { key, erase, ..Default::default() };
        if erase {
            let models = ui.erase_models();
            let ids = erase_ids(m, &sc.region, models.as_deref()).unwrap_or_default();
            pv.count = ids.len();
            pv.markers = ids.iter().take(PREVIEW_MARKERS).map(|&i| {
                let e = &m.entities[i];
                [e.pos[0], e.pos[1] + client_height(m, e.pos[0], e.pos[2]), e.pos[2]]
            }).collect();
        } else if !ui.palette.is_empty() {
            let sig = hash_str(&format!("{:?}{}", masks, doc.ver));
            if ui.env_cache.as_ref().map_or(true, |c| c.0 != sig) {
                ui.env_cache = Some((sig, Env::with_surface(m, doc.surface().clone(), &masks)));
            }
            let mut sc = sc;
            for it in &mut sc.palette {
                if it.bounds.is_none() {
                    it.bounds = doc.ed().mcl.stuffs.iter().position(|s| decode_cp949(&s.name).eq_ignore_ascii_case(&it.model)).map(|i| (doc.mcl().stuffs[i].vmin, doc.mcl().stuffs[i].vmax));
                }
            }
            match plan_with(m, &ui.env_cache.as_ref().unwrap().1, &sc) {
                Ok(p) => {
                    pv.count = p.placements.len();
                    pv.wanted = p.wanted;
                    let rej: Vec<String> = p.rejected.iter().filter(|r| r.1 > 0).map(|r| format!("{} {}", r.0.name(), r.1)).collect();
                    pv.note = rej.join(", ");
                    pv.markers = p.placements.iter().take(PREVIEW_MARKERS).map(|q| [q.pos[0], q.pos[1] + client_height(m, q.pos[0], q.pos[2]), q.pos[2]]).collect();
                }
                Err(e) => pv.note = e.0,
            }
        }
        ui.preview = Some(pv);
    }

    /// Terrain ring for the 3D view: `[x, z, radius, 0]`.
    pub fn scatter_ring(&self) -> Option<[f32; 4]> {
        (self.scatter_active()).then(|| self.scatter_hover().map(|h| [h[0], h[1], self.scatter.radius(), 0.0]))?
    }

    /// Preview markers of the 3D view (green: new, red: erase).
    pub fn scatter_lines_3d(&self, lines: &mut Vec<crate::render3d::LineVert>) {
        let (true, Some(pv)) = (self.scatter_active() && self.scatter.stroke.is_none(), self.scatter.preview.as_ref()) else { return };
        let col = if pv.erase { [1.0, 0.3, 0.25, 1.0] } else { [0.35, 1.0, 0.45, 1.0] };
        for p in &pv.markers {
            lines.push(crate::render3d::LineVert { pos: *p, col });
            lines.push(crate::render3d::LineVert { pos: [p[0], p[1] + 160.0, p[2]], col });
        }
    }

    /// Brush circle, preview markers and count in the 2D map; `c` = pointer in cell units.
    pub fn scatter_draw_2d(&self, painter: &egui::Painter, c: [f32; 2]) {
        if !self.scatter_active() {
            return;
        }
        let erase = self.scatter.erase || self.scatter.stroke.as_ref().map_or(false, |s| s.erase);
        let col = if erase { Color32::from_rgb(255, 120, 110) } else { Color32::from_rgb(120, 255, 140) };
        let p = self.to_screen(c[0], c[1]);
        painter.circle_stroke(p, self.scatter.radius_cells * self.view.scale, egui::Stroke::new(1.5, col));
        if let (None, Some(pv)) = (&self.scatter.stroke, &self.scatter.preview) {
            for m in &pv.markers {
                painter.circle_filled(self.to_screen(m[0] / CELL, m[2] / CELL), 2.5, col);
            }
        }
        self.scatter_paint_label(painter, p);
    }

    pub fn scatter_label(&self) -> Option<(String, bool)> {
        let pv = self.scatter.preview.as_ref().filter(|_| self.scatter_active() && self.scatter.stroke.is_none())?;
        let t = if pv.erase {
            format!("{} to remove", pv.count)
        } else if self.scatter.palette.is_empty() {
            "add models to the brush".to_string()
        } else if pv.wanted == 0 && pv.note.is_empty() {
            "density reached".to_string()
        } else if pv.note.is_empty() || pv.count == pv.wanted {
            format!("+{}", pv.count)
        } else {
            format!("+{} of {} ({})", pv.count, pv.wanted, pv.note)
        };
        Some((t, pv.erase))
    }

    pub fn scatter_paint_label(&self, painter: &egui::Painter, at: egui::Pos2) {
        if let Some((t, erase)) = self.scatter_label() {
            let col = if erase { Color32::from_rgb(255, 150, 140) } else { Color32::from_rgb(150, 255, 160) };
            let g = painter.layout_no_wrap(t, egui::FontId::proportional(13.0), col);
            let p = at + vec2(16.0, -26.0);
            painter.rect_filled(egui::Rect::from_min_size(p - vec2(3.0, 2.0), g.size() + vec2(6.0, 4.0)), 3.0, Color32::from_black_alpha(200));
            painter.galley(p, g, col);
        }
    }

    // ---- stroke: the same handlers as every other brush --------------------------------------------------------------

    pub fn scatter_press(&mut self, c: [f32; 2], mods: egui::Modifiers) {
        let Some(doc) = self.doc.as_mut() else { return };
        let ui = &mut self.scatter;
        let erase = ui.erase || mods.shift;
        if ui.palette.is_empty() && !(erase && ui.erase_all) {
            self.msg = ("the scatter brush has no models: right-click a model in the browser > Add to brush".into(), true);
            return;
        }
        let masks = ui.build_masks();
        let env = Env::with_surface(doc.mcl(), doc.surface().clone(), &masks);
        doc.ed_mut().begin_stroke();
        ui.stroke = Some(StrokeRt { env, seed: ui.seed, dab: 0, last: [c[0] * CELL, c[1] * CELL], erase, first_new: doc.mcl().entities.len(), placed: 0, removed: 0 });
        ui.preview = None;
        let at = [c[0] * CELL, c[1] * CELL];
        self.scatter_dab(at, at);
    }

    pub fn scatter_hold(&mut self, cellf: Option<[f32; 2]>) {
        let Some(c) = cellf else { return };
        let at = [c[0] * CELL, c[1] * CELL];
        let Some(st) = self.scatter.stroke.as_ref() else { return };
        let (dx, dz) = (at[0] - st.last[0], at[1] - st.last[1]);
        if dx.hypot(dz) < self.scatter.radius() * DAB_STEP {
            return;
        }
        let from = st.last;
        self.scatter_dab(from, at);
    }

    /// One dab: the region is the capsule from the previous dab point to this one.
    fn scatter_dab(&mut self, from: [f32; 2], to: [f32; 2]) {
        let (Some(doc), Some(mut st)) = (self.doc.as_mut(), self.scatter.stroke.take()) else { return };
        let region = Region::Stroke { points: if from == to { vec![to] } else { vec![from, to] }, radius: self.scatter.radius() };
        let t0 = Instant::now();
        let result: Result<usize, String> = if st.erase {
            let models = self.scatter.erase_models();
            doc.ed_mut().scatter_erase(&region, models.as_deref()).map(|r| r.changed).map_err(|e| e.0)
        } else {
            let seed = splitmix(st.seed ^ (st.dab as u64).wrapping_mul(0x9E37_79B9));
            let sc = self.scatter.build(region, seed);
            doc.ed_mut().scatter_with(&st.env, &sc).map(|(_, r)| r.changed).map_err(|e| e.0)
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        st.dab += 1;
        st.last = to;
        match result {
            Ok(n) => {
                if st.erase {
                    st.removed += n;
                } else {
                    st.placed += n;
                }
                if self.scatter.log.dabs.len() < DAB_LOG_CAP {
                    self.scatter.log.dabs.push((ms, n));
                }
                if n > 0 {
                    doc.changed = true;
                }
            }
            Err(e) => self.msg = (e, true),
        }
        self.scatter.stroke = Some(st);
    }

    /// True when the release belonged to a scatter stroke.
    pub fn scatter_release(&mut self) -> bool {
        let Some(st) = self.scatter.stroke.take() else { return false };
        let Some(doc) = self.doc.as_mut() else { return true };
        let changed = st.placed + st.removed > 0;
        let mut note = String::new();
        if changed && !st.erase && self.scatter.mark_blocked {
            let ids: Vec<usize> = (st.first_new..doc.mcl().entities.len()).collect();
            note = match doc.tool("map_autofill_blocked", json!({"entities": ids})) {
                Ok(o) => format!("; {}", o.iter().find_map(|x| if let cabal_map_tools::Out::Text(t) = x { t.lines().next() } else { None }).unwrap_or("")),
                Err(e) => format!("; blocked cells not marked: {e}"),
            };
        }
        doc.ed_mut().end_stroke(changed);
        doc.changed = true;
        self.scatter.seed = splitmix(self.scatter.seed);
        let msg = if st.erase { format!("scatter: {} objects removed", st.removed) } else { format!("scatter: {} objects placed in {} dabs{}", st.placed, st.dab, note) };
        self.say(msg, false);
        true
    }

    // ---- panel -------------------------------------------------------------------------------------------------------

    pub fn scatter_panel(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Drag to scatter the palette over the ground (left: place; Shift or Erase mode: remove). One drag = one undo step.").weak());
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.scatter.erase, false, "Place");
            ui.selectable_value(&mut self.scatter.erase, true, "Erase");
        });
        ui.add(egui::Slider::new(&mut self.scatter.radius_cells, 1.0..=40.0).text("radius (cells)"));
        if self.scatter.erase {
            ui.checkbox(&mut self.scatter.erase_all, "erase every object (not only palette models)");
        } else {
            ui.add(egui::Slider::new(&mut self.scatter.density, 0.0..=60.0).text("density /10x10 cells").logarithmic(false));
            ui.horizontal(|ui| {
                ui.label("seed");
                ui.add(egui::DragValue::new(&mut self.scatter.seed).speed(1.0));
                if ui.small_button("new").on_hover_text("next stroke uses another layout").clicked() {
                    self.scatter.seed = splitmix(self.scatter.seed);
                }
            });
        }
        ui.separator();
        self.scatter_palette_ui(ui);
        if !self.scatter.erase {
            ui.separator();
            self.scatter_options_ui(ui);
        }
        ui.separator();
        self.scatter_presets_ui(ui);
        if let Some((a, b)) = self.scatter_dab_stats() {
            ui.label(RichText::new(format!("dabs this session: {} (mean {:.2} ms, max {:.2} ms)", self.scatter.log.dabs.len(), a, b)).weak().small());
        }
    }

    fn scatter_dab_stats(&self) -> Option<(f64, f64)> {
        let d = &self.scatter.log.dabs;
        (!d.is_empty()).then(|| (d.iter().map(|x| x.0).sum::<f64>() / d.len() as f64, d.iter().map(|x| x.0).fold(0.0, f64::max)))
    }

    fn scatter_palette_ui(&mut self, ui: &mut egui::Ui) {
        // thumbnails are produced while the browser is open or this tool is active
        if !self.browser.open {
            if let (Some(t), Some(idx)) = (self.browser.thumbs.as_mut(), self.browser.index.clone()) {
                let wants = self.scatter.palette.iter().filter_map(|p| idx.find(&p.model)).map(|e| crate::thumbs::Want { key: index::thumb_key(&idx.data_dir, e), rel: e.rel.clone() }).collect();
                t.set_wanted(wants);
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("Palette ({})", self.scatter.palette.len()));
            if ui.small_button("+ selection").on_hover_text("models of the selected objects").clicked() {
                self.scatter_add_selection();
            }
            let favs = self.browser.fav_list();
            ui.menu_button("+ favourites", |ui| {
                if favs.is_empty() {
                    ui.label("no favourites yet (star a model in the browser)");
                }
                if !favs.is_empty() && ui.button("all favourites").clicked() {
                    for f in &favs {
                        self.browser.brush_queue.push(f.clone());
                    }
                    ui.close();
                }
                for f in favs.iter().take(60) {
                    if ui.button(f.rsplit('\\').next().unwrap_or(f)).on_hover_text(f).clicked() {
                        self.browser.brush_queue.push(f.clone());
                        ui.close();
                    }
                }
            });
            if ui.small_button("clear").clicked() {
                self.scatter.palette.clear();
            }
        });
        if self.scatter.palette.is_empty() {
            ui.label(RichText::new("Empty. Right-click a model in the model browser (M) > Add to brush, or use the buttons above.").weak());
        }
        let total: f32 = self.scatter.palette.iter().map(|p| p.weight).sum::<f32>().max(1e-6);
        let mut remove = None;
        for i in 0..self.scatter.palette.len() {
            let rel = self.scatter.palette[i].model.clone();
            let thumb = self.scatter_thumb(&rel);
            let it = &mut self.scatter.palette[i];
            ui.horizontal(|ui| {
                match thumb {
                    Some(id) => {
                        ui.add(egui::Image::new(egui::load::SizedTexture::new(id, vec2(40.0, 40.0))));
                    }
                    None => {
                        let (r, _) = ui.allocate_exact_size(vec2(40.0, 40.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 4.0, Color32::from_gray(52));
                    }
                }
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Label::new(RichText::new(rel.rsplit('\\').next().unwrap_or(&rel)).strong()).truncate()).on_hover_text(&rel);
                        if ui.small_button("x").on_hover_text("remove from the palette").clicked() {
                            remove = Some(i);
                        }
                    });
                    ui.spacing_mut().slider_width = 90.0;
                    let share = it.weight / total * 100.0;
                    ui.add(egui::Slider::new(&mut it.weight, 0.1..=10.0).logarithmic(true).text(format!("{:.0}%", share)));
                });
            });
            egui::CollapsingHeader::new(RichText::new("options").small()).id_salt(("scatter_item", i)).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("scale");
                    ui.add(egui::DragValue::new(&mut it.scale[0]).speed(0.01).range(0.05..=20.0));
                    ui.add(egui::DragValue::new(&mut it.scale[1]).speed(0.01).range(0.05..=20.0));
                    it.scale[1] = it.scale[1].max(it.scale[0]);
                });
                let kind = match it.yaw {
                    YawMode::Random => 0,
                    YawMode::Fixed(_) => 1,
                    YawMode::Range(..) => 2,
                };
                let mut k = kind;
                ui.horizontal(|ui| {
                    ui.label("yaw");
                    egui::ComboBox::from_id_salt(("scatter_yaw", i)).selected_text(["random", "fixed", "range"][kind]).width(70.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut k, 0, "random");
                        ui.selectable_value(&mut k, 1, "fixed");
                        ui.selectable_value(&mut k, 2, "range");
                    });
                    if k != kind {
                        it.yaw = [YawMode::Random, YawMode::Fixed(0.0), YawMode::Range(0.0, 90.0)][k];
                    }
                    match &mut it.yaw {
                        YawMode::Fixed(d) => {
                            ui.add(egui::DragValue::new(d).speed(1.0).suffix(" deg"));
                        }
                        YawMode::Range(a, b) => {
                            ui.add(egui::DragValue::new(a).speed(1.0));
                            ui.add(egui::DragValue::new(b).speed(1.0).suffix(" deg"));
                        }
                        YawMode::Random => {}
                    }
                });
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut it.spacing).speed(2.0).range(0.0..=3000.0).prefix("spacing "));
                    ui.add(egui::DragValue::new(&mut it.y_offset).speed(1.0).range(-2000.0..=2000.0).prefix("lift "));
                });
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt(("scatter_snap", i)).selected_text(if it.snap == Snap::Origin { "origin on ground" } else { "bottom on ground" }).width(130.0).show_ui(ui, |ui| {
                        ui.selectable_value(&mut it.snap, Snap::Origin, "origin on ground");
                        ui.selectable_value(&mut it.snap, Snap::Bottom, "bottom on ground");
                    });
                    ui.add(egui::DragValue::new(&mut it.max_tilt).speed(0.5).range(0.0..=90.0).prefix("tilt ").suffix(" deg")).on_hover_text("0 = upright; else lean along the slope by at most this much");
                });
            });
        }
        if let Some(i) = remove {
            self.scatter.palette.remove(i);
        }
    }

    fn scatter_options_ui(&mut self, ui: &mut egui::Ui) {
        let s = &mut self.scatter;
        egui::CollapsingHeader::new("Clumping").id_salt("scatter_cluster").default_open(false).show(ui, |ui| {
            ui.checkbox(&mut s.cluster_on, "clumps instead of an even spread");
            if s.cluster_on {
                ui.add(egui::Slider::new(&mut s.cluster_spacing, 200.0..=6000.0).text("clump distance"));
                ui.add(egui::Slider::new(&mut s.cluster_radius, 50.0..=1500.0).text("clump size"));
                ui.add(egui::DragValue::new(&mut s.cluster_seed).prefix("clump seed "));
            }
        });
        egui::CollapsingHeader::new("Masks").id_salt("scatter_masks").default_open(false).show(ui, |ui| {
            ui.checkbox(&mut s.masks.skip_walkable, "skip walkable cells");
            ui.checkbox(&mut s.masks.skip_blocked, "skip blocked cells");
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.slope_on, "slope");
                ui.add_enabled(s.slope_on, egui::DragValue::new(&mut s.slope[0]).speed(0.5).range(0.0..=89.0));
                ui.add_enabled(s.slope_on, egui::DragValue::new(&mut s.slope[1]).speed(0.5).range(0.0..=89.0).suffix(" deg"));
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.height_on, "height");
                ui.add_enabled(s.height_on, egui::DragValue::new(&mut s.height[0]).speed(5.0));
                ui.add_enabled(s.height_on, egui::DragValue::new(&mut s.height[1]).speed(5.0));
            });
            egui::ComboBox::from_id_salt("scatter_water").selected_text(match s.masks.water {
                WaterMask::Any => "water: anywhere",
                WaterMask::SkipUnder => "water: not under water",
                WaterMask::OnlyUnder => "water: only under water",
            }).show_ui(ui, |ui| {
                ui.selectable_value(&mut s.masks.water, WaterMask::Any, "anywhere");
                ui.selectable_value(&mut s.masks.water, WaterMask::SkipUnder, "not under water");
                ui.selectable_value(&mut s.masks.water, WaterMask::OnlyUnder, "only under water");
            });
            ui.horizontal(|ui| {
                ui.label("ground textures");
                ui.add(egui::TextEdit::singleline(&mut s.textures).desired_width(70.0).hint_text("ids: 3, 7"));
                ui.selectable_value(&mut s.textures_only, true, "only");
                ui.selectable_value(&mut s.textures_only, false, "never");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.path_on, "distance from walkable");
                ui.add_enabled(s.path_on, egui::DragValue::new(&mut s.path[0]).speed(5.0).range(0.0..=20000.0));
                ui.add_enabled(s.path_on, egui::DragValue::new(&mut s.path[1]).speed(5.0).range(0.0..=20000.0));
            });
            ui.add(egui::DragValue::new(&mut s.masks.npc_clearance).speed(5.0).range(0.0..=5000.0).prefix("away from NPCs "));
            ui.add(egui::DragValue::new(&mut s.masks.warp_clearance).speed(5.0).range(0.0..=5000.0).prefix("away from warps "));
            ui.checkbox(&mut s.masks.skip_stepable, "skip spots under floors and stairs");
        });
        ui.checkbox(&mut s.mark_blocked, "mark blocked under solid models").on_hover_text("after the stroke, block the cells under the new models with the walkability auto-fill (same undo step; off by default)");
    }

    fn scatter_presets_ui(&mut self, ui: &mut egui::Ui) {
        ui.strong("Presets");
        let names: Vec<String> = self.scatter.presets.keys().cloned().collect();
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("scatter_preset").selected_text(if self.scatter.preset_name.is_empty() { "(none)" } else { self.scatter.preset_name.as_str() }).width(130.0).show_ui(ui, |ui| {
                for n in &names {
                    if ui.selectable_label(*n == self.scatter.preset_name, n).clicked() {
                        self.scatter.preset_name = n.clone();
                        if let Some(v) = self.scatter.presets.get(n).cloned() {
                            self.scatter.apply_preset(&v);
                        }
                    }
                }
            });
            if ui.small_button("delete").clicked() && self.scatter.presets.remove(&self.scatter.preset_name).is_some() {
                self.scatter.save_presets();
                self.scatter.preset_name.clear();
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::TextEdit::singleline(&mut self.scatter.preset_name).desired_width(130.0).hint_text("preset name"));
            if ui.add_enabled(!self.scatter.preset_name.trim().is_empty(), egui::Button::new("save")).on_hover_text(format!("stored in {}", presets_file().display())).clicked() {
                let n = self.scatter.preset_name.trim().to_string();
                let v = self.scatter.preset_json();
                self.scatter.presets.insert(n, v);
                self.scatter.save_presets();
            }
        });
    }

    fn scatter_add_selection(&mut self) {
        let Some(doc) = self.doc.as_ref() else { return };
        let m = doc.mcl();
        let mut add = Vec::new();
        for id in self.ms.sel.ids() {
            if let Some(s) = m.entities.get(id).and_then(|e| usize::try_from(e.stuff).ok()).and_then(|i| m.stuffs.get(i)) {
                add.push((decode_cp949(&s.name), (s.vmin, s.vmax)));
            }
        }
        if add.is_empty() {
            if let Some(s) = self.selected.and_then(|i| m.entities.get(i)).and_then(|e| usize::try_from(e.stuff).ok()).and_then(|i| m.stuffs.get(i)) {
                add.push((decode_cp949(&s.name), (s.vmin, s.vmax)));
            }
        }
        let n = add.into_iter().filter(|(rel, b)| self.scatter.add_model(rel, Some(*b))).count();
        self.say(if n > 0 { format!("{n} models added to the scatter brush") } else { "select objects first (their models are added)".to_string() }, n == 0);
    }
}
