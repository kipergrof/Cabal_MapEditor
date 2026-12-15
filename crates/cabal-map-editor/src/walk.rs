//! Walk mode: a marker that walks on the walkable cells, seen through a locked third-person camera, to check paths and
//! sight lines without starting the game. Logic lives in `cabal_map::walk` / `walk_cam`; this file is state and UI glue.
use crate::app::*;
use crate::doc::ground_height;
use crate::render3d::LineVert;
use crate::view3d::{CamMode, Cam};
use cabal_map::mcl::CELL;
use cabal_map::walk::{self, Follow};
use cabal_map::walk_cam::{OrbitCam, WalkSettings};
use eframe::egui::{self, RichText};

/// Editor camera as it was before the first placement; restored on leaving.
#[derive(Clone, Copy)]
struct CamSnap {
    mode: CamMode,
    pos: [f32; 3],
    yaw: f32,
    pitch: f32,
    target: [f32; 3],
    dist: f32,
}

impl CamSnap {
    fn take(c: &Cam) -> CamSnap {
        CamSnap { mode: c.mode, pos: c.pos, yaw: c.yaw, pitch: c.pitch, target: c.target, dist: c.dist }
    }
    fn put(&self, c: &mut Cam) {
        (c.mode, c.pos, c.yaw, c.pitch, c.target, c.dist) = (self.mode, self.pos, self.yaw, self.pitch, self.target, self.dist);
    }
}

/// Self-test bookkeeping (kept here so the shared self-test state stays untouched).
#[derive(Default)]
pub struct WalkProbe {
    pub goal: (i32, i32),
    pub start: [f32; 2],
    pub before: Option<[f32; 6]>,
    pub frames: u32,
    pub violations: u32,
}

pub struct WalkMode {
    pub active: bool,
    pub placed: bool,
    /// Marker position on the ground plane (world x, z).
    pub pos: [f32; 2],
    /// Heading in radians (atan2(x, z)) of the last movement.
    pub facing: f32,
    /// Remaining waypoints of a click-to-move route.
    pub path: Vec<[f32; 2]>,
    pub settings: WalkSettings,
    pub cam: OrbitCam,
    saved: Option<CamSnap>,
    pub probe: WalkProbe,
}

impl Default for WalkMode {
    fn default() -> Self {
        let settings = WalkSettings::default();
        WalkMode { active: false, placed: false, pos: [0.0; 2], facing: 0.0, path: Vec::new(), cam: OrbitCam::new(&settings, 0.0), settings, saved: None, probe: WalkProbe::default() }
    }
}

const COL_MARKER: [f32; 4] = [0.2, 0.95, 1.0, 1.0];
const COL_PATH: [f32; 4] = [1.0, 0.85, 0.2, 1.0];

impl App {
    /// Back to the plain editor state without touching the camera (new document).
    pub fn walk_reset(&mut self) {
        self.walk.active = false;
        self.walk.placed = false;
        self.walk.path.clear();
        self.walk.saved = None;
    }

    pub fn walk_toggle(&mut self) {
        if self.walk.active {
            self.walk_leave();
        } else {
            self.walk_enter();
        }
    }

    pub fn walk_enter(&mut self) {
        if self.doc.is_none() {
            self.say("walk mode needs an open map", true);
            return;
        }
        self.walk.active = true;
        self.walk.placed = false;
        self.walk.path.clear();
        self.press = None;
        self.tab = Tab::Map3D;
        self.say("walk mode: click a walkable cell to place the marker (Esc leaves)", false);
    }

    pub fn walk_leave(&mut self) {
        if let Some(s) = self.walk.saved.take() {
            s.put(&mut self.cam);
        }
        self.walk_reset();
        self.say("walk mode off", false);
    }

    /// The marker's cell stopped being walkable (edit while walking): drop it and give the camera back.
    fn walk_lost(&mut self) {
        if let Some(s) = self.walk.saved.take() {
            s.put(&mut self.cam);
        }
        self.walk.placed = false;
        self.walk.path.clear();
        self.say("walk: the marker's cell is blocked now, click a walkable cell to place it again", true);
    }

