//! Self-test steps 400..=404: walk mode through the same entry points the mouse and keyboard use.
use super::*;
use crate::util::hash_u32s;
use cabal_map::walk;

impl App {
    fn walk_cam_state(&self) -> [f32; 6] {
        let c = &self.cam;
        [c.target[0], c.target[1], c.target[2], c.yaw, c.pitch, c.dist]
    }

    /// Marker must stand on walkable cells at all times.
    fn walk_probe_tick(&mut self) {
        let r = self.walk.settings.radius;
        let ok = self.doc.as_ref().map_or(true, |d| walk::can_stand(&d.mcl().attr, self.walk.pos, r));
        if !ok {
            self.walk.probe.violations += 1;
        }
    }

    /// First walkable start near the map centre and a goal with a route of at least 8 cells.
    fn walk_pick_cells(&self) -> Option<((i32, i32), (i32, i32))> {
        let attr = &self.doc.as_ref()?.mcl().attr;
        let r = self.walk.settings.radius;
        let ok = |c: (i32, i32)| walk::walkable(attr, c) && walk::can_stand(attr, walk::cell_centre(c), r);
        for dz in 0..40 {
            for dx in 0..40 {
                let s = (100 + dx, 100 + dz);
                if !ok(s) {
                    continue;
                }
                for (ox, oz) in [(14, 6), (-14, 6), (6, 14), (-14, -8), (10, -10)] {
                    let g = (s.0 + ox, s.1 + oz);
                    if ok(g) && walk::find_path(attr, s, g).map_or(false, |p| p.cells.len() > 8) {
                        return Some((s, g));
                    }
                }
            }
        }
        None
    }

