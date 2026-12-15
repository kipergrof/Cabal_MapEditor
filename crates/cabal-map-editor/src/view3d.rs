//! The 3D viewport (primary view): camera, ray picking against terrain and object boxes, tool input, overlays.
//! Rendering itself lives in `render3d.rs`. World axes: X, Y up, Z; the projection is left-handed like the game's.
use crate::app::*;
use crate::brush::*;
use crate::doc::{box_corners, ground_height};
use crate::render3d::{Frame, Globals, LineVert, Renderer3D};
use crate::xform;
use crate::util::*;
use cabal_map::edit::Rect as CRect;
use cabal_map::mcl::*;
use cabal_map::surface::Surface;
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, Sense};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CamMode {
    Free,
    Orbit,
}

pub struct Cam {
    pub mode: CamMode,
    pub pos: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub target: [f32; 3],
    pub dist: f32,
    pub speed: f32,
    pub init: bool,
    pub focus_rect: Option<CRect>,
    pub focus_sel: bool,
}

impl Default for Cam {
    fn default() -> Self {
        Cam { mode: CamMode::Orbit, pos: [0.0; 3], yaw: 0.0, pitch: -0.9, target: [12800.0, 0.0, 12800.0], dist: 24000.0, speed: 1500.0, init: false, focus_rect: None, focus_sel: false }
    }
}

type V3 = [f32; 3];
const FOV_Y: f32 = 0.9; // radians
const NEAR: f32 = 40.0;
const FAR: f32 = 80000.0;

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}
fn add(a: V3, b: V3, k: f32) -> V3 {
    [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k]
}

impl Cam {
    pub fn fwd(&self) -> V3 {
        [self.yaw.sin() * self.pitch.cos(), self.pitch.sin(), self.yaw.cos() * self.pitch.cos()]
    }
    pub fn basis(&self) -> (V3, V3, V3) {
        let f = self.fwd();
        let r = norm(cross([0.0, 1.0, 0.0], f));
        (r, cross(f, r), f)
    }
    pub fn eye(&self) -> V3 {
        match self.mode {
            CamMode::Free => self.pos,
            CamMode::Orbit => add(self.target, self.fwd(), -self.dist),
        }
    }
    pub fn set_mode(&mut self, m: CamMode) {
        if m == self.mode {
            return;
        }
        match m {
            CamMode::Orbit => self.target = add(self.pos, self.fwd(), self.dist),
            CamMode::Free => self.pos = self.eye(),
        }
        self.mode = m;
    }
    /// Row-major view-projection rows (clip = R * p).
    pub fn rows(&self, aspect: f32) -> [[f32; 4]; 4] {
        let (r, u, f) = self.basis();
        let e = self.eye();
        let t = 1.0 / (FOV_Y / 2.0).tan();
        let (a, b) = (FAR / (FAR - NEAR), -NEAR * FAR / (FAR - NEAR));
        [
            [r[0] * t / aspect, r[1] * t / aspect, r[2] * t / aspect, -dot(r, e) * t / aspect],
            [u[0] * t, u[1] * t, u[2] * t, -dot(u, e) * t],
            [f[0] * a, f[1] * a, f[2] * a, -dot(f, e) * a + b],
            [f[0], f[1], f[2], -dot(f, e)],
        ]
    }
    pub fn ray(&self, nx: f32, ny: f32, aspect: f32) -> (V3, V3) {
        let (r, u, f) = self.basis();
        let t = (FOV_Y / 2.0).tan();
        let d = norm([f[0] + r[0] * nx * aspect * t + u[0] * ny * t, f[1] + r[1] * nx * aspect * t + u[1] * ny * t, f[2] + r[2] * nx * aspect * t + u[2] * ny * t]);
        (self.eye(), d)
    }
}

fn frustum(m: &[[f32; 4]; 4]) -> [[f32; 4]; 6] {
    let s = |a: usize, k: f32| [m[3][0] + k * m[a][0], m[3][1] + k * m[a][1], m[3][2] + k * m[a][2], m[3][3] + k * m[a][3]];
    [s(0, 1.0), s(0, -1.0), s(1, 1.0), s(1, -1.0), [m[2][0], m[2][1], m[2][2], m[2][3]], s(2, -1.0)]
}