    /// Left click in the 3D view: first click (or Shift+click) places the marker, later clicks walk there.
    /// `point` = terrain hit (world x, z).
    pub fn walk_click(&mut self, cell: (i32, i32), point: [f32; 2], replace: bool) {
        let Some(doc) = &self.doc else { return };
        let (attr, r) = (&doc.mcl().attr, self.walk.settings.radius);
        if !self.walk.placed || replace {
            if !walk::walkable(attr, cell) {
                self.say(format!("walk: cell ({},{}) is blocked, pick a walkable cell", cell.0, cell.1), true);
                return;
            }
            let first = !self.walk.placed;
            self.walk.pos = walk::clamp_in_cell(point, cell, r);
            self.walk.path.clear();
            self.walk.placed = true;
            if first {
                self.walk.saved = Some(CamSnap::take(&self.cam));
                self.walk.cam = OrbitCam::new(&self.walk.settings, self.cam.yaw);
            }
            self.say(format!("walk: marker placed at cell ({},{})", cell.0, cell.1), false);
            return;
        }
        let start = walk::cell_of(self.walk.pos[0], self.walk.pos[1]);
        match walk::find_path(attr, start, cell) {
            Ok(p) => {
                let goal = walk::clamp_in_cell(point, cell, r);
                let (steps, len) = (p.cells.len() - 1, p.length);
                self.walk.path = walk::waypoints(&p, goal);
                self.say(format!("walk: to cell ({},{}), {} steps, {:.0} units", cell.0, cell.1, steps, len), false);
            }
            Err(e) => {
                self.walk.path.clear();
                self.say(format!("walk: unreachable, {e}"), true);
            }
        }
    }

    /// One frame of movement: `dir` = WASD direction (x, z), zero = follow the click route.
    pub fn walk_advance(&mut self, dir: [f32; 2], dt: f32) {
        if !(self.walk.active && self.walk.placed) {
            return;
        }
        let Some(doc) = &self.doc else { return };
        let attr = &doc.mcl().attr;
        let (dist, r) = (self.walk.settings.move_speed * dt, self.walk.settings.radius);
        if !walk::can_stand(attr, self.walk.pos, r) {
            self.walk_lost();
            return;
        }
        let old = self.walk.pos;
        let mut note = None;
        if dir != [0.0, 0.0] {
            self.walk.path.clear();
            self.walk.pos = walk::step(attr, old, dir, dist, r);
        } else if !self.walk.path.is_empty() {
            let mut p = old;
            match walk::follow(attr, &mut p, &mut self.walk.path, dist, r) {
                Follow::Moving => {}
                Follow::Arrived => note = Some(("walk: arrived".to_string(), false)),
                Follow::Blocked => {
                    self.walk.path.clear();
                    note = Some(("walk: the route is blocked now".to_string(), true));
                }
            }
            self.walk.pos = p;
        }
        let d = [self.walk.pos[0] - old[0], self.walk.pos[1] - old[1]];
        if d[0].abs() + d[1].abs() > 1e-3 {
            self.walk.facing = d[0].atan2(d[1]);
        }
        if let Some((m, err)) = note {
            self.say(m, err);
        }
    }

    /// Marker position with terrain height.
    pub fn walk_marker(&self) -> Option<[f32; 3]> {
        let m = self.doc.as_ref()?.mcl();
        self.walk.placed.then(|| [self.walk.pos[0], ground_height(m, self.walk.pos[0], self.walk.pos[1]), self.walk.pos[1]])
    }

    /// Locks the editor's orbit camera on the marker.
    pub fn walk_apply_camera(&mut self) {
        let Some(p) = self.walk_marker() else { return };
        let w = &self.walk;
        self.cam.init = true;
        self.cam.mode = CamMode::Orbit;
        self.cam.target = [p[0], p[1] + w.settings.look_height, p[2]];
        self.cam.yaw = w.cam.yaw;
        self.cam.pitch = w.cam.pitch_rad();
        self.cam.dist = w.cam.dist;
    }

