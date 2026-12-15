//! Self-test of the Scatter tool (steps 900..): a stroke through the real press / hold / release handlers on a map topped up to 6000 objects,
//! frame times during the stroke, ground contact, spacing, no pile-up on repeat, Shift erase, undo, map edge, screenshots (3D overview, slope
//! close-up, 2D, whole window) and the preset round trip.
use super::*;
use cabal_map::mcl::{decode_cp949, CELL, H_DIM};
use cabal_map::place::client_height;

#[derive(Default)]
pub struct State {
    cell: (i32, i32),
    settled: bool,
    path: Vec<[f32; 2]>,
    i: usize,
    last: Option<Instant>,
    base: Vec<f64>,
    stroke_t: Vec<f64>,
    n0: usize,
    depth0: usize,
    dab0: usize,
    preview_count: usize,
    thumbs_wait: u32,
}

fn mean_max(v: &[f64]) -> (f64, f64) {
    (v.iter().sum::<f64>() / v.len().max(1) as f64, v.iter().cloned().fold(0.0, f64::max))
}

fn dist_to_path(path: &[[f32; 2]], x: f32, z: f32) -> f32 {
    path.windows(2)
        .map(|s| {
            let (a, b) = (s[0], s[1]);
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let l2 = (dx * dx + dz * dz).max(1e-9);
            let t = (((x - a[0]) * dx + (z - a[1]) * dz) / l2).clamp(0.0, 1.0);
            (a[0] + t * dx - x).hypot(a[1] + t * dz - z)
        })
        .fold(f32::MAX, f32::min)
}

impl App {
    /// Steepest-but-walkable 14x14 cell window with a mean tilt near 20 degrees; falls back to the steepest one.
    fn scatter_slope_window(&self) -> (i32, i32) {
        let Some(doc) = self.doc.as_ref() else { return (128, 128) };
        let (sf, m) = (doc.surface(), doc.mcl());
        let mut best: Option<(f32, (i32, i32))> = None;
        let mut steepest: (f32, (i32, i32)) = (-1.0, (128, 128));
        for wx in (16..=226).step_by(8) {
            for wz in (16..=226).step_by(8) {
                let mut sum = 0.0;
                let mut blocked = 0;
                for x in wx..wx + 14 {
                    for z in wz..wz + 14 {
                        let (dx, dz) = (sf.at(x + 1, z) - sf.at(x, z), sf.at(x, z + 1) - sf.at(x, z));
                        sum += (dx.hypot(dz) / CELL).atan().to_degrees();
                        blocked += (m.aget(x, z) & 1) as i32;
                    }
                }
                let mean = sum / 196.0;
                let c = ((wx + 7) as i32, (wz + 7) as i32);
                if mean > steepest.0 {
                    steepest = (mean, c);
                }
                if blocked < 60 && (8.0..=40.0).contains(&mean) && best.map_or(true, |b| (mean - 20.0).abs() < (b.0 - 20.0).abs()) {
                    best = Some((mean, c));
                }
            }
        }
        println!("selftest: info scatter slope window {:?} (mean tilt {:.1} deg)", best.map_or(steepest.1, |b| b.1), best.map_or(steepest.0, |b| b.0));
        best.map_or(steepest.1, |b| b.1)
    }

    fn scatter_model_args(&self) -> Value {
        let items: Vec<Value> = self.scatter.palette.iter().map(|p| json!({"model": p.model, "weight": p.weight, "spacing": 60, "scale": [0.9, 1.2]})).collect();
        Value::Array(items)
    }

    fn scatter_stroke_sync(&mut self, ctx: &egui::Context, path: &[[f32; 2]], mods: Modifiers) {
        self.on_press(ctx, path[0], mods, false);
        for p in &path[1..] {
            self.on_hold(Some(*p), mods);
        }
        self.on_release(Some(path[path.len() - 1]));
    }

