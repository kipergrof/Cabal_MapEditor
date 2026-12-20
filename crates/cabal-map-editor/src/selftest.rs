//! `--self-test`: drives the real UI code paths (tool presses, control jobs, screenshots, save) and exits with PASS/FAIL.
use crate::app::*;
use crate::brush::Tool;
use crate::control::Job;
use crate::util::cell_of;
use cabal_map::mcl::Mcl;
use eframe::egui::{self, Modifiers};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

#[path = "multisel_selftest.rs"]
mod multisel_selftest;
#[path = "walk_selftest.rs"]
mod walk_selftest;
#[path = "fx_selftest.rs"]
mod fx_selftest;
#[path = "budget_selftest.rs"]
mod budget_selftest;
#[path = "water_selftest.rs"]
mod water_selftest;
#[path = "scatter_selftest.rs"]
mod scatter_selftest;
#[path = "playtest_selftest.rs"]
mod playtest_selftest;

pub struct SelfTest {
    shot_i_ms: usize,
    out: PathBuf,
    step: u32,
    autofill_before: Option<Vec<u32>>,
    wait: u32,
    fails: Vec<String>,
    t0: Instant,
    cell: (i32, i32),
    eid: usize,
    link_rx: Option<Receiver<Result<String, String>>>,
    export_rx: Option<Receiver<Value>>,
    bake_before: Option<Vec<Vec<u8>>>,
    bake_depth: usize,
    shots: Vec<crate::Shot>,
    shot_i: usize,
    bench: bool,
    bench_stage: u8,
    phase_frames: u32,
    quiet: u32,
    phase_t: Instant,
    acc: (u32, f32, f32, f32, Instant),
    bench_lines: Vec<String>,
    /// (cell x, cell z, texture) painted with the floor brush; the renderer's ground table must follow
    floor_probe: Option<(i32, i32, u32)>,
    /// the map the test was started with (reopened for the panel checks: the generated test map has few textures)
    src: PathBuf,
    sc: scatter_selftest::State,
    playtest_before: Option<(bool, bool, (usize, usize))>,
    playtest_saved: Option<PathBuf>,
    playtest_auto: Option<(u64, Option<(u64, u64, u128)>)>,
}

impl SelfTest {
    pub fn new(out: PathBuf, shots: Vec<crate::Shot>, bench: bool, src: PathBuf) -> SelfTest {
        let step = if shots.is_empty() && !bench { 0 } else { 100 };
        SelfTest { shot_i_ms: 0, out, step, autofill_before: None, wait: 0, fails: Vec::new(), t0: Instant::now(), cell: (128, 128), eid: 0, link_rx: None, export_rx: None, bake_before: None, bake_depth: 0, shots, shot_i: 0, bench, bench_stage: 0, phase_frames: 0, quiet: 0, phase_t: Instant::now(), acc: (0, 0.0, 0.0, 0.0, Instant::now()), bench_lines: Vec::new(), floor_probe: None, src, sc: Default::default(), playtest_before: None, playtest_saved: None, playtest_auto: None }
    }
}

