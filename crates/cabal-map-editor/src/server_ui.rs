//! Server data layers (monster spawns, NPCs, warps): drawing in the 2D and 3D views, picking and dragging, the inspector
//! tab, and the load/save glue. The data is `Session::server` of the open document; its edits have their own undo stack
//! (Ctrl+Z / Ctrl+Y act on it while the Server tab is shown).
use crate::app::{App, RightTab, Tab};
use crate::brush::Tool;
use crate::doc::ground_height;
use crate::render3d::LineVert;
use cabal_map::mcl::{Mcl, ATTR_BLOCKED, CELL};
use cabal_server_data::{Item, NpcPatch, ServerWorld, Severity, SpawnPatch, WarpPatch};
use eframe::egui::{self, vec2, Color32, FontId, Pos2, Rect, RichText, Stroke, StrokeKind};
use std::path::PathBuf;

const GREEN: Color32 = Color32::from_rgb(60, 230, 90);
const PINK: Color32 = Color32::from_rgb(255, 90, 240);
const CYAN: Color32 = Color32::from_rgb(40, 230, 255);
const ORANGE: Color32 = Color32::from_rgb(255, 170, 40);
const YELLOW: Color32 = Color32::from_rgb(255, 235, 60);
const RED: Color32 = Color32::from_rgb(255, 80, 80);

struct Drag {
    item: Item,
    /// Pointer offset from the item's cell centre at the grab (cells).
    grab: [f32; 2],
    start: (i64, i64),
    undo_depth: usize,
    moved: bool,
}

pub struct ServerUi {
    pub spawns: bool,
    pub npcs: bool,
    pub warps: bool,
    pub sel: Option<Item>,
    drag: Option<Drag>,
    /// A click on the map places a new spawn when set.
    placing: bool,
    pub world_override: Option<u32>,
    world_text: String,
    loaded_key: Option<(PathBuf, Option<u32>, Option<PathBuf>)>,
    pub err: Option<String>,
    issues: Vec<(Item, Severity, String)>,
    issues_key: (u64, u64),
    new_species: i64,
    new_size: (i64, i64),
    new_interval: i64,
    msg: Option<(String, bool)>,
    field_group: Option<usize>,
}

impl ServerUi {
    /// True once `srv_tick` has tried to load the server data of the open map (successfully or not).
    pub fn loaded_once(&self) -> bool {
        self.loaded_key.is_some()
    }

    pub fn new(world_override: Option<u32>) -> ServerUi {
        ServerUi { world_override, ..Default::default() }
    }
}

impl Default for ServerUi {
    fn default() -> ServerUi {
        ServerUi {
            spawns: true,
            npcs: true,
            warps: true,
            sel: None,
            drag: None,
            placing: false,
            world_override: None,
            world_text: String::new(),
            loaded_key: None,
            err: None,
            issues: Vec::new(),
            issues_key: (u64::MAX, 0),
            new_species: 1,
            new_size: (5, 5),
            new_interval: 12000,
            msg: None,
            field_group: None,
        }
    }
}

fn label(p: &egui::Painter, at: Pos2, text: String, col: Color32) {
    let g = p.layout_no_wrap(text, FontId::proportional(11.0), col);
    p.rect_filled(Rect::from_min_size(at - vec2(2.0, 1.0), g.size() + vec2(4.0, 2.0)), 2.0, Color32::from_black_alpha(170));
    p.galley(at, g, col);
}

/// "species Lnn xN": species id, level from Mobs.scp, number of rectangles of this species in the world.
fn spawn_text(w: &ServerWorld, i: usize) -> String {
    let s = &w.spawns[i];
    let same = w.spawns.iter().filter(|o| o.species == s.species).count();
    match w.mobs.info(s.species) {
        Some(m) => format!("{} L{} x{}", s.species, m.level, same),
        None => format!("{} x{}", s.species, same),
    }
}

fn warp_text(w: &ServerWorld, i: usize) -> String {
    let x = &w.warps[i];
    format!("warp {} <- w{} ({},{})", x.id, x.world.map_or("?".into(), |v| v.to_string()), x.x.unwrap_or(-1), x.y.unwrap_or(-1))
}

fn gate_text(w: &ServerWorld, npc: usize) -> Option<String> {
    let d = w.npc_destinations(npc);
    let (nw, wi) = d.first()?;
    let more = if d.len() > 1 { format!(" +{}", d.len() - 1) } else { String::new() };
    Some(match wi.and_then(|k| w.warps.get(k)) {
        Some(x) => format!("-> w{} ({},{}){}", x.world.map_or("?".into(), |v| v.to_string()), x.x.unwrap_or(-1), x.y.unwrap_or(-1), more),
        None => format!("-> warp {}{}", nw.target, more),
    })
}

