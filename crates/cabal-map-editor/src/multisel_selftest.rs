//! Self-test steps (30..=32, run before the new-map step 21) for multi-selection: the same handlers the mouse and keyboard reach (press / hold / release, hotkey
//! commands, MCP jobs), then screenshots of a group selection with the gizmo, a rubber band and the panel.
use super::*;
use crate::multisel::BoxSel;
use crate::selection::SelMode;
use cabal_map::group::{self, GroupSpec, Snap, Tr};
use cabal_map::mcl::{Placed, CELL};
use eframe::egui::{pos2, vec2, Modifiers, Rect};

const SHOTS: [&str; 4] = ["multisel_3d", "multisel_box_3d", "multisel_2d", "multisel_window"];

/// The editor keeps 16 undo steps: a count at the cap stays there.
fn cap(n: usize) -> usize {
    n.min(16)
}

impl App {
    fn ms_st_depth(&self) -> usize {
        self.doc.as_ref().unwrap().ed().undo_depth().0
    }
    fn ms_st_ents(&self) -> Vec<Placed> {
        self.doc.as_ref().unwrap().mcl().entities.clone()
    }

    /// Up to `n` entities near the test entity, inside the map interior, nearest first.
    fn ms_st_pick(&mut self, n: usize) -> Vec<usize> {
        let eid = self.st().eid;
        let m = self.doc.as_ref().unwrap().mcl();
        let Some(c) = m.entities.get(eid).map(|e| e.pos) else { return Vec::new() };
        let mut v: Vec<(f32, usize)> = m
            .entities
            .iter()
            .enumerate()
            .filter(|(_, e)| e.pos[0] > 2000.0 && e.pos[2] > 2000.0 && e.pos[0] < 23600.0 && e.pos[2] < 23600.0)
            .map(|(i, e)| ((e.pos[0] - c[0]).powi(2) + (e.pos[2] - c[2]).powi(2), i))
            .collect();
        v.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        v.into_iter().take(n).map(|x| x.1).collect()
    }

    fn ms_st_click(&mut self, ctx: &egui::Context, id: usize, mods: Modifiers) {
        let p = self.doc.as_ref().unwrap().mcl().entities[id].pos;
        let c = [p[0] / CELL, p[2] / CELL];
        self.pick_override = Some(Some(id));
        self.on_press(ctx, c, mods, false);
        self.on_release(Some(c));
        self.pick_override = None;
    }

    fn ms_st_set(&mut self, ids: &[usize]) {
        self.ms.sel.apply(SelMode::Replace, ids);
        self.selected = self.ms.sel.primary();
    }

