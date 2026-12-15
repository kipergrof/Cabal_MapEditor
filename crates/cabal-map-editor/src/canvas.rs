//! 2D map canvas: pan/zoom, layers and tool interaction. Image x = world X (cell cx), image y = world Z (cell cz).
use crate::app::*;
use crate::brush::*;
use crate::util::*;
use cabal_map::edit::Rect as CRect;
use cabal_map::mcl::*;
use eframe::egui::{self, pos2, vec2, Color32, Pos2, Rect, Sense, Shape, Stroke, StrokeKind};
use std::time::{Duration, Instant};

const MIN_SCALE: f32 = 0.4;
const MAX_SCALE: f32 = 96.0;

fn rgba(c: [u8; 3], a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c[0], c[1], c[2], a)
}

impl App {
    pub fn to_screen(&self, cx: f32, cz: f32) -> Pos2 {
        self.view.rect.min + self.view.origin + vec2(cx, cz) * self.view.scale
    }

    pub fn to_cell(&self, p: Pos2) -> [f32; 2] {
        let v = (p - self.view.rect.min - self.view.origin) / self.view.scale;
        [v.x, v.y]
    }

    fn apply_view_requests(&mut self, rect: Rect) {
        if self.view.fit {
            self.view.fit = false;
            self.view.scale = (rect.width().min(rect.height()) / 256.0).clamp(MIN_SCALE, MAX_SCALE);
            self.view.origin = (rect.size() - vec2(256.0, 256.0) * self.view.scale) / 2.0;
        }
        if let Some(r) = self.view.focus.take() {
            let (w, h) = (r.width() as f32 + 2.0, r.height() as f32 + 2.0);
            self.view.scale = (rect.width() / w).min(rect.height() / h).clamp(MIN_SCALE, MAX_SCALE);
            let c = vec2((r.x0 + r.x1 + 1) as f32 / 2.0, (r.z0 + r.z1 + 1) as f32 / 2.0);
            self.view.origin = rect.size() / 2.0 - c * self.view.scale;
        }
    }