fn blocked_of(m: &Mcl) -> impl Fn(i64, i64) -> bool + '_ {
    move |x, y| (0..256).contains(&x) && (0..256).contains(&y) && m.aget(x as usize, y as usize) & ATTR_BLOCKED != 0
}

fn sev_rank(s: Severity) -> u8 {
    match s {
        Severity::Note => 0,
        Severity::Warning => 1,
        Severity::Error => 2,
    }
}

impl App {
    pub(crate) fn srv_world(&self) -> Option<&ServerWorld> {
        let d = self.doc.as_ref()?;
        d.sess.sessions.get(&d.id)?.server.as_ref()
    }

    pub(crate) fn srv_world_mut(&mut self) -> Option<&mut ServerWorld> {
        let d = self.doc.as_mut()?;
        d.sess.sessions.get_mut(&d.id)?.server.as_mut()
    }

    pub fn srv_modified(&self) -> bool {
        self.srv_world().map_or(false, |w| w.is_dirty())
    }

    /// Loads the server data of the open map once per (map, world override, folder); called every frame.
    pub fn srv_tick(&mut self) {
        let Some(doc) = self.doc.as_mut() else { return };
        let key = (doc.path.clone(), self.srv.world_override, self.cfg.server_data_dir.clone());
        if self.srv.loaded_key.as_ref() == Some(&key) {
            return;
        }
        self.srv.loaded_key = Some(key);
        self.srv.err = None;
        self.srv.sel = None;
        self.srv.drag = None;
        self.srv.world_text.clear();
        self.srv.issues_key = (u64::MAX, 0);
        if self.cfg.server_data_dir.is_none() {
            return;
        }
        doc.sess.cfg.server_data_dir = self.cfg.server_data_dir.clone();
        let id = doc.id.clone();
        if let Err(e) = cabal_map_tools::server::load(&mut doc.sess, &id, self.srv.world_override, None, true) {
            self.srv.err = Some(e);
            if let Some(s) = doc.sess.sessions.get_mut(&id) {
                s.server = None;
            }
        }
    }

    fn srv_refresh_issues(&mut self) {
        let (Some(w), Some(d)) = (self.srv_world(), self.doc.as_ref()) else { return };
        let key = (w.version, d.ver);
        if key == self.srv.issues_key {
            return;
        }
        let list = w.issues(&blocked_of(d.mcl())).into_iter().map(|i| (i.item, i.severity, i.text)).collect();
        self.srv.issues = list;
        self.srv.issues_key = key;
    }

    fn srv_issue_of(&self, item: Item) -> Option<Severity> {
        self.srv.issues.iter().filter(|i| i.0 == item).map(|i| i.1).max_by_key(|s| sev_rank(*s))
    }

    pub fn srv_layer_checks(&mut self, ui: &mut egui::Ui) {
        ui.checkbox(&mut self.srv.spawns, "Server spawns").on_hover_text("monster spawn rectangles of the server data (needs the server Data folder in Settings)");
        ui.checkbox(&mut self.srv.npcs, "Server NPCs");
        ui.checkbox(&mut self.srv.warps, "Server warps");
    }

    // ---- 2D drawing -------------------------------------------------------------------------------------------------