    pub(super) fn walk_selftest(&mut self, ctx: &egui::Context) {
        match self.st().step {
            400 => {
                let Some((start, goal)) = self.walk_pick_cells() else {
                    println!("selftest: info walk skipped (no walkable start/goal pair near the map centre)");
                    self.st().step = 500;
                    return;
                };
                self.tab = Tab::Map3D;
                self.walk.probe = Default::default();
                self.walk.probe.before = Some(self.walk_cam_state());
                self.walk_toggle();
                self.st_check(self.walk.active && !self.walk.placed, "walk: mode on, marker not placed yet");
                // editing tools are off while walking: a walkable-brush press must not change the grid
                let h0 = hash_u32s(&self.doc.as_ref().unwrap().mcl().attr);
                self.tools.tool = Tool::Walk;
                self.tools.walk_blocked = true;
                let f = [start.0 as f32 + 0.5, start.1 as f32 + 0.5];
                self.on_press(ctx, f, Modifiers::NONE, false);
                self.on_hold(Some(f), Modifiers::NONE);
                self.on_release(Some(f));
                self.st_check(hash_u32s(&self.doc.as_ref().unwrap().mcl().attr) == h0 && self.press.is_none(), "walk: brush input is ignored while walking");
                // clicking a blocked cell must not place the marker
                let blocked = self.doc.as_ref().unwrap().mcl().attr.iter().position(|a| a & 1 != 0).map(|i| ((i / 256) as i32, (i % 256) as i32));
                if let Some(b) = blocked {
                    self.walk_click(b, walk::cell_centre(b), false);
                    self.st_check(!self.walk.placed && self.msg.1, "walk: a blocked cell does not take the marker");
                }
                self.walk_click(start, walk::cell_centre(start), false);
                self.st_check(self.walk.placed && self.walk.pos == walk::cell_centre(start), "walk: marker placed on the clicked cell");
                self.walk_click(goal, walk::cell_centre(goal), false);
                self.st_check(!self.walk.path.is_empty() && !self.msg.1, &format!("walk: route planned to {:?}: {}", goal, self.msg.0));
                self.walk.probe.goal = goal;
                self.walk.probe.start = self.walk.pos;
                self.st().wait = 2;
                self.st().step = 401;
            }
            401 => {
                self.walk.probe.frames += 1;
                self.walk_probe_tick();
                let p = self.walk.pos;
                let s = self.walk.probe.start;
                let moved = (p[0] - s[0]).hypot(p[1] - s[1]);
                if moved >= 400.0 || self.walk.path.is_empty() || self.walk.probe.frames > 1500 {
                    self.screenshot_canvas(ctx);
                    self.st().step = 402;
                }
            }
            402 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let path = self.st().out.join("selftest_walk.png");
                    let ok = std::fs::write(&path, &p).is_ok();
                    match png_stats(&p) {
                        Ok((w, h, colours, _, var)) => self.st_check(ok && w > 400 && h > 300 && colours > 30 && var > 0.03, &format!("walk shot {}x{} written {} ({} colours)", w, h, path.display(), colours)),
                        Err(e) => self.st_check(false, &format!("walk shot decode: {}", e)),
                    }
                    self.st().step = 403;
                }
            }
            403 => {
                self.walk.probe.frames += 1;
                self.walk_probe_tick();
                if !self.walk.path.is_empty() && self.walk.probe.frames < 3000 {
                    return;
                }
                let (g, p) = (walk::cell_centre(self.walk.probe.goal), self.walk.pos);
                self.st_check(self.walk.path.is_empty() && (g[0] - p[0]).hypot(g[1] - p[1]) < 1.0, &format!("walk: marker arrived at the goal cell ({:.0},{:.0}) vs ({:.0},{:.0}) after {} frames", p[0], p[1], g[0], g[1], self.walk.probe.frames));
                self.st_check(self.walk.probe.violations == 0, &format!("walk: marker never stood on a blocked cell ({} violations)", self.walk.probe.violations));
                let y = self.walk_marker().map_or(f32::NAN, |m| m[1]);
                let (t, s) = (self.cam.target, self.walk.settings.clone());
                self.st_check((t[0] - p[0]).abs() < 0.01 && (t[2] - p[1]).abs() < 0.01 && (t[1] - y - s.look_height).abs() < 0.01, "walk: camera is locked on the marker (target follows position and terrain height)");
                self.st_check(self.cam.dist >= s.min_dist && self.cam.dist <= s.max_dist && -self.cam.pitch >= s.min_elev_deg.to_radians() - 1e-4 && -self.cam.pitch <= s.max_elev_deg.to_radians() + 1e-4, "walk: camera zoom and pitch are inside the limits");
                self.st().step = 404;
            }
            404 => {
                // a blocked target is refused with a status message and no route
                let from = walk::cell_of(self.walk.pos[0], self.walk.pos[1]);
                let b = (from.0 + 4, from.1);
                let r = self.job(ctx, "map_set_blocked", json!({"rect": [b.0, b.1, b.0, b.1], "blocked": true}));
                self.st_check(r.is_ok(), "walk: test cell blocked through the tool");
                self.walk_click(b, walk::cell_centre(b), false);
                self.st_check(self.walk.path.is_empty() && self.msg.1 && self.msg.0.contains("unreachable"), &format!("walk: blocked target gives a status message: {}", self.msg.0));
                // keys against a wall: the marker stops in front of the blocked cell
                self.walk_click((b.0 - 3, b.1), walk::cell_centre((b.0 - 3, b.1)), true);
                for _ in 0..400 {
                    self.walk_advance([1.0, 0.0], 0.05);
                    self.walk_probe_tick();
                }
                let edge = b.0 as f32 * 100.0 - self.walk.settings.radius;
                self.st_check(self.walk.pos[0] <= edge + 0.1 && self.walk.pos[0] > edge - 120.0 && self.walk.probe.violations == 0, &format!("walk: WASD stops at the blocked cell (x {:.1} <= {:.1})", self.walk.pos[0], edge));
                // leaving restores the camera that was there before
                self.walk_leave();
                let (before, now) = (self.walk.probe.before.unwrap_or_default(), self.walk_cam_state());
                self.st_check(!self.walk.active && before.iter().zip(&now).all(|(a, b)| (a - b).abs() < 1e-3), "walk: leaving restores the editor camera");
                self.st().step = 500;
            }
            _ => self.st().step = 24,
        }
    }
}