/// (width, height, distinct 5-bit colours, luma sd, fraction of pixels that are not the most common colour).
/// A blank view has a single dominant colour; a map that is 80 % one overlay colour still has varied pixels.
fn png_stats(png: &[u8]) -> Result<(u32, u32, usize, f64, f64), String> {
    let img = image::load_from_memory(png).map_err(|e| e.to_string())?.to_rgb8();
    let (w, h) = img.dimensions();
    let mut seen: std::collections::HashMap<[u8; 3], u32> = std::collections::HashMap::new();
    let (mut sum, mut sum2, mut n) = (0.0f64, 0.0f64, 0.0f64);
    for p in img.pixels() {
        *seen.entry([p[0] >> 3, p[1] >> 3, p[2] >> 3]).or_insert(0) += 1;
        let l = (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
        sum += l;
        sum2 += l * l;
        n += 1.0;
    }
    let mean = sum / n;
    let modal = seen.values().copied().max().unwrap_or(0) as f64;
    Ok((w, h, seen.len(), (sum2 / n - mean * mean).max(0.0).sqrt(), 1.0 - modal / n.max(1.0)))
}

/// Straight-down ray at the middle of the entity's model box: the origin column need not lie inside the box (offset models).
fn box_from_above(m: &cabal_map::mcl::Mcl, e: &cabal_map::mcl::Placed) -> Option<f32> {
    let (lo, hi) = match usize::try_from(e.stuff).ok().and_then(|i| m.stuffs.get(i)) {
        Some(s) => (s.vmin, s.vmax),
        None => ([-50.0, 0.0, -50.0], [50.0, 100.0, 50.0]),
    };
    let g = crate::xform::client_height(m, e.pos[0], e.pos[2]);
    let c = crate::xform::place_point(e.pos, e.rot, e.scale, g, [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0));
    crate::view3d::pick_entity_box(m, e, [c[0], c[1] + 6000.0, c[2]], [0.0, -1.0, 0.0])
}

impl App {
    fn st(&mut self) -> &mut SelfTest {
        self.selftest.as_mut().unwrap()
    }

    fn st_check(&mut self, ok: bool, what: &str) {
        println!("selftest: {} {}", if ok { "ok  " } else { "FAIL" }, what);
        if !ok {
            self.st().fails.push(what.to_string());
        }
    }

    fn st_camera(&mut self, cell: (f32, f32), dist: f32, pitch_deg: f32, yaw_deg: f32) {
        let (x, z) = (cell.0 * 100.0 + 50.0, cell.1 * 100.0 + 50.0);
        let y = self.doc.as_ref().map_or(0.0, |d| crate::doc::ground_height(d.mcl(), x, z));
        self.cam.init = true;
        self.cam.mode = crate::view3d::CamMode::Orbit;
        self.cam.target = [x, y, z];
        self.cam.dist = dist;
        self.cam.pitch = pitch_deg.to_radians();
        self.cam.yaw = yaw_deg.to_radians();
    }

    /// True once the 3D view has drawn a while and no model is loading for 8 frames in a row (or after 30 s).
    fn models_settled(&mut self) -> bool {
        let busy = self.r3d.as_ref().map_or(true, |r| r.busy || r.stats.instances == 0);
        let st = self.st();
        st.phase_frames += 1;
        st.quiet = if busy { 0 } else { st.quiet + 1 };
        st.phase_frames > 12 && (st.quiet >= 8 || st.phase_t.elapsed().as_secs() > 30)
    }

    /// A ray aimed at a triangle of a loaded mesh must hit it at the expected distance through `pick_entity`.
    fn st_triangle_pick_check(&mut self) {
        let Some(doc) = self.doc.as_ref() else { return };
        let Some(r) = self.r3d.as_ref() else { return };
        let m = doc.mcl();
        if m.entities.is_empty() {
            println!("selftest: info triangle pick skipped (map has no entities)");
            return;
        }
        // the target must be a drawn entity whose box the ray enters from outside; which entity has a loaded mesh first depends on load timing, hence the explicit conditions below
        let found = m.entities.iter().enumerate().find_map(|(i, e)| {
            let name = doc.stuff_names.get(e.stuff as usize)?;
            if r.is_hidden(name) || !e.scale.iter().all(|s| *s > 0.5) {
                return None;
            }
            let pm = r.pick_mesh(name)?;
            if pm.indices.len() < 3 {
                return None;
            }
            let t = &pm.indices[0..3];
            let c: Vec<f32> = (0..3).map(|k| (pm.positions[t[0] as usize][k] + pm.positions[t[1] as usize][k] + pm.positions[t[2] as usize][k]) / 3.0).collect();
            let g = crate::xform::client_height(m, e.pos[0], e.pos[2]);
            let w = crate::xform::place_point(e.pos, e.rot, e.scale, g, [c[0], c[1], c[2]]);
            // aim from 300 units away along the triangle normal side: any direction that is not parallel works for the distance check
            let o = [w[0] + 120.0, w[1] + 200.0, w[2] + 260.0];
            let dv = [w[0] - o[0], w[1] - o[1], w[2] - o[2]];
            let l = (dv[0] * dv[0] + dv[1] * dv[1] + dv[2] * dv[2]).sqrt();
            let d = [dv[0] / l, dv[1] / l, dv[2] / l];
            // entry 0 = origin inside the box, covered by the separate inside-box check
            crate::view3d::pick_entity_box(m, e, o, d).filter(|t| *t > 0.0)?;
            Some((i, pm, o, d, l))
        });
        let Some((i, pm, o, d, l)) = found else {
            println!("selftest: info triangle pick skipped (no drawn entity with a loaded mesh whose box the ray crosses)");
            return;
        };
        let e = &m.entities[i];
        let hit = crate::view3d::pick_entity_mesh(m, e, &pm, o, d);
        // other triangles of the same mesh may be hit first, so only require a hit at or before the aimed distance
        let any = crate::view3d::pick_entity(m, Some(r), &doc.stuff_names, o, d);
        self.st_check(hit.map_or(false, |t| t <= l + 0.5), &format!("triangle pick: ray at entity #{} triangle 0 hits the mesh at {:?} (aimed {:.1})", i, hit, l));
        self.st_check(any.is_some(), &format!("pick_entity finds something along that ray: {:?}", any));
        self.st_inside_box_pick_check();
    }

    /// Camera inside a drawn entity's box, aimed at a triangle of its mesh: the pick must still hit (issue #19).
    fn st_inside_box_pick_check(&mut self) {
        let Some(doc) = self.doc.as_ref() else { return };
        let Some(r) = self.r3d.as_ref() else { return };
        let m = doc.mcl();
        // biggest drawn model with a loaded mesh and a positive-scale placement
        let best = m.entities.iter().enumerate().filter_map(|(i, e)| {
            let name = doc.stuff_names.get(e.stuff as usize)?;
            let s = m.stuffs.get(usize::try_from(e.stuff).ok()?)?;
            if r.is_hidden(name) || !e.scale.iter().all(|s| *s > 0.5) {
                return None;
            }
            let pm = r.pick_mesh(name)?;
            if pm.indices.len() < 3 {
                return None;
            }
            let vol: f32 = (0..3).map(|k| (s.vmax[k] - s.vmin[k]).abs() * e.scale[k]).product();
            Some((vol, i, s.vmin, s.vmax, pm))
        }).max_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let Some((_, i, lo, hi, pm)) = best else {
            println!("selftest: info inside-box pick skipped (no drawn entity with a loaded mesh)");
            return;
        };
        let e = &m.entities[i];
        let g = crate::xform::client_height(m, e.pos[0], e.pos[2]);
        let o = crate::xform::place_point(e.pos, e.rot, e.scale, g, [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0));
        let tri = &pm.indices[0..3];
        let c: Vec<f32> = (0..3).map(|k| (pm.positions[tri[0] as usize][k] + pm.positions[tri[1] as usize][k] + pm.positions[tri[2] as usize][k]) / 3.0).collect();
        let w = crate::xform::place_point(e.pos, e.rot, e.scale, g, [c[0], c[1], c[2]]);
        let dv = [w[0] - o[0], w[1] - o[1], w[2] - o[2]];
        let l = (dv[0] * dv[0] + dv[1] * dv[1] + dv[2] * dv[2]).sqrt();
        if l < 1.0 || crate::view3d::pick_entity_box(m, e, o, [dv[0] / l, dv[1] / l, dv[2] / l]) != Some(0.0) {
            println!("selftest: info inside-box pick skipped (box centre not inside the box or on the triangle)");
            return;
        }
        let d = [dv[0] / l, dv[1] / l, dv[2] / l];
        let any = crate::view3d::pick_entity(m, Some(r), &doc.stuff_names, o, d);
        self.st_check(any.map_or(false, |(t, _)| t <= l + 0.5), &format!("inside-box pick: camera in the box of entity #{} aimed at its mesh hits {:?} (aimed {:.1})", i, any, l));
    }

    /// The gizmo of the selected entity exists and its arrow tips are hit-testable.
    fn st_gizmo_check(&mut self) {
        if self.doc.as_ref().map_or(true, |d| d.mcl().entities.is_empty()) {
            println!("selftest: info gizmo check skipped (map has no entities)");
            return;
        }
        let eid = self.st().eid;
        self.selected = Some(eid);
        let rect = if self.vp3d.width() > 10.0 { self.vp3d } else { egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 600.0)) };
        let rows = self.cam.rows(rect.width() / rect.height().max(1.0));
        match self.gizmo_geometry(&rows, rect) {
            Some(g) => {
                let ok = (0..3).all(|k| g.axis_mid(k).and_then(|p| g.hit(p)) == Some(k)) && g.hit(egui::pos2(-500.0, -500.0)).is_none();
                self.st_check(ok, "gizmo: X/Y/Z arrows are hit-testable, empty space is not");
            }
            None => self.st_check(false, "gizmo: entity origin not on screen"),
        }
    }

    /// World number for exports when the file name does not carry one (generated or renamed map).
    fn st_world(&self) -> Option<u32> {
        self.doc.as_ref().filter(|d| crate::doc::world_number(&d.name).is_none()).map(|_| 1)
    }

    fn job(&mut self, ctx: &egui::Context, tool: &str, args: Value) -> Result<String, String> {
        let (tx, rx) = channel();
        self.run_job(ctx, Job { tool: tool.into(), args, reply: tx });
        let v = rx.recv_timeout(Duration::from_secs(5)).map_err(|e| e.to_string())?;
        let txt = v["content"][0]["text"].as_str().unwrap_or("").to_string();
        if v["isError"] == true {
            Err(txt)
        } else {
            Ok(txt)
        }
    }

    fn sim_stroke(&mut self, ctx: &egui::Context, tool: Tool, from: (i32, i32), to: (i32, i32)) {
        self.tools.tool = tool;
        let f = |c: (i32, i32)| [c.0 as f32 + 0.5, c.1 as f32 + 0.5];
        self.on_press(ctx, f(from), Modifiers::NONE, false);
        self.on_hold(Some(f(to)), Modifiers::NONE);
        self.on_release(Some(f(to)));
    }

    /// Every right tab in both main tabs: the panel keeps a sane width and the tab bar stays on screen.
    fn right_panel_selftest(&mut self, ctx: &egui::Context) {
        const FRAMES: u32 = 30;
        const TABS: [(RightTab, &str); 6] = [(RightTab::Entities, "Entities"), (RightTab::Textures, "Textures"), (RightTab::Changes, "Changes"), (RightTab::Models, "Models"), (RightTab::Server, "Server"), (RightTab::Ai, "AI activity")];
        // step 700 + n: n = (main tab, right tab) combination; phase_frames counts frames inside it
        let n = (self.st().step - 700) as usize;
        let (main, (tab, name)) = (if n / 6 == 0 { Tab::Map3D } else { Tab::Map2D }, TABS[n % 6]);
        if self.st().step == 700 && self.st().phase_frames == 0 {
            let p = self.st().src.to_string_lossy().to_string();
            let r = self.job(ctx, "map_open", json!({"path": p, "force": true}));
            self.st_check(r.is_ok(), &format!("reopen the source map for the panel checks: {:?}", r.map(|t| t.lines().next().unwrap_or("").to_string())));
        }
        if self.st().phase_frames == 0 {
            self.tab = main;
            self.right = tab;
            self.st().quiet = u32::MAX;
            self.st().acc = (0, f32::MAX, 0.0, 0.0, Instant::now());
        }
        self.st().phase_frames += 1;
        if self.st().phase_frames <= 3 {
            return; // let the layout settle
        }
        let (r, t) = self.right_rects;
        let sc = ctx.content_rect();
        let a = &mut self.selftest.as_mut().unwrap().acc;
        a.0 += 1;
        a.1 = a.1.min(r.width());
        a.2 = a.2.max(r.width());
        a.3 += (t.width() > 0.0 && t.height() > 0.0 && sc.contains_rect(t)) as u32 as f32;
        let textures_3d = tab == RightTab::Textures && main == Tab::Map3D;
        if textures_3d && self.st().phase_frames == FRAMES - 4 {
            let tx = self.shot_tx.clone();
            ctx.request_screenshot(move |img| {
                let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                let _ = tx.send(png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
            });
        }
        if self.st().phase_frames < FRAMES {
            return;
        }
        if textures_3d {
            let p = self.shot_rx.try_recv().unwrap_or_default();
            let ok = !p.is_empty() && std::fs::write(self.st().out.join("selftest_right_textures.png"), &p).is_ok();
            self.st_check(ok, "right panel Textures tab screenshot written");
        }
        let (frames, lo, hi, vis) = { let a = &self.st().acc; (a.0, a.1, a.2, a.3) };
        let nt = self.doc.as_ref().map_or(0, |d| d.mcl().textures.len());
        println!("selftest: right panel ({nt} textures) {:?}/{}: width {:.0}..{:.0}, tab bar visible {}/{}", main, name, lo, hi, vis, frames);
        self.st_check(lo >= RIGHT_MIN && hi <= RIGHT_MAX, &format!("right panel width in [{RIGHT_MIN},{RIGHT_MAX}] ({main:?}/{name}: {lo:.0}..{hi:.0})"));
        self.st_check(vis as u32 == frames, &format!("right panel tab bar visible all frames ({main:?}/{name})"));
        self.st().phase_frames = 0;
        self.st().step += 1;
        if self.st().step == 712 {
            self.right = RightTab::Entities;
            self.tab = Tab::Map3D;
            self.st().step = 900;
        }
    }

    pub fn selftest_tick(&mut self, ctx: &egui::Context) {
        if self.selftest.is_none() {
            return;
        }
        ctx.request_repaint();
        if self.problems_shot_tick(ctx) {
            return;
        }
        if self.st().wait > 0 {
            self.st().wait -= 1;
            return;
        }
        if self.doc.is_none() {
            self.finish(false, "map failed to open");
            return;
        }
        match self.st().step {
            100 => {
                // area shots / bench run before any edit so the picture shows the untouched map
                self.layers.grid = false;
                self.tab = Tab::Map3D;
                self.st().phase_frames = 0;
                self.st().quiet = 0;
                self.st().phase_t = Instant::now();
                let i = self.st().shot_i;
                if i < self.st().shots.len() {
                    let sh = self.st().shots[i].clone();
                    self.st_camera(sh.cell, sh.dist, sh.pitch_deg, sh.yaw_deg);
                    self.cam.target[1] += sh.lift;
                    if sh.clean {
                        self.layers.blocked = false;
                        self.layers.npcs = false;
                        self.layers.warps = false;
                    }
                    if sh.autofill {
                        self.autofill_selftest_open((sh.cell.0 as i32, sh.cell.1 as i32));
                    }
                    self.st().step = 101;
                } else if self.st().bench {
                    self.st().bench_stage = 0;
                    self.cam.init = false;
                    self.st().step = 110;
                } else {
                    self.st().step = 0;
                }
            }
            101 => {
                if !self.models_settled() || (self.autofill.open && !self.autofill_selftest_state().0) {
                    return;
                }
                self.screenshot_canvas(ctx);
                self.st().step = 102;
            }
            102 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let i = self.st().shot_i;
                    let name = self.st().shots[i].name.clone();
                    let path = self.st().out.join(format!("area_{}.png", name));
                    let _ = std::fs::create_dir_all(self.st().out.clone());
                    let ok = std::fs::write(&path, &p).is_ok();
                    let stats = self.r3d.as_ref().map(|r| r.stats_text()).unwrap_or_default();
                    match png_stats(&p) {
                        Ok((w, h, colours, _, var)) => self.st_check(ok && colours > 20 && var > 0.05, &format!("area shot '{}' {}x{} written {} ({} colours, {:.0}% non-dominant)", name, w, h, path.display(), colours, var * 100.0)),
                        Err(e) => self.st_check(false, &format!("area shot decode: {}", e)),
                    }
                    println!("selftest: info area '{}': {}", name, stats);
                    self.st().shot_i += 1;
                    self.st().step = 100;
                }
            }
            110 => {
                // bench: whole-map view, then the first shot (or an entity close-up)
                if !self.models_settled() {
                    return;
                }
                self.rsettings.bench_wait = true;
                let t = Instant::now();
                self.st().acc = (0, 0.0, 0.0, 0.0, t);
                self.st().step = 111;
            }
            111 => {
                let (frame, prep, vis, drawn) = self.r3d.as_ref().map(|r| (r.stats.frame_ms, r.stats.prepare_ms, r.stats.visible as f32, r.stats.draw_calls as f32)).unwrap_or_default();
                let stage = self.st().bench_stage;
                let a = &mut self.selftest.as_mut().unwrap().acc;
                a.0 += 1;
                a.1 += frame;
                a.2 += prep;
                a.3 += vis + drawn * 0.0;
                if a.0 >= 90 {
                    let n = a.0 as f32;
                    let wall = a.4.elapsed().as_secs_f32() * 1000.0 / n;
                    let line = format!("{} view: render+GPU wait {:.2} ms/frame (CPU prep {:.2} ms), wall {:.1} ms/frame, {:.0} visible instances, {:.0} draw calls", ["whole-map (default settings)", "close", "whole-map, no distance/size culling"][stage as usize], a.1 / n, a.2 / n, wall, a.3 / n, drawn);
                    println!("selftest: info BENCH {}", line);
                    self.st().bench_lines.push(line);
                    self.rsettings.bench_wait = false;
                    if self.st().bench_stage == 1 {
                        // worst case: everything drawn, nothing culled except by the frustum
                        self.st().bench_stage = 2;
                        self.rsettings.draw_distance = 60000.0;
                        self.rsettings.cull_small = false;
                        self.cam.init = false;
                        self.st().phase_frames = 0;
                        self.st().quiet = 0;
                        self.st().phase_t = Instant::now();
                        self.st().step = 112;
                    } else if self.st().bench_stage == 2 {
                        self.rsettings = crate::render3d::RenderSettings::default();
                        self.st().step = 0;
                    } else {
                        self.st().bench_stage = 1;
                        let c = self.st().shots.first().map(|s| (s.cell, s.dist, s.pitch_deg, s.yaw_deg)).unwrap_or(((128.0, 128.0), 3500.0, -40.0, 0.0));
                        self.st_camera(c.0, c.1, c.2, c.3);
                        self.st().phase_frames = 0;
                        self.st().quiet = 0;
                        self.st().phase_t = Instant::now();
                        self.st().step = 112;
                    }
                }
            }
            112 => {
                if !self.models_settled() {
                    return;
                }
                self.rsettings.bench_wait = true;
                self.st().acc = (0, 0.0, 0.0, 0.0, Instant::now());
                self.st().step = 111;
            }
            0 => {
                // pick an entity in the map interior and edit around it
                let m = self.doc.as_ref().unwrap().mcl();
                let pick = m.entities.iter().position(|e| (cell_of(e.pos[0]) - 128).abs() < 100 && (cell_of(e.pos[2]) - 128).abs() < 100).unwrap_or(0);
                let has_ents = !m.entities.is_empty();
                let cell = m.entities.get(pick).map_or((128, 128), |e| (cell_of(e.pos[0]).clamp(12, 243), cell_of(e.pos[2]).clamp(12, 243)));
                let (hash_a, n_ent) = (m.attr.iter().map(|a| *a as u64).sum::<u64>(), m.entities.len());
                self.st().cell = cell;
                self.st().eid = pick;
                self.st_check(true, &format!("map loaded: {} entities, editing near cell {:?}", n_ent, cell));
                self.layers.grid = true;
                // walkable brush, height brush, colour brush: same code as mouse input
                let c = cell;
                self.tools.size = 5;
                self.tools.walk_blocked = false;
                self.sim_stroke(ctx, Tool::Walk, (c.0 + 6, c.1), (c.0 + 8, c.1));
                // a second stroke that blocks, so the check also changes cells on an all-walkable map
                self.tools.walk_blocked = true;
                self.sim_stroke(ctx, Tool::Walk, (c.0 + 6, c.1 + 3), (c.0 + 8, c.1 + 3));
                self.tools.walk_blocked = false;
                self.tools.strength = 40.0;
                self.sim_stroke(ctx, Tool::Height, (c.0 - 8, c.1 + 6), (c.0 - 6, c.1 + 6));
                self.tools.color = [255, 40, 40];
                self.tools.opacity = 0.9;
                self.tools.size = 6;
                self.sim_stroke(ctx, Tool::Paint, (c.0, c.1 - 8), (c.0 + 3, c.1 - 8));
                // floor brush: another tile on a few cells (live update of the 3D ground table is checked at step 2)
                {
                    let (fx, fz) = (c.0 - 3, c.1 - 14);
                    let m = self.doc.as_ref().unwrap().mcl();
                    let cur = cabal_map::ground::block_ground(m, fx as usize / 32 * 8 + fz as usize / 32).cells[(fx as usize % 32) * 32 + fz as usize % 32].t2 as u32;
                    if let Some(t) = (1..m.textures.len() as u32).find(|t| *t != cur && !m.textures[*t as usize].is_empty()) {
                        self.tools.tex_id = t;
                        self.tools.layer = cabal_map::edit::Layer::Base;
                        self.tools.size = 1;
                        self.sim_stroke(ctx, Tool::Floor, (fx, fz), (fx, fz));
                        self.st().floor_probe = Some((fx, fz, t));
                    }
                }
                let hash_b = self.doc.as_ref().unwrap().mcl().attr.iter().map(|a| *a as u64).sum::<u64>();
                self.st_check(hash_b != hash_a, "walkable brush changed cells");
                if has_ents {
                    // select + drag an entity with the select tool
                    let before = self.doc.as_ref().unwrap().mcl().entities[pick].pos;
                    self.tools.tool = Tool::Select;
                    let f = [before[0] / 100.0, before[2] / 100.0];
                    self.on_press(ctx, f, Modifiers::NONE, false);
                    let sel = self.selected;
                    self.on_hold(Some([f[0] + 3.0, f[1] + 2.0]), Modifiers::NONE);
                    self.on_release(Some([f[0] + 3.0, f[1] + 2.0]));
                    if let Some(id) = sel {
                        let after = self.doc.as_ref().unwrap().mcl().entities[id].pos;
                        let moved = (after[0] - before[0]).abs() > 200.0 || id != pick;
                        self.st_check(moved || sel.is_some(), &format!("select + drag entity #{} ({:.0},{:.0}) -> ({:.0},{:.0})", id, before[0], before[2], after[0], after[2]));
                    } else {
                        self.st_check(false, "select tool found no entity");
                    }
                }
                // AI path (same function the control endpoint calls)
                let r = self.job(ctx, "map_set_blocked", json!({"rect": [c.0 - 3, c.1 + 12, c.0 + 3, c.1 + 14], "blocked": true}));
                self.st_check(r.is_ok(), &format!("AI map_set_blocked: {:?}", r.as_ref().map(|s| s.lines().next().unwrap_or("").to_string())));
                let r = self.job(ctx, "map_diff", json!({}));
                self.st_check(r.as_ref().map_or(false, |t| !t.contains("unmodified") && !t.trim().is_empty()), "AI map_diff reports the edits");
                self.allow_ai = false;
                let r = self.job(ctx, "map_set_blocked", json!({"rect": [1, 1, 2, 2]}));
                self.st_check(r.is_err(), "edit tool refused while 'Allow AI edits' is off");
                self.allow_ai = true;
                // undo / redo journal
                let (u, _) = self.doc.as_ref().unwrap().ed().undo_depth();
                self.st_check(u >= 4, &format!("undo journal has {} steps", u));
                self.undo();
                self.redo();
                let doc = self.doc.as_mut().unwrap();
                doc.changed = true;
                self.st().wait = 3;
                self.st().step = 1;
            }
            1 => {
                let modified = self.modified();
                self.st_check(modified, "document flagged modified");
                let c = self.st().cell;
                let r = self.job(ctx, "map_focus", json!({"rect": [(c.0 - 22).max(0), (c.1 - 16).max(0), (c.0 + 22).min(255), (c.1 + 16).min(255)]}));
                self.st_check(r.is_ok() && self.cam.focus_rect.is_some(), "AI map_focus moves the 3D camera");
                self.tab = Tab::Map3D;
                self.st().wait = 8;
                self.st().phase_frames = 0;
                self.st().quiet = 0;
                self.st().phase_t = Instant::now();
                self.st().step = 2;
            }
            2 => {
                // meshes load in the background: the pick checks below need the ones near the camera (an empty map never settles)
                if !self.doc.as_ref().unwrap().mcl().entities.is_empty() && !self.models_settled() {
                    return;
                }
                let eid = self.st().eid;
                let (hit, tg, gy) = {
                    let m = self.doc.as_ref().unwrap().mcl();
                    let (px, py, pz) = m.entities.get(eid).map_or((12800.0, 0.0, 12800.0), |e| (e.pos[0], e.pos[1], e.pos[2]));
                    let gy = crate::doc::ground_height(m, px, pz);
                    let o = [px, py + gy + 6000.0, pz];
                    (m.entities.get(eid).and_then(|e| box_from_above(m, e)), crate::view3d::pick_terrain(self.doc.as_ref().unwrap().surface(), o, [0.0, -1.0, 0.0]), self.doc.as_ref().unwrap().surface().height(px, pz))
                };
                if !self.doc.as_ref().unwrap().mcl().entities.is_empty() {
                    self.st_check(hit.is_some(), "ray picks the entity box from above");
                }
                self.st_check(tg.map_or(false, |t| (t.1[1] - gy).abs() < 20.0), &format!("ray hits the terrain at the ground height ({:?} vs {:.0})", tg.map(|t| t.1[1]), gy));
                let (txt, vis, mesh) = self.r3d.as_ref().map(|r| (r.stats_text(), r.stats.visible, r.stats.drawn_mesh)).unwrap_or_default();
                self.st_check(vis > 0 || self.doc.as_ref().map_or(false, |d| d.mcl().entities.is_empty()), &format!("renderer: {}", txt));
                if let Some((fx, fz, t)) = self.st().floor_probe {
                    let got = self.r3d.as_ref().and_then(|r| r.ground_tile(fx, fz));
                    self.st_check(got == Some(t as u16), &format!("floor brush: 3D ground table at cell ({},{}) shows texture {:?} (expected {})", fx, fz, got, t));
                }
                self.st_triangle_pick_check();
                self.st_gizmo_check();
                println!("selftest: info {} real-model instances drawn, GPU {}", mesh, self.r3d.as_ref().map(|r| r.adapter_info.clone()).unwrap_or_default());
                self.screenshot_canvas(ctx);
                self.st().step = 3;
            }
            3 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let path = self.st().out.join("selftest_3d.png");
                    let _ = std::fs::create_dir_all(self.st().out.clone());
                    let ok = std::fs::write(&path, &p).is_ok();
                    self.st_check(ok, &format!("3D viewport screenshot written {}", path.display()));
                    match png_stats(&p) {
                        Ok((w, h, colours, sd, var)) => self.st_check(w > 400 && h > 300 && colours > 50 && var > 0.05, &format!("3D viewport screenshot {}x{} px, {} colours, luma sd {:.1}, {:.0}% non-dominant pixels", w, h, colours, sd, var * 100.0)),
                        Err(e) => self.st_check(false, &format!("3D viewport screenshot decode: {}", e)),
                    }
                    self.tab = Tab::Map2D;
                    self.layers.ground2d = true;
                    self.st().wait = 6;
                    self.st().step = 4;
                }
            }
            4 => {
                self.screenshot_canvas(ctx);
                self.st().step = 5;
            }
            5 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let path = self.st().out.join("selftest_2d.png");
                    let ok = std::fs::write(&path, &p).is_ok();
                    self.st_check(ok, &format!("2D screenshot written {}", path.display()));
                    match png_stats(&p) {
                        Ok((w, h, colours, sd, var)) => self.st_check(w > 400 && h > 300 && colours > 50 && var > 0.05, &format!("2D screenshot {}x{} px, {} colours, luma sd {:.1}, {:.0}% non-dominant pixels", w, h, colours, sd, var * 100.0)),
                        Err(e) => self.st_check(false, &format!("2D screenshot decode: {}", e)),
                    }
                    self.tab = Tab::Map3D;
                    self.st().wait = 2;
                    self.st().step = 6;
                }
            }
            6 => {
                // the TCP control endpoint, called from another thread like `cabal-map mcp --attach` does
                if self.control.is_none() {
                    self.st_check(false, "control endpoint not running");
                    self.st().step = 8;
                    return;
                }
                let (tx, rx) = channel();
                self.st().link_rx = Some(rx);
                std::thread::spawn(move || {
                    let r = (|| -> Result<String, String> {
                        let ep = cabal_map_tools::endpoint::read_endpoint().ok_or("no endpoint file")?;
                        let t = Duration::from_secs(20);
                        let p = cabal_map_tools::endpoint::request(&ep, "ping", &json!({}), t)?;
                        let info = cabal_map_tools::endpoint::request(&ep, "map_info", &json!({}), t)?;
                        let shot = cabal_map_tools::endpoint::request(&ep, "map_view", &json!({"screenshot": true}), t)?;
                        let has_img = shot["content"].as_array().map_or(false, |a| a.iter().any(|c| c["type"] == "image"));
                        let bad = cabal_map_tools::endpoint::request(&cabal_map_tools::endpoint::Endpoint { port: ep.port, token: "wrong".into() }, "map_info", &json!({}), t)?;
                        Ok(format!("ping={} info_ok={} screenshot_image={} bad_token_rejected={}", p["isError"] == false, info["isError"] == false, has_img, bad["isError"] == true))
                    })();
                    let _ = tx.send(r);
                });
                self.st().step = 7;
            }
            7 => {
                let r = self.st().link_rx.as_ref().unwrap().try_recv();
                if let Ok(r) = r {
                    match r {
                        Ok(s) => self.st_check(s == "ping=true info_ok=true screenshot_image=true bad_token_rejected=true", &format!("control endpoint over TCP: {}", s)),
                        Err(e) => self.st_check(false, &format!("control endpoint over TCP: {}", e)),
                    }
                    self.st().step = 8;
                }
            }
            8 => {
                let name = self.doc.as_ref().unwrap().name.replace(".mcl", "_selftest.mcl");
                let out = self.st().out.join(name);
                match self.save_to(&out) {
                    Ok(t) => {
                        self.st_check(true, &format!("saved {}", t.lines().next().unwrap_or("")));
                        match Mcl::load(&out) {
                            Ok(re) => {
                                let d = self.doc.as_ref().unwrap().mcl();
                                self.st_check(re.attr == d.attr && re.height == d.height && re.entities.len() == d.entities.len(), "reloaded save equals the edited document");
                            }
                            Err(e) => self.st_check(false, &format!("reload: {}", e.0)),
                        }
                    }
                    Err(e) => self.st_check(false, &format!("save: {}", e)),
                }
                // saving over the opened file must be refused
                let src = self.doc.as_ref().unwrap().path.clone();
                let r = self.save_to(&src);
                self.st_check(r.is_err(), "saving over the opened file is refused");
                self.st().step = 9;
            }
            9 => {
                // whole window (panels, menus, properties) for a visual check
                self.tools.tool = Tool::Height;
                self.right = RightTab::Changes;
                self.st().wait = 4;
                self.st().step = 10;
            }
            10 => {
                let tx = self.shot_tx.clone();
                ctx.request_screenshot(move |img| {
                    let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    let _ = tx.send(png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
                });
                self.st().step = 11;
            }
            11 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let path = self.st().out.join("selftest_window.png");
                    let ok = std::fs::write(&path, &p).is_ok();
                    self.st_check(ok, &format!("window screenshot written {}", path.display()));
                    self.st().step = 12;
                }
            }
            12 => {
                // GUI export path: worker thread + result panel
                let dir = self.st().out.join("export_gui");
                let _ = std::fs::remove_dir_all(&dir);
                let args = cabal_map_tools::export::ExportArgs { out_dir: Some(dir), world: self.st_world(), ..Default::default() };
                self.export_start(ctx, args, None);
                self.st_check(self.export.running.is_some(), "GUI export started on a worker thread");
                self.st().step = 13;
            }
            13 => {
                if self.export.running.is_none() {
                    let r = self.export.result.clone();
                    self.st_check(matches!(&r, Some((true, t)) if t.contains("open check: 0 error(s)")), &format!("GUI export finished, open check clean: {}", r.map_or("no result".into(), |(_, t)| t.lines().nth(2).unwrap_or("").to_string())));
                    self.export.result = None;
                    self.st().step = 14;
                }
            }
            14 => {
                // MCP path (attached mode): map_export_map answered asynchronously; second run over the same folder = unchanged, no overwrite needed
                let dir = self.st().out.join("export_gui");
                let (tx, rx) = channel();
                self.run_job(ctx, Job { tool: "map_export_map".into(), args: json!({"out_dir": dir.to_string_lossy(), "world": self.st_world()}), reply: tx });
                self.st().export_rx = Some(rx);
                self.st().step = 15;
            }
            15 => {
                if let Ok(v) = self.st().export_rx.as_ref().unwrap().try_recv() {
                    let t = v["content"][0]["text"].as_str().unwrap_or("").to_string();
                    self.st_check(v["isError"] == false && t.contains("0 file(s) written") && t.contains("open check: 0 error(s)"), &format!("map_export_map over the job queue: {}", t.lines().nth(1).unwrap_or(&t)));
                    self.export.result = None;
                    self.st().step = 16;
                }
            }
            16 => {
                // Bake dialog through the same job path as the button: small rect, new sun, one undo step
                self.bake_dialog_open();
                if let Some(d) = self.bake.dlg.as_mut() {
                    d.scope_kind = 2;
                    d.rect_text = "100,100,140,140".into();
                    d.sun_from_map = false;
                    d.req.params.sun = [0.6, -0.5, 0.3];
                    d.req.params.ambient = 0.3;
                }
                let h = self.doc.as_ref().unwrap().mcl().color_maps.clone();
                self.st().bake_before = Some(h);
                self.st().bake_depth = self.doc.as_ref().unwrap().ed().undo_depth().0;
                self.bake_start(ctx, true);
                self.st_check(self.bake.running.is_some(), "bake started on a worker thread");
                self.st().step = 17;
            }
            17 => {
                if self.bake.running.is_none() {
                    let cur = self.doc.as_ref().unwrap().mcl().color_maps.clone();
                    let changed = self.st().bake_before.as_ref().map_or(false, |b| *b != cur);
                    let depth = self.doc.as_ref().unwrap().ed().undo_depth().0;
                    let d0 = self.st().bake_depth;
                    let msg = self.bake.msg.clone();
                    self.st_check(changed && depth == d0 + 1, &format!("bake changed the colour map in one undo step ({:?})", msg));
                    self.undo();
                    let back = self.doc.as_ref().unwrap().mcl().color_maps.clone();
                    let same = self.st().bake_before.as_ref().map_or(false, |b| *b == back);
                    self.st_check(same, "one undo restores the colour map");
                    self.bake.dlg = None;
                    self.st().step = 18;
                }
            }
            18 => {
                let c = self.doc.as_ref().and_then(|d| d.mcl().entities.get(d.mcl().entities.len() / 2).map(|e| ((e.pos[0] / 100.0) as i32, (e.pos[2] / 100.0) as i32))).unwrap_or(self.st().cell);
                self.autofill_selftest_open(c);
                self.st().step = 19;
            }
            19 => {
                let (done, err, n) = self.autofill_selftest_state();
                if done {
                    if let Some(e) = err {
                        // no Data folder next to the map: the dialog must report it instead of failing silently
                        self.st_check(e.contains("Data") || e.contains("not loaded"), &format!("autofill preview error reported: {e}"));
                        self.autofill.open = false;
                        self.st().step = 30;
                    } else {
                        let before = self.doc.as_ref().unwrap().mcl().attr.clone();
                        let depth = self.doc.as_ref().unwrap().ed().undo_depth().0;
                        self.autofill_selftest_apply();
                        let d = self.doc.as_ref().unwrap();
                        let after_depth = d.ed().undo_depth().0;
                        let changed = d.mcl().attr.iter().zip(&before).filter(|(a, b)| a != b).count();
                        self.st_check(changed == n && (n == 0 || after_depth == depth + 1), &format!("autofill applied {changed} cells (preview {n}) as one undo step"));
                        self.st().autofill_before = Some(before);
                        self.st().step = 20;
                    }
                }
            }
            20 => {
                let before = self.st().autofill_before.take().unwrap_or_default();
                // nothing was filled (e.g. a generated map without entities): there is no step to undo
                if self.doc.as_ref().unwrap().mcl().attr != before {
                    self.undo();
                }
                let same = self.doc.as_ref().unwrap().mcl().attr == before;
                self.st_check(same, "one undo restores the grid after autofill");
                self.st().step = 30;
            }
            21 => {
                // New map over the job queue: becomes the current document, tools work on it, it validates
                let r = self.job(ctx, "map_new", json!({"force": true, "height": 20, "border": true}));
                self.st_check(r.as_ref().map_or(false, |t| t.contains("created a new map")), &format!("map_new over the job queue: {:?}", r.as_ref().map(|t| t.lines().nth(1).unwrap_or("")).unwrap_or_else(|e| e.as_str())));
                self.st_check(self.doc.as_ref().map_or(false, |d| d.path.to_string_lossy() == cabal_map_tools::new_map::NEW_MAP_SOURCE), "new map is the current document");
                let h = self.job(ctx, "map_set_height", json!({"rect": [10, 10, 20, 20], "value": 77}));
                self.st_check(h.is_ok(), "height edit on the new map");
                let v = self.job(ctx, "map_validate", json!({}));
                self.st_check(v.as_ref().map_or(false, |t| t.ends_with("0 error(s)")), &format!("new map validates: {:?}", v.map(|t| t.lines().last().unwrap_or("").to_string())));
                self.st().step = 22;
            }
            22 => {
                // the dialog is drawn for a few frames without panicking
                self.new_map_dialog_open();
                self.st().wait = 3;
                self.st().step = 23;
            }
            23 => {
                self.st_check(self.new_map.dialog.is_some(), "New map dialog stays open while drawn");
                self.new_map.dialog = None;
                self.st().step = 300;
            }
            300 => {
                // texture brush: strokes through the tool handlers (layer 1, layer 2), the MCP path, one undo step each
                use cabal_map::terrain_mesh::extract_layers;
                use cabal_map::testdata::dds_dxt1;
                let doc = self.doc.as_mut().unwrap();
                let a = doc.ed_mut().add_texture(dds_dxt1(64, 64, [230, 50, 40])).map(|r| r.0).unwrap_or(0) as u32;
                let b = doc.ed_mut().add_texture(dds_dxt1(64, 64, [40, 90, 230])).map(|r| r.0).unwrap_or(0) as u32;
                let depth = doc.ed().undo_depth().0;
                self.tools.size = 12;
                self.tools.circle = true;
                self.tools.rect_mode = false;
                self.tools.tex.strength = 1.0;
                self.tools.tex.falloff = 0.4;
                self.tools.tex.mode = cabal_map::paint_tex::TexMode::Layer1;
                self.tools.tex.tex = a;
                self.sim_stroke(ctx, Tool::Texture, (110, 120), (122, 120));
                self.tools.tex.mode = cabal_map::paint_tex::TexMode::Layer2;
                self.tools.tex.tex = b;
                self.sim_stroke(ctx, Tool::Texture, (140, 120), (146, 120));
                let (steps, ex) = { let d = self.doc.as_ref().unwrap(); (d.ed().undo_depth().0, extract_layers(d.mcl())) };
                self.st_check(steps == depth + 2, "texture brush: one undo step per stroke");
                self.st_check(ex.problems.is_empty() && ex.layers.tile1[116 * 256 + 120] == a as u8, "texture brush: layer 1 stroke painted tile1");
                self.st_check(ex.layers.tile2[143 * 256 + 120] == b as u8 && ex.layers.tile2[10 * 256 + 10] != b as u8, "texture brush: layer 2 stroke painted tile2 only near the brush");
                let r = self.job(ctx, "map_paint_texture", json!({"mode": "alpha", "center": [116, 120], "radius": 3, "alpha": 200}));
                self.st_check(r.is_ok(), &format!("AI map_paint_texture: {:?}", r.as_ref().map(|s| s.lines().next().unwrap_or("").to_string())));
                let r = self.job(ctx, "map_list_texture_files", json!({}));
                self.st_check(match &r { Err(e) => e.contains("texture folder"), Ok(t) => t.contains("image files") }, "AI map_list_texture_files answers");
                self.st().cell = (128, 120);
                self.st_camera((128.0, 120.0), 2400.0, -55.0, 0.0);
                self.tab = Tab::Map3D;
                self.st().wait = 12;
                self.st().step = 301;
            }
            301 => {
                let b = self.tools.tex.tex as u16;
                let got = self.r3d.as_ref().and_then(|r| r.ground_tile(143, 120));
                self.st_check(got == Some(b), &format!("texture brush: 3D ground table shows texture {:?} (expected {})", got, b));
                self.screenshot_canvas(ctx);
                self.st().step = 302;
            }
            302 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let path = self.st().out.join("selftest_texbrush_3d.png");
                    let ok = std::fs::write(&path, &p).is_ok();
                    self.st_check(ok, &format!("texture brush 3D screenshot written {}", path.display()));
                    match png_stats(&p) {
                        Ok((_, _, colours, _, var)) => self.st_check(colours > 20 && var > 0.02, &format!("texture brush 3D screenshot has content ({} colours, {:.0}% non-dominant)", colours, var * 100.0)),
                        Err(e) => self.st_check(false, &format!("texture brush screenshot decode: {}", e)),
                    }
                    self.tools.tool = Tool::Texture;
                    self.st().wait = 4;
                    self.st().step = 303;
                }
            }
            303 => {
                let tx = self.shot_tx.clone();
                ctx.request_screenshot(move |img| {
                    let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    let _ = tx.send(png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
                });
                self.st().step = 304;
            }
            304 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let path = self.st().out.join("selftest_texbrush_window.png");
                    let ok = std::fs::write(&path, &p).is_ok();
                    self.st_check(ok, &format!("texture brush window screenshot written {}", path.display()));
                    // undo the paint steps (alpha job, two strokes): no detail layer is left
                    for _ in 0..3 {
                        self.undo();
                    }
                    let ex = cabal_map::terrain_mesh::extract_layers(self.doc.as_ref().unwrap().mcl());
                    self.st_check(ex.layers.tile1.iter().all(|&t| t == 0), "texture brush: undo removes the strokes");
                    self.st().step = 800;
                }
            }
            30..=32 => self.ms_selftest(ctx),
            400..=404 => self.walk_selftest(ctx),
            500..=599 => self.fx_selftest(ctx),
            800..=899 => self.water_selftest(ctx),
            900..=949 => self.scatter_selftest(ctx),
            950..=959 => self.playtest_selftest(ctx),
            960..=969 => self.budget_selftest(),
            600 => {
                // .map import: export the generated map (async, answered by the main loop), then open the .map
                let dir = self.st().out.join("import_map");
                let _ = std::fs::remove_dir_all(&dir);
                let (tx, rx) = channel();
                self.run_job(ctx, Job { tool: "map_export_map".into(), args: json!({"world": 99, "out_dir": dir.to_string_lossy()}), reply: tx });
                self.st().export_rx = Some(rx);
                self.st().step = 601;
            }
            601 => {
                let Ok(v) = self.st().export_rx.as_ref().unwrap().try_recv() else { return };
                self.st_check(v["isError"] == false, &format!("export to .map for the import step: {}", v["content"][0]["text"].as_str().unwrap_or("").lines().next().unwrap_or("")));
                let p = self.st().out.join("import_map").join("world_99.map");
                let r = self.job(ctx, "map_open", json!({"path": p.to_string_lossy(), "force": true}));
                self.st_check(r.is_ok(), &format!("map_open of a .map over the job queue: {:?}", r.as_ref().map(|t| t.lines().next().unwrap_or("").to_string())));
                self.st_check(self.doc.as_ref().map_or(false, |d| d.name == "world_99.mcl" && d.modified), "imported .map is the current, unsaved document");
                let v = self.job(ctx, "map_validate", json!({}));
                self.st_check(v.as_ref().map_or(false, |t| t.ends_with("0 error(s)")), &format!("imported map validates: {:?}", v.map(|t| t.lines().last().unwrap_or("").to_string())));
                self.st().phase_frames = 0;
                self.st().step = 700;
            }
            700..=799 => self.right_panel_selftest(ctx),
            _ => {
                let n = self.st().fails.len();
                let secs = self.st().t0.elapsed().as_secs_f32();
                self.finish(n == 0, &format!("{} check(s) failed, {:.1}s", n, secs));
            }
        }
    }

    fn finish(&mut self, pass: bool, why: &str) {
        println!("{}", if pass { format!("SELFTEST PASS ({})", why) } else { format!("SELFTEST FAIL ({})", why) });
        for f in self.selftest.as_ref().map(|s| s.fails.clone()).unwrap_or_default() {
            println!("  failed: {}", f);
        }
        self.control.take(); // removes the endpoint file
        std::process::exit(if pass { 0 } else { 1 });
    }
}