    /// Per-frame input of the 3D view while walking: camera drag / zoom, WASD, movement, camera lock.
    pub fn walk_frame(&mut self, ui: &egui::Ui, resp: &egui::Response, dt: f32, wheel: f32) {
        if !(self.walk.active && self.walk.placed) {
            return;
        }
        let s = self.walk.settings.clone();
        if resp.dragged_by(egui::PointerButton::Secondary) {
            let d = resp.drag_delta();
            self.walk.cam.drag(d.x, d.y, &s);
        }
        if resp.hovered() && wheel != 0.0 {
            self.walk.cam.zoom(wheel, &s);
        }
        let (fwd, right) = if ui.ctx().egui_wants_keyboard_input() {
            (0.0, 0.0)
        } else {
            ui.input(|i| {
                let k = |a: egui::Key, b: egui::Key| (i.key_down(a) || i.key_down(b)) as i32 as f32;
                (k(egui::Key::W, egui::Key::ArrowUp) - k(egui::Key::S, egui::Key::ArrowDown), k(egui::Key::D, egui::Key::ArrowRight) - k(egui::Key::A, egui::Key::ArrowLeft))
            })
        };
        let dir = self.walk.cam.move_dir(fwd, right);
        self.walk_advance(dir, dt);
        if self.walk.placed {
            self.walk_apply_camera();
            if dir != [0.0, 0.0] || !self.walk.path.is_empty() {
                ui.ctx().request_repaint();
            }
        }
    }

    /// Mouse press in the 3D view while walking (`pressed` already includes hover).
    pub fn walk_pointer(&mut self, pressed: bool, ground: Option<[f32; 3]>, shift: bool) {
        if !(self.walk.active && pressed) {
            return;
        }
        let Some(p) = ground else { return };
        let cell = walk::cell_of(p[0], p[2]);
        if !walk::in_map(cell) {
            self.say("walk: click on the map", true);
            return;
        }
        self.walk_click(cell, [p[0], p[2]], shift);
    }

    /// Marker (wire cylinder, facing arrow) and the planned route as 3D lines.
    pub fn walk_lines(&self, out: &mut Vec<LineVert>) {
        let (Some(p), Some(doc)) = (self.walk_marker(), self.doc.as_ref()) else { return };
        let m = doc.mcl();
        let (r, h) = (self.walk.settings.radius, self.walk.settings.marker_height);
        let seg = 24;
        let ring = |out: &mut Vec<LineVert>, y: f32| {
            for i in 0..seg {
                let (a0, a1) = (i as f32 / seg as f32 * std::f32::consts::TAU, (i + 1) as f32 / seg as f32 * std::f32::consts::TAU);
                out.push(LineVert { pos: [p[0] + r * a0.sin(), y, p[2] + r * a0.cos()], col: COL_MARKER });
                out.push(LineVert { pos: [p[0] + r * a1.sin(), y, p[2] + r * a1.cos()], col: COL_MARKER });
            }
        };
        for f in [0.02, 0.5, 1.0] {
            ring(out, p[1] + h * f);
        }
        for k in 0..4 {
            let a = k as f32 * std::f32::consts::FRAC_PI_2;
            let (x, z) = (p[0] + r * a.sin(), p[2] + r * a.cos());
            out.push(LineVert { pos: [x, p[1], z], col: COL_MARKER });
            out.push(LineVert { pos: [x, p[1] + h, z], col: COL_MARKER });
        }
        let f = self.walk.facing;
        let (tip, y) = ([p[0] + f.sin() * r * 2.4, p[2] + f.cos() * r * 2.4], p[1] + h * 0.6);
        out.push(LineVert { pos: [p[0], y, p[2]], col: COL_MARKER });
        out.push(LineVert { pos: [tip[0], y, tip[1]], col: COL_MARKER });
        let mut prev = [p[0], p[1] + 15.0, p[2]];
        for w in &self.walk.path {
            let q = [w[0], ground_height(m, w[0], w[1]) + 15.0, w[1]];
            out.push(LineVert { pos: prev, col: COL_PATH });
            out.push(LineVert { pos: q, col: COL_PATH });
            prev = q;
        }
        if let Some(g) = self.walk.path.last() {
            // goal marker: a small cross, so the end of a long route is visible from afar
            let y = ground_height(m, g[0], g[1]) + 15.0;
            for (dx, dz) in [(CELL * 0.3, 0.0), (0.0, CELL * 0.3)] {
                out.push(LineVert { pos: [g[0] - dx, y, g[1] - dz], col: COL_PATH });
                out.push(LineVert { pos: [g[0] + dx, y, g[1] + dz], col: COL_PATH });
            }
        }
    }