    pub fn canvas_ui(&mut self, ui: &mut egui::Ui) {
        let avail = ui.available_size();
        let (resp, painter) = ui.allocate_painter(avail, Sense::click_and_drag());
        let rect = resp.rect;
        self.view.rect = rect;
        self.apply_view_requests(rect);
        painter.rect_filled(rect, 0.0, Color32::from_gray(24));

        // zoom around the cursor
        if resp.hovered() {
            let (dy, ptr) = ui.input(|i| (i.smooth_scroll_delta.y, i.pointer.hover_pos()));
            if dy != 0.0 {
                if let Some(p) = ptr {
                    let before = self.to_cell(p);
                    self.view.scale = (self.view.scale * (dy * 0.0025).exp()).clamp(MIN_SCALE, MAX_SCALE);
                    let s = self.view.scale;
                    self.view.origin = p - rect.min - vec2(before[0] * s, before[1] * s);
                }
            }
        }
        if resp.dragged_by(egui::PointerButton::Middle) || resp.dragged_by(egui::PointerButton::Secondary) {
            self.view.origin += resp.drag_delta();
        }

        self.draw_layers(&painter, rect);
        self.srv_draw_2d(&painter, rect);

        // pointer state
        let ptr = ui.input(|i| i.pointer.hover_pos());
        let cellf = ptr.filter(|p| rect.contains(*p)).map(|p| self.to_cell(p));
        self.hover = cellf.map(|c| (c[0].floor() as i32, c[1].floor() as i32, [c[0] * CELL, c[1] * CELL]));
        let (pressed, down, released, mods) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.primary_released(), i.modifiers));
        let r_held = ui.input(|i| i.key_down(egui::Key::R));
        let inside = self.hover.map_or(false, |(x, z, _)| (0..256).contains(&x) && (0..256).contains(&z));

        if pressed && resp.hovered() && inside {
            self.on_press(ui.ctx(), cellf.unwrap(), mods, r_held);
        }
        if down {
            self.on_hold(cellf, mods);
        }
        if released {
            self.on_release(cellf);
        }
        let cellf_o = cellf.or_else(|| self.scatter.pointer_override.filter(|_| self.tools.tool == Tool::Scatter).map(|w| [w[0] / CELL, w[1] / CELL]));
        self.draw_overlays(&painter, rect, cellf_o);
        self.ms_paint_2d(&painter);
        if self.in_minimap {
            if resp.double_clicked() {
                if let Some(cf) = cellf {
                    let y = self.doc.as_ref().map_or(0.0, |d| d.ground(cf[0] * CELL, cf[1] * CELL));
                    self.cam.target = [cf[0] * CELL, y, cf[1] * CELL];
                    self.cam.dist = self.cam.dist.min(3000.0);
                    if self.cam.mode == crate::view3d::CamMode::Free {
                        self.cam.pos = self.cam.eye();
                        let t = self.cam.target;
                        let f = self.cam.fwd();
                        self.cam.pos = [t[0] - f[0] * self.cam.dist, t[1] - f[1] * self.cam.dist, t[2] - f[2] * self.cam.dist];
                    }
                }
            }
        }
        {
            // 3D camera marker
            let e = self.cam.eye();
            let p = self.to_screen(e[0] / CELL, e[2] / CELL);
            let f = self.cam.fwd();
            let q = p + vec2(f[0], f[2]).normalized() * 14.0;
            painter.line_segment([p, q], Stroke::new(2.0, Color32::from_rgb(80, 255, 80)));
            painter.circle_filled(p, 3.5, Color32::from_rgb(80, 255, 80));
        }
        if !down {
            if let (Some(c), true) = (cellf, self.tools.tool == Tool::Select) {
                if let Some(id) = self.hit_entity(c) {
                    let doc = self.doc.as_ref().unwrap();
                    let e = &doc.mcl().entities[id];
                    let txt = format!("#{} {}", id, doc.mcl().stuff_name(e.stuff));
                    let p = self.to_screen(c[0], c[1]) + vec2(14.0, 14.0);
                    let g = painter.layout_no_wrap(txt, egui::FontId::proportional(13.0), Color32::WHITE);
                    painter.rect_filled(Rect::from_min_size(p - vec2(3.0, 2.0), g.size() + vec2(6.0, 4.0)), 3.0, Color32::from_black_alpha(200));
                    painter.galley(p, g, Color32::WHITE);
                }
            }
        }
        if self.press.is_some() {
            ui.ctx().request_repaint();
        }
    }

    fn visible_cells(&self, rect: Rect) -> (i32, i32, i32, i32) {
        let a = self.to_cell(rect.min);
        let b = self.to_cell(rect.max);
        ((a[0].floor() as i32).max(0), (a[1].floor() as i32).max(0), (b[0].ceil() as i32).min(256), (b[1].ceil() as i32).min(256))
    }

    fn draw_layers(&self, painter: &egui::Painter, rect: Rect) {
        let Some(doc) = &self.doc else { return };
        let s = self.view.scale;
        let full_uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let map_rect = Rect::from_min_max(self.to_screen(0.0, 0.0), self.to_screen(256.0, 256.0));
        if self.layers.colour {
            for j in 0..BLOCKS {
                let (bx, bz) = ((j / 8) as f32 * 32.0, (j % 8) as f32 * 32.0);
                let r = Rect::from_min_max(self.to_screen(bx, bz), self.to_screen(bx + 32.0, bz + 32.0));
                if !r.intersects(rect) {
                    continue;
                }
                let composed = if self.layers.ground2d { doc.ground_tex[j].as_ref() } else { None };
                if let Some(t) = composed.or(doc.block_tex[j].as_ref()) {
                    painter.image(t.id(), r, full_uv, Color32::WHITE);
                }
            }
        } else {
            painter.rect_filled(map_rect, 0.0, Color32::from_gray(70));
        }
        if self.layers.shade {
            if let Some(t) = &doc.shade_tex {
                painter.image(t.id(), map_rect, full_uv, Color32::from_white_alpha(120));
            }
        }
        self.bake_overlay_draw(painter);
        if self.layers.blocked {
            if let Some(t) = &doc.attr_tex {
                painter.image(t.id(), map_rect, full_uv, Color32::WHITE);
            }
        }
        if self.layers.water {
            if let Some(t) = crate::water_ui::overlay(painter.ctx(), &doc.id, doc.ver, doc.mcl(), doc.surface()) {
                painter.image(t.id(), map_rect, full_uv, Color32::WHITE);
            }
        }
        if let Some(t) = self.autofill.overlay() {
            painter.image(t.id(), map_rect, full_uv, Color32::WHITE);
        }
        painter.rect_stroke(map_rect, 0.0, Stroke::new(1.0, Color32::from_gray(160)), StrokeKind::Outside);
        let (x0, z0, x1, z1) = self.visible_cells(rect);
        if self.layers.grid && s >= 6.0 {
            let c = Color32::from_white_alpha(if s >= 14.0 { 45 } else { 25 });
            for x in x0..=x1 {
                let sx = self.to_screen(x as f32, 0.0).x;
                painter.line_segment([pos2(sx, rect.top()), pos2(sx, rect.bottom())], Stroke::new(1.0, c));
            }
            for z in z0..=z1 {
                let sy = self.to_screen(0.0, z as f32).y;
                painter.line_segment([pos2(rect.left(), sy), pos2(rect.right(), sy)], Stroke::new(1.0, c));
            }
        }
        if self.layers.grid && s >= 1.5 {
            for x in (x0..=x1).filter(|x| x % 8 == 0) {
                let sx = self.to_screen(x as f32, 0.0).x;
                painter.line_segment([pos2(sx, rect.top()), pos2(sx, rect.bottom())], Stroke::new(1.0, Color32::from_white_alpha(70)));
                if s >= 5.0 || x % 32 == 0 {
                    painter.text(pos2(sx + 2.0, rect.top() + 1.0), egui::Align2::LEFT_TOP, x.to_string(), egui::FontId::monospace(10.0), Color32::from_rgb(255, 255, 120));
                }
            }
            for z in (z0..=z1).filter(|z| z % 8 == 0) {
                let sy = self.to_screen(0.0, z as f32).y;
                painter.line_segment([pos2(rect.left(), sy), pos2(rect.right(), sy)], Stroke::new(1.0, Color32::from_white_alpha(70)));
                if s >= 5.0 || z % 32 == 0 {
                    painter.text(pos2(rect.left() + 1.0, sy + 2.0), egui::Align2::LEFT_TOP, z.to_string(), egui::FontId::monospace(10.0), Color32::from_rgb(255, 255, 120));
                }
            }
        }
        if self.layers.blocks {
            for b in 0..=8 {
                let c = (b * 32) as f32;
                let (a, bb) = (self.to_screen(c, 0.0), self.to_screen(c, 256.0));
                painter.line_segment([a, bb], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 150)));
                let (a, bb) = (self.to_screen(0.0, c), self.to_screen(256.0, c));
                painter.line_segment([a, bb], Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 150)));
            }
            if s >= 0.9 {
                for j in 0..BLOCKS {
                    let (bx, bz) = ((j / 8) as f32 * 32.0, (j % 8) as f32 * 32.0);
                    let r = Rect::from_min_max(self.to_screen(bx, bz), self.to_screen(bx + 32.0, bz + 32.0));
                    if r.intersects(rect) {
                        let p = r.center();
                        painter.text(p, egui::Align2::CENTER_CENTER, format!("B{}", j), egui::FontId::proportional((s * 3.0).clamp(11.0, 36.0)), Color32::from_white_alpha(if s > 3.0 { 60 } else { 130 }));
                    }
                }
            }
        }
        if self.layers.entities {
            for ft in &doc.feet {
                if ft.max[0] < x0 as f32 || ft.min[0] > x1 as f32 || ft.max[1] < z0 as f32 || ft.min[1] > z1 as f32 {
                    continue;
                }
                let sel = self.is_selected(ft.id);
                let w = (ft.max[0] - ft.min[0]) * s;
                let h = (ft.max[1] - ft.min[1]) * s;
                if w.max(h) < 3.0 && !sel {
                    let c = self.to_screen((ft.min[0] + ft.max[0]) / 2.0, (ft.min[1] + ft.max[1]) / 2.0);
                    painter.rect_filled(Rect::from_center_size(c, vec2(3.0, 3.0)), 0.0, rgba(ft.col, 230));
                    continue;
                }
                let pts: Vec<Pos2> = ft.poly.iter().map(|p| self.to_screen(p[0], p[1])).collect();
                if sel {
                    painter.add(Shape::convex_polygon(pts, rgba([255, 230, 60], 90), Stroke::new(2.0, Color32::from_rgb(255, 230, 60))));
                } else {
                    painter.add(Shape::convex_polygon(pts, rgba(ft.col, 38), Stroke::new(1.0, rgba(ft.col, 210))));
                }
            }
        }
        let m = doc.mcl();
        if self.layers.npcs {
            for n in &m.npcs {
                let c = self.to_screen(n.pos[0] / CELL, n.pos[2] / CELL);
                if rect.expand(20.0).contains(c) {
                    painter.circle(c, 5.0, Color32::from_rgb(220, 40, 220), Stroke::new(1.5, Color32::WHITE));
                    if s >= 2.0 {
                        painter.text(c + vec2(8.0, -6.0), egui::Align2::LEFT_TOP, decode_cp949(&n.name), egui::FontId::proportional(12.0), Color32::from_rgb(255, 170, 255));
                    }
                }
            }
        }
        if self.layers.warps {
            for w in &m.warps {
                let r = Rect::from_two_pos(self.to_screen(w.rect[0] as f32 / CELL, w.rect[1] as f32 / CELL), self.to_screen(w.rect[2] as f32 / CELL, w.rect[3] as f32 / CELL));
                painter.rect_stroke(r, 0.0, Stroke::new(2.0, Color32::from_rgb(0, 255, 255)), StrokeKind::Inside);
            }
        }
        self.problem_marker_2d(painter, m);
    }

    pub fn brush_rects(&self, c: (i32, i32)) -> Vec<CRect> {
        match self.tools.tool {
            Tool::Paint | Tool::Height => dab_rects(c, self.tools.size, false),
            _ => dab_rects(c, self.tools.size, self.tools.circle),
        }
    }

    fn draw_overlays(&self, painter: &egui::Painter, rect: Rect, cellf: Option<[f32; 2]>) {
        let cell_rect = |r: &CRect| Rect::from_min_max(self.to_screen(r.x0 as f32, r.z0 as f32), self.to_screen(r.x1 as f32 + 1.0, r.z1 as f32 + 1.0));
        // clone source
        if let Some(r) = self.tools.clone_src {
            if self.tools.tool == Tool::CloneColor {
                painter.rect_stroke(cell_rect(&r), 0.0, Stroke::new(2.0, Color32::from_rgb(80, 220, 255)), StrokeKind::Outside);
            }
        }
        let Some(c) = cellf else { return };
        let (cx, cz) = (c[0].floor() as i32, c[1].floor() as i32);
        let t = self.tools.tool;
        let stroke = Stroke::new(1.5, Color32::from_rgb(255, 255, 255));
        if let Some(Press::Rect { start }) = &self.press {
            let r = CRect::new(start.0.min(cx), start.1.min(cz), start.0.max(cx), start.1.max(cz));
            painter.rect_stroke(cell_rect(&r), 0.0, Stroke::new(2.0, Color32::from_rgb(255, 200, 40)), StrokeKind::Outside);
            return;
        }
        if t.is_brush() && !self.tools.rect_mode {
            for r in self.brush_rects((cx, cz)) {
                painter.rect_stroke(cell_rect(&r), 0.0, stroke, StrokeKind::Outside);
            }
        } else if t == Tool::CloneColor && self.tools.clone_mode == CloneMode::Paste {
            if let Some(s) = self.tools.clone_src {
                let r = CRect::new(cx, cz, cx + s.width() as i32 - 1, cz + s.height() as i32 - 1);
                painter.rect_stroke(cell_rect(&r), 0.0, Stroke::new(1.5, Color32::from_rgb(255, 160, 40)), StrokeKind::Outside);
            }
        } else if t == Tool::Add {
            let p = self.to_screen(c[0], c[1]);
            painter.circle_stroke(p, 6.0, Stroke::new(2.0, Color32::from_rgb(120, 255, 120)));
        } else if t == Tool::Scatter {
            self.scatter_draw_2d(painter, c);
        }
        let _ = rect;
    }

    /// Entity under the point: smallest footprint containing it, else the nearest centre within 8 px.
    pub fn hit_entity(&self, c: [f32; 2]) -> Option<usize> {
        let doc = self.doc.as_ref()?;
        let mut best: Option<(f32, usize)> = None;
        for ft in &doc.feet {
            if c[0] < ft.min[0] || c[0] > ft.max[0] || c[1] < ft.min[1] || c[1] > ft.max[1] {
                continue;
            }
            if point_in_poly(&ft.poly, c) && best.map_or(true, |b| ft.area < b.0) {
                best = Some((ft.area, ft.id));
            }
        }
        if let Some((_, id)) = best {
            return Some(id);
        }
        let tol = 8.0 / self.view.scale;
        let mut near: Option<(f32, usize)> = None;
        for e in doc.mcl().entities.iter().enumerate() {
            let (dx, dz) = (e.1.pos[0] / CELL - c[0], e.1.pos[2] / CELL - c[1]);
            if dx.abs() < tol && dz.abs() < tol {
                let d = dx * dx + dz * dz;
                if near.map_or(true, |n| d < n.0) {
                    near = Some((d, e.0));
                }
            }
        }
        near.map(|n| n.1)
    }

    pub fn on_press(&mut self, ctx: &egui::Context, c: [f32; 2], mods: egui::Modifiers, r_held: bool) {
        if self.walk.active {
            return;
        }
        if self.srv_press(c) {
            return;
        }
        let cell = (c[0].floor() as i32, c[1].floor() as i32);
        let world = [c[0] * CELL, c[1] * CELL];
        let tool = self.tools.tool;
        match tool {
            Tool::Select => self.ms_select_press(c, mods, r_held),
            Tool::Scatter => self.scatter_press(c, mods),
            Tool::Add => {
                if self.tools.add_model.is_empty() {
                    self.say("pick a model first (left panel)", true);
                    return;
                }
                let (model, yaw, sc) = (self.tools.add_model.clone(), self.tools.add_yaw, self.tools.add_scale);
                let doc = self.doc.as_mut().unwrap();
                let q = cabal_map::edit::quat_from_euler_deg(yaw, 0.0, 0.0);
                match doc.ed_mut().add_entity(&model, [world[0], 0.0, world[1]], q, [sc; 3], None) {
                    Ok(r) => {
                        self.selected = Some(doc.mcl().entities.len() - 1);
                        let m = r.summary;
                        doc.changed = true;
                        self.say(m, false);
                    }
                    Err(e) => self.say(e.0, true),
                }
            }
            Tool::Paint if self.tools.eyedropper || mods.alt => {
                let doc = self.doc.as_mut().unwrap();
                if let Ok(img) = doc.ed().read_colormap(CRect::new(cell.0, cell.1, cell.0, cell.1)) {
                    self.tools.color = img.get(4, 4);
                    self.tools.eyedropper = false;
                }
            }
            Tool::CloneColor => {
                if self.tools.clone_mode == CloneMode::PickSource {
                    self.press = Some(Press::Rect { start: cell });
                } else if let Some(src) = self.tools.clone_src {
                    let op = self.tools.opacity;
                    let doc = self.doc.as_mut().unwrap();
                    let r = doc.ed_mut().copy_colormap(src, cell.0, cell.1, op);
                    doc.changed = true;
                    match r {
                        Ok(r) => self.say(r.summary, false),
                        Err(e) => self.say(e.0, true),
                    }
                } else {
                    self.say("pick a source rect first", true);
                }
            }
            t if t.is_brush() => {
                if self.tools.rect_mode {
                    self.press = Some(Press::Rect { start: cell });
                } else {
                    let doc = self.doc.as_mut().unwrap();
                    if t == Tool::Height {
                        let h = doc.surface().at(cell.0.clamp(0, 256) as usize, cell.1.clamp(0, 256) as usize);
                        self.tools.flatten_to = Some(h);
                    }
                    self.press = Some(Press::Stroke { last: (i32::MIN, i32::MIN), at: Instant::now() - Duration::from_secs(1), any: false });
                    self.on_hold(Some(c), mods);
                }
            }
            _ => {}
        }
        ctx.request_repaint();
    }

    pub fn on_hold(&mut self, cellf: Option<[f32; 2]>, _mods: egui::Modifiers) {
        if self.walk.active {
            return;
        }
        if self.srv_hold(cellf) || self.ms_hold(cellf) {
            return;
        }
        if self.tools.tool == Tool::Scatter {
            self.scatter_hold(cellf);
            return;
        }
        let Some(c) = cellf else { return };
        let cell = (c[0].floor() as i32, c[1].floor() as i32);
        let repeat = self.tools.tool == Tool::Height && self.tools.height_mode != HeightMode::Flatten;
        match &mut self.press {
            Some(Press::Stroke { last, at, any }) => {
                let moved = *last != cell;
                let due = repeat && at.elapsed() > Duration::from_millis(120);
                if !(moved || due) {
                    return;
                }
                *last = cell;
                *at = Instant::now();
                let tool = self.tools.tool;
                let rects = match tool {
                    Tool::Paint | Tool::Height => dab_rects(cell, self.tools.size, false),
                    _ => dab_rects(cell, self.tools.size, self.tools.circle),
                };
                self.tools.tex.center = Some(cell);
                let st = self.tools.clone();
                let doc = self.doc.as_mut().unwrap();
                if !*any {
                    // the undo snapshot is taken lazily so a click that changes nothing keeps the redo stack
                    doc.ed_mut().begin_stroke();
                    *any = true;
                }
                let r = apply(doc.ed_mut(), &st, &rects);
                doc.changed = true;
                if let Err(e) = r {
                    self.msg = (e, true);
                }
            }
            Some(Press::Drag { id, grab, start, moved, rotating }) => {
                let world = [c[0] * CELL, c[1] * CELL];
                let doc = self.doc.as_mut().unwrap();
                if *rotating {
                    let dx = world[0] - grab[0];
                    if dx.abs() > 0.5 {
                        if !*moved {
                            doc.ed_mut().begin_stroke();
                            *moved = true;
                        }
                        let _ = doc.ed_mut().rotate_entity(*id, dx * 0.4, 0.0, 0.0, false);
                        *grab = world;
                    }
                } else {
                    let np = [start[0] + world[0] - grab[0], start[1], start[2] + world[1] - grab[1]];
                    if (np[0] - start[0]).abs() + (np[2] - start[2]).abs() > 20.0 || *moved {
                        if !*moved {
                            doc.ed_mut().begin_stroke();
                            *moved = true;
                        }
                        let _ = doc.ed_mut().move_entity(*id, cabal_map::edit::MoveOp::To(np));
                    }
                }
                doc.changed = true;
            }
            _ => {}
        }
    }

    pub fn on_release(&mut self, cellf: Option<[f32; 2]>) {
        if self.walk.active {
            return;
        }
        if self.srv_release() || self.ms_release(cellf) || self.scatter_release() {
            return;
        }
        let Some(p) = self.press.take() else { return };
        let cell = cellf.map(|c| (c[0].floor() as i32, c[1].floor() as i32));
        match p {
            Press::Stroke { any, .. } => {
                if any {
                    let doc = self.doc.as_mut().unwrap();
                    doc.ed_mut().end_stroke(true);
                    doc.changed = true;
                }
            }
            Press::Drag { moved, .. } | Press::Gizmo { moved, .. } => {
                if moved {
                    let doc = self.doc.as_mut().unwrap();
                    doc.ed_mut().end_stroke(true);
                    doc.changed = true;
                }
            }
            Press::Rect { start } => {
                let Some(end) = cell else { return };
                let r = CRect::new(start.0.min(end.0).clamp(0, 255), start.1.min(end.1).clamp(0, 255), start.0.max(end.0).clamp(0, 255), start.1.max(end.1).clamp(0, 255));
                if self.tools.tool == Tool::CloneColor {
                    self.tools.clone_src = Some(r);
                    self.tools.clone_mode = CloneMode::Paste;
                    return;
                }
                let mut st = self.tools.clone();
                if st.tool == Tool::Height {
                    st.flatten_to = None;
                }
                let doc = self.doc.as_mut().unwrap();
                let res = apply(doc.ed_mut(), &st, &[r]);
                doc.changed = true;
                match res {
                    Ok(m) => self.say(format!("{} over {},{} .. {},{}", m, r.x0, r.z0, r.x1, r.z1), false),
                    Err(e) => self.say(e, true),
                }
            }
        }
    }
}