    fn ms_st_logic(&mut self, ctx: &egui::Context) {
        self.tools.tool = Tool::Select;
        self.tab = Tab::Map2D;
        self.allow_ai = true;
        let ids = self.ms_st_pick(10);
        if ids.len() < 6 {
            // a generated or sparse map has nothing to group-select: not a failure
            println!("selftest: info multi-select skipped (only {} usable entities)", ids.len());
            self.st().step = 400;
            return;
        }
        let ids = ids.to_vec();
        // click, Shift+click adds, Ctrl+click toggles
        self.ms_st_click(ctx, ids[0], Modifiers::NONE);
        self.st_check(self.ms.sel.ids() == vec![ids[0]] && self.selected == Some(ids[0]), "click selects one entity");
        self.ms_st_click(ctx, ids[1], Modifiers::SHIFT);
        self.ms_st_click(ctx, ids[2], Modifiers::SHIFT);
        let mut want = vec![ids[0], ids[1], ids[2]];
        want.sort();
        self.st_check(self.ms.sel.ids() == want && self.selected == Some(ids[2]), &format!("Shift+click adds: {:?}", self.ms.sel.ids()));
        self.ms_st_click(ctx, ids[1], Modifiers::CTRL);
        self.st_check(!self.ms.sel.contains(ids[1]) && self.ms.sel.len() == 2, "Ctrl+click toggles an entity off");
        self.ms_st_click(ctx, ids[1], Modifiers::CTRL);
        self.st_check(self.ms.sel.len() == 3, "Ctrl+click toggles it back on");

        // 2D box select: press on empty ground, drag, release
        let m = self.doc.as_ref().unwrap().mcl();
        let cells: Vec<[f32; 2]> = ids[..4].iter().map(|&i| [m.entities[i].pos[0] / CELL, m.entities[i].pos[2] / CELL]).collect();
        let (x0, x1) = (cells.iter().map(|c| c[0]).fold(f32::MAX, f32::min) - 0.5, cells.iter().map(|c| c[0]).fold(f32::MIN, f32::max) + 0.5);
        let (z0, z1) = (cells.iter().map(|c| c[1]).fold(f32::MAX, f32::min) - 0.5, cells.iter().map(|c| c[1]).fold(f32::MIN, f32::max) + 0.5);
        let expect: Vec<usize> = (0..m.entities.len()).filter(|&i| (x0..=x1).contains(&(m.entities[i].pos[0] / CELL)) && (z0..=z1).contains(&(m.entities[i].pos[2] / CELL))).collect();
        self.pick_override = Some(None);
        self.on_press(ctx, [x0, z0], Modifiers::NONE, false);
        self.on_hold(Some([x1, z1]), Modifiers::NONE);
        self.on_release(Some([x1, z1]));
        self.st_check(self.ms.sel.ids() == expect && !expect.is_empty() && ids[..4].iter().all(|i| expect.contains(i)), &format!("2D box select picks the {} entities in the cell rectangle", expect.len()));
        // a plain click on empty ground clears; Shift keeps
        self.pick_override = Some(None);
        self.on_press(ctx, [x0, z0], Modifiers::SHIFT, false);
        self.on_release(Some([x0, z0]));
        self.st_check(self.ms.sel.len() == expect.len(), "Shift+click on empty ground keeps the selection");
        self.pick_override = Some(None);
        self.on_press(ctx, [x0, z0], Modifiers::NONE, false);
        self.on_release(Some([x0, z0]));
        self.st_check(self.ms.sel.is_empty() && self.selected.is_none(), "click on empty ground clears the selection");

        // 3D box select with the real camera matrices
        self.tab = Tab::Map3D;
        let mid = [(x0 + x1) / 2.0, (z0 + z1) / 2.0];
        self.st_camera((mid[0], mid[1]), 3500.0, -50.0, 20.0);
        let vp = if self.vp3d.width() > 10.0 { self.vp3d } else { Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0)) };
        let rows = self.cam.rows(vp.width() / vp.height().max(1.0));
        let hits = self.ms_box_hits_3d(&rows, vp, [vp.left(), vp.top(), vp.right(), vp.bottom()]);
        let m = self.doc.as_ref().unwrap().mcl();
        let centre_in = |i: usize| {
            let e = &m.entities[i];
            let g = crate::doc::ground_height(m, e.pos[0], e.pos[2]);
            crate::view3d::project(&rows, vp, [e.pos[0], e.pos[1] + g, e.pos[2]]).map_or(false, |p| vp.contains(p))
        };
        self.st_check(!hits.is_empty() && hits.iter().filter(|&&i| centre_in(i)).count() > 0, &format!("3D box over the whole view hits {} entities", hits.len()));
        let half = self.ms_box_hits_3d(&rows, vp, [vp.left(), vp.top(), vp.left() + 1.0, vp.top() + 1.0]);
        self.st_check(half.len() < hits.len(), &format!("a tiny 3D box hits fewer ({} < {})", half.len(), hits.len()));
        self.ms.ptr3d = Some(vp.center());
        self.ms_begin_box([0.0, 0.0], SelMode::Replace);
        self.st_check(self.ms.boxsel.as_ref().map_or(false, |b| b.space3d), "3D press on empty space starts a screen-space box");
        self.ms.boxsel.as_mut().unwrap().moved = true;
        let b = self.ms.boxsel.take().unwrap();
        self.ms_finish_box(b.mode, Some(hits.clone()));
        self.st_check(self.ms.sel.ids() == hits, "3D box result becomes the selection");

        // group edits: one undo step each
        self.ms_st_set(&ids[..4]);
        let before = self.ms_st_ents();
        let d0 = self.ms_st_depth();
        let spec = GroupSpec { translate: [200.0, 0.0, 100.0], ..self.ms_spec() };
        self.ms_apply_spec(spec, "move");
        let after = self.ms_st_ents();
        let moved_ok = ids[..4].iter().all(|&i| (after[i].pos[0] - before[i].pos[0] - 200.0).abs() < 0.01 && (after[i].pos[2] - before[i].pos[2] - 100.0).abs() < 0.01);
        self.st_check(moved_ok && self.ms_st_depth() == cap(d0 + 1), "group move = one undo step");
        let spec = GroupSpec { yaw_deg: 30.0, ..self.ms_spec() };
        self.ms_apply_spec(spec, "rotate");
        let spec = GroupSpec { yaw_deg: -30.0, ..self.ms_spec() };
        self.ms_apply_spec(spec, "rotate");
        let back = self.ms_st_ents();
        let round = ids[..4].iter().all(|&i| (0..3).all(|k| (back[i].pos[k] - after[i].pos[k]).abs() < 0.05) && (0..4).all(|k| (back[i].rot[k] - after[i].rot[k]).abs() < 1e-4));
        self.st_check(round && self.ms_st_depth() == cap(d0 + 3), "rotate +30 then -30 restores positions and rotations");
        let spec = GroupSpec { scale: 1.5, ..self.ms_spec() };
        self.ms_apply_spec(spec, "scale");
        let sc = self.ms_st_ents();
        self.st_check(ids[..4].iter().all(|&i| (sc[i].scale[0] - back[i].scale[0] * 1.5).abs() < 1e-5), "group scale multiplies every scale");
        self.undo();
        self.st_check(self.ms.sel.len() == 4 && self.ms_st_ents()[ids[0]].scale == back[ids[0]].scale, "undo keeps the selection when the entity count is unchanged");

        // a group drag on the ground is one undo step
        let d1 = self.ms_st_depth();
        let p = self.ms_st_ents()[ids[0]].pos;
        let c = [p[0] / CELL, p[2] / CELL];
        self.pick_override = Some(Some(ids[0]));
        self.on_press(ctx, c, Modifiers::NONE, false);
        for k in 1..=6 {
            self.on_hold(Some([c[0] + k as f32 * 0.5, c[1] + k as f32 * 0.25]), Modifiers::NONE);
        }
        self.on_release(Some([c[0] + 3.0, c[1] + 1.5]));
        let dr = self.ms_st_ents();
        self.st_check(self.ms_st_depth() == cap(d1 + 1) && (dr[ids[0]].pos[0] - p[0] - 300.0).abs() < 0.5 && (dr[ids[3]].pos[2] - back[ids[3]].pos[2] - 150.0).abs() < 0.5 && self.ms.sel.len() == 4, &format!("dragging the group = one undo step (depth {} -> {})", d1, self.ms_st_depth()));

        // a single undo restores everything the drag did (the undo stack is capped, so counting steps is not enough)
        self.undo();
        self.st_check(self.ms_st_ents() == back, "one undo reverts the whole drag");
        self.redo();
        self.ms_st_set(&ids[..4]);

        // nudge: a burst of arrow presses is one step
        let d2 = self.ms_st_depth();
        for _ in 0..5 {
            self.ms_nudge([100.0, 0.0, 0.0]);
        }
        self.ms_close_nudge();
        let nudged = self.ms_st_ents();
        self.undo();
        self.st_check(self.ms_st_ents() == dr, "one undo reverts the whole nudge burst");
        self.redo();
        self.st_check(self.ms_st_ents() == nudged, "redo re-applies the nudge burst");
        self.ms_st_set(&ids[..4]);
        self.st_check(self.ms_st_depth() == cap(d2 + 1) && (self.ms_st_ents()[ids[1]].pos[0] - dr[ids[1]].pos[0] - 500.0).abs() < 0.01, "5 nudges in a burst = one undo step");

        // snap to ground
        self.ms_set_height(500.0);
        self.ms.snap = Snap::Origin;
        self.ms_snap_ground();
        let s = self.ms_st_ents();
        self.st_check(ids[..4].iter().all(|&i| s[i].pos[1] == 0.0), "snap (origin) sets the relative Y to 0");
        self.ms_set_height(500.0);
        self.ms.snap = Snap::Bottom;
        self.ms_snap_ground();
        let s = self.ms_st_ents();
        let m = self.doc.as_ref().unwrap().mcl();
        self.st_check(ids[..4].iter().all(|&i| (s[i].pos[1] + group::bottom_offset(m, s[i].stuff, s[i].rot, s[i].scale)).abs() < 0.01), "snap (bounds bottom) lifts the lowest box corner onto the ground");

        // duplicate / delete / copy / paste
        let n0 = self.ms_st_ents().len();
        let d3 = self.ms_st_depth();
        self.ms_duplicate();
        self.st_check(self.ms_st_ents().len() == n0 + 4 && self.ms.sel.ids() == (n0..n0 + 4).collect::<Vec<_>>() && self.ms_st_depth() == cap(d3 + 1), "duplicate adds copies, selects them, one undo step");
        self.ms_delete();
        self.st_check(self.ms_st_ents().len() == n0 && self.ms.sel.is_empty() && self.ms_st_depth() == cap(d3 + 2), "delete removes the group in one step; ids of the others are unchanged");
        self.undo();
        self.st_check(self.ms_st_ents().len() == n0 + 4 && self.ms.sel.is_empty(), "undo of a delete restores the entities");
        self.undo();
        self.undo();
        let mut three = ids[..3].to_vec();
        three.sort();
        let ids3 = three;
        self.ms_st_set(&ids3);
        let src = self.ms_st_ents();
        self.ms_copy(ctx, false);
        let text = self.ms.clip_text.clone().unwrap_or_default();
        self.st_check(text.contains("cabal-map-editor/entities"), "copy writes the tagged JSON clipboard text");
        self.ms_paste(&text, false);
        let pasted = self.ms_st_ents();
        let new = self.ms.sel.ids();
        let layout_ok = new.len() == 3 && (1..3).all(|k| (0..3).all(|a| ((pasted[new[k]].pos[a] - pasted[new[0]].pos[a]) - (src[ids3[k]].pos[a] - src[ids3[0]].pos[a])).abs() < 0.05));
        self.st_check(pasted.len() == src.len() + 3 && layout_ok, "paste keeps the relative layout and heights");
        let (stuffs, ents) = (self.doc.as_ref().unwrap().mcl().stuffs.len(), pasted.len());
        self.ms_paste("just some text", false);
        self.st_check(self.ms_st_ents().len() == ents && self.msg.1, &format!("pasting foreign clipboard text is refused: {}", self.msg.0));
        self.ms_paste(&text, true);
        self.st_check(self.doc.as_ref().unwrap().mcl().stuffs.len() == stuffs && self.ms_st_ents().len() == ents + 3, "paste in place reuses the model table entries");
        let n1 = self.ms_st_ents().len();
        self.ms_copy(ctx, true);
        self.st_check(self.ms_st_ents().len() == n1 - 3, "cut removes the entities");

        // select all / invert / same model / name pattern respect the layer switch
        self.ms_select_all();
        let all = self.ms.sel.len();
        self.layers.entities = false;
        self.ms_select_all();
        let none = self.ms.sel.len();
        self.layers.entities = true;
        self.st_check(all == self.ms_st_ents().len() && none == 0, "Ctrl+A selects all visible entities (none while the layer is hidden)");
        self.ms_st_set(&ids[..1]);
        self.ms_select_same_model();
        let same = self.ms.sel.len();
        let stuff0 = self.ms_st_ents()[ids[0]].stuff;
        let expect_same = self.ms_st_ents().iter().filter(|e| e.stuff == stuff0).count();
        self.st_check(same == expect_same, &format!("select same model: {} of this model", same));
        self.ms_invert();
        self.st_check(self.ms.sel.len() == self.ms_st_ents().len() - same, "invert selection");
        self.ms.pattern = "*".into();
        self.ms_select_pattern(SelMode::Replace);
        self.st_check(self.ms.sel.len() == self.ms_st_ents().len(), "name pattern * selects everything");

        // cost of whole-map selections (informational)
        let t = Instant::now();
        self.ms_select_all();
        let t_sel = t.elapsed();
        let mut top = Vec::new();
        let t = Instant::now();
        self.ms_overlay_lines(self.doc.as_ref().unwrap().mcl(), &mut top);
        let t_lines = t.elapsed();
        let n_all = self.ms.sel.len();
        let all_ids = self.ms.sel.ids();
        let t = Instant::now();
        let r = self.doc.as_mut().unwrap().ed_mut().group_edit(&all_ids, &GroupSpec { translate: [0.0, 1.0, 0.0], ..Default::default() });
        let t_edit = t.elapsed();
        let _ = self.doc.as_mut().unwrap().ed_mut().undo();
        self.st_check(r.is_ok(), &format!("transform of every entity succeeds: {:?}", r.as_ref().map(|x| x.changed).map_err(|e| e.0.clone())));
        println!("selftest: info BENCH multi-select of {} entities: select all {:.2} ms, outline lines {:.2} ms ({} verts), batch transform incl. undo snapshot {:.2} ms", n_all, t_sel.as_secs_f64() * 1000.0, t_lines.as_secs_f64() * 1000.0, top.len(), t_edit.as_secs_f64() * 1000.0);
        self.ms_st_set(&ids[..3]);

        // MCP: map_select (list in, selection out), batch transform and delete as single steps
        let r = self.job(ctx, "map_select", json!({"entities": [ids[0], ids[1], ids[2]]}));
        self.st_check(r.as_ref().map_or(false, |t| t.starts_with("3 entities selected")) && self.ms.sel.len() == 3, &format!("map_select with a list: {:?}", r));
        let r = self.job(ctx, "map_select", json!({}));
        self.st_check(r.as_ref().map_or(false, |t| t.starts_with("3 entities selected")), "map_select without arguments returns the current selection");
        let d4 = self.ms_st_depth();
        let r = self.job(ctx, "map_transform_entities", json!({"ids": [ids[0], ids[1], ids[2]], "yaw": 10.0, "translate": [50.0, 0.0, 0.0]}));
        self.st_check(r.is_ok() && self.ms_st_depth() == cap(d4 + 1) && self.ms.sel.len() == 3, &format!("map_transform_entities through the editor: {:?}", r.map(|t| t.lines().next().unwrap_or("").to_string())));
        let r = self.job(ctx, "map_delete_entities", json!({"ids": [ids[0], ids[1]]}));
        self.st_check(r.is_ok() && self.ms.sel.is_empty() && self.ms_st_depth() == cap(d4 + 2), "map_delete_entities clears the editor selection (ids shifted)");
        let _ = Tr::of(&self.ms_st_ents()[0]);

        // screenshots: a group with the gizmo, with a rubber band, in 2D, and the whole window with the panel
        let near = self.ms_st_pick(12);
        self.ms_st_set(&near);
        self.st().step = 31;
        self.ms_st_shot_setup(0);
    }

    fn ms_st_shot_setup(&mut self, i: usize) {
        self.tools.tool = Tool::Select;
        let c = self.ms_pivot_world().unwrap_or([12800.0, 0.0, 12800.0]);
        self.ms.boxsel = None;
        match i {
            0 | 1 | 3 => {
                self.tab = Tab::Map3D;
                self.st_camera((c[0] / CELL - 0.5, c[2] / CELL - 0.5), 3800.0, -45.0, 25.0);
                if i == 1 {
                    let vp = if self.vp3d.width() > 10.0 { self.vp3d } else { Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 600.0)) };
                    self.ms.boxsel = Some(BoxSel { space3d: true, start: [vp.left() + vp.width() * 0.62, vp.top() + vp.height() * 0.12], cur: [vp.left() + vp.width() * 0.93, vp.top() + vp.height() * 0.45], mode: SelMode::Replace, moved: true });
                }
                if i == 3 {
                    self.right = RightTab::Entities;
                }
            }
            _ => {
                self.tab = Tab::Map2D;
                self.layers.ground2d = true;
                self.focus(cabal_map::edit::Rect::new(((c[0] / CELL) as i32 - 24).max(0), ((c[2] / CELL) as i32 - 18).max(0), ((c[0] / CELL) as i32 + 24).min(255), ((c[2] / CELL) as i32 + 18).min(255)));
                self.ms.boxsel = Some(BoxSel { space3d: false, start: [c[0] / CELL - 14.0, c[2] / CELL - 9.0], cur: [c[0] / CELL + 15.0, c[2] / CELL + 8.0], mode: SelMode::Replace, moved: true });
            }
        }
        self.st().phase_frames = 0;
        self.st().quiet = 0;
        self.st().phase_t = Instant::now();
        self.st().wait = 3;
    }

    pub(super) fn ms_selftest(&mut self, ctx: &egui::Context) {
        let step = self.st().step;
        match step {
            30 => self.ms_st_logic(ctx),
            31 => {
                if !self.models_settled() {
                    return;
                }
                if self.st().shot_i_ms == 3 {
                    let tx = self.shot_tx.clone();
                    ctx.request_screenshot(move |img| {
                        let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                        let _ = tx.send(png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
                    });
                } else {
                    self.screenshot_canvas(ctx);
                }
                self.st().step = 32;
            }
            32 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let i = self.st().shot_i_ms;
                    let path = self.st().out.join(format!("{}.png", SHOTS[i]));
                    let ok = std::fs::write(&path, &p).is_ok();
                    match png_stats(&p) {
                        Ok((w, h, colours, _, var)) => self.st_check(ok && colours > 30 && var > 0.03, &format!("multi-select shot '{}' {}x{} written ({} colours)", SHOTS[i], w, h, colours)),
                        Err(e) => self.st_check(false, &format!("multi-select shot decode: {}", e)),
                    }
                    self.st().shot_i_ms += 1;
                    if i + 1 < SHOTS.len() {
                        self.ms_st_shot_setup(i + 1);
                        self.st().step = 31;
                    } else {
                        self.ms.boxsel = None;
                        self.st().step = 400;
                    }
                }
            }
            _ => self.st().step = 16,
        }
    }
}