    // ---- UI ---------------------------------------------------------------------------------------------------

    pub fn walk_menu(&mut self, ui: &mut egui::Ui) {
        let label = if self.walk.active { "Leave walk mode  (F8 / Esc)" } else { "Walk mode  (F8)" };
        if ui.add_enabled(self.doc.is_some(), egui::Button::new(label)).on_hover_text("test the map with a walking marker and a third-person camera").clicked() {
            ui.close();
            self.walk_toggle();
        }
    }

    pub fn walk_toolbar(&mut self, ui: &mut egui::Ui) {
        let r = ui.add_enabled_ui(self.doc.is_some(), |ui| ui.selectable_label(self.walk.active, "Walk mode")).inner;
        if r.on_hover_text("Walk mode (F8): editing tools are off, click to walk, WASD, right-drag turns, wheel zooms, Esc leaves").clicked() {
            self.walk_toggle();
        }
    }

    /// Replaces the camera row of the 3D view while walking.
    pub fn walk_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("WALK MODE").strong().color(egui::Color32::from_rgb(90, 230, 255)));
            if self.walk.placed {
                ui.label("click = walk there, WASD / arrows = move, right-drag = turn and tilt, wheel = zoom, Shift+click = place the marker elsewhere");
            } else {
                ui.label("click a walkable cell to place the marker");
            }
            ui.menu_button("Camera and speed", |ui| self.walk_settings_ui(ui));
            if ui.button("Leave (Esc)").clicked() {
                self.walk_leave();
            }
        });
    }

    fn walk_settings_ui(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Editor defaults for a third-person view, not values taken from the game client.").weak());
        let s = &mut self.walk.settings;
        let mut changed = false;
        let mut row = |ui: &mut egui::Ui, label: &str, v: &mut f32, r: std::ops::RangeInclusive<f32>, unit: &str| {
            ui.horizontal(|ui| {
                changed |= ui.add(egui::DragValue::new(v).range(r).speed(5.0).suffix(unit)).changed();
                ui.label(label);
            });
        };
        row(ui, "zoom distance, closest", &mut s.min_dist, 50.0..=60000.0, " u");
        row(ui, "zoom distance, farthest", &mut s.max_dist, 50.0..=60000.0, " u");
        row(ui, "camera elevation, lowest", &mut s.min_elev_deg, 0.0..=89.0, " deg");
        row(ui, "camera elevation, highest", &mut s.max_elev_deg, 0.0..=89.5, " deg");
        row(ui, "look-at height above the feet", &mut s.look_height, 0.0..=2000.0, " u");
        row(ui, "walking speed", &mut s.move_speed, 10.0..=5000.0, " u/s");
        row(ui, "marker radius (collision)", &mut s.radius, 0.0..=49.0, " u");
        row(ui, "marker height (drawn)", &mut s.marker_height, 20.0..=1000.0, " u");
        let reset = ui.button("Reset to defaults").clicked();
        if reset {
            *s = WalkSettings::default();
        }
        if changed || reset {
            s.sanitize();
            let s = s.clone();
            self.walk.cam.clamp(&s);
        }
    }

    /// Esc / F8 while walking, F8 to start. Returns true when the key press was taken (the other editor hotkeys stay off).
    pub fn walk_hotkeys(&mut self, ctx: &egui::Context) -> bool {
        let (esc, p) = ctx.input(|i| (i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::F8)));
        if self.walk.active {
            if esc || p {
                self.walk_leave();
            }
            return true;
        }
        if p && self.doc.is_some() {
            self.walk_enter();
            return true;
        }
        false
    }
}