    pub fn srv_draw_2d(&self, painter: &egui::Painter, rect: Rect) {
        let Some(w) = self.srv_world() else { return };
        let s = self.view.scale;
        let to = |x: f32, z: f32| self.to_screen(x, z);
        let minimap = self.in_minimap;
        if self.srv.spawns {
            for (i, sp) in w.spawns.iter().enumerate() {
                let (x0, y0, x1, y1) = sp.cell_rect();
                let r = Rect::from_two_pos(to(x0 as f32, y0 as f32), to((x1 + 1) as f32, (y1 + 1) as f32));
                if !r.intersects(rect) {
                    continue;
                }
                let selected = self.srv.sel == Some(Item::Spawn(i));
                let col = match self.srv_issue_of(Item::Spawn(i)) {
                    Some(Severity::Error) => RED,
                    Some(Severity::Warning) => ORANGE,
                    _ => GREEN,
                };
                painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), if selected { 70 } else { 28 }));
                painter.rect_stroke(r, 0.0, Stroke::new(if selected { 2.5 } else { 1.2 }, if selected { YELLOW } else { col }), StrokeKind::Inside);
                if !minimap && (s >= 3.0 || selected) && r.width() > 24.0 {
                    label(painter, r.min + vec2(2.0, 2.0), spawn_text(w, i), col);
                }
            }
        }
        if self.srv.npcs {
            for (i, n) in w.npcs.iter().enumerate().filter(|(_, n)| (n.x, n.y) != (0, 0)) {
                let p = to(n.x as f32 + 0.5, n.y as f32 + 0.5);
                if !rect.expand(20.0).contains(p) {
                    continue;
                }
                let selected = self.srv.sel == Some(Item::Npc(i));
                let r = if minimap { 3.0 } else { (s * 0.45).clamp(4.0, 8.0) };
                painter.rect_filled(Rect::from_center_size(p, vec2(r * 2.0 + 2.0, r * 2.0 + 2.0)), 1.0, if selected { YELLOW } else { Color32::WHITE });
                painter.rect_filled(Rect::from_center_size(p, vec2(r * 2.0, r * 2.0)), 1.0, PINK);
                if !minimap && (s >= 3.0 || selected) {
                    let t = match gate_text(w, i) {
                        Some(g) => format!("npc {} {}", n.index, g),
                        None => format!("npc {}", n.index),
                    };
                    label(painter, p + vec2(r + 3.0, -6.0), t, PINK);
                }
            }
        }
        if self.srv.warps {
            for i in w.arrivals() {
                let x = &w.warps[i];
                let p = to(x.x.unwrap() as f32 + 0.5, x.y.unwrap() as f32 + 0.5);
                if !rect.expand(20.0).contains(p) {
                    continue;
                }
                let selected = self.srv.sel == Some(Item::Warp(i));
                let r = if minimap { 3.5 } else { 6.0 };
                let diamond = |r: f32, c: Color32| {
                    painter.add(egui::Shape::convex_polygon(vec![p + vec2(0.0, -r), p + vec2(r, 0.0), p + vec2(0.0, r), p + vec2(-r, 0.0)], c, Stroke::NONE));
                };
                diamond(r + 2.0, if selected { YELLOW } else { Color32::WHITE });
                diamond(r, CYAN);
                if !minimap && (s >= 3.0 || selected) {
                    label(painter, p + vec2(r + 3.0, -6.0), warp_text(w, i), CYAN);
                }
            }
        }
    }

    // ---- 3D drawing -------------------------------------------------------------------------------------------------

    fn world_pt(m: &Mcl, cx: f32, cz: f32, up: f32) -> [f32; 3] {
        let (x, z) = (cx * CELL, cz * CELL);
        [x, ground_height(m, x, z) + up, z]
    }

    /// Ground-following outlines for spawns, poles with a cap for NPCs (magenta) and warps (cyan).
    pub fn srv_lines_3d(&self, m: &Mcl, lines: &mut Vec<LineVert>, top: &mut Vec<LineVert>) {
        let Some(w) = self.srv_world() else { return };
        let c4 = |c: Color32| [c.r() as f32 / 255.0, c.g() as f32 / 255.0, c.b() as f32 / 255.0, 1.0];
        fn seg(out: &mut Vec<LineVert>, a: [f32; 3], b: [f32; 3], c: [f32; 4]) {
            out.push(LineVert { pos: a, col: c });
            out.push(LineVert { pos: b, col: c });
        }
        if self.srv.spawns {
            for (i, sp) in w.spawns.iter().enumerate() {
                let (x0, y0, x1, y1) = sp.cell_rect();
                let (fx0, fz0, fx1, fz1) = (x0 as f32, y0 as f32, (x1 + 1) as f32, (y1 + 1) as f32);
                let selected = self.srv.sel == Some(Item::Spawn(i));
                let col = c4(if selected {
                    YELLOW
                } else {
                    match self.srv_issue_of(Item::Spawn(i)) {
                        Some(Severity::Error) => RED,
                        Some(Severity::Warning) => ORANGE,
                        _ => GREEN,
                    }
                });
                let out: &mut Vec<LineVert> = if selected { top } else { lines };
                let steps = |a: f32, b: f32| ((b - a).ceil() as usize).max(1);
                for k in 0..steps(fx0, fx1) {
                    let (a, b) = (fx0 + k as f32, (fx0 + k as f32 + 1.0).min(fx1));
                    seg(out, Self::world_pt(m, a, fz0, 40.0), Self::world_pt(m, b, fz0, 40.0), col);
                    seg(out, Self::world_pt(m, a, fz1, 40.0), Self::world_pt(m, b, fz1, 40.0), col);
                }
                for k in 0..steps(fz0, fz1) {
                    let (a, b) = (fz0 + k as f32, (fz0 + k as f32 + 1.0).min(fz1));
                    seg(out, Self::world_pt(m, fx0, a, 40.0), Self::world_pt(m, fx0, b, 40.0), col);
                    seg(out, Self::world_pt(m, fx1, a, 40.0), Self::world_pt(m, fx1, b, 40.0), col);
                }
            }
        }
        let pole = |out: &mut Vec<LineVert>, cx: f32, cz: f32, h: f32, col: [f32; 4]| {
            let (b, t) = (Self::world_pt(m, cx, cz, 0.0), Self::world_pt(m, cx, cz, h));
            seg(out, b, t, col);
            for (a, c) in [([60.0, 0.0], [0.0, 60.0]), ([0.0, 60.0], [-60.0, 0.0]), ([-60.0, 0.0], [0.0, -60.0]), ([0.0, -60.0], [60.0, 0.0])] {
                seg(out, [t[0] + a[0], t[1], t[2] + a[1]], [t[0] + c[0], t[1], t[2] + c[1]], col);
            }
        };
        if self.srv.npcs {
            for (i, n) in w.npcs.iter().enumerate().filter(|(_, n)| (n.x, n.y) != (0, 0)) {
                let sel = self.srv.sel == Some(Item::Npc(i));
                pole(if sel { top } else { lines }, n.x as f32 + 0.5, n.y as f32 + 0.5, 360.0, c4(if sel { YELLOW } else { PINK }));
            }
        }
        if self.srv.warps {
            for i in w.arrivals() {
                let x = &w.warps[i];
                let sel = self.srv.sel == Some(Item::Warp(i));
                pole(if sel { top } else { lines }, x.x.unwrap() as f32 + 0.5, x.y.unwrap() as f32 + 0.5, 520.0, c4(if sel { YELLOW } else { CYAN }));
            }
        }
    }

    /// Text labels of the 3D layers (items close to the camera only, so the view stays readable).
    pub fn srv_labels_3d(&self, painter: &egui::Painter, rows: &[[f32; 4]; 4], rect: Rect) {
        let (Some(w), Some(doc)) = (self.srv_world(), self.doc.as_ref()) else { return };
        let m = doc.mcl();
        let eye = self.cam.eye();
        let mut budget = 80;
        let mut put = |p: [f32; 3], text: String, col: Color32, lim: f32| {
            if budget == 0 || (p[0] - eye[0]).powi(2) + (p[2] - eye[2]).powi(2) > lim * lim {
                return;
            }
            if let Some(s) = crate::view3d::project(rows, rect, p).filter(|s| rect.contains(*s)) {
                budget -= 1;
                label(painter, s, text, col);
            }
        };
        if self.srv.spawns {
            for (i, sp) in w.spawns.iter().enumerate() {
                put(Self::world_pt(m, sp.x as f32 + 0.5, sp.y as f32 + 0.5, 200.0), spawn_text(w, i), GREEN, 9000.0);
            }
        }
        if self.srv.npcs {
            for (i, n) in w.npcs.iter().enumerate().filter(|(_, n)| (n.x, n.y) != (0, 0)) {
                let t = match gate_text(w, i) {
                    Some(g) => format!("npc {} {}", n.index, g),
                    None => format!("npc {}", n.index),
                };
                put(Self::world_pt(m, n.x as f32 + 0.5, n.y as f32 + 0.5, 400.0), t, PINK, 7000.0);
            }
        }
        if self.srv.warps {
            for i in w.arrivals() {
                let x = &w.warps[i];
                put(Self::world_pt(m, x.x.unwrap() as f32 + 0.5, x.y.unwrap() as f32 + 0.5, 560.0), warp_text(w, i), CYAN, 9000.0);
            }
        }
    }

    // ---- picking and dragging -----------------------------------------------------------------------------------------

    fn srv_hit(&self, c: [f32; 2]) -> Option<Item> {
        let w = self.srv_world()?;
        let tol = if self.tab == Tab::Map3D && !self.in_minimap { 1.2 } else { (8.0 / self.view.scale).max(0.6) };
        let near = |x: i64, y: i64| (c[0] - (x as f32 + 0.5)).abs() < tol && (c[1] - (y as f32 + 0.5)).abs() < tol;
        if self.srv.npcs {
            if let Some(i) = w.npcs.iter().position(|n| (n.x, n.y) != (0, 0) && near(n.x, n.y)) {
                return Some(Item::Npc(i));
            }
        }
        if self.srv.warps {
            if let Some(i) = w.arrivals().into_iter().find(|&i| near(w.warps[i].x.unwrap(), w.warps[i].y.unwrap())) {
                return Some(Item::Warp(i));
            }
        }
        if self.srv.spawns {
            // model objects keep priority over the large rectangles
            let ent = match self.pick_override {
                Some(p) => p.is_some(),
                None => self.hit_entity(c).is_some(),
            };
            if !ent {
                return w
                    .spawns
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| {
                        let (x0, y0, x1, y1) = s.cell_rect();
                        c[0] >= x0 as f32 && c[0] < (x1 + 1) as f32 && c[1] >= y0 as f32 && c[1] < (y1 + 1) as f32
                    })
                    .min_by_key(|(_, s)| s.width * s.height)
                    .map(|(i, _)| Item::Spawn(i));
            }
        }
        None
    }

    pub(crate) fn srv_item_cell(&self, item: Item) -> Option<(i64, i64)> {
        let w = self.srv_world()?;
        match item {
            Item::Spawn(i) => w.spawns.get(i).map(|s| (s.x, s.y)),
            Item::Npc(i) => w.npcs.get(i).map(|n| (n.x, n.y)),
            Item::Warp(i) => w.warps.get(i).and_then(|x| x.x.zip(x.y)),
        }
    }

    fn srv_set_cell(&mut self, item: Item, x: i64, y: i64) -> Result<(), String> {
        let w = self.srv_world_mut().ok_or("no server data")?;
        match item {
            Item::Spawn(i) => w.spawn_update(i, &SpawnPatch { x: Some(x), y: Some(y), ..Default::default() }),
            Item::Npc(i) => w.npc_move(i, x, y),
            Item::Warp(i) => w.warp_update(i, &WarpPatch { x: Some(x), y: Some(y), ..Default::default() }),
        }
    }

    /// Press hook (2D and 3D, before the normal tool handling). Returns true when the press was consumed.
    pub fn srv_press(&mut self, c: [f32; 2]) -> bool {
        if self.srv_world().is_none() {
            return false;
        }
        let cell = (c[0].floor() as i64, c[1].floor() as i64);
        if self.srv.placing {
            self.srv.placing = false;
            let (sp, (w, h), iv) = (self.srv.new_species, self.srv.new_size, self.srv.new_interval);
            match self.srv_world_mut().unwrap().spawn_add(sp, cell.0, cell.1, w, h, iv) {
                Ok(i) => {
                    self.srv.sel = Some(Item::Spawn(i));
                    self.srv.msg = Some((format!("spawn added at cell {},{}", cell.0, cell.1), false));
                }
                Err(e) => self.srv.msg = Some((e, true)),
            }
            return true;
        }
        if self.tools.tool != Tool::Select {
            return false;
        }
        let Some(item) = self.srv_hit(c) else {
            self.srv.sel = None;
            return false;
        };
        self.srv.sel = Some(item);
        self.selected = None;
        self.right = RightTab::Server;
        if let Some((x, y)) = self.srv_item_cell(item) {
            let depth = self.srv_world().map_or(0, |w| w.undo_depth().0);
            self.srv.drag = Some(Drag { item, grab: [c[0] - (x as f32 + 0.5), c[1] - (y as f32 + 0.5)], start: (x, y), undo_depth: depth, moved: false });
        }
        true
    }

    /// Hold hook: drags the grabbed item to the cell under the pointer. Returns true while a server drag is active.
    pub fn srv_hold(&mut self, cellf: Option<[f32; 2]>) -> bool {
        let Some(d) = self.srv.drag.as_ref() else { return false };
        let Some(c) = cellf else { return true };
        let (item, grab, start, moved) = (d.item, d.grab, d.start, d.moved);
        let to = ((c[0] - grab[0]).floor().clamp(0.0, 255.0) as i64, (c[1] - grab[1]).floor().clamp(0.0, 255.0) as i64);
        if self.srv_item_cell(item) != Some(to) && (to != start || moved) {
            match self.srv_set_cell(item, to.0, to.1) {
                Ok(()) => {
                    if let Some(d) = self.srv.drag.as_mut() {
                        d.moved = true;
                    }
                }
                Err(e) => self.srv.msg = Some((e, true)),
            }
        }
        true
    }

    pub fn srv_release(&mut self) -> bool {
        let Some(d) = self.srv.drag.take() else { return false };
        if let Some(w) = self.srv_world_mut() {
            w.squash_undo(d.undo_depth);
        }
        true
    }

    /// Ctrl+Z / Ctrl+Y while the Server tab is shown. Returns true when handled.
    pub fn srv_hotkey(&mut self, redo: bool) -> bool {
        if self.right != RightTab::Server || self.srv_world().is_none() {
            return false;
        }
        self.srv_step(redo);
        true
    }

    fn srv_step(&mut self, redo: bool) {
        if let Some(w) = self.srv_world_mut() {
            if redo {
                w.redo();
            } else {
                w.undo();
            }
        }
    }

    // ---- inspector tab -----------------------------------------------------------------------------------------------

    pub fn server_panel(&mut self, ui: &mut egui::Ui) {
        self.srv_refresh_issues();
        if self.cfg.server_data_dir.is_none() {
            ui.label("No server Data folder configured.");
            ui.label(RichText::new("Set it under File > Settings (key server_data_dir, env CABAL_SERVER_DATA, flag --server-data). The folder holds Warp.scp, Mobs.scp and Data_World/worldN-mmap.scp / worldN-npc.scp. It is only read.").weak().small());
            if ui.button("Open settings").clicked() {
                self.settings_open(false);
            }
            return;
        }
        ui.horizontal(|ui| {
            ui.label("world");
            let w = self.srv_world().map(|w| w.world);
            if self.srv.world_text.is_empty() {
                self.srv.world_text = w.map_or(String::new(), |w| w.to_string());
            }
            let r = ui.add(egui::TextEdit::singleline(&mut self.srv.world_text).desired_width(40.0));
            if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let v = self.srv.world_text.trim().parse::<u32>().ok();
                if v != w {
                    if self.srv_modified() {
                        self.srv.msg = Some(("save the server files before switching the world".into(), true));
                    } else {
                        self.srv.world_override = v;
                        self.srv.loaded_key = None;
                    }
                }
            }
            ui.label(RichText::new("(from the map file name; Enter applies an override)").weak().small());
        });
        if let Some(e) = self.srv.err.clone() {
            ui.colored_label(RED, e);
            return;
        }
        if self.srv_world().is_none() {
            ui.label("loading...");
            return;
        }
        let (dirty, names, (u, r), counts) = {
            let w = self.srv_world().unwrap();
            (w.is_dirty(), w.dirty_files().iter().map(|f| f.name.clone()).collect::<Vec<_>>(), w.undo_depth(), (w.spawns.len(), w.npcs.len(), w.arrivals().len(), w.warps.len()))
        };
        ui.label(format!("{} spawns, {} NPCs, {} warp arrivals here ({} rows in Warp.scp)", counts.0, counts.1, counts.2, counts.3));
        ui.horizontal(|ui| {
            if ui.add_enabled(u > 0, egui::Button::new("Undo")).clicked() {
                self.srv_step(false);
            }
            if ui.add_enabled(r > 0, egui::Button::new("Redo")).clicked() {
                self.srv_step(true);
            }
            if ui.add_enabled(dirty, egui::Button::new("Save to workspace")).on_hover_text("writes the changed files below <workspace>/server_data (never into the server Data folder)").clicked() {
                self.srv_save();
            }
        });
        if dirty {
            ui.colored_label(ORANGE, format!("modified: {}", names.join(", ")));
        }
        if let Some((m, err)) = &self.srv.msg {
            ui.colored_label(if *err { RED } else { ui.visuals().text_color() }, m);
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(RichText::new("Add spawn").strong());
            if ui.selectable_label(self.srv.placing, "click map to place").on_hover_text("then click a cell: the new spawn is centred there").clicked() {
                self.srv.placing = !self.srv.placing;
            }
        });
        ui.horizontal(|ui| {
            ui.label("species");
            ui.add(egui::DragValue::new(&mut self.srv.new_species).range(0..=100_000));
            ui.label("size");
            ui.add(egui::DragValue::new(&mut self.srv.new_size.0).range(1..=64));
            ui.add(egui::DragValue::new(&mut self.srv.new_size.1).range(1..=64));
            ui.label("ms");
            ui.add(egui::DragValue::new(&mut self.srv.new_interval).range(0..=100_000_000).speed(500.0));
        });
        let info = self.srv_world().and_then(|w| w.mobs.info(self.srv.new_species).map(|m| format!("species {}: level {}, hp {}, exp {}{}", m.species, m.level, m.hp, m.exp, if m.boss != 0 { ", boss" } else { "" })));
        if let Some(i) = info {
            ui.label(RichText::new(i).weak().small());
        }
        ui.separator();
        self.srv_inspector(ui);
        ui.separator();
        let issues: Vec<(Item, Severity, String)> = self.srv.issues.clone();
        let count = |s: Severity| issues.iter().filter(|i| i.1 == s).count();
        ui.label(RichText::new(format!("Checks: {} error(s), {} warning(s), {} note(s)", count(Severity::Error), count(Severity::Warning), count(Severity::Note))).strong());
        egui::ScrollArea::vertical().id_salt("srv_issues").max_height(220.0).show(ui, |ui| {
            let mut sorted: Vec<&(Item, Severity, String)> = issues.iter().collect();
            sorted.sort_by_key(|i| std::cmp::Reverse(sev_rank(i.1)));
            for (item, sev, text) in sorted.into_iter().take(300) {
                let col = match sev {
                    Severity::Error => RED,
                    Severity::Warning => ORANGE,
                    Severity::Note => Color32::GRAY,
                };
                if ui.add(egui::Label::new(RichText::new(text).color(col).small()).sense(egui::Sense::click())).clicked() {
                    self.srv.sel = Some(*item);
                    if let Some((x, y)) = self.srv_item_cell(*item) {
                        self.view.focus = Some(cabal_map::edit::Rect::new((x - 12).max(0) as i32, (y - 12).max(0) as i32, (x + 12).min(255) as i32, (y + 12).min(255) as i32));
                        let (wx, wz) = ((x as f32 + 0.5) * CELL, (y as f32 + 0.5) * CELL);
                        self.cam.target = [wx, self.doc.as_ref().map_or(0.0, |d| d.ground(wx, wz)), wz];
                    }
                }
            }
        });
    }

    fn srv_save(&mut self) {
        let out = self.cfg.workspace.join("server_data");
        let Some(doc) = self.doc.as_mut() else { return };
        let r = doc.tool("server_save", serde_json::json!({"out_dir": out.to_string_lossy()}));
        self.srv.msg = Some(match r {
            Ok(o) => (o.into_iter().filter_map(|x| if let cabal_map_tools::Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"), false),
            Err(e) => (e, true),
        });
    }

    /// One numeric field: every change applies at once; the undo entries of one drag are merged into a single step.
    fn srv_field(&mut self, ui: &mut egui::Ui, v: &mut i64, build: impl FnOnce(egui::DragValue<'_>) -> egui::DragValue<'_>, apply: impl FnOnce(&mut ServerWorld, i64) -> Result<(), String>) {
        let depth = self.srv_world().map_or(0, |w| w.undo_depth().0);
        let mut val = *v;
        let r = ui.add(build(egui::DragValue::new(&mut val)));
        if r.drag_started() {
            self.srv.field_group = Some(depth);
        }
        if r.changed() {
            *v = val;
            if let Some(w) = self.srv_world_mut() {
                if let Err(e) = apply(w, val) {
                    self.srv.msg = Some((e, true));
                }
            }
        }
        if r.drag_stopped() {
            if let (Some(d), Some(w)) = (self.srv.field_group.take(), self.srv_world_mut()) {
                w.squash_undo(d);
            }
        }
    }

    fn srv_inspector(&mut self, ui: &mut egui::Ui) {
        let Some(item) = self.srv.sel else {
            ui.label(RichText::new("Select tool: click a spawn rectangle, NPC marker or warp marker; drag = move to another cell.").weak().small());
            return;
        };
        match item {
            Item::Spawn(i) => {
                let Some(s) = self.srv_world().and_then(|w| w.spawns.get(i)).cloned() else {
                    self.srv.sel = None;
                    return;
                };
                let info = self.srv_world().and_then(|w| w.mobs.info(s.species)).map(|m| format!("level {}, hp {}, exp {}{}", m.level, m.hp, m.exp, if m.boss != 0 { ", boss" } else { "" }));
                ui.label(RichText::new(format!("Spawn {} (id {})", i, s.id)).strong());
                ui.label(RichText::new(info.unwrap_or_else(|| "species not in Mobs.scp".into())).weak().small());
                let mut v = (s.species, s.x, s.y, s.width, s.height, s.interval, s.spawn_default);
                ui.horizontal(|ui| {
                    ui.label("species");
                    self.srv_field(ui, &mut v.0, |d| d.range(0..=100_000), |w, x| w.spawn_update(i, &SpawnPatch { species: Some(x), ..Default::default() }));
                });
                ui.horizontal(|ui| {
                    ui.label("centre x,z");
                    self.srv_field(ui, &mut v.1, |d| d.range(0..=255), |w, x| w.spawn_update(i, &SpawnPatch { x: Some(x), ..Default::default() }));
                    self.srv_field(ui, &mut v.2, |d| d.range(0..=255), |w, x| w.spawn_update(i, &SpawnPatch { y: Some(x), ..Default::default() }));
                });
                ui.horizontal(|ui| {
                    ui.label("size w,h");
                    self.srv_field(ui, &mut v.3, |d| d.range(1..=64), |w, x| w.spawn_update(i, &SpawnPatch { width: Some(x), ..Default::default() }));
                    self.srv_field(ui, &mut v.4, |d| d.range(1..=64), |w, x| w.spawn_update(i, &SpawnPatch { height: Some(x), ..Default::default() }));
                });
                ui.horizontal(|ui| {
                    ui.label("respawn ms");
                    self.srv_field(ui, &mut v.5, |d| d.range(0..=100_000_000).speed(500.0), |w, x| w.spawn_update(i, &SpawnPatch { interval: Some(x), ..Default::default() }));
                });
                ui.horizontal(|ui| {
                    ui.label("spawn default");
                    self.srv_field(ui, &mut v.6, |d| d.range(0..=1000), |w, x| w.spawn_update(i, &SpawnPatch { spawn_default: Some(x), ..Default::default() }));
                });
                ui.label(RichText::new(format!("other columns kept as is: mission gate {}, perfect drop {}, type {}, min/max {}/{}, authority {}, server mob {}", s.mission_gate, s.perfect_drop, s.kind, s.min, s.max, s.authority, s.server_mob)).weak().small());
                ui.horizontal(|ui| {
                    if ui.button("Duplicate").clicked() {
                        match self.srv_world_mut().unwrap().spawn_duplicate(i, 2, 2) {
                            Ok(n) => self.srv.sel = Some(Item::Spawn(n)),
                            Err(e) => self.srv.msg = Some((e, true)),
                        }
                    }
                    if ui.button("Delete").clicked() {
                        match self.srv_world_mut().unwrap().spawn_delete(i) {
                            Ok(()) => self.srv.sel = None,
                            Err(e) => self.srv.msg = Some((e, true)),
                        }
                    }
                });
            }
            Item::Npc(i) => {
                let Some(n) = self.srv_world().and_then(|w| w.npcs.get(i)).cloned() else {
                    self.srv.sel = None;
                    return;
                };
                ui.label(RichText::new(format!("NPC row {} (npc index {})", n.id, n.index)).strong());
                let mut v = (n.x, n.y, n.flags, n.kind, n.range_check);
                ui.horizontal(|ui| {
                    ui.label("cell x,z");
                    self.srv_field(ui, &mut v.0, |d| d.range(0..=255), |w, x| w.npc_update(i, &NpcPatch { x: Some(x), ..Default::default() }));
                    self.srv_field(ui, &mut v.1, |d| d.range(0..=255), |w, x| w.npc_update(i, &NpcPatch { y: Some(x), ..Default::default() }));
                });
                ui.horizontal(|ui| {
                    ui.label("flags");
                    self.srv_field(ui, &mut v.2, |d| d.range(0..=1000), |w, x| w.npc_update(i, &NpcPatch { flags: Some(x), ..Default::default() }));
                    ui.label("type");
                    self.srv_field(ui, &mut v.3, |d| d.range(0..=1000), |w, x| w.npc_update(i, &NpcPatch { kind: Some(x), ..Default::default() }));
                    ui.label("range check");
                    self.srv_field(ui, &mut v.4, |d| d.range(0..=1), |w, x| w.npc_update(i, &NpcPatch { range_check: Some(x), ..Default::default() }));
                });
                if (n.x, n.y) == (0, 0) {
                    ui.label(RichText::new("cell 0,0 = placed at runtime, not drawn on the map").weak().small());
                }
                if let Some(w) = self.srv_world() {
                    for (nw, wi) in w.npc_destinations(i) {
                        let t = match wi.and_then(|k| w.warps.get(k)) {
                            Some(x) => format!("offers warp {} -> world {:?} cell ({:?},{:?}), level {}", nw.target, x.world, x.x, x.y, nw.level),
                            None => format!("offers warp {} (not in Warp.scp)", nw.target),
                        };
                        ui.label(RichText::new(t).small());
                    }
                }
            }
            Item::Warp(i) => {
                let Some(x) = self.srv_world().and_then(|w| w.warps.get(i)).cloned() else {
                    self.srv.sel = None;
                    return;
                };
                ui.label(RichText::new(format!("Warp row {} (arrival in this world)", x.id)).strong());
                ui.label(RichText::new("Warp.scp is shared by all worlds: saving writes the whole file.").weak().small());
                let mut v = (x.world.unwrap_or(0), x.x.unwrap_or(0), x.y.unwrap_or(0), x.level.unwrap_or(0), x.fee.unwrap_or(0));
                ui.horizontal(|ui| {
                    ui.label("world");
                    self.srv_field(ui, &mut v.0, |d| d.range(0..=200), |w, x| w.warp_update(i, &WarpPatch { world: Some(x), ..Default::default() }));
                    ui.label("cell x,z");
                    self.srv_field(ui, &mut v.1, |d| d.range(0..=255), |w, x| w.warp_update(i, &WarpPatch { x: Some(x), ..Default::default() }));
                    self.srv_field(ui, &mut v.2, |d| d.range(0..=255), |w, x| w.warp_update(i, &WarpPatch { y: Some(x), ..Default::default() }));
                });
                ui.horizontal(|ui| {
                    ui.label("level");
                    self.srv_field(ui, &mut v.3, |d| d.range(0..=200), |w, x| w.warp_update(i, &WarpPatch { level: Some(x), ..Default::default() }));
                    ui.label("fee");
                    self.srv_field(ui, &mut v.4, |d| d.range(0..=100_000_000), |w, x| w.warp_update(i, &WarpPatch { fee: Some(x), ..Default::default() }));
                });
                if let Some(w) = self.srv_world() {
                    for (k, n) in w.npcs.iter().enumerate() {
                        if w.npc_warps.iter().any(|nw| nw.npc_index == n.index && nw.target == x.id) {
                            ui.label(RichText::new(format!("offered by npc {} (list index {}) at cell ({},{})", n.index, k, n.x, n.y)).small());
                        }
                    }
                }
            }
        }
    }
}