/// First intersection of the ray with the visible ground (march + bisection). Houses stand on this surface; the raised
/// step layer inside their footprints is not part of it.
pub fn pick_terrain(sf: &Surface, o: V3, d: V3) -> Option<(f32, V3)> {
    let inside = |p: V3| p[0] >= 0.0 && p[2] >= 0.0 && p[0] < 25600.0 && p[2] < 25600.0;
    let below = |p: V3| p[1] <= sf.height(p[0], p[2]);
    let mut t = 0.0f32;
    let mut prev = 0.0f32;
    let step = 60.0;
    while t < FAR {
        let p = add(o, d, t);
        if inside(p) && below(p) {
            let (mut lo, mut hi) = (prev, t);
            for _ in 0..12 {
                let mid = (lo + hi) / 2.0;
                let q = add(o, d, mid);
                if below(q) && inside(q) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            return Some((hi, add(o, d, hi)));
        }
        prev = t;
        t += step + t * 0.01;
    }
    None
}

/// Ray vs an entity's oriented, scaled model box.
pub fn pick_entity_box(m: &Mcl, e: &Placed, o: V3, d: V3) -> Option<f32> {
    let (lo, hi) = match usize::try_from(e.stuff).ok().and_then(|i| m.stuffs.get(i)) {
        Some(s) => (s.vmin, s.vmax),
        None => ([-50.0, 0.0, -50.0], [50.0, 100.0, 50.0]),
    };
    let g = xform::base_height(m, e.stuff, e.pos[0], e.pos[2]);
    let base = [e.pos[0], e.pos[1] + g, e.pos[2]];
    let inv = [-e.rot[0], -e.rot[1], -e.rot[2], e.rot[3]];
    let lo_ = rotate(inv, sub3(o, base));
    let ld = rotate(inv, d);
    let (mut t0, mut t1) = (0.0f32, f32::MAX);
    for k in 0..3 {
        let s = e.scale[k].max(1e-4);
        let (o_k, d_k) = (lo_[k] / s, ld[k] / s);
        if d_k.abs() < 1e-9 {
            if o_k < lo[k] || o_k > hi[k] {
                return None;
            }
            continue;
        }
        let (a, b) = ((lo[k] - o_k) / d_k, (hi[k] - o_k) / d_k);
        let (a, b) = if a < b { (a, b) } else { (b, a) };
        t0 = t0.max(a);
        t1 = t1.min(b);
        if t0 > t1 {
            return None;
        }
    }
    Some(t0)
}

/// Ray vs the loaded triangles of an entity (ray moved into model space; `t` stays comparable because the map is affine).
pub fn pick_entity_mesh(m: &Mcl, e: &Placed, mesh: &crate::models::PickMesh, o: V3, d: V3) -> Option<f32> {
    let g = xform::base_height(m, e.stuff, e.pos[0], e.pos[2]);
    pick_placed_mesh([e.pos[0], e.pos[1] + g, e.pos[2]], e.rot, e.scale, mesh, o, d)
}

/// `base` = world origin of the object (terrain height included).
pub fn pick_placed_mesh(base: V3, rot: [f32; 4], scale: V3, mesh: &crate::models::PickMesh, o: V3, d: V3) -> Option<f32> {
    let inv = [-rot[0], -rot[1], -rot[2], rot[3]];
    let (ro, rd) = (rotate(inv, sub3(o, base)), rotate(inv, d));
    let s = [scale[0].abs().max(1e-4), scale[1].abs().max(1e-4), scale[2].abs().max(1e-4)];
    let (lo, ld) = ([ro[0] / s[0], ro[1] / s[1], ro[2] / s[2]], [rd[0] / s[0], rd[1] / s[1], rd[2] / s[2]]);
    let mut best: Option<f32> = None;
    for t in mesh.indices.chunks_exact(3) {
        let (a, b, c) = (mesh.positions[t[0] as usize], mesh.positions[t[1] as usize], mesh.positions[t[2] as usize]);
        let (e1, e2) = (sub3(b, a), sub3(c, a));
        let p = cross(ld, e2);
        let det = dot(e1, p);
        if det.abs() < 1e-9 {
            continue;
        }
        let inv_det = 1.0 / det;
        let tv = sub3(lo, a);
        let u = dot(tv, p) * inv_det;
        if !(0.0..=1.0).contains(&u) {
            continue;
        }
        let q = cross(tv, e1);
        let v = dot(ld, q) * inv_det;
        if v < 0.0 || u + v > 1.0 {
            continue;
        }
        let tt = dot(e2, q) * inv_det;
        if tt > 0.0 && best.map_or(true, |b| tt < b) {
            best = Some(tt);
        }
    }
    best
}

/// Entity under the ray: oriented model boxes first (cheap, sorted by entry distance), then the triangles of the loaded
/// meshes of the nearest candidates, so a click through a doorway selects what is visible. Models that are not loaded
/// (or are boxes) are hit by their box. A box that contains the ray origin (entry 0) is decided by its triangles; with
/// no mesh it is only a fallback at distance `f32::INFINITY`, so real hits and the terrain win over it.
pub fn pick_entity(m: &Mcl, r3d: Option<&Renderer3D>, names: &[String], o: V3, d: V3) -> Option<(f32, usize)> {
    let mut cands: Vec<(f32, usize)> = Vec::new();
    for (i, e) in m.entities.iter().enumerate() {
        if let Some(r) = r3d {
            if names.get(e.stuff as usize).map_or(false, |n| r.is_hidden(n)) {
                continue;
            }
        }
        if let Some(t) = pick_entity_box(m, e, o, d) {
            cands.push((t, i));
        }
    }
    pick_candidates(cands, |i| {
        let e = &m.entities[i];
        let mesh = r3d.and_then(|r| names.get(e.stuff as usize).and_then(|nm| r.pick_mesh(nm)));
        mesh.map(|mesh| pick_entity_mesh(m, e, &mesh, o, d))
    })
}

/// `cands` = (box entry distance, id); `mesh_hit(id)` = `None` without a loaded mesh, else its triangle hit.
fn pick_candidates(mut cands: Vec<(f32, usize)>, mut mesh_hit: impl FnMut(usize) -> Option<Option<f32>>) -> Option<(f32, usize)> {
    cands.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut best: Option<(f32, usize)> = None;
    let mut inside_box: Option<usize> = None;
    for (n, (tbox, i)) in cands.into_iter().enumerate() {
        if best.map_or(false, |b| tbox > b.0) || n >= 160 {
            break;
        }
        let t = match mesh_hit(i) {
            Some(t) => t,
            None if tbox == 0.0 => {
                inside_box.get_or_insert(i);
                None
            }
            None => Some(tbox),
        };
        if let Some(t) = t {
            if best.map_or(true, |b| t < b.0) {
                best = Some((t, i));
            }
        }
    }
    best.or(inside_box.map(|i| (f32::INFINITY, i)))
}

#[cfg(test)]
mod pick_tests {
    use super::pick_candidates;

    // mesh answers: Some(Some(t)) hit, Some(None) mesh missed, None no mesh
    fn run(c: Vec<(f32, usize)>, f: impl Fn(usize) -> Option<Option<f32>>) -> Option<(f32, usize)> {
        pick_candidates(c, f)
    }

    #[test]
    fn inside_box_with_triangle_ahead_hits() {
        assert_eq!(run(vec![(0.0, 3)], |_| Some(Some(40.0))), Some((40.0, 3)));
    }

    #[test]
    fn inside_box_nearest_triangle_wins_over_farther_entity() {
        let r = run(vec![(0.0, 1), (10.0, 2)], |i| Some(Some(if i == 1 { 40.0 } else { 15.0 })));
        assert_eq!(r, Some((15.0, 2)));
    }

    #[test]
    fn inside_box_without_triangle_yields_to_other_entity() {
        let r = run(vec![(0.0, 1), (30.0, 2)], |i| if i == 1 { Some(None) } else { None });
        assert_eq!(r, Some((30.0, 2)));
        // meshless inside box is also overridden by a real hit
        let r = run(vec![(0.0, 1), (30.0, 2)], |i| if i == 1 { None } else { Some(Some(35.0)) });
        assert_eq!(r, Some((35.0, 2)));
    }

    #[test]
    fn inside_box_alone_falls_back_behind_everything() {
        assert_eq!(run(vec![(0.0, 1)], |_| None), Some((f32::INFINITY, 1)));
        assert_eq!(run(vec![(0.0, 1)], |_| Some(None)), None);
    }
}

fn sub3(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn box_lines(out: &mut Vec<LineVert>, m: &Mcl, e: &Placed, col: [f32; 4]) {
    let g = xform::base_height(m, e.stuff, e.pos[0], e.pos[2]);
    let mut c = box_corners(m, e);
    for p in c.iter_mut() {
        p[1] += g;
    }
    for (a, b) in [(0, 1), (1, 3), (3, 2), (2, 0), (4, 5), (5, 7), (7, 6), (6, 4), (0, 4), (1, 5), (2, 6), (3, 7)] {
        out.push(LineVert { pos: c[a], col });
        out.push(LineVert { pos: c[b], col });
    }
}

pub(crate) const AXES: [V3; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

/// Parameter along the axis line (origin + u * t) of the point closest to the ray.
pub(crate) fn axis_param(origin: V3, u: V3, o: V3, d: V3) -> Option<f32> {
    let w0 = sub3(o, origin);
    let (b, dd, e) = (dot(d, u), dot(d, w0), dot(u, w0));
    let den = 1.0 - b * b;
    if den.abs() < 1e-4 {
        return None;
    }
    Some((e - b * dd) / den)
}

/// Yaw angle (atan2(x, z), the sense of a positive yaw) of the ray's hit on the horizontal plane through `origin`.
pub(crate) fn ring_angle(origin: V3, o: V3, d: V3) -> Option<f32> {
    if d[1].abs() < 1e-4 {
        return None;
    }
    let t = (origin[1] - o[1]) / d[1];
    if t <= 0.0 {
        return None;
    }
    let p = add(o, d, t);
    Some((p[0] - origin[0]).atan2(p[2] - origin[2]))
}

pub struct Gizmo {
    pub id: usize,
    pub origin: V3,
    pub len: f32,
    /// Screen-space polylines: 3 axes then the ring.
    screen: Vec<Vec<Pos2>>,
}

fn seg_dist(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let l2 = ab.length_sq().max(1e-6);
    let t = ((p - a).dot(ab) / l2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

impl Gizmo {
    /// 0..2 = translate axis, 3 = yaw ring, within 10 px.
    pub fn hit(&self, p: Pos2) -> Option<usize> {
        let mut best: Option<(f32, usize)> = None;
        for (k, line) in self.screen.iter().enumerate() {
            for w in line.windows(2) {
                let d = seg_dist(p, w[0], w[1]);
                if d < 10.0 && best.map_or(true, |b| d < b.0 - if k == 3 { 3.0 } else { 0.0 }) {
                    best = Some((d, k));
                }
            }
        }
        best.map(|b| b.1)
    }
    /// Screen midpoint of an axis arrow (self-test).
    pub fn axis_mid(&self, k: usize) -> Option<Pos2> {
        let l = self.screen.get(k)?;
        Some(l[0] + (l[1] - l[0]) * 0.5)
    }
    pub fn lines(&self, out: &mut Vec<LineVert>, active: Option<usize>) {
        let cols = [[1.0, 0.25, 0.25, 1.0], [0.3, 1.0, 0.3, 1.0], [0.35, 0.55, 1.0, 1.0], [1.0, 0.4, 1.0, 1.0]];
        let col = |k: usize| if active == Some(k) { [1.0, 1.0, 0.2, 1.0] } else { cols[k] };
        for k in 0..3 {
            let tip = add(self.origin, AXES[k], self.len);
            out.push(LineVert { pos: self.origin, col: col(k) });
            out.push(LineVert { pos: tip, col: col(k) });
            // arrow head: 4 short barbs
            let (a, b) = (AXES[(k + 1) % 3], AXES[(k + 2) % 3]);
            for s in [a, b] {
                for sg in [-1.0f32, 1.0] {
                    let base = add(add(tip, AXES[k], -self.len * 0.12), s, sg * self.len * 0.05);
                    out.push(LineVert { pos: tip, col: col(k) });
                    out.push(LineVert { pos: base, col: col(k) });
                }
            }
        }
        let r = self.len * 0.8;
        let n = 64;
        for i in 0..n {
            let (a0, a1) = (i as f32 / n as f32 * std::f32::consts::TAU, (i + 1) as f32 / n as f32 * std::f32::consts::TAU);
            out.push(LineVert { pos: [self.origin[0] + r * a0.sin(), self.origin[1], self.origin[2] + r * a0.cos()], col: col(3) });
            out.push(LineVert { pos: [self.origin[0] + r * a1.sin(), self.origin[1], self.origin[2] + r * a1.cos()], col: col(3) });
        }
    }
}

pub(crate) fn project(rows: &[[f32; 4]; 4], rect: Rect, p: V3) -> Option<Pos2> {
    let c = |r: &[f32; 4]| r[0] * p[0] + r[1] * p[1] + r[2] * p[2] + r[3];
    let w = c(&rows[3]);
    if w < 1.0 {
        return None;
    }
    let (x, y) = (c(&rows[0]) / w, c(&rows[1]) / w);
    Some(pos2(rect.left() + (x * 0.5 + 0.5) * rect.width(), rect.top() + (0.5 - y * 0.5) * rect.height()))
}

impl App {
    pub(crate) fn gizmo_geometry(&self, rows: &[[f32; 4]; 4], rect: Rect) -> Option<Gizmo> {
        let id = self.selected?;
        let doc = self.doc.as_ref()?;
        let m = doc.mcl();
        let e = m.entities.get(id)?;
        let origin = self.ms_group_origin().unwrap_or([e.pos[0], e.pos[1] + xform::base_height(m, e.stuff, e.pos[0], e.pos[2]), e.pos[2]]);
        let eye = self.cam.eye();
        let dist = ((origin[0] - eye[0]).powi(2) + (origin[1] - eye[1]).powi(2) + (origin[2] - eye[2]).powi(2)).sqrt();
        let len = (dist * 0.16).clamp(120.0, 6000.0);
        let pr = |p: V3| project(rows, rect, p);
        let o = pr(origin)?;
        let mut screen = Vec::new();
        for k in 0..3 {
            screen.push(vec![o, pr(add(origin, AXES[k], len)).unwrap_or(o)]);
        }
        let ring: Vec<Pos2> = (0..=48).filter_map(|i| {
            let a = i as f32 / 48.0 * std::f32::consts::TAU;
            pr([origin[0] + len * 0.8 * a.sin(), origin[1], origin[2] + len * 0.8 * a.cos()])
        }).collect();
        screen.push(ring);
        Some(Gizmo { id, origin, len, screen })
    }
}

impl App {
    fn cam_apply_requests(&mut self) {
        if !self.cam.init {
            self.cam.init = true;
            self.cam.mode = CamMode::Orbit;
            self.cam.target = [12800.0, 0.0, 12800.0];
            self.cam.dist = 26000.0;
            self.cam.pitch = -0.95;
            self.cam.yaw = 0.0;
        }
        let Some(doc) = &self.doc else { return };
        if let Some(r) = self.cam.focus_rect.take() {
            let (cx, cz) = ((r.x0 + r.x1 + 1) as f32 * 50.0, (r.z0 + r.z1 + 1) as f32 * 50.0);
            let ext = (r.width().max(r.height()) as f32 * 100.0).max(800.0);
            let c = [cx, doc.surface().height(cx, cz), cz];
            self.cam.dist = ext * 1.25;
            self.cam.pitch = -0.85;
            match self.cam.mode {
                CamMode::Orbit => self.cam.target = c,
                CamMode::Free => self.cam.pos = add(c, self.cam.fwd(), -self.cam.dist),
            }
        }
        if std::mem::take(&mut self.cam.focus_sel) {
            if let Some(e) = self.selected.and_then(|i| doc.mcl().entities.get(i)) {
                let c = [e.pos[0], e.pos[1] + xform::base_height(doc.mcl(), e.stuff, e.pos[0], e.pos[2]), e.pos[2]];
                self.cam.dist = 1800.0;
                match self.cam.mode {
                    CamMode::Orbit => self.cam.target = c,
                    CamMode::Free => self.cam.pos = add(c, self.cam.fwd(), -self.cam.dist),
                }
            }
        }
    }

    fn camera_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let mode = self.cam.mode;
            if ui.selectable_label(mode == CamMode::Free, "Free cam").on_hover_text("right-drag look, WASD/QE while right button held, wheel = move, Shift = fast").clicked() {
                self.cam.set_mode(CamMode::Free);
            }
            if ui.selectable_label(mode == CamMode::Orbit, "Orbit").on_hover_text("right-drag orbits the target, wheel = distance, middle-drag pans").clicked() {
                self.cam.set_mode(CamMode::Orbit);
            }
            if ui.button("Game camera").on_hover_text("behind-and-above preset around the selection / target").clicked() {
                self.cam.set_mode(CamMode::Orbit);
                self.cam.focus_sel = self.selected.is_some();
                self.cam.dist = 1400.0;
                self.cam.pitch = -0.72;
            }
            if ui.button("Focus selection (F)").clicked() {
                self.cam.focus_sel = true;
            }
            if ui.button("Whole map").clicked() {
                self.cam.init = false;
            }
            ui.add(egui::DragValue::new(&mut self.cam.speed).range(100.0..=20000.0).speed(20.0).prefix("speed "));
            ui.label(egui::RichText::new(self.r3d.as_ref().map(|r| r.stats_text()).unwrap_or_default()).weak());
        });
    }

    pub fn view3d_ui(&mut self, ui: &mut egui::Ui, rs: Option<&eframe::egui_wgpu::RenderState>) {
        if self.walk.active {
            self.walk_row(ui);
        } else {
            self.camera_row(ui);
        }
        let Some(rs) = rs else {
            ui.label("wgpu render state not available: the 3D viewport needs the wgpu backend");
            return;
        };
        self.cam_apply_requests();
        let avail = ui.available_size();
        let (resp, painter) = ui.allocate_painter(avail, Sense::click_and_drag());
        let rect = resp.rect;
        self.vp3d = rect;
        let aspect = (rect.width() / rect.height().max(1.0)).max(0.1);
        self.ms.ptr3d = ui.input(|i| i.pointer.latest_pos());

        // ---- camera input
        let (dt, wheel, rdown, shift) = ui.input(|i| (i.stable_dt.min(0.1), i.smooth_scroll_delta.y, i.pointer.secondary_down(), i.modifiers.shift));
        self.walk_frame(ui, &resp, dt, wheel);
        let walking = self.walk.active;
        let cam_free = !(walking && self.walk.placed);
        if cam_free && resp.dragged_by(egui::PointerButton::Secondary) {
            let d = resp.drag_delta();
            self.cam.yaw += d.x * 0.0045;
            self.cam.pitch = (self.cam.pitch - d.y * 0.0045).clamp(-1.55, 1.55);
        }
        if cam_free && resp.dragged_by(egui::PointerButton::Middle) {
            let d = resp.drag_delta();
            let (r, u, _) = self.cam.basis();
            let k = if self.cam.mode == CamMode::Orbit { self.cam.dist } else { 1500.0 } * 0.0014;
            let mv = |p: &mut V3| *p = add(add(*p, r, -d.x * k), u, d.y * k);
            match self.cam.mode {
                CamMode::Orbit => mv(&mut self.cam.target),
                CamMode::Free => mv(&mut self.cam.pos),
            }
        }
        if cam_free && resp.hovered() && wheel != 0.0 {
            match self.cam.mode {
                CamMode::Orbit => self.cam.dist = (self.cam.dist * (-wheel * 0.002).exp()).clamp(200.0, 60000.0),
                CamMode::Free => {
                    let f = self.cam.fwd();
                    self.cam.pos = add(self.cam.pos, f, wheel * self.cam.speed * 0.004);
                }
            }
        }
        // arrow keys nudge the selection when there is one
        let arrows = !self.ms_arrows_for_selection() as i32 as f32;
        let keys = ui.input(|i| {
            let k = |a: egui::Key| i.key_down(a) as i32 as f32;
            let wasd = rdown;
            (
                (wasd as i32 as f32) * (k(egui::Key::W) - k(egui::Key::S)) + arrows * (k(egui::Key::ArrowUp) - k(egui::Key::ArrowDown)),
                (wasd as i32 as f32) * (k(egui::Key::D) - k(egui::Key::A)) + arrows * (k(egui::Key::ArrowRight) - k(egui::Key::ArrowLeft)),
                (wasd as i32 as f32) * (k(egui::Key::E) - k(egui::Key::Q)),
            )
        });
        if cam_free && keys != (0.0, 0.0, 0.0) {
            let sp = self.cam.speed * dt * if shift { 4.0 } else { 1.0 };
            let (r, _, f) = self.cam.basis();
            let flat = norm([f[0], 0.0, f[2]]);
            match self.cam.mode {
                CamMode::Free => {
                    self.cam.pos = add(add(add(self.cam.pos, f, keys.0 * sp), r, keys.1 * sp), [0.0, 1.0, 0.0], keys.2 * sp);
                }
                CamMode::Orbit => {
                    self.cam.target = add(add(add(self.cam.target, flat, keys.0 * sp), r, keys.1 * sp), [0.0, 1.0, 0.0], keys.2 * sp);
                }
            }
            ui.ctx().request_repaint();
        }

        // ---- matrices, picking
        let rows = self.cam.rows(aspect);
        let ptr = ui.input(|i| i.pointer.hover_pos()).filter(|p| rect.contains(*p) && resp.hovered() && self.selftest.is_none());
        let ray = ptr.map(|p| {
            let (nx, ny) = ((p.x - rect.left()) / rect.width() * 2.0 - 1.0, 1.0 - (p.y - rect.top()) / rect.height() * 2.0);
            self.cam.ray(nx, ny, aspect)
        });
        let (mut ground_hit, mut ent_hit) = (None, None);
        if let (Some((o, d)), Some(doc)) = (ray, &self.doc) {
            let m = doc.mcl();
            ground_hit = pick_terrain(doc.surface(), o, d);
            ent_hit = pick_entity(m, self.r3d.as_ref(), &doc.stuff_names, o, d);
        }
        let cellf = ground_hit.map(|(_, p)| [p[0] / CELL, p[2] / CELL]).filter(|c| c[0] >= 0.0 && c[1] >= 0.0 && c[0] < 256.0 && c[1] < 256.0);
        self.hover = cellf.map(|c| (c[0].floor() as i32, c[1].floor() as i32, [c[0] * CELL, c[1] * CELL]));
        let pick = match (ent_hit, ground_hit) {
            (Some((te, id)), Some((tg, _))) => (te <= tg).then_some(id),
            (Some((_, id)), None) => Some(id),
            _ => None,
        };

        // ---- gizmo (translate arrows + yaw ring on the selected entity, Select tool only)
        let pick = if walking { None } else { pick };
        let gizmo = if self.tools.tool == Tool::Select && !walking { self.gizmo_geometry(&rows, rect) } else { None };
        let mut gizmo_taken = false;
        let primary_pressed = ui.input(|i| i.pointer.primary_pressed());
        if let (Some(g), Some(p), true, true) = (&gizmo, ptr, primary_pressed, resp.hovered()) {
            if let Some(axis) = g.hit(p) {
                if self.ms.sel.len() > 1 {
                    if let Some((o, d)) = ray {
                        self.ms_gizmo_press(axis, g.origin, o, d);
                        gizmo_taken = true;
                    }
                } else if let (Some((o, d)), Some(doc)) = (ray, &self.doc) {
                    let e = &doc.mcl().entities[g.id];
                    let t0 = if axis < 3 { axis_param(g.origin, AXES[axis], o, d).unwrap_or(0.0) } else { ring_angle(g.origin, o, d).unwrap_or(0.0) };
                    self.press = Some(Press::Gizmo { id: g.id, axis, start: e.pos, t0, moved: false });
                    gizmo_taken = true;
                }
            }
        }
        if let (Some(Press::Gizmo { id, axis, start, t0, moved }), Some((o, d)), true) = (self.press.as_mut(), ray, ui.input(|i| i.pointer.primary_down())) {
            let (id, axis, start) = (*id, *axis, *start);
            let origin = gizmo.as_ref().map(|g| g.origin).unwrap_or(start);
            if axis < 3 {
                if let Some(t) = axis_param(origin, AXES[axis], o, d) {
                    let mut dv = t - *t0;
                    if ui.input(|i| i.modifiers.ctrl) {
                        dv = ((start[axis] + dv) / 50.0).round() * 50.0 - start[axis];
                    }
                    let mut np = start;
                    np[axis] += dv;
                    if dv.abs() > 1.0 || *moved {
                        if let Some(doc) = self.doc.as_mut() {
                            if !*moved {
                                doc.ed_mut().begin_stroke();
                                *moved = true;
                            }
                            let _ = doc.ed_mut().move_entity(id, cabal_map::edit::MoveOp::To(np));
                            doc.changed = true;
                        }
                    }
                }
            } else if let Some(a) = ring_angle(origin, o, d) {
                // incremental yaw: delta since the last sample, wrapped to +-pi (t0 holds the last angle)
                let tau = 2.0 * std::f32::consts::PI;
                let mut da = a - *t0;
                while da > tau / 2.0 {
                    da -= tau;
                }
                while da < -tau / 2.0 {
                    da += tau;
                }
                if da.abs() > 0.002 {
                    if let Some(doc) = self.doc.as_mut() {
                        if !*moved {
                            doc.ed_mut().begin_stroke();
                            *moved = true;
                        }
                        let _ = doc.ed_mut().rotate_entity(id, da.to_degrees(), 0.0, 0.0, false);
                        doc.changed = true;
                    }
                    *t0 = a;
                }
            }
        }

        self.ms_gizmo_drag(ui, ray);

        // ---- tool input (same handlers as the 2D map)
        let (pressed, down, released, mods) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.primary_released(), i.modifiers));
        let r_held = ui.input(|i| i.key_down(egui::Key::R));
        self.walk_pointer(pressed && resp.hovered(), ground_hit.map(|g| g.1), mods.shift);
        let pressed = pressed && !walking;
        if pressed && resp.hovered() && !gizmo_taken && (self.browser.armed.is_none() || self.tools.tool == Tool::Scatter) {
            if self.tools.tool == Tool::Select {
                self.pick_override = Some(pick);
                if pick.is_none() && cellf.is_none() {
                    self.ms_empty_press(mods);
                    self.pick_override = None;
                }
            }
            if let Some(c) = cellf {
                self.on_press(ui.ctx(), c, mods, r_held);
            }
            self.pick_override = None;
        }
        if down {
            self.on_hold(cellf, mods);
        }
        if released {
            self.on_release(cellf);
        }
        self.ms_box3d(ui, &rows, rect);
        if self.press.is_some() {
            ui.ctx().request_repaint();
        }

        // ---- overlays
        let Some(doc) = &self.doc else { return };
        let m = doc.mcl();
        let mut ring = [0.0f32; 4];
        let mut rect_a = [0.0f32; 4];
        let mut rect_b = [0.0f32; 4];
        let w = |r: &CRect| [r.x0 as f32 * CELL, r.z0 as f32 * CELL, (r.x1 + 1) as f32 * CELL, (r.z1 + 1) as f32 * CELL];
        let t = self.tools.tool;
        if let Some(Press::Rect { start }) = &self.press {
            if let Some((cx, cz, _)) = self.hover {
                rect_a = w(&CRect::new(start.0.min(cx), start.1.min(cz), start.0.max(cx), start.1.max(cz)));
            }
        } else if let Some((cx, cz, _)) = self.hover.filter(|_| !walking) {
            if t.is_brush() && !self.tools.rect_mode {
                if matches!(t, Tool::Walk | Tool::Floor | Tool::Texture) && self.tools.circle && self.tools.size > 2 {
                    let off = if self.tools.size % 2 == 0 { 0.0 } else { 0.5 };
                    ring = [(cx as f32 + off) * CELL, (cz as f32 + off) * CELL, self.tools.size as f32 * CELL / 2.0, 0.0];
                } else {
                    let rs_ = self.brush_rects((cx, cz));
                    if let Some(b) = bbox(&rs_) {
                        rect_a = w(&b);
                    }
                }
            } else if t == Tool::Add {
                ring = [(cx as f32 + 0.5) * CELL, (cz as f32 + 0.5) * CELL, 120.0, 0.0];
            } else if let (Tool::Scatter, Some(r)) = (t, self.scatter_ring()) {
                ring = r;
            } else if t == Tool::CloneColor && self.tools.clone_mode == CloneMode::Paste {
                if let Some(s) = self.tools.clone_src {
                    rect_a = w(&CRect::new(cx, cz, cx + s.width() as i32 - 1, cz + s.height() as i32 - 1));
                }
            }
        }
        if t == Tool::CloneColor {
            if let Some(s) = self.tools.clone_src {
                rect_b = w(&s);
            }
        }
        let mut lines: Vec<LineVert> = Vec::new();
        let mut top: Vec<LineVert> = Vec::new();
        if self.layers.npcs {
            for n in &m.npcs {
                let y = ground_height(m, n.pos[0], n.pos[2]) + n.pos[1];
                let c = [1.0, 0.3, 1.0, 1.0];
                let (x, z) = (n.pos[0], n.pos[2]);
                lines.push(LineVert { pos: [x, y, z], col: c });
                lines.push(LineVert { pos: [x, y + 420.0, z], col: c });
                for (a, b) in [([60.0, 0.0], [0.0, 60.0]), ([0.0, 60.0], [-60.0, 0.0]), ([-60.0, 0.0], [0.0, -60.0]), ([0.0, -60.0], [60.0, 0.0])] {
                    lines.push(LineVert { pos: [x + a[0], y + 420.0, z + a[1]], col: c });
                    lines.push(LineVert { pos: [x + b[0], y + 420.0, z + b[1]], col: c });
                }
            }
        }
        if self.layers.warps {
            for wp in &m.warps {
                let (x0, z0, x1, z1) = (wp.rect[0] as f32, wp.rect[1] as f32, wp.rect[2] as f32, wp.rect[3] as f32);
                let y = ground_height(m, (x0 + x1) / 2.0, (z0 + z1) / 2.0) + 40.0;
                let c = [0.0, 1.0, 1.0, 1.0];
                for (a, b) in [([x0, z0], [x1, z0]), ([x1, z0], [x1, z1]), ([x1, z1], [x0, z1]), ([x0, z1], [x0, z0])] {
                    lines.push(LineVert { pos: [a[0], y, a[1]], col: c });
                    lines.push(LineVert { pos: [b[0], y, b[1]], col: c });
                }
            }
        }
        if self.layers.step {
            let c = [1.0, 0.55, 0.1, 1.0];
            for &(cx, cz) in &doc.step_cells {
                let p = |dx: usize, dz: usize| {
                    let (x, z) = (cx as usize + dx, cz as usize + dz);
                    [x as f32 * CELL, m.hget(x, z) + 4.0, z as f32 * CELL]
                };
                for (a, b) in [((0, 0), (1, 0)), ((1, 0), (1, 1)), ((1, 1), (0, 1)), ((0, 1), (0, 0))] {
                    lines.push(LineVert { pos: p(a.0, a.1), col: c });
                    lines.push(LineVert { pos: p(b.0, b.1), col: c });
                }
            }
        }
        self.scatter_lines_3d(&mut top);
        self.srv_lines_3d(m, &mut lines, &mut top);
        if let Some(e) = self.selected.and_then(|i| m.entities.get(i)) {
            box_lines(&mut top, m, e, [1.0, 0.9, 0.2, 1.0]);
        }
        self.problem_marker_lines(m, &mut top);
        if let Some(e) = pick.and_then(|i| m.entities.get(i)).filter(|_| t == Tool::Select) {
            box_lines(&mut top, m, e, [1.0, 1.0, 1.0, 0.9]);
        }
        self.ms_overlay_lines(m, &mut top);
        self.walk_lines(&mut top);
        if let Some(g) = &gizmo {
            let active = if let Some(Press::Gizmo { axis, .. }) = &self.press { Some(*axis) } else { g.hit(ptr.unwrap_or(pos2(-1e4, -1e4))) };
            g.lines(&mut top, active);
        }

        // ---- GPU
        if self.r3d.is_none() {
            self.r3d = Some(Renderer3D::new(rs, doc.ed().data_dir.clone()));
        }
        let ppp = ui.ctx().pixels_per_point();
        let size_px = ((rect.width() * ppp).round() as u32, (rect.height() * ppp).round() as u32);
        let g = Globals {
            view_proj: [
                [rows[0][0], rows[1][0], rows[2][0], rows[3][0]],
                [rows[0][1], rows[1][1], rows[2][1], rows[3][1]],
                [rows[0][2], rows[1][2], rows[2][2], rows[3][2]],
                [rows[0][3], rows[1][3], rows[2][3], rows[3][3]],
            ],
            eye: { let e = self.cam.eye(); [e[0], e[1], e[2], 1.0] },
            light: { let l = norm([0.45, 0.85, 0.3]); [l[0], l[1], l[2], 0.0] },
            flags: [self.layers.grid as i32 as f32, self.layers.blocked as i32 as f32, self.layers.ground as i32 as f32, 0.0],
            ring,
            rect_a,
            rect_b,
            tint: [1.0, 0.9, 0.3, 1.0],
        };
        let r3d = self.r3d.as_mut().unwrap();
        r3d.settings = self.rsettings.clone();
        r3d.water.enabled = self.layers.water;
        r3d.preview.clone_from(self.autofill.kinds());
        r3d.sync(doc.ver, m, doc.surface(), &doc.stuff_names);
        r3d.update_env(m, doc.ver, &doc.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
        let hover = pick.filter(|_| t == Tool::Select);
        let eye = self.cam.eye();
        let tex = r3d.render(rs, &Frame { size_px, globals: g, lines: &lines, top_lines: &top, frustum: frustum(&rows), eye, fwd: self.cam.fwd(), selected: self.selected, hover });
        if r3d.busy {
            ui.ctx().request_repaint();
        } else if r3d.animating() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        } else if r3d.water.animating() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(33));
        }
        if let Some(id) = tex {
            painter.image(id, rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
        }
        self.srv_labels_3d(&painter, &rows, rect);
        self.ms_paint_3d(&painter);
        if let (Some(p), true) = (ptr.or(self.scatter.pointer_override.map(|_| rect.center())), t == Tool::Scatter) {
            self.scatter_paint_label(&painter, p);
        }
        if let (Some(p), Some(id), true) = (ptr, pick, t == Tool::Select) {
            let txt = format!("#{} {}", id, m.stuff_name(m.entities[id].stuff));
            let q: Pos2 = p + vec2(14.0, 14.0);
            let gl = painter.layout_no_wrap(txt, egui::FontId::proportional(13.0), Color32::WHITE);
            painter.rect_filled(Rect::from_min_size(q - vec2(3.0, 2.0), gl.size() + vec2(6.0, 4.0)), 3.0, Color32::from_black_alpha(200));
            painter.galley(q, gl, Color32::WHITE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::PickMesh;

    fn quad() -> PickMesh {
        // two triangles in the local XY plane, 200 x 200, facing +Z
        PickMesh { positions: vec![[-100.0, 0.0, 0.0], [100.0, 0.0, 0.0], [100.0, 200.0, 0.0], [-100.0, 200.0, 0.0]], indices: vec![0, 1, 2, 0, 2, 3] }
    }

    #[test]
    fn mesh_pick_respects_the_placement() {
        let q = cabal_map::edit::quat_from_euler_deg(90.0, 0.0, 0.0);
        // yaw 90 maps local +X to world -Z, local +Z to world +X: the quad now lies in the world YZ plane at x = 1000
        let (base, scale) = ([1000.0, 50.0, 2000.0], [1.0, 2.0, 1.0]);
        // ray from -x side towards the quad centre (local (0,100,0) -> world y = 50 + 200)
        let t = pick_placed_mesh(base, q, scale, &quad(), [0.0, 250.0, 2000.0], [1.0, 0.0, 0.0]).expect("hit");
        assert!((t - 1000.0).abs() < 0.01, "{t}");
        // beyond the quad (local x = 150 is outside the 100 half width after scaling: world z = 2000 - 150 is inside; 2000 - 150 -> local x 150 > 100 = miss)
        assert!(pick_placed_mesh(base, q, scale, &quad(), [0.0, 250.0, 1850.0], [1.0, 0.0, 0.0]).is_none());
        // above the scaled top (y = 50 + 400)
        assert!(pick_placed_mesh(base, q, scale, &quad(), [0.0, 460.0, 2000.0], [1.0, 0.0, 0.0]).is_none());
    }

    #[test]
    fn gizmo_axis_and_ring_math() {
        let eye = [0.0, 500.0, -1000.0];
        let target = [300.0, 0.0, 0.0];
        let d = norm(sub3(target, eye));
        let t = axis_param([0.0; 3], AXES[0], eye, d).unwrap();
        assert!((t - 300.0).abs() < 0.1, "{t}");
        // ray parallel to the axis has no solution
        assert!(axis_param([0.0; 3], AXES[0], eye, [1.0, 0.0, 0.0]).is_none());
        let top = [100.0, 1000.0, 0.0];
        let a = ring_angle([0.0; 3], top, [0.0, -1.0, 0.0]).unwrap();
        assert!((a - std::f32::consts::FRAC_PI_2).abs() < 1e-4, "{a}");
    }
}
