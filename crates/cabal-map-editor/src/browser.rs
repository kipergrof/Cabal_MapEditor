//! Model browser: a bottom panel over `<Data>\Object` with folder tree, search, filters, a virtualised thumbnail grid,
//! favourites / recents, drag-and-drop into the 3D view (ghost model on the terrain) and a click-to-place mode.
//! Paths everywhere are relative to `<Data>\Object` (`Object\snow\x.EBM`), the form the map's model table uses.
use crate::app::{App, Tab};
use crate::brush::Tool;
use crate::models::key_of;
use crate::render3d::{Ghost, Renderer3D};
use crate::thumbs::{Thumb, Thumbs, Want};
use cabal_ebm::index::{self, Entry, Index, Kind, Query, ScanStats, SizeClass};
use cabal_map::edit::{quat_from_euler_deg, Editor};
use cabal_map_tools::modeldb;
use eframe::egui::{self, pos2, vec2, Color32, Rect, RichText, Sense};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

const CELL: egui::Vec2 = egui::vec2(136.0, 164.0);
const RECENT_MAX: usize = 60;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Source {
    All,
    Favourites,
    Recent,
    InMap,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KindSel {
    Any,
    Mesh,
    Billboard,
}

struct ScanJob {
    rx: Receiver<(Index, ScanStats)>,
    progress: Arc<AtomicUsize>,
}

#[derive(PartialEq)]
struct QKey {
    text: String,
    folder: String,
    source: Source,
    kind: KindSel,
    size: Option<SizeClass>,
    hide: bool,
    index_gen: u64,
    favs: u32,
    recent: u32,
    map: u64,
    style: u64,
}

pub struct Browser {
    pub open: bool,
    data_dir: Option<PathBuf>,
    pub index: Option<Arc<Index>>,
    index_gen: u64,
    scan: Option<ScanJob>,
    pub scan_stats: Option<ScanStats>,
    pub cached_load_ms: Option<u128>,
    text: String,
    folder: String,
    source: Source,
    kind: KindSel,
    size: Option<SizeClass>,
    hide_broken: bool,
    pub filtered: Vec<usize>,
    qkey: Option<QKey>,
    children: BTreeMap<String, Vec<(String, String, usize)>>,
    pub thumbs: Option<Thumbs>,
    favs: BTreeSet<String>,
    recent: Vec<String>,
    favs_ver: u32,
    recent_ver: u32,
    prefs_loaded: bool,
    /// Lower-case model table names of the open map.
    used: HashSet<String>,
    used_ver: u64,
    pub drag: Option<String>,
    pub armed: Option<String>,
    /// Models queued for the scatter brush palette (drained by the app each frame).
    pub brush_queue: Vec<String>,
    rand_yaw: bool,
    jitter_scale: bool,
    jitter_pct: f32,
    base_scale: f32,
    base_yaw: f32,
    /// (yaw, scale) of the next placement; the ghost shows exactly this.
    pub pend: (f32, f32),
    rng: u64,
    pub status: String,
    /// Test mode: acts as if the pointer were over this terrain point.
    pub pointer_override: Option<[f32; 3]>,
    pub btest: Option<crate::browser_test::BTest>,
    /// Test mode drives the thumbnail work list itself.
    pub grid_wants: bool,
    /// Rows the grid stacked below each other last frame, and how many its height has room for (browser test).
    pub grid_stacked: (usize, usize),
    pub style: crate::browser_style::StyleUi,
}

impl Default for Browser {
    fn default() -> Browser {
        Browser::new()
    }
}

impl Browser {
    pub fn new() -> Browser {
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) ^ ((std::process::id() as u64) << 32);
        Browser {
            open: false,
            data_dir: None,
            index: None,
            index_gen: 0,
            scan: None,
            scan_stats: None,
            cached_load_ms: None,
            text: String::new(),
            folder: String::new(),
            source: Source::All,
            kind: KindSel::Any,
            size: None,
            hide_broken: true,
            filtered: Vec::new(),
            qkey: None,
            children: BTreeMap::new(),
            thumbs: None,
            favs: BTreeSet::new(),
            recent: Vec::new(),
            favs_ver: 0,
            recent_ver: 0,
            prefs_loaded: false,
            used: HashSet::new(),
            used_ver: u64::MAX,
            drag: None,
            armed: None,
            brush_queue: Vec::new(),
            rand_yaw: false,
            jitter_scale: false,
            jitter_pct: 15.0,
            base_scale: 1.0,
            base_yaw: 0.0,
            pend: (0.0, 1.0),
            rng: seed | 1,
            status: String::new(),
            pointer_override: None,
            btest: None,
            grid_wants: true,
            grid_stacked: (0, 0),
            style: Default::default(),
        }
    }

    fn rand(&mut self) -> f32 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        ((self.rng.wrapping_mul(0x2545F4914F6CDD1D) >> 40) as f32) / (1u64 << 24) as f32
    }

    /// Draws the yaw / scale of the next placement.
    pub fn roll(&mut self) {
        let yaw = if self.rand_yaw { self.rand() * 360.0 } else { self.base_yaw };
        let k = if self.jitter_scale { 1.0 + (self.rand() * 2.0 - 1.0) * self.jitter_pct / 100.0 } else { 1.0 };
        self.pend = (yaw, (self.base_scale * k).max(0.01));
    }

    pub fn is_fav(&self, rel: &str) -> bool {
        self.favs.contains(&rel.to_lowercase())
    }

    /// Favourite models, original case where the index knows them.
    pub fn fav_list(&self) -> Vec<String> {
        self.favs.iter().map(|f| self.index.as_ref().and_then(|i| i.find(f)).map_or_else(|| f.clone(), |e| e.rel.clone())).collect()
    }

    fn toggle_fav(&mut self, rel: &str) {
        let k = rel.to_lowercase();
        if !self.favs.remove(&k) {
            self.favs.insert(k);
        }
        self.favs_ver += 1;
        self.save_prefs();
    }

    pub fn note_used(&mut self, rel: &str) {
        self.recent.retain(|r| !r.eq_ignore_ascii_case(rel));
        self.recent.insert(0, rel.to_string());
        self.recent.truncate(RECENT_MAX);
        self.recent_ver += 1;
        self.save_prefs();
    }

    fn prefs_file() -> PathBuf {
        modeldb::config_dir().join("browser.json")
    }

    fn load_prefs(&mut self) {
        self.prefs_loaded = true;
        let Some(v) = std::fs::read(Self::prefs_file()).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) else { return };
        let list = |k: &str| v.get(k).and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default();
        self.favs = list("favourites").into_iter().map(|s| s.to_lowercase()).collect();
        self.recent = list("recent");
        self.rand_yaw = v.get("random_yaw").and_then(|b| b.as_bool()).unwrap_or(false);
        self.jitter_scale = v.get("scale_jitter").and_then(|b| b.as_bool()).unwrap_or(false);
        self.jitter_pct = v.get("scale_jitter_pct").and_then(|b| b.as_f64()).map_or(15.0, |f| f as f32);
        self.roll();
    }

    pub fn save_prefs(&self) {
        let v = serde_json::json!({"favourites": self.favs, "recent": self.recent, "random_yaw": self.rand_yaw, "scale_jitter": self.jitter_scale, "scale_jitter_pct": self.jitter_pct});
        let f = Self::prefs_file();
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(f, serde_json::to_vec_pretty(&v).unwrap_or_default());
    }

    pub fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    /// Folder -> children list for the tree.
    fn build_tree(&mut self) {
        self.children.clear();
        let Some(idx) = &self.index else { return };
        for (full, n) in idx.folders() {
            let (parent, name) = match full.rfind('\\') {
                Some(i) => (full[..i].to_string(), full[i + 1..].to_string()),
                None => (String::new(), full.clone()),
            };
            self.children.entry(parent).or_default().push((full, name, n));
        }
    }

    fn refilter(&mut self) {
        let key = QKey { text: self.text.clone(), folder: self.folder.clone(), source: self.source, kind: self.kind, size: self.size, hide: self.hide_broken, index_gen: self.index_gen, favs: self.favs_ver, recent: self.recent_ver, map: self.used_ver, style: self.style.key() };
        if self.qkey.as_ref() == Some(&key) {
            return;
        }
        let Some(idx) = self.index.clone() else { return };
        let only = match self.source {
            Source::All => None,
            Source::Favourites => Some(self.favs.iter().cloned().collect()),
            Source::Recent => Some(self.recent.iter().map(|r| r.to_lowercase()).collect()),
            Source::InMap => Some(self.used.clone()),
        };
        let q = Query {
            text: self.text.clone(),
            folder: self.folder.clone(),
            kind: match self.kind {
                KindSel::Any => None,
                KindSel::Mesh => Some(Kind::Mesh),
                KindSel::Billboard => Some(Kind::Billboard),
            },
            size: self.size,
            only,
            hide_broken: self.hide_broken,
        };
        let mut f = index::search(&idx, &q);
        if self.source == Source::Recent {
            let pos = |i: &usize| self.recent.iter().position(|r| r.eq_ignore_ascii_case(&idx.entries[*i].rel)).unwrap_or(usize::MAX);
            f.sort_by_key(pos);
        }
        self.style.apply(&idx, &mut f);
        self.filtered = f;
        self.qkey = Some(key);
    }

    fn toggle_arm(&mut self, rel: &str, idx: &Index) {
        if self.armed.as_deref().map_or(false, |a| a.eq_ignore_ascii_case(rel)) {
            self.armed = None;
            self.status.clear();
            return;
        }
        match idx.find(rel) {
            Some(e) if e.err.is_none() => {
                self.armed = Some(e.rel.clone());
                self.roll();
                self.status = format!("placing {} - click in the 3D view, Esc stops", e.file_name());
            }
            Some(e) => self.status = format!("{} cannot be placed: {}", e.rel, e.err.as_deref().unwrap_or("")),
            None => {}
        }
    }

    // ---- panel widgets ------------------------------------------------------------------------------------------

    fn header_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Models");
            ui.add(egui::TextEdit::singleline(&mut self.text).hint_text("search path (all words)").desired_width(200.0));
            egui::ComboBox::from_id_salt("bkind").selected_text(match self.kind {
                KindSel::Any => "any kind",
                KindSel::Mesh => "meshes",
                KindSel::Billboard => "billboards",
            }).width(90.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.kind, KindSel::Any, "any kind");
                ui.selectable_value(&mut self.kind, KindSel::Mesh, "meshes");
                ui.selectable_value(&mut self.kind, KindSel::Billboard, "billboards");
            });
            egui::ComboBox::from_id_salt("bsize").selected_text(self.size.map_or("any size", |s| s.label())).width(110.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut self.size, None, "any size");
                for s in SizeClass::ALL {
                    ui.selectable_value(&mut self.size, Some(s), s.label());
                }
            });
            ui.checkbox(&mut self.hide_broken, "hide unusable");
            self.style.ui(ui);
            if let Some(idx) = self.index.clone() {
                self.brush_queue.extend(self.style.results_button(ui, &idx, &self.filtered));
            }
            ui.separator();
            let n = self.index.as_ref().map_or(0, |i| i.entries.len());
            match &self.scan {
                Some(j) => ui.label(RichText::new(format!("scanning {} files ...", j.progress.load(Ordering::Relaxed))).weak()),
                None => ui.label(RichText::new(format!("{} of {} models", self.filtered.len(), n)).weak()),
            };
        });
        ui.horizontal_wrapped(|ui| {
            let mut changed = false;
            ui.label(RichText::new("Click a thumbnail, then click in the 3D view (repeat), or drag it into the view. Esc stops.").weak().small());
            if ui.add_enabled(self.armed.is_some(), egui::Button::new("Add to brush")).on_hover_text("adds the selected (highlighted) model to the Scatter tool's palette; right-click any model for the same").clicked() {
                if let Some(a) = self.armed.clone() {
                    self.brush_queue.push(a);
                }
            }
            changed |= ui.checkbox(&mut self.rand_yaw, "random yaw").changed();
            if !self.rand_yaw {
                changed |= ui.add(egui::DragValue::new(&mut self.base_yaw).speed(1.0).suffix(" deg yaw")).changed();
            }
            changed |= ui.checkbox(&mut self.jitter_scale, "scale jitter").changed();
            if self.jitter_scale {
                changed |= ui.add(egui::DragValue::new(&mut self.jitter_pct).speed(0.5).range(0.0..=90.0).suffix(" %")).changed();
            }
            changed |= ui.add(egui::DragValue::new(&mut self.base_scale).speed(0.01).range(0.01..=50.0).prefix("scale ")).changed();
            if changed {
                self.roll();
                self.save_prefs();
            }
            if !self.status.is_empty() {
                ui.label(RichText::new(&self.status).color(Color32::from_rgb(120, 200, 255)));
            }
        });
    }

    fn folder_nodes(&mut self, ui: &mut egui::Ui, parent: &str) {
        let kids = self.children.get(parent).cloned().unwrap_or_default();
        for (full, name, count) in kids {
            let sel = self.source == Source::All && self.folder.eq_ignore_ascii_case(&full);
            let text = format!("{name} ({count})");
            if self.children.contains_key(&full) {
                let id = ui.make_persistent_id(("model_folder", &full));
                egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false)
                    .show_header(ui, |ui| {
                        if ui.selectable_label(sel, text).clicked() {
                            self.source = Source::All;
                            self.folder = full.clone();
                        }
                    })
                    .body(|ui| self.folder_nodes(ui, &full));
            } else if ui.selectable_label(sel, text).clicked() {
                self.source = Source::All;
                self.folder = full.clone();
            }
        }
    }

    fn tree_ui(&mut self, ui: &mut egui::Ui) {
        let n = self.index.as_ref().map_or(0, |i| i.entries.len());
        let rows = [
            (Source::All, format!("All models ({n})")),
            (Source::Favourites, format!("Favourites ({})", self.favs.len())),
            (Source::Recent, format!("Recently used ({})", self.recent.len())),
            (Source::InMap, format!("In this map ({})", self.used.len())),
        ];
        for (s, label) in rows {
            if ui.selectable_label(self.source == s && (s != Source::All || self.folder.is_empty()), label).clicked() {
                self.source = s;
                self.folder.clear();
            }
        }
        ui.separator();
        self.folder_nodes(ui, "");
    }

    fn placeholder(p: &egui::Painter, r: Rect, text: &str) {
        p.rect_filled(r, 4.0, Color32::from_gray(52));
        p.text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(12.0), Color32::from_gray(150));
    }

    fn cell_ui(&mut self, ui: &mut egui::Ui, idx: &Index, ei: usize) {
        let e = &idx.entries[ei];
        let key = index::thumb_key(&idx.data_dir, e);
        let (rect, resp) = ui.allocate_exact_size(CELL, Sense::click_and_drag());
        let armed = self.armed.as_deref().map_or(false, |a| a.eq_ignore_ascii_case(&e.rel));
        let p = ui.painter_at(rect);
        let bg = if armed { Color32::from_rgb(40, 90, 130) } else if resp.hovered() { Color32::from_gray(58) } else { Color32::from_gray(38) };
        p.rect_filled(rect, 6.0, bg);
        let img = Rect::from_min_size(rect.min + vec2(4.0, 4.0), vec2(128.0, 128.0));
        match (&e.err, self.thumbs.as_mut().and_then(|t| t.get(&key))) {
            (Some(_), _) => Self::placeholder(&p, img, "unusable"),
            (None, Some(Thumb::Ready(t))) => {
                p.image(t.id(), img, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            (None, Some(Thumb::Failed(_))) => Self::placeholder(&p, img, "no preview"),
            (None, None) => Self::placeholder(&p, img, "..."),
        }
        let name = egui::Rect::from_min_size(rect.min + vec2(5.0, 136.0), vec2(126.0, 14.0));
        p.with_clip_rect(name).text(name.min, egui::Align2::LEFT_TOP, e.file_name(), egui::FontId::proportional(11.5), Color32::from_gray(225));
        let tris = if e.tris >= 1000 { format!("{:.1}k tri", e.tris as f32 / 1000.0) } else { format!("{} tri", e.tris) };
        p.text(rect.min + vec2(5.0, 151.0), egui::Align2::LEFT_TOP, format!("{}{}", if e.kind == Kind::Billboard { "bb  " } else { "" }, tris), egui::FontId::proportional(10.0), Color32::from_gray(140));
        if self.used.contains(&e.lower) {
            p.circle_filled(rect.right_bottom() - vec2(10.0, 10.0), 4.0, Color32::from_rgb(110, 210, 120));
        }
        let fav = self.is_fav(&e.rel);
        let star = Rect::from_min_size(rect.right_top() + vec2(-24.0, 2.0), vec2(22.0, 22.0));
        let sresp = ui.interact(star, resp.id.with("fav"), Sense::click());
        if fav || resp.hovered() || sresp.hovered() {
            p.text(star.center(), egui::Align2::CENTER_CENTER, if fav { "\u{2605}" } else { "\u{2606}" }, egui::FontId::proportional(16.0), if fav { Color32::from_rgb(255, 210, 60) } else { Color32::from_gray(190) });
        }
        if sresp.clicked() {
            self.toggle_fav(&e.rel);
            return;
        }
        if resp.drag_started() && e.err.is_none() {
            self.drag = Some(e.rel.clone());
            self.roll();
        } else if resp.clicked() {
            self.toggle_arm(&e.rel.clone(), idx);
        }
        let rel = e.rel.clone();
        resp.context_menu(|ui| {
            if ui.button(if fav { "Remove from favourites" } else { "Add to favourites" }).clicked() {
                self.toggle_fav(&rel);
                ui.close();
            }
            if ui.button("Add to scatter brush").clicked() {
                self.brush_queue.push(rel.clone());
                ui.close();
            }
            if ui.button("Copy path").clicked() {
                ui.ctx().copy_text(rel.clone());
                ui.close();
            }
        });
        if self.drag.is_none() {
            let thumb_id = match self.thumbs.as_mut().and_then(|t| t.get(&key)) {
                Some(Thumb::Ready(t)) => Some(t.id()),
                _ => None,
            };
            let x = e.extent();
            let (kind, size, mtime_note) = (if e.kind == Kind::Mesh { "mesh" } else { "billboard" }, e.size, e.size_class());
            let reason = e.err.clone().or_else(|| match self.thumbs.as_mut().and_then(|t| t.get(&key)) {
                Some(Thumb::Failed(r)) => Some(r.clone()),
                _ => None,
            });
            let in_map = self.used.contains(&e.lower);
            let sdb = self.style.db.clone();
            resp.on_hover_ui(|ui| {
                if let Some(id) = thumb_id {
                    ui.image(egui::load::SizedTexture::new(id, vec2(256.0, 256.0)));
                }
                ui.strong(&rel);
                crate::browser_style::chips(ui, sdb.as_deref(), &rel);
                ui.label(format!("{kind}, {} triangles, {:.0} x {:.0} x {:.0} units ({:?}), {:.0} KB", e.tris, x[0], x[1], x[2], mtime_note, size as f64 / 1024.0));
                if in_map {
                    ui.label("used in this map");
                }
                if let Some(r) = reason {
                    ui.colored_label(Color32::from_rgb(255, 130, 110), r);
                }
            });
        }
    }

    fn grid_ui(&mut self, ui: &mut egui::Ui) {
        let Some(idx) = self.index.clone() else {
            ui.label(if self.data_dir.is_some() { "Scanning the Object folder ..." } else { "No game Data folder known: File > Settings, or open a map from <Data>\\Map." });
            return;
        };
        let cols = (((ui.available_width() - 14.0) / (CELL.x + 4.0)).floor() as usize).max(1);
        let n = self.filtered.len();
        let rows = n.div_ceil(cols);
        let mut visible = 0..0;
        let mut tops: Vec<f32> = Vec::new();
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        let area = egui::ScrollArea::vertical().id_salt("model_grid").auto_shrink([false, false]).show_rows(ui, CELL.y, rows, |ui, range| {
            visible = range.clone();
            for r in range {
                let row = ui.horizontal(|ui| {
                    for c in 0..cols {
                        let k = r * cols + c;
                        if k >= n {
                            break;
                        }
                        self.cell_ui(ui, &idx, self.filtered[k]);
                    }
                });
                tops.push(row.response.rect.top());
            }
        });
        tops.dedup_by(|a, b| (*a - *b).abs() < CELL.y * 0.5);
        self.grid_stacked = (tops.len(), ((area.inner_rect.height() / (CELL.y + 4.0)).floor() as usize).min(rows));
        // what the workers should do next: the visible rows, then one row beyond each side
        let (a, b) = (visible.start.saturating_sub(1) * cols, ((visible.end + 1) * cols).min(n));
        let (v0, v1) = ((visible.start * cols).min(n), (visible.end * cols).min(n));
        let order = (v0..v1).chain(v1..b).chain((a..v0).rev());
        if let (Some(t), true) = (self.thumbs.as_mut(), self.grid_wants) {
            let wants: Vec<Want> = order
                .filter_map(|k| {
                    let e = &idx.entries[self.filtered[k]];
                    e.err.is_none().then(|| Want { key: index::thumb_key(&idx.data_dir, e), rel: e.rel.clone() })
                })
                .collect();
            t.set_wanted(wants);
        }
    }
}

/// Places `e` into the map: adds the model table entry when it is new (once) and one entity, as one undo step.
/// The table path is `e.rel` (relative to `Data\Object`, like every existing table entry), and the bounds come from the
/// index, so the editor core does not look the file up.
/// `pos` = (x, Y relative to the step layer, z).
pub fn place_entity_at(ed: &mut Editor, e: &Entry, pos: [f32; 3], yaw_deg: f32, scale: f32) -> Result<usize, String> {
    let q = quat_from_euler_deg(yaw_deg, 0.0, 0.0);
    let r = ed.add_entity(&e.rel, pos, q, [scale; 3], Some((e.lo, e.hi)));
    r.map_err(|x| x.0)?;
    Ok(ed.mcl.entities.len() - 1)
}

impl App {
    /// One call per frame, before the central panel: state upkeep, pointer logic, then the panel itself.
    pub fn browser_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        if !ctx.egui_wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::M) && !i.modifiers.any()) {
            self.browser.open = !self.browser.open;
        }
        self.browser_sync(&ctx);
        self.browser_pointer(&ctx);
        self.browser_test_tick(&ctx);
        if !self.browser.open {
            return;
        }
        let mut b = std::mem::take(&mut self.browser);
        b.refilter();
        egui::Panel::bottom("model_browser").default_size(440.0).show(ui, |ui| {
            b.header_ui(ui);
            ui.separator();
            ui.horizontal_top(|ui| {
                let h = ui.available_height();
                ui.allocate_ui_with_layout(vec2(220.0, h), egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_min_height(h);
                    egui::ScrollArea::both().id_salt("model_tree").show(ui, |ui| b.tree_ui(ui));
                });
                ui.separator();
                // the scroll area inherits the layout: without this the rows would run off to the right
                ui.vertical(|ui| b.grid_ui(ui));
            });
        });
        self.browser = b;
    }

    fn browser_data_dir(&self) -> Option<PathBuf> {
        let d = self.doc.as_ref().and_then(|d| d.ed().data_dir.clone()).or_else(|| self.settings.data_dir.clone());
        d.filter(|d| d.join("Object").is_dir())
    }

    /// Data folder, index scan, thumbnail service and the "used in this map" set.
    fn browser_sync(&mut self, ctx: &egui::Context) {
        let active = self.browser.open || self.browser.btest.is_some() || self.tools.tool == Tool::Scatter;
        if !active {
            if self.browser.drag.is_some() || self.browser.armed.is_some() {
                self.browser.drag = None;
                self.browser.armed = None;
            }
            return;
        }
        if !self.browser.prefs_loaded {
            self.browser.load_prefs();
        }
        let dd = self.browser_data_dir();
        if self.browser.data_dir != dd {
            let b = &mut self.browser;
            b.data_dir = dd.clone();
            b.index = None;
            b.thumbs = None;
            b.scan = None;
            b.qkey = None;
            b.filtered.clear();
            b.children.clear();
            if let Some(dir) = dd {
                let cache = modeldb::index_cache_file(&dir);
                let t0 = Instant::now();
                if let Some(i) = index::load_cache(&dir, &cache) {
                    b.cached_load_ms = Some(t0.elapsed().as_millis());
                    b.index = Some(Arc::new(i));
                    b.index_gen += 1;
                    b.build_tree();
                }
                let progress = Arc::new(AtomicUsize::new(0));
                let (tx, rx) = channel();
                let (p2, ctx2) = (progress.clone(), ctx.clone());
                std::thread::spawn(move || {
                    let r = index::scan(&dir, Some(&cache), Some(&p2));
                    let _ = tx.send(r);
                    ctx2.request_repaint();
                });
                b.scan = Some(ScanJob { rx, progress });
            }
        }
        if let Some(j) = &self.browser.scan {
            match j.rx.try_recv() {
                Ok((idx, st)) => {
                    let b = &mut self.browser;
                    b.scan_stats = Some(st);
                    b.index = Some(Arc::new(idx));
                    b.index_gen += 1;
                    b.scan = None;
                    b.build_tree();
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(150)),
            }
        }
        if let Some(d) = &self.doc {
            if self.browser.used_ver != d.ver {
                self.browser.used_ver = d.ver;
                self.browser.used = d.stuff_names.iter().map(|n| n.replace('/', "\\").to_lowercase()).collect();
            }
        }
        self.browser_style_sync(ctx);
        let Some(dir) = self.browser.data_dir.clone() else { return };
        if self.browser.index.is_none() {
            return;
        }
        if self.browser.thumbs.is_none() {
            self.browser.thumbs = Some(Thumbs::new(&dir, modeldb::thumb_cache_dir()));
        }
        if self.r3d.is_none() {
            if let Some(rs) = self.rs.clone() {
                self.r3d = Some(Renderer3D::new(&rs, Some(dir)));
            }
        }
        if let (Some(t), Some(r)) = (self.browser.thumbs.as_mut(), self.r3d.as_mut()) {
            if t.pump(ctx, r, Duration::from_millis(10)) {
                ctx.request_repaint();
            }
        }
    }

    /// Terrain point under the pointer when it is over the 3D view.
    fn browser_ground(&self, ctx: &egui::Context) -> Option<[f32; 3]> {
        if let Some(p) = self.browser.pointer_override {
            return Some(p);
        }
        if self.tab != Tab::Map3D {
            return None;
        }
        let p = ctx.input(|i| i.pointer.latest_pos())?;
        let rect = self.vp3d;
        if !rect.contains(p) || rect.width() < 8.0 {
            return None;
        }
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.1);
        let (nx, ny) = ((p.x - rect.left()) / rect.width() * 2.0 - 1.0, 1.0 - (p.y - rect.top()) / rect.height() * 2.0);
        let (o, d) = self.cam.ray(nx, ny, aspect);
        crate::view3d::pick_terrain(self.doc.as_ref()?.surface(), o, d).map(|(_, h)| h)
    }

    fn browser_ghost(&self, rel: &str, hit: [f32; 3]) -> Option<Ghost> {
        let e = self.browser.index.as_ref()?.find(rel)?;
        let g = self.doc.as_ref()?.surface().height(hit[0], hit[2]);
        let (yaw, sc) = self.browser.pend;
        Some(Ghost { key: key_of(&e.rel), name: e.rel.clone(), pos: [hit[0], g, hit[2]], quat: quat_from_euler_deg(yaw, 0.0, 0.0), scale: [sc; 3], lo: e.lo, hi: e.hi })
    }

    /// Ghost, drop, click-to-place and Esc.
    fn browser_pointer(&mut self, ctx: &egui::Context) {
        // the scatter tool paints with the palette: a highlighted model is not click-placed there
        let armed = if self.tools.tool == Tool::Scatter { None } else { self.browser.armed.clone() };
        let active = self.browser.drag.clone().or(armed);
        let Some(rel) = active else {
            if let Some(r) = self.r3d.as_mut() {
                r.set_ghost(None);
            }
            return;
        };
        if self.doc.is_none() {
            self.browser.drag = None;
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.browser.drag = None;
            self.browser.armed = None;
            self.browser.status.clear();
            if let Some(r) = self.r3d.as_mut() {
                r.set_ghost(None);
            }
            return;
        }
        let hit = self.browser_ground(ctx);
        let ghost = hit.and_then(|h| self.browser_ghost(&rel, h));
        if let Some(r) = self.r3d.as_mut() {
            r.set_ghost(ghost);
        }
        ctx.request_repaint();
        if self.browser.drag.is_some() {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            if let (Some(p), None) = (ctx.input(|i| i.pointer.latest_pos()), hit) {
                self.drag_preview(ctx, &rel, p);
            }
            if ctx.input(|i| i.pointer.any_released()) {
                self.browser.drag = None;
                if let Some(h) = hit {
                    self.browser_place(&rel, h);
                    if let Some(r) = self.r3d.as_mut() {
                        r.set_ghost(None);
                    }
                }
            }
        } else if let (Some(h), true) = (hit, ctx.input(|i| i.pointer.primary_pressed())) {
            self.browser_place(&rel, h);
        }
    }

    fn drag_preview(&mut self, ctx: &egui::Context, rel: &str, at: egui::Pos2) {
        let Some(idx) = self.browser.index.clone() else { return };
        let Some(e) = idx.find(rel) else { return };
        let key = index::thumb_key(&idx.data_dir, e);
        let id = match self.browser.thumbs.as_mut().and_then(|t| t.get(&key)) {
            Some(Thumb::Ready(t)) => Some(t.id()),
            _ => None,
        };
        egui::Area::new(egui::Id::unique("model_drag")).order(egui::Order::Tooltip).fixed_pos(at + vec2(12.0, 12.0)).interactable(false).show(ctx, |ui| {
            if let Some(id) = id {
                ui.image(egui::load::SizedTexture::new(id, vec2(72.0, 72.0)));
            }
            ui.label(e.file_name());
        });
    }

    /// One placement (one undo step); jitter is re-rolled for the next one.
    pub fn browser_place(&mut self, rel: &str, hit: [f32; 3]) {
        let Some(e) = self.browser.index.as_ref().and_then(|i| i.find(rel)).cloned() else { return };
        let (yaw, sc) = self.browser.pend;
        let Some(doc) = self.doc.as_mut() else { return };
        // the model stands on the visible ground; Y is stored relative to the step layer, which can lie above it
        let rel_y = -doc.surface().step(doc.mcl(), hit[0], hit[2]);
        match place_entity_at(doc.ed_mut(), &e, [hit[0], rel_y, hit[2]], yaw, sc) {
            Ok(id) => {
                doc.changed = true;
                self.selected = Some(id);
                self.browser.note_used(&e.rel);
                self.browser.roll();
                self.say(format!("placed {} as entity #{}", e.rel, id), false);
            }
            Err(m) => self.say(format!("place failed: {m}"), true),
        }
    }

    /// MCP `models_search` / `model_thumbnail` while attached: thumbnails come from the GPU renderer (same materials as the
    /// viewport, billboards included); search and the headless fallback use the shared tool code.
    pub fn model_tool(&mut self, tool: &str, args: &serde_json::Value) -> cabal_map_tools::ToolResult {
        use cabal_map_tools::Out;
        let names: Vec<String> = self.doc.as_ref().map(|d| d.stuff_names.clone()).unwrap_or_default();
        let dir = self.browser_data_dir();
        if cabal_map_tools::style_tools::OWNS.contains(&tool) {
            return cabal_map_tools::style_tools::call(tool, args, dir, self.doc.as_ref().map(|d| (d.name.as_str(), d.mcl())));
        }
        if tool == "model_thumbnail" {
            let rel = args.get("path").and_then(|v| v.as_str()).ok_or("missing 'path'")?;
            let px = args.get("size").and_then(|v| v.as_u64()).map_or(256, |v| v as u32);
            if let Ok(png) = self.browser_thumbnail_png(rel, px) {
                return Ok(vec![Out::Text(format!("{rel} (GPU render, same materials as the viewport)")), Out::Image(png)]);
            }
        }
        modeldb::call(tool, args, dir, &names)
    }

    /// Thumbnail PNG for `model_thumbnail`: a fresh GPU render (not the disk cache) at `px` (rounded to a multiple of 64).
    pub fn browser_thumbnail_png(&mut self, rel: &str, px: u32) -> Result<Vec<u8>, String> {
        let dir = self.browser_data_dir().ok_or("no Data folder")?;
        let idx = modeldb::shared_index(&dir, Duration::from_secs(20));
        let e = idx.find(rel).ok_or_else(|| format!("'{rel}' is not in the model index (use models_search)"))?;
        if let Some(r) = &e.err {
            return Err(format!("{} cannot be drawn: {r}", e.rel));
        }
        let rs = self.rs.clone().ok_or("no GPU")?;
        if self.r3d.is_none() {
            self.r3d = Some(Renderer3D::new(&rs, Some(dir.clone())));
        }
        let m = crate::models::load_model(Some(&dir), &e.rel).map_err(|x| x.reason)?;
        let px = (px.clamp(64, 1024) / 64).max(1) * 64;
        let rgba = self.r3d.as_mut().unwrap().render_thumbnail(&m, px)?;
        Ok(index::png_rgba(px, px, &rgba))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cabal_map::testdata::tiny_mcl;

    fn setup(name: &str) -> (PathBuf, Index) {
        let d = std::env::temp_dir().join(format!("cabal_browser_{}_{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        cabal_ebm::testdata::write_tiny_objects(&d);
        let extra = d.join("Object").join("Object").join("snow");
        std::fs::create_dir_all(&extra).unwrap();
        std::fs::write(extra.join("N_y04.EBM"), cabal_ebm::testdata::tiny_ebm(0x3F1)).unwrap();
        let (idx, _) = index::scan(&d, None, None);
        (d, idx)
    }

    fn table(ed: &Editor) -> Vec<String> {
        ed.mcl.stuffs.iter().map(|s| cabal_map::mcl::decode_cp949(&s.name)).collect()
    }

    #[test]
    fn placing_a_new_model_adds_one_table_entry_with_the_table_path_form() {
        let (d, idx) = setup("place_new");
        let mut ed = Editor::new(tiny_mcl());
        ed.data_dir = Some(d.clone());
        let before = ed.mcl.stuffs.len();
        let e = idx.find("Object\\snow\\n_y04.ebm").unwrap().clone();
        assert_eq!(e.rel, "Object\\snow\\N_y04.EBM", "index paths are relative to Data\\Object");
        let id = place_entity_at(&mut ed, &e, [1000.0, 0.0, 1200.0], 90.0, 1.5).unwrap();
        assert_eq!(ed.mcl.stuffs.len(), before + 1);
        let names = table(&ed);
        assert_eq!(names.last().unwrap(), "Object\\snow\\N_y04.EBM", "no doubled Object\\Object prefix");
        assert!(names.iter().all(|n| !n.to_lowercase().starts_with("object\\object\\")), "{names:?}");
        let ent = &ed.mcl.entities[id];
        assert_eq!((ent.pos[0], ent.pos[1], ent.pos[2]), (1000.0, 0.0, 1200.0));
        assert_eq!(ent.scale, [1.5; 3]);
        assert_eq!(ent.stuff as usize, before);
        // the data dir the caller had set is restored
        assert_eq!(ed.data_dir.as_deref(), Some(d.as_path()));
        // placing it again re-uses the entry (any letter case), one entity more, no second table entry
        let again = idx.find("OBJECT/SNOW/N_Y04.EBM").unwrap().clone();
        place_entity_at(&mut ed, &again, [2000.0, 0.0, 1200.0], 0.0, 1.0).unwrap();
        assert_eq!(ed.mcl.stuffs.len(), before + 1);
        assert_eq!(ed.mcl.entities.iter().filter(|x| x.stuff as usize == before).count(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_model_already_in_the_table_is_reused_and_each_placement_is_one_undo_step() {
        let (d, idx) = setup("place_known");
        let mut ed = Editor::new(tiny_mcl());
        let (u0, _) = ed.undo_depth();
        let (n_stuff, n_ent) = (ed.mcl.stuffs.len(), ed.mcl.entities.len());
        let e = idx.find("Object\\test\\house.EBM").unwrap().clone();
        place_entity_at(&mut ed, &e, [500.0, 0.0, 500.0], 0.0, 1.0).unwrap();
        place_entity_at(&mut ed, &e, [900.0, 0.0, 500.0], 45.0, 1.0).unwrap();
        assert_eq!((ed.mcl.stuffs.len(), ed.mcl.entities.len()), (n_stuff, n_ent + 2));
        assert_eq!(ed.undo_depth().0, u0 + 2);
        ed.undo().unwrap();
        assert_eq!(ed.mcl.entities.len(), n_ent + 1);
        ed.undo().unwrap();
        assert_eq!(ed.mcl.entities.len(), n_ent);
        // a new model's table entry disappears with its undo step
        let n = idx.find("Object\\snow\\N_y04.EBM").unwrap().clone();
        place_entity_at(&mut ed, &n, [500.0, 0.0, 500.0], 0.0, 1.0).unwrap();
        assert_eq!(ed.mcl.stuffs.len(), n_stuff + 1);
        ed.undo().unwrap();
        assert_eq!((ed.mcl.stuffs.len(), ed.mcl.entities.len()), (n_stuff, n_ent));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn non_finite_positions_are_refused() {
        let (d, _) = setup("place_bad");
        let mut ed = Editor::new(tiny_mcl());
        let bad = Entry { rel: "Object\\x\\none.EBM".into(), lower: "object\\x\\none.ebm".into(), kind: Kind::Mesh, size: 0, mtime: 0, tris: 0, lo: [0.0; 3], hi: [1.0; 3], err: None };
        let r = place_entity_at(&mut ed, &bad, [f32::NAN, 0.0, 1.0], 0.0, 1.0);
        assert!(r.is_err(), "non-finite positions are rejected");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn jitter_stays_in_range() {
        let mut b = Browser::new();
        b.rand_yaw = true;
        b.jitter_scale = true;
        b.jitter_pct = 20.0;
        b.base_scale = 2.0;
        for _ in 0..500 {
            b.roll();
            assert!((0.0..360.0).contains(&b.pend.0), "{}", b.pend.0);
            assert!((1.6..=2.4).contains(&b.pend.1), "{}", b.pend.1);
        }
        b.rand_yaw = false;
        b.jitter_scale = false;
        b.base_yaw = 30.0;
        b.roll();
        assert_eq!(b.pend, (30.0, 2.0));
    }

    #[test]
    fn folder_tree_children() {
        let (d, idx) = setup("tree");
        let mut b = Browser::new();
        b.index = Some(Arc::new(idx));
        b.build_tree();
        let top: Vec<&str> = b.children[""].iter().map(|c| c.0.as_str()).collect();
        assert_eq!(top, vec!["Billboard", "Object"]);
        let obj: Vec<(&str, usize)> = b.children["Object"].iter().map(|c| (c.1.as_str(), c.2)).collect();
        assert_eq!(obj, vec![("snow", 1), ("test", 2)]);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn filter_follows_source_and_text() {
        let (d, idx) = setup("filter");
        let mut b = Browser::new();
        b.index = Some(Arc::new(idx));
        b.index_gen = 1;
        b.refilter();
        assert_eq!(b.filtered.len(), 4);
        b.text = "snow".into();
        b.refilter();
        assert_eq!(b.filtered.len(), 1);
        b.text.clear();
        b.source = Source::InMap;
        b.used = ["object\\test\\house.ebm".to_string(), "object\\test\\tree.ebm".to_string()].into();
        b.refilter();
        assert_eq!(b.filtered.len(), 2);
        b.source = Source::Favourites;
        b.refilter();
        assert!(b.filtered.is_empty());
        b.toggle_fav_for_test("Object\\test\\tree.EBM");
        b.refilter();
        assert_eq!(b.filtered.len(), 1);
        b.source = Source::Recent;
        b.note_used_for_test("Object\\test\\house.EBM");
        b.note_used_for_test("Object\\test\\tree.EBM");
        b.refilter();
        let first = &b.index.as_ref().unwrap().entries[b.filtered[0]].rel;
        assert_eq!(first, "Object\\test\\tree.EBM", "most recent first");
        let _ = std::fs::remove_dir_all(&d);
    }

    impl Browser {
        // the real ones also write the preferences file; tests must not
        fn toggle_fav_for_test(&mut self, rel: &str) {
            self.favs.insert(rel.to_lowercase());
            self.favs_ver += 1;
        }
        fn note_used_for_test(&mut self, rel: &str) {
            self.recent.retain(|r| !r.eq_ignore_ascii_case(rel));
            self.recent.insert(0, rel.to_string());
            self.recent_ver += 1;
        }
    }
}