    fn scatter_line(c: (i32, i32), half: f32, step: f32) -> Vec<[f32; 2]> {
        let n = (2.0 * half / step) as usize;
        (0..=n).map(|k| [c.0 as f32 + 0.5 - half + k as f32 * step, c.1 as f32 + 0.5]).collect()
    }

    pub(super) fn scatter_selftest(&mut self, ctx: &egui::Context) {
        match self.st().step {
            900 => {
                // dialogs left over from the export steps would cover the screenshots
                self.export.result = None;
                self.export.dialog = None;
                let src = self.st().src.to_string_lossy().to_string();
                if self.job(ctx, "map_open", json!({"path": src, "force": true})).is_err() {
                    println!("selftest: info scatter steps skipped (map did not reopen)");
                    self.st().step = 950;
                    return;
                }
                // palette: the map's most used meshes
                let (models, n_ent) = {
                    let m = self.doc.as_ref().unwrap().mcl();
                    let mut count = vec![0usize; m.stuffs.len()];
                    for e in &m.entities {
                        if let Some(c) = usize::try_from(e.stuff).ok().and_then(|i| count.get_mut(i)) {
                            *c += 1;
                        }
                    }
                    let mut idx: Vec<usize> = (0..m.stuffs.len()).filter(|&i| decode_cp949(&m.stuffs[i].name).to_lowercase().ends_with(".ebm")).collect();
                    idx.sort_by_key(|&i| std::cmp::Reverse(count[i]));
                    (idx.into_iter().take(3).map(|i| (decode_cp949(&m.stuffs[i].name), (m.stuffs[i].vmin, m.stuffs[i].vmax))).collect::<Vec<_>>(), m.entities.len())
                };
                if models.is_empty() {
                    println!("selftest: info scatter steps skipped (the map has no .ebm models)");
                    self.st().step = 950;
                    return;
                }
                let sc = &mut self.scatter;
                sc.palette.clear();
                for (rel, b) in &models {
                    sc.add_model(rel, Some(*b));
                }
                for (it, w) in sc.palette.iter_mut().zip([5.0, 3.0, 2.0]) {
                    it.weight = w;
                    it.spacing = it.spacing.max(120.0);
                }
                if let Some(it) = sc.palette.get_mut(1) {
                    it.max_tilt = 20.0;
                }
                sc.radius_cells = 3.5;
                sc.density = 10.0;
                sc.seed = 1;
                sc.erase = false;
                sc.erase_all = false;
                sc.cluster_on = false;
                sc.log.dabs.clear();
                // top the map up to 6000 objects (fluidity is judged on a busy map)
                let mut n = n_ent;
                for round in 0..3 {
                    if n >= 6000 {
                        break;
                    }
                    let args = json!({"region": {"shape": "rect", "min": [0, 0], "max": [25600, 25600]}, "palette": self.scatter_model_args(), "density": (6000 - n) as f32 * 1.4 / 655.36 + 1.0, "seed": 90 + round});
                    let r = self.job(ctx, "map_scatter", args);
                    n = self.doc.as_ref().unwrap().mcl().entities.len();
                    self.st_check(r.is_ok(), &format!("AI map_scatter tops the map up: {:?} -> {} entities", r.as_ref().map(|t| t.lines().next().unwrap_or("").to_string()), n));
                }
                let cell = self.scatter_slope_window();
                self.st().sc.cell = cell;
                self.layers.grid = false;
                self.layers.blocks = false;
                self.layers.blocked = false;
                self.tab = Tab::Map3D;
                self.tools.tool = Tool::Scatter;
                self.st_camera((cell.0 as f32, cell.1 as f32), 2600.0, -48.0, 15.0);
                self.st().phase_frames = 0;
                self.st().quiet = 0;
                self.st().phase_t = Instant::now();
                self.st().step = 901;
            }
            901 => {
                if !self.st().sc.settled {
                    if !self.models_settled() {
                        return;
                    }
                    self.st().sc.settled = true;
                }
                // idle frames: the baseline the stroke frames are compared with
                let now = Instant::now();
                let s = &mut self.st().sc;
                if let Some(l) = s.last {
                    s.base.push(now.duration_since(l).as_secs_f64() * 1000.0);
                }
                s.last = Some(now);
                if s.base.len() >= 40 {
                    s.path = App::scatter_line(s.cell, 7.0, 0.35);
                    s.i = 0;
                    s.last = None;
                    self.st().step = 902;
                }
            }
            902 => {
                // one pointer sample per frame, like a mouse drag
                let now = Instant::now();
                let i = self.st().sc.i;
                if let Some(l) = self.st().sc.last {
                    let dt = now.duration_since(l).as_secs_f64() * 1000.0;
                    self.st().sc.stroke_t.push(dt);
                }
                self.st().sc.last = Some(now);
                let path = self.st().sc.path.clone();
                if i == 0 {
                    let (n0, depth0, dab0) = { let d = self.doc.as_ref().unwrap(); (d.mcl().entities.len(), d.ed().undo_depth().0, self.scatter.log.dabs.len()) };
                    let s = &mut self.st().sc;
                    (s.n0, s.depth0, s.dab0) = (n0, depth0, dab0);
                    self.on_press(ctx, path[0], Modifiers::NONE, false);
                } else if i < path.len() {
                    self.on_hold(Some(path[i]), Modifiers::NONE);
                } else {
                    self.on_release(Some(path[path.len() - 1]));
                    self.st().step = 903;
                    return;
                }
                self.st().sc.i += 1;
            }
            903 => self.scatter_checks(ctx),
            904 => {
                if self.models_settled() {
                    self.screenshot_canvas(ctx);
                    self.st().step = 905;
                }
            }
            905 => {
                let Ok(p) = self.shot_rx.try_recv() else { return };
                let ok = std::fs::write(self.st().out.join("selftest_scatter_3d.png"), &p).is_ok();
                self.st_check(ok, "scatter 3D overview screenshot written");
                match png_stats(&p) {
                    Ok((_, _, colours, _, var)) => self.st_check(colours > 20 && var > 0.02, &format!("scatter 3D overview has content ({colours} colours)")),
                    Err(e) => self.st_check(false, &format!("scatter screenshot decode: {e}")),
                }
                let cell = self.st().sc.cell;
                self.st_camera((cell.0 as f32 - 2.0, cell.1 as f32), 900.0, -42.0, 78.0);
                self.st().phase_frames = 0;
                self.st().quiet = 0;
                self.st().phase_t = Instant::now();
                self.st().step = 906;
            }
            906 => {
                if self.models_settled() {
                    self.screenshot_canvas(ctx);
                    self.st().step = 907;
                }
            }
            907 => {
                let Ok(p) = self.shot_rx.try_recv() else { return };
                let ok = std::fs::write(self.st().out.join("selftest_scatter_slope.png"), &p).is_ok();
                self.st_check(ok, "scatter slope close-up screenshot written");
                self.tab = Tab::Map2D;
                self.view.fit = true;
                self.st().wait = 12;
                self.st().step = 908;
            }
            908 => {
                self.screenshot_canvas(ctx);
                self.st().step = 909;
            }
            909 => {
                let Ok(p) = self.shot_rx.try_recv() else { return };
                let ok = std::fs::write(self.st().out.join("selftest_scatter_2d.png"), &p).is_ok();
                self.st_check(ok, "scatter 2D screenshot written");
                // whole window with the panel and its thumbnails
                self.tab = Tab::Map3D;
                let cell = self.st().sc.cell;
                self.st_camera((cell.0 as f32, cell.1 as f32), 2600.0, -48.0, 15.0);
                self.st().sc.thumbs_wait = 0;
                self.st().step = 910;
            }
            910 => {
                if self.st().sc.thumbs_wait == 0 {
                    // a long palette: the panel must stay usable and scroll
                    let extra: Vec<(String, ([f32; 3], [f32; 3]))> = {
                        let m = self.doc.as_ref().unwrap().mcl();
                        let mut count = vec![0usize; m.stuffs.len()];
                        for e in &m.entities {
                            if let Some(c) = usize::try_from(e.stuff).ok().and_then(|i| count.get_mut(i)) {
                                *c += 1;
                            }
                        }
                        let mut idx: Vec<usize> = (0..m.stuffs.len()).filter(|&i| decode_cp949(&m.stuffs[i].name).to_lowercase().ends_with(".ebm")).collect();
                        idx.sort_by_key(|&i| std::cmp::Reverse(count[i]));
                        idx.into_iter().skip(3).take(10).map(|i| (decode_cp949(&m.stuffs[i].name), (m.stuffs[i].vmin, m.stuffs[i].vmax))).collect()
                    };
                    for (rel, b) in &extra {
                        self.scatter.add_model(rel, Some(*b));
                    }
                    println!("selftest: info scatter palette for the window screenshot: {} models", self.scatter.palette.len());
                }
                self.st().sc.thumbs_wait += 1;
                let rels: Vec<String> = self.scatter.palette.iter().map(|p| p.model.clone()).collect();
                let ready = rels.iter().filter(|r| self.scatter_has_thumb(r)).count();
                if (ready < rels.len() || self.st().sc.thumbs_wait < 20) && self.st().sc.thumbs_wait < 400 {
                    return;
                }
                println!("selftest: info scatter palette thumbnails ready {}/{}", ready, rels.len());
                let tx = self.shot_tx.clone();
                ctx.request_screenshot(move |img| {
                    let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    let _ = tx.send(png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
                });
                self.st().step = 911;
            }
            911 => {
                let Ok(p) = self.shot_rx.try_recv() else { return };
                let ok = std::fs::write(self.st().out.join("selftest_scatter_window.png"), &p).is_ok();
                self.st_check(ok, "scatter window screenshot written");
                self.scatter_preset_roundtrip();
                self.scatter.pointer_override = None;
                self.tools.tool = Tool::Select;
                self.st().step = 950;
            }
            _ => self.st().step = 950,
        }
    }

    fn scatter_has_thumb(&mut self, rel: &str) -> bool {
        let Some(idx) = self.browser.index.clone() else { return false };
        let Some(e) = idx.find(rel) else { return false };
        let key = cabal_ebm::index::thumb_key(&idx.data_dir, e);
        matches!(self.browser.thumbs.as_mut().and_then(|t| t.get(&key)), Some(crate::thumbs::Thumb::Ready(_)))
    }

    fn scatter_preset_roundtrip(&mut self) {
        let before = self.scatter.palette.clone();
        let (r, d) = (self.scatter.radius_cells, self.scatter.density);
        let v = self.scatter.preset_json();
        self.scatter.presets.insert("selftest_tmp".into(), v);
        self.scatter.save_presets();
        let mut fresh = crate::scatter_ui::ScatterUi::default();
        fresh.load_presets();
        let got = fresh.presets.get("selftest_tmp").cloned();
        if let Some(v) = &got {
            fresh.apply_preset(v);
        }
        self.st_check(got.is_some() && fresh.palette == before && fresh.radius_cells == r && fresh.density == d, "scatter preset: saved to the config folder and loaded back unchanged");
        self.scatter.presets.remove("selftest_tmp");
        self.scatter.save_presets();
    }

    /// Everything that is checked on the document after the frame-driven stroke.
    fn scatter_checks(&mut self, ctx: &egui::Context) {
        let (n0, depth0, dab0, path) = { let s = &self.st().sc; (s.n0, s.depth0, s.dab0, s.path.clone()) };
        let (base, stroke_t) = { let s = &self.st().sc; (s.base.clone(), s.stroke_t.clone()) };
        let (bm, bx) = mean_max(&base);
        let (sm, sx) = mean_max(&stroke_t);
        let dabs: Vec<f64> = self.scatter.log.dabs[dab0..].iter().map(|d| d.0).collect();
        let (dm, dx) = mean_max(&dabs);
        let (total, depth1) = { let d = self.doc.as_ref().unwrap(); (d.mcl().entities.len(), d.ed().undo_depth().0) };
        let placed = total - n0;
        println!("selftest: info scatter stroke on a map of {} objects: {} dabs, plan + apply per dab mean {:.2} ms max {:.2} ms; frame time idle mean {:.1} ms max {:.1} ms, during the stroke mean {:.1} ms max {:.1} ms ({} frames)", n0, dabs.len(), dm, dx, bm, bx, sm, sx, stroke_t.len());
        let rest = if stroke_t.len() > 1 { &stroke_t[1..] } else { &stroke_t[..] };
        let (rm, rx) = mean_max(rest);
        let mut srt = rest.to_vec();
        srt.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p90 = srt.get(srt.len() * 9 / 10).copied().unwrap_or(0.0);
        let first: Vec<String> = stroke_t.iter().take(4).map(|t| format!("{t:.1}")).collect();
        println!("selftest: info scatter stroke frames: first four {} ms; after the first frame mean {:.1} ms p90 {:.1} ms max {:.1} ms", first.join(", "), rm, p90, rx);
        self.st_check(placed > 0, &format!("scatter stroke placed {placed} objects"));
        self.st_check(depth1 == (depth0 + 1).min(16), &format!("scatter stroke is one undo step ({depth0} -> {depth1})"));
        self.st_check(sm < bm * 3.0 + 25.0, &format!("scatter stroke stays fluid: mean frame {sm:.1} ms vs {bm:.1} ms idle"));

        // ground contact, region and spacing of the new objects
        let (mut off_ground, mut outside, mut close, mut off_map) = (0, 0, 0, 0);
        let min_sp = self.scatter.palette.iter().map(|p| p.spacing).fold(f32::MAX, f32::min);
        let radius = self.scatter.radius_cells * CELL;
        let world_path: Vec<[f32; 2]> = path.iter().map(|p| [p[0] * CELL, p[1] * CELL]).collect();
        {
            let doc = self.doc.as_ref().unwrap();
            let (m, sf) = (doc.mcl(), doc.surface());
            for (k, e) in m.entities[n0..].iter().enumerate() {
                let y = e.pos[1] + client_height(m, e.pos[0], e.pos[2]);
                if (y - sf.height(e.pos[0], e.pos[2])).abs() > 0.6 {
                    off_ground += 1;
                }
                if dist_to_path(&world_path, e.pos[0], e.pos[2]) > radius + 1.0 {
                    outside += 1;
                }
                if !(0.0..25600.0).contains(&e.pos[0]) || !(0.0..25600.0).contains(&e.pos[2]) {
                    off_map += 1;
                }
                let me = n0 + k;
                if m.entities.iter().enumerate().any(|(j, o)| j != me && (o.pos[0] - e.pos[0]).hypot(o.pos[2] - e.pos[2]) < min_sp - 0.01) {
                    close += 1;
                }
            }
            let _ = H_DIM;
        }
        self.st_check(off_ground == 0, &format!("scatter: every new object rests on the visual ground ({off_ground} of {placed} off by > 0.6)"));
        self.st_check(outside == 0 && off_map == 0, &format!("scatter: nothing outside the brush path or the map ({outside} / {off_map})"));
        self.st_check(close == 0, &format!("scatter: spacing {min_sp:.0} holds against every object on the map ({close} too close)"));

        // painting again: fills up to the density and stops
        for round in 0..2 {
            self.scatter.seed = 100 + round;
            let before = self.doc.as_ref().unwrap().mcl().entities.len();
            self.scatter_stroke_sync(ctx, &path, Modifiers::NONE);
            let after = self.doc.as_ref().unwrap().mcl().entities.len();
            println!("selftest: info scatter repeat pass {}: {} more objects (first pass {})", round + 1, after - before, placed);
        }
        let region = json!({"shape": "stroke", "points": world_path, "radius": radius});
        let dry = self.job(ctx, "map_scatter", json!({"region": region, "palette": self.scatter_model_args(), "density": self.scatter.density, "dry_run": true}));
        // the same planner as the tool, at the tool's own spacing: nothing meaningful is left to place
        println!("selftest: info scatter dry run after three passes: {:?}", dry.as_ref().map(|t| t.lines().nth(1).unwrap_or("").to_string()));
        let total3 = self.doc.as_ref().unwrap().mcl().entities.len();
        self.st_check(total3 - n0 <= placed * 2 + 4, &format!("scatter: repeated painting does not pile up ({placed} -> {} new objects after three passes)", total3 - n0));

        // Shift erases only palette models under the brush; one undo step; undo restores
        let (non_palette_before, in_path_before) = self.scatter_census(&world_path, radius);
        let (before_n, depth_b) = { let d = self.doc.as_ref().unwrap(); (d.mcl().entities.len(), d.ed().undo_depth().0) };
        self.scatter_stroke_sync(ctx, &path, Modifiers { shift: true, ..Modifiers::NONE });
        let (non_palette_after, in_path_after) = self.scatter_census(&world_path, radius);
        let (after_n, depth_a) = { let d = self.doc.as_ref().unwrap(); (d.mcl().entities.len(), d.ed().undo_depth().0) };
        self.st_check(non_palette_after == non_palette_before && in_path_after == 0 && after_n < before_n, &format!("scatter erase (Shift): palette models under the brush removed ({before_n} -> {after_n}), others untouched ({non_palette_before} -> {non_palette_after}), {in_path_before} -> {in_path_after} left in the path"));
        self.st_check(depth_a == (depth_b + 1).min(16), "scatter erase is one undo step");
        self.undo();
        self.st_check(self.doc.as_ref().unwrap().mcl().entities.len() == before_n, "scatter erase: undo restores the objects");

        // the map corner: nothing outside the map
        let corner = vec![[0.5f32, 0.5], [2.5, 0.5], [2.5, 2.5]];
        let n_before = self.doc.as_ref().unwrap().mcl().entities.len();
        self.scatter.seed = 7;
        self.scatter_stroke_sync(ctx, &corner, Modifiers::NONE);
        let inside = self.doc.as_ref().unwrap().mcl().entities[n_before..].iter().all(|e| (0.0..25600.0).contains(&e.pos[0]) && (0.0..25600.0).contains(&e.pos[2]));
        self.st_check(inside, "scatter at the map corner: every object inside the map");
        self.undo();

        // pointer parked over the slope window: ring, markers and count for the screenshots
        let cell = self.st().sc.cell;
        self.scatter.pointer_override = Some([(cell.0 as f32 + 17.0) * CELL, (cell.1 as f32 + 4.0) * CELL]);
        self.scatter.seed = 555;
        self.scatter.preview = None;
        self.scatter_tick();
        let pv = self.scatter.preview.as_ref().map(|p| (p.count, p.wanted));
        self.st_check(pv.is_some(), &format!("scatter preview computed ({:?})", pv));
        self.st().sc.preview_count = pv.map_or(0, |p| p.0);
        self.st().phase_frames = 0;
        self.st().quiet = 0;
        self.st().phase_t = Instant::now();
        self.st().step = 904;
    }

    /// (entities of other models in the whole map, palette-model entities within the brush path)
    fn scatter_census(&self, world_path: &[[f32; 2]], radius: f32) -> (usize, usize) {
        let m = self.doc.as_ref().unwrap().mcl();
        let pal: Vec<i32> = self.scatter.palette.iter().filter_map(|p| cabal_map::scatter::find_model(m, &p.model)).collect();
        let others = m.entities.iter().filter(|e| !pal.contains(&e.stuff)).count();
        let inside = m.entities.iter().filter(|e| pal.contains(&e.stuff) && dist_to_path(world_path, e.pos[0], e.pos[2]) <= radius).count();
        (others, inside)
    }
}
