//! Multi-selection glue for the editor: selection state, box select, group drag / gizmo, batch edit commands,
//! hotkeys, clipboard and the MCP `map_select` handling. Pure logic lives in `selection.rs`, `clipboard.rs` and
//! `cabal_map::group`.
use crate::app::{App, Press, Tab};
use crate::clipboard;
use crate::doc::{box_corners, ground_height};
use crate::render3d::LineVert;
use crate::selection::*;
use crate::view3d::{axis_param, project, ring_angle, AXES};
use cabal_map::group::{self, GroupSpec, Pivot, Snap, Tr, V3};
use cabal_map::mcl::*;
use eframe::egui::{self, pos2, Color32, Pos2, Rect, Stroke};
use serde_json::Value;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PivotMode {
    Centroid,
    Last,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nudge {
    Cell,
    Half,
    Fine,
}

impl Nudge {
    pub fn units(self) -> f32 {
        match self {
            Nudge::Cell => 100.0,
            Nudge::Half => 50.0,
            Nudge::Fine => 10.0,
        }
    }
}

pub enum DragKind {
    /// Drag on the ground: translate by the pointer's ground delta.
    Ground { grab: [f32; 2] },
    /// R + drag: rotate about the pivot by the horizontal pointer movement.
    Spin { last: f32, acc: f32 },
    /// Gizmo arrow.
    Axis { axis: usize, t0: f32 },
    /// Gizmo yaw ring.
    Ring { last: f32, acc: f32 },
}

/// A running group drag. Every frame is planned from `base` (the state at the press), so a drag never accumulates error.
pub struct GroupDrag {
    pub kind: DragKind,
    pub ids: Vec<usize>,
    pub base: Vec<Tr>,
    /// Pivot (x, relative y, z) and its world position (gizmo origin).
    pub pivot: V3,
    pub origin: V3,
    pub moved: bool,
}

pub struct BoxSel {
    /// Screen points in the 3D view, cell coordinates in the 2D view.
    pub space3d: bool,
    pub start: [f32; 2],
    pub cur: [f32; 2],
    pub mode: SelMode,
    pub moved: bool,
}

pub struct MultiSel {
    pub sel: Selection,
    pub pivot_mode: PivotMode,
    /// Rotate / scale every entity in place instead of about the pivot.
    pub individual: bool,
    pub snap: Snap,
    pub align_slope: bool,
    pub nudge: Nudge,
    pub drag: Option<GroupDrag>,
    pub boxsel: Option<BoxSel>,
    pub ptr3d: Option<Pos2>,
    /// Last text copied by this editor (fallback when the system clipboard cannot be read).
    pub clip_text: Option<String>,
    pub nudge_open: Option<Instant>,
    // numeric entry panel
    pub delta: [f32; 3],
    pub rot_deg: f32,
    pub scale_k: f32,
    pub height: f32,
    pub pattern: String,
}

impl Default for MultiSel {
    fn default() -> MultiSel {
        MultiSel {
            sel: Selection::default(),
            pivot_mode: PivotMode::Centroid,
            individual: false,
            snap: Snap::Bottom,
            align_slope: false,
            nudge: Nudge::Cell,
            drag: None,
            boxsel: None,
            ptr3d: None,
            clip_text: None,
            nudge_open: None,
            delta: [0.0; 3],
            rot_deg: 15.0,
            scale_k: 1.25,
            height: 0.0,
            pattern: String::new(),
        }
    }
}

const NUDGE_MERGE: Duration = Duration::from_millis(600);
const BOX_MIN_PX: f32 = 4.0;

impl App {
    pub fn is_selected(&self, id: usize) -> bool {
        self.ms.sel.contains(id)
    }

    fn ms_commit(&mut self) {
        self.selected = self.ms.sel.primary();
    }

    /// Per frame: follow changes the older single-selection code made to `selected`, close a finished nudge burst.
    pub fn ms_frame(&mut self, ctx: &egui::Context) {
        if self.selected != self.ms.sel.primary() {
            match self.selected {
                Some(i) => self.ms.sel.set_single(i),
                None => self.ms.sel.clear(),
            }
        }
        if let Some(t) = self.ms.nudge_open {
            if t.elapsed() > NUDGE_MERGE {
                self.ms_close_nudge();
            } else {
                ctx.request_repaint_after(NUDGE_MERGE);
            }
        }
    }

    pub fn ms_close_nudge(&mut self) {
        if self.ms.nudge_open.take().is_some() {
            if let Some(d) = self.doc.as_mut() {
                d.ed_mut().end_stroke(true);
            }
        }
    }

    pub fn ms_after_history(&mut self, entities_before: usize) {
        let n = self.doc.as_ref().map_or(0, |d| d.mcl().entities.len());
        if n == entities_before {
            self.ms.sel.retain_below(n);
        } else {
            self.ms.sel.clear();
        }
        self.ms.drag = None;
        self.ms_commit();
    }

    /// After an MCP tool changed the document.
    pub fn ms_after_tool(&mut self, tool: &str) {
        let n = self.doc.as_ref().map_or(0, |d| d.mcl().entities.len());
        if matches!(tool, "map_delete_entity" | "map_delete_entities" | "map_undo" | "map_redo" | "map_clear" | "map_prune_models") {
            self.ms.sel.clear();
        } else {
            self.ms.sel.retain_below(n);
        }
        self.ms_commit();
    }

    /// Which entities the user can see/select: layer on, and (select-all style commands) the entity-list name filter.
    fn ms_mask(&self, use_name_filter: bool) -> Vec<bool> {
        let Some(d) = self.doc.as_ref() else { return Vec::new() };
        let m = d.mcl();
        if !self.layers.entities {
            return vec![false; m.entities.len()];
        }
        let f = if use_name_filter { self.ent_filter.to_lowercase() } else { String::new() };
        if f.is_empty() {
            return vec![true; m.entities.len()];
        }
        let ok: Vec<bool> = (0..m.stuffs.len()).map(|s| m.stuff_name(s as i32).to_lowercase().contains(&f)).collect();
        m.entities.iter().map(|e| usize::try_from(e.stuff).ok().and_then(|s| ok.get(s).copied()).unwrap_or(false)).collect()
    }

    fn ms_say_count(&mut self, what: &str) {
        let n = self.ms.sel.len();
        self.say(format!("{}: {} selected", what, n), false);
    }

    // ---- selection commands ---------------------------------------------------------------------------------------

    pub fn ms_select_all(&mut self) {
        let mask = self.ms_mask(true);
        let ids: Vec<usize> = (0..mask.len()).filter(|&i| mask[i]).collect();
        self.ms.sel.apply(SelMode::Replace, &ids);
        self.ms_commit();
        self.ms_say_count("select all");
    }

    pub fn ms_select_none(&mut self) {
        self.ms.sel.clear();
        self.ms_commit();
    }

    pub fn ms_invert(&mut self) {
        let mask = self.ms_mask(true);
        self.ms.sel.invert(mask.len(), |i| mask[i]);
        self.ms_commit();
        self.ms_say_count("invert");
    }

    pub fn ms_select_same_model(&mut self) {
        let Some(d) = self.doc.as_ref() else { return };
        let mask = self.ms_mask(false);
        let ids = same_model(d.mcl(), &self.ms.sel, |i| mask[i]);
        self.ms.sel.apply(SelMode::Replace, &ids);
        self.ms_commit();
        self.ms_say_count("same model");
    }

    pub fn ms_select_pattern(&mut self, mode: SelMode) {
        let Some(d) = self.doc.as_ref() else { return };
        let mask = self.ms_mask(false);
        let ids = by_pattern(d.mcl(), &self.ms.pattern, |i| mask[i]);
        self.ms.sel.apply(mode, &ids);
        self.ms_commit();
        let p = self.ms.pattern.clone();
        self.ms_say_count(&format!("name \"{}\"", p));
    }

    // ---- pivot ----------------------------------------------------------------------------------------------------

    pub fn ms_pivot_spec(&self) -> Pivot {
        match (self.ms.pivot_mode, self.ms.sel.primary()) {
            (PivotMode::Last, Some(i)) => Pivot::Entity(i),
            _ => Pivot::Centroid,
        }
    }

    /// Pivot as (x, relative y, z).
    pub fn ms_pivot_rel(&self) -> Option<V3> {
        let d = self.doc.as_ref()?;
        group::pivot_of(d.mcl(), &self.ms.sel.ids(), self.ms_pivot_spec()).ok()
    }

    pub fn ms_pivot_world(&self) -> Option<V3> {
        let p = self.ms_pivot_rel()?;
        let d = self.doc.as_ref()?;
        Some([p[0], p[1] + ground_height(d.mcl(), p[0], p[2]), p[2]])
    }

    /// Gizmo origin for a group selection.
    pub fn ms_group_origin(&self) -> Option<V3> {
        if self.ms.sel.len() > 1 {
            self.ms_pivot_world()
        } else {
            None
        }
    }

    // ---- pointer input (shared by the 2D and 3D views) ------------------------------------------------------------

    fn ms_is_3d(&self) -> bool {
        self.tab == Tab::Map3D && !self.in_minimap
    }

    fn ms_snapshot(&self) -> (Vec<usize>, Vec<Tr>) {
        let ids = self.ms.sel.ids();
        let m = self.doc.as_ref().unwrap().mcl();
        let base = ids.iter().map(|&i| Tr::of(&m.entities[i])).collect();
        (ids, base)
    }

    /// Select-tool press on the ground / in the 2D map at cell coordinates `c`.
    pub fn ms_select_press(&mut self, c: [f32; 2], mods: egui::Modifiers, r_held: bool) {
        self.ms_close_nudge();
        let world = [c[0] * CELL, c[1] * CELL];
        let hit = match self.pick_override.take() {
            Some(p) => p,
            None => self.hit_entity(c),
        };
        let mode = SelMode::from_mods(mods.shift, mods.ctrl);
        match hit {
            Some(id) if mode != SelMode::Replace => self.ms.sel.apply(mode, &[id]),
            Some(id) if self.ms.sel.contains(id) && self.ms.sel.len() > 1 => {
                let (ids, base) = self.ms_snapshot();
                if let (Some(pivot), Some(origin)) = (self.ms_pivot_rel(), self.ms_pivot_world()) {
                    let kind = if r_held { DragKind::Spin { last: world[0], acc: 0.0 } } else { DragKind::Ground { grab: world } };
                    self.ms.drag = Some(GroupDrag { kind, ids, base, pivot, origin, moved: false });
                }
            }
            Some(id) => {
                self.ms.sel.set_single(id);
                let start = self.doc.as_ref().unwrap().mcl().entities[id].pos;
                self.press = Some(Press::Drag { id, grab: world, start, moved: false, rotating: r_held });
            }
            None => self.ms_begin_box(c, mode),
        }
        self.ms_commit();
    }

    /// Press on empty space in the 3D view where the pointer is not over the terrain (sky, off map).
    pub fn ms_empty_press(&mut self, mods: egui::Modifiers) {
        self.ms_close_nudge();
        self.ms_begin_box([0.0, 0.0], SelMode::from_mods(mods.shift, mods.ctrl));
        self.ms_commit();
    }

    pub(crate) fn ms_begin_box(&mut self, c: [f32; 2], mode: SelMode) {
        let space3d = self.ms_is_3d();
        let start = if space3d {
            match self.ms.ptr3d {
                Some(p) => [p.x, p.y],
                None => return,
            }
        } else {
            c
        };
        self.ms.boxsel = Some(BoxSel { space3d, start, cur: start, mode, moved: false });
    }

    fn ms_drag_apply(&mut self, plan: Vec<Tr>) {
        let Some(g) = self.ms.drag.as_ref() else { return };
        let items: Vec<(usize, Tr)> = g.ids.iter().copied().zip(plan).collect();
        let first = !g.moved;
        let Some(d) = self.doc.as_mut() else { return };
        if first {
            d.ed_mut().begin_stroke();
            self.ms.drag.as_mut().unwrap().moved = true;
        }
        // an invalid frame (leaves the map) is skipped; the previous valid frame stays
        let _ = d.ed_mut().transform_entities(&items);
        d.changed = true;
    }

    /// Hold hook. Returns true while a group drag or a box select owns the pointer.
    pub fn ms_hold(&mut self, cellf: Option<[f32; 2]>) -> bool {
        let individual = self.ms.individual;
        if let Some(g) = self.ms.drag.as_mut() {
            if let (Some(c), true) = (cellf, matches!(g.kind, DragKind::Ground { .. } | DragKind::Spin { .. })) {
                let world = [c[0] * CELL, c[1] * CELL];
                let plan = match &mut g.kind {
                    DragKind::Ground { grab } => {
                        let (dx, dz) = (world[0] - grab[0], world[1] - grab[1]);
                        (dx.abs() + dz.abs() > 20.0 || g.moved).then(|| group::translate_group(&g.base, [dx, 0.0, dz]))
                    }
                    DragKind::Spin { last, acc } => {
                        let dx = world[0] - *last;
                        (dx.abs() > 0.5 || g.moved).then(|| {
                            *acc += dx * 0.4;
                            *last = world[0];
                            group::rotate_group(&g.base, g.pivot, *acc, individual)
                        })
                    }
                    _ => None,
                };
                if let Some(p) = plan {
                    self.ms_drag_apply(p);
                }
            }
            return true;
        }
        if let Some(b) = self.ms.boxsel.as_mut() {
            if !b.space3d {
                if let Some(c) = cellf {
                    b.cur = c;
                    b.moved |= (b.cur[0] - b.start[0]).abs() + (b.cur[1] - b.start[1]).abs() > 0.3;
                }
            }
            return true;
        }
        false
    }

    /// Release hook. Ends a group drag; finishes a 2D box (the 3D box finishes in `ms_box3d`).
    pub fn ms_release(&mut self, cellf: Option<[f32; 2]>) -> bool {
        if let Some(g) = self.ms.drag.take() {
            if g.moved {
                if let Some(d) = self.doc.as_mut() {
                    d.ed_mut().end_stroke(true);
                    d.changed = true;
                }
                let n = g.ids.len();
                self.say(format!("{} entities moved", n), false);
            }
            return true;
        }
        if self.ms.boxsel.as_ref().map_or(false, |b| b.space3d) {
            return true;
        }
        if let Some(b) = self.ms.boxsel.take() {
            let cur = cellf.unwrap_or(b.cur);
            let rect = [b.start[0].min(cur[0]), b.start[1].min(cur[1]), b.start[0].max(cur[0]), b.start[1].max(cur[1])];
            let hits = if b.moved || (cur[0] - b.start[0]).abs() + (cur[1] - b.start[1]).abs() > 0.3 {
                let mask = self.ms_mask(false);
                Some(cell_hits(self.doc.as_ref().unwrap().mcl(), rect, |i| mask[i]))
            } else {
                None
            };
            self.ms_finish_box(b.mode, hits);
            return true;
        }
        false
    }

    pub(crate) fn ms_finish_box(&mut self, mode: SelMode, hits: Option<Vec<usize>>) {
        match hits {
            Some(h) => {
                self.ms.sel.apply(mode, &h);
                self.ms_commit();
                self.ms_say_count("box select");
            }
            None => {
                // a plain click on empty space clears; with Shift / Ctrl it keeps the selection
                if mode == SelMode::Replace {
                    self.ms.sel.clear();
                }
                self.ms_commit();
            }
        }
    }

    /// 3D view: updates / finishes the screen-space box. `rows` and `rect` are the frame's camera and viewport.
    pub fn ms_box3d(&mut self, ui: &egui::Ui, rows: &[[f32; 4]; 4], rect: Rect) {
        let Some(b) = self.ms.boxsel.as_mut().filter(|b| b.space3d) else { return };
        if let Some(p) = ui.input(|i| i.pointer.latest_pos()) {
            let p = pos2(p.x.clamp(rect.left(), rect.right()), p.y.clamp(rect.top(), rect.bottom()));
            b.cur = [p.x, p.y];
        }
        b.moved |= (b.cur[0] - b.start[0]).hypot(b.cur[1] - b.start[1]) > BOX_MIN_PX;
        if ui.input(|i| i.pointer.primary_down()) || self.selftest.is_some() {
            ui.ctx().request_repaint();
            return;
        }
        let b = self.ms.boxsel.take().unwrap();
        let hits = b.moved.then(|| {
            let r = [b.start[0].min(b.cur[0]), b.start[1].min(b.cur[1]), b.start[0].max(b.cur[0]), b.start[1].max(b.cur[1])];
            self.ms_box_hits_3d(rows, rect, r)
        });
        self.ms_finish_box(b.mode, hits);
    }

    /// Entities whose projected bounds centre or any corner falls in the screen rectangle `r`.
    pub fn ms_box_hits_3d(&self, rows: &[[f32; 4]; 4], vp: Rect, r: [f32; 4]) -> Vec<usize> {
        let Some(d) = self.doc.as_ref() else { return Vec::new() };
        let m = d.mcl();
        let mask = self.ms_mask(false);
        let items = m.entities.iter().enumerate().filter(|(i, _)| mask[*i]).map(|(i, e)| {
            let g = crate::xform::base_height(m, e.stuff, e.pos[0], e.pos[2]);
            let mut c = box_corners(m, e);
            for p in c.iter_mut() {
                p[1] += g;
            }
            (i, c)
        });
        box_hits(items, &|p| project(rows, vp, p).map(|q| [q.x, q.y]), r)
    }

    // ---- group gizmo ----------------------------------------------------------------------------------------------

    pub fn ms_gizmo_press(&mut self, axis: usize, origin: V3, o: V3, d: V3) {
        self.ms_close_nudge();
        let (ids, base) = self.ms_snapshot();
        let Some(pivot) = self.ms_pivot_rel() else { return };
        let kind = if axis < 3 {
            DragKind::Axis { axis, t0: axis_param(origin, AXES[axis], o, d).unwrap_or(0.0) }
        } else {
            DragKind::Ring { last: ring_angle(origin, o, d).unwrap_or(0.0), acc: 0.0 }
        };
        self.ms.drag = Some(GroupDrag { kind, ids, base, pivot, origin, moved: false });
    }

    /// Continues a gizmo drag from the pointer ray (called every 3D frame).
    pub fn ms_gizmo_drag(&mut self, ui: &egui::Ui, ray: Option<(V3, V3)>) {
        let (Some((o, d)), true) = (ray, ui.input(|i| i.pointer.primary_down())) else { return };
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let individual = self.ms.individual;
        let Some(g) = self.ms.drag.as_mut() else { return };
        let plan = match &mut g.kind {
            DragKind::Axis { axis, t0 } => axis_param(g.origin, AXES[*axis], o, d).and_then(|t| {
                let mut dv = t - *t0;
                if ctrl {
                    dv = (dv / 50.0).round() * 50.0;
                }
                let mut v = [0.0; 3];
                v[*axis] = dv;
                (dv.abs() > 1.0 || g.moved).then(|| group::translate_group(&g.base, v))
            }),
            DragKind::Ring { last, acc } => ring_angle(g.origin, o, d).and_then(|a| {
                let tau = std::f32::consts::TAU;
                let mut da = a - *last;
                while da > tau / 2.0 {
                    da -= tau;
                }
                while da < -tau / 2.0 {
                    da += tau;
                }
                *last = a;
                *acc += da;
                let mut deg = acc.to_degrees();
                if ctrl {
                    deg = (deg / 15.0).round() * 15.0;
                }
                (deg.abs() > 0.1 || g.moved).then(|| group::rotate_group(&g.base, g.pivot, deg, individual))
            }),
            _ => None,
        };
        if let Some(p) = plan {
            self.ms_drag_apply(p);
        }
    }

    // ---- commands -------------------------------------------------------------------------------------------------

    pub fn ms_apply_spec(&mut self, spec: GroupSpec, what: &str) {
        self.ms_close_nudge();
        let ids = self.ms.sel.ids();
        if ids.is_empty() {
            return;
        }
        let Some(d) = self.doc.as_mut() else { return };
        let r = d.ed_mut().group_edit(&ids, &spec);
        d.changed = true;
        match r {
            Ok(r) if r.changed == 0 => self.say(format!("{}: nothing changed", what), false),
            Ok(r) => self.say(format!("{}: {} entities", what, r.changed), false),
            Err(e) => self.say(format!("{} refused: {}", what, e.0), true),
        }
    }

    pub fn ms_spec(&self) -> GroupSpec {
        GroupSpec { pivot: self.ms_pivot_spec(), individual: self.ms.individual, ..Default::default() }
    }

    pub fn ms_snap_ground(&mut self) {
        let spec = GroupSpec { snap: Some(self.ms.snap), align_slope: self.ms.align_slope, ..self.ms_spec() };
        self.ms_apply_spec(spec, "snap to ground");
    }

    /// Sets the relative Y (height above the ground) of every selected entity.
    pub fn ms_set_height(&mut self, y: f32) {
        self.ms_close_nudge();
        let ids = self.ms.sel.ids();
        let Some(d) = self.doc.as_mut() else { return };
        let items: Vec<(usize, Tr)> = ids
            .iter()
            .map(|&i| {
                let t = Tr::of(&d.mcl().entities[i]);
                (i, Tr { pos: [t.pos[0], y, t.pos[2]], ..t })
            })
            .collect();
        let r = d.ed_mut().transform_entities(&items);
        d.changed = true;
        match r {
            Ok(_) => self.say(format!("height above ground set to {}", y), false),
            Err(e) => self.say(e.0, true),
        }
    }

    pub fn ms_delete(&mut self) {
        self.ms_close_nudge();
        let ids = self.ms.sel.ids();
        if ids.is_empty() {
            return;
        }
        let Some(d) = self.doc.as_mut() else { return };
        let r = d.ed_mut().remove_entities(&ids);
        d.changed = true;
        self.ms.sel.clear();
        self.ms_commit();
        match r {
            Ok(r) => self.say(r.summary, false),
            Err(e) => self.say(e.0, true),
        }
    }

    /// Duplicates the selection one cell to the side; the copies become the selection.
    pub fn ms_duplicate(&mut self) {
        self.ms_close_nudge();
        let ids = self.ms.sel.ids();
        if ids.is_empty() {
            return;
        }
        let Some(d) = self.doc.as_mut() else { return };
        let r = d.ed_mut().clone_entities(&ids, [CELL, 0.0, 0.0]);
        d.changed = true;
        match r {
            Ok((rep, new)) => {
                self.ms.sel.apply(SelMode::Replace, &new);
                self.ms_commit();
                self.say(rep.summary, false);
            }
            Err(e) => self.say(e.0, true),
        }
    }

    pub fn ms_nudge(&mut self, dir: [f32; 3]) {
        let ids = self.ms.sel.ids();
        if ids.is_empty() {
            return;
        }
        let open = self.ms.nudge_open.is_some();
        let Some(d) = self.doc.as_mut() else { return };
        // one undo step per key burst
        if !open {
            d.ed_mut().begin_stroke();
        }
        self.ms.nudge_open = Some(Instant::now());
        let spec = GroupSpec { translate: dir, ..Default::default() };
        let r = d.ed_mut().group_edit(&ids, &spec);
        d.changed = true;
        if let Err(e) = r {
            self.say(e.0, true);
        }
    }

    pub fn ms_copy(&mut self, ctx: &egui::Context, cut: bool) {
        let ids = self.ms.sel.ids();
        let Some(d) = self.doc.as_ref().filter(|_| !ids.is_empty()) else { return };
        let text = clipboard::to_text(&clipboard::from_selection(d.mcl(), &ids));
        ctx.copy_text(text.clone());
        self.ms.clip_text = Some(text);
        self.say(format!("{} {} entities", if cut { "cut" } else { "copied" }, ids.len()), false);
        if cut {
            self.ms_delete();
        }
    }

    /// World x/z the paste lands on: the pointer's terrain hit, else the middle of the view.
    pub fn ms_paste_target(&self) -> [f32; 2] {
        if let Some((_, _, w)) = self.hover {
            return w;
        }
        if self.tab == Tab::Map3D {
            return [self.cam.target[0], self.cam.target[2]];
        }
        let c = self.to_cell(self.view.rect.center());
        [c[0] * CELL, c[1] * CELL]
    }

    /// Pastes clipboard text (falls back to this editor's last copy when the system clipboard text is empty).
    pub fn ms_paste(&mut self, text: &str, in_place: bool) {
        self.ms_close_nudge();
        let txt = if text.trim().is_empty() { self.ms.clip_text.clone().unwrap_or_default() } else { text.to_string() };
        let clip = match clipboard::parse(&txt) {
            Ok(c) => c,
            Err(e) => return self.say(e, true),
        };
        let target = if in_place { clip.origin } else { self.ms_paste_target() };
        let Some(d) = self.doc.as_mut() else { return };
        let r = clipboard::paste(d.ed_mut(), &clip, target);
        d.changed = true;
        match r {
            Ok((ids, dropped)) => {
                self.ms.sel.apply(SelMode::Replace, &ids);
                self.ms_commit();
                self.say(format!("pasted {} entities{}", ids.len(), if dropped > 0 { format!(" ({} outside the map skipped)", dropped) } else { String::new() }), false);
            }
            Err(e) => self.say(e, true),
        }
    }

    // ---- hotkeys --------------------------------------------------------------------------------------------------

    pub fn ms_hotkeys(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        if self.doc.is_none() {
            return;
        }
        let events: Vec<egui::Event> = ctx.input(|i| i.events.iter().filter(|e| matches!(e, egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_))).cloned().collect());
        for e in events {
            match e {
                egui::Event::Copy => self.ms_copy(ctx, false),
                egui::Event::Cut => self.ms_copy(ctx, true),
                egui::Event::Paste(t) => self.ms_paste(&t, false),
                _ => {}
            }
        }
        let (all, esc, snap, shift, ctrl) = ctx.input_mut(|i| (i.consume_key(Modifiers::COMMAND, Key::A), i.key_pressed(Key::Escape), i.key_pressed(Key::End), i.modifiers.shift, i.modifiers.command));
        if all {
            self.ms_select_all();
        }
        if esc && self.ms.boxsel.is_none() && self.ms.drag.is_none() {
            self.ms_select_none();
        }
        if snap && !self.ms.sel.is_empty() {
            self.ms_snap_ground();
        }
        if !self.ms_arrows_for_selection() {
            return;
        }
        let step = if shift { Nudge::Fine.units() } else if ctrl { Nudge::Half.units() } else { self.ms.nudge.units() };
        let dirs = ctx.input(|i| {
            let k = |a: Key| i.key_pressed(a) as i32 as f32;
            (k(Key::ArrowUp) - k(Key::ArrowDown), k(Key::ArrowRight) - k(Key::ArrowLeft), k(Key::PageUp) - k(Key::PageDown))
        });
        if dirs == (0.0, 0.0, 0.0) {
            return;
        }
        let (fwd, right) = self.ms_screen_axes();
        let v = [(fwd[0] * dirs.0 + right[0] * dirs.1) * step, dirs.2 * step, (fwd[1] * dirs.0 + right[1] * dirs.1) * step];
        self.ms_nudge(v);
    }

    /// "Up" and "right" on screen as world x/z unit vectors, snapped to the nearest map axis.
    fn ms_screen_axes(&self) -> ([f32; 2], [f32; 2]) {
        if self.tab == Tab::Map2D || self.in_minimap {
            return ([0.0, -1.0], [1.0, 0.0]);
        }
        let (fx, fz) = (self.cam.yaw.sin(), self.cam.yaw.cos());
        let f = if fx.abs() >= fz.abs() { [fx.signum(), 0.0] } else { [0.0, fz.signum()] };
        (f, [f[1], -f[0]])
    }

    /// True while arrow keys move the selection instead of the camera.
    pub fn ms_arrows_for_selection(&self) -> bool {
        self.tools.tool == crate::brush::Tool::Select && !self.ms.sel.is_empty()
    }

    // ---- MCP ------------------------------------------------------------------------------------------------------

    /// `map_select`: get or set the selection. `entities` replaces, `entity` selects one, `add` adds, `clear` empties.
    pub fn ms_ai_select(&mut self, args: &Value) -> Result<String, String> {
        let n = self.doc.as_ref().ok_or("no map open")?.mcl().entities.len();
        let list = |k: &str| -> Result<Option<Vec<usize>>, String> {
            match args.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::Array(a)) => {
                    let ids: Vec<usize> = a.iter().map(|x| x.as_u64().map(|v| v as usize).ok_or(format!("'{}' must be entity ids", k))).collect::<Result<_, _>>()?;
                    match ids.iter().find(|&&i| i >= n) {
                        Some(i) => Err(format!("entity {} does not exist ({} entities)", i, n)),
                        None => Ok(Some(ids)),
                    }
                }
                _ => Err(format!("'{}' must be an array of entity ids", k)),
            }
        };
        let (set, add) = (list("entities")?, list("add")?);
        let one = match args.get("entity").and_then(|v| v.as_u64()) {
            Some(i) if (i as usize) >= n => return Err(format!("entity {} does not exist ({} entities)", i, n)),
            o => o.map(|v| v as usize),
        };
        if args.get("clear").and_then(|v| v.as_bool()).unwrap_or(false) {
            self.ms.sel.clear();
        }
        if let Some(i) = one {
            self.ms.sel.set_single(i);
        }
        if let Some(ids) = set {
            self.ms.sel.apply(SelMode::Replace, &ids);
        }
        if let Some(ids) = add {
            self.ms.sel.apply(SelMode::Add, &ids);
        }
        self.ms_commit();
        let ids = self.ms.sel.ids();
        let shown: Vec<String> = ids.iter().take(200).map(|i| i.to_string()).collect();
        let d = self.doc.as_ref().unwrap();
        let primary = self.ms.sel.primary().map(|i| format!(" (primary {}: {})", i, d.mcl().stuff_name(d.mcl().entities[i].stuff))).unwrap_or_default();
        Ok(format!("{} entities selected{}: [{}{}]", ids.len(), primary, shown.join(", "), if ids.len() > 200 { ", ..." } else { "" }))
    }

    // ---- drawing --------------------------------------------------------------------------------------------------

    /// Outlines of all selected entities and the pivot marker (3D, drawn on top).
    pub fn ms_overlay_lines(&self, m: &Mcl, top: &mut Vec<LineVert>) {
        let n = self.ms.sel.len();
        if n < 2 {
            return;
        }
        let primary = self.ms.sel.primary();
        let full = n <= 4000;
        for id in self.ms.sel.ids() {
            let Some(e) = m.entities.get(id) else { continue };
            let col = if Some(id) == primary { [1.0, 0.9, 0.2, 1.0] } else { [1.0, 0.55, 0.1, 1.0] };
            let g = crate::xform::base_height(m, e.stuff, e.pos[0], e.pos[2]);
            let mut c = box_corners(m, e);
            for p in c.iter_mut() {
                p[1] += g;
            }
            // thousands of entities: only the base rectangle
            let edges: &[(usize, usize)] = if full { &[(0, 1), (1, 3), (3, 2), (2, 0), (4, 5), (5, 7), (7, 6), (6, 4), (0, 4), (1, 5), (2, 6), (3, 7)] } else { &[(0, 1), (1, 5), (5, 4), (4, 0)] };
            for &(a, b) in edges {
                top.push(LineVert { pos: c[a], col });
                top.push(LineVert { pos: c[b], col });
            }
        }
        if let Some(p) = self.ms_pivot_world() {
            let col = [1.0, 1.0, 1.0, 1.0];
            for (a, b) in [([-180.0, 0.0, 0.0], [180.0, 0.0, 0.0]), ([0.0, 0.0, -180.0], [0.0, 0.0, 180.0]), ([0.0, -180.0, 0.0], [0.0, 180.0, 0.0])] {
                top.push(LineVert { pos: [p[0] + a[0], p[1] + a[1], p[2] + a[2]], col });
                top.push(LineVert { pos: [p[0] + b[0], p[1] + b[1], p[2] + b[2]], col });
            }
        }
    }

    pub fn ms_paint_3d(&self, painter: &egui::Painter) {
        if let Some(b) = self.ms.boxsel.as_ref().filter(|b| b.space3d && b.moved) {
            let r = Rect::from_two_pos(pos2(b.start[0], b.start[1]), pos2(b.cur[0], b.cur[1]));
            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(80, 160, 255, 40));
            painter.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::from_rgb(120, 190, 255)), egui::StrokeKind::Inside);
        }
    }

    pub fn ms_paint_2d(&self, painter: &egui::Painter) {
        if let Some(b) = self.ms.boxsel.as_ref().filter(|b| !b.space3d && b.moved) {
            let r = Rect::from_two_pos(self.to_screen(b.start[0], b.start[1]), self.to_screen(b.cur[0], b.cur[1]));
            painter.rect_filled(r, 0.0, Color32::from_rgba_unmultiplied(80, 160, 255, 40));
            painter.rect_stroke(r, 0.0, Stroke::new(1.5, Color32::from_rgb(120, 190, 255)), egui::StrokeKind::Inside);
        }
    }

    pub fn ms_status(&self) -> Option<String> {
        let n = self.ms.sel.len();
        (n > 1).then(|| format!("{} entities selected", n))
    }
}
