//! Self-test of model animation and of effect / glass objects (steps 500..): re-opens the map under test, finds a glass
//! plate, an effect object and an animated model, takes paired screenshots (toggle on / off, two animation times, rest
//! pose before and after playing) and measures frame times with animation on and off.
use super::*;
use cabal_map::mcl::{decode_cp949, Placed};
use std::cell::RefCell;
use std::collections::HashMap;

#[derive(Default)]
struct Fx {
    sites: Vec<Site>,
    site: usize,
    shots: Vec<(String, Vec<u8>)>,
    anims: Vec<AnimSite>,
    anim_i: usize,
    bench: Vec<(String, u32, f32, f32, f32, usize)>,
    bench_i: usize,
    bench_n: u32,
    bench_acc: (f32, f32, f32, usize),
}

struct Site {
    label: &'static str,
    ent: usize,
    centre: [f32; 3],
    radius: f32,
}

struct AnimSite {
    label: &'static str,
    name: String,
    t1: f32,
    centre: [f32; 3],
    radius: f32,
    cluster: [f32; 3],
}

thread_local! {
    static FX: RefCell<Fx> = RefCell::new(Fx::default());
}

fn with<R>(f: impl FnOnce(&mut Fx) -> R) -> R {
    FX.with(|c| f(&mut c.borrow_mut()))
}

/// Fraction of pixels whose colour differs by more than 2 in any channel (images of different size count as fully different).
fn diff_fraction(a: &[u8], b: &[u8]) -> f64 {
    diff_in(a, b, false)
}

/// Same, inside the middle half of the frame only, where the camera orbit puts the object under test.
fn diff_centre(a: &[u8], b: &[u8]) -> f64 {
    diff_in(a, b, true)
}

fn diff_in(a: &[u8], b: &[u8], centre: bool) -> f64 {
    let (Ok(a), Ok(b)) = (image::load_from_memory(a), image::load_from_memory(b)) else { return 1.0 };
    let (a, b) = (a.to_rgb8(), b.to_rgb8());
    if a.dimensions() != b.dimensions() {
        return 1.0;
    }
    let (w, h) = a.dimensions();
    let (x0, x1, y0, y1) = if centre { (w / 4, w * 3 / 4, h / 4, h * 3 / 4) } else { (0, w, 0, h) };
    let n = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).filter(|&(x, y)| (0..3).any(|k| a.get_pixel(x, y)[k].abs_diff(b.get_pixel(x, y)[k]) > 2)).count();
    n as f64 / ((x1 - x0) * (y1 - y0)).max(1) as f64
}

impl App {
    fn fx_phase_reset(&mut self) {
        let st = self.st();
        st.phase_frames = 0;
        st.quiet = 0;
        st.phase_t = Instant::now();
    }

    fn fx_look_at(&mut self, centre: [f32; 3], radius: f32, pitch: f32, yaw: f32) {
        self.tab = Tab::Map3D;
        self.layers.grid = false;
        self.layers.blocked = false;
        self.layers.npcs = false;
        self.layers.warps = false;
        self.layers.water = false;
        self.st_camera((centre[0] / 100.0 - 0.5, centre[2] / 100.0 - 0.5), (radius * 3.0).max(400.0), pitch, yaw);
        self.cam.target = centre;
        self.fx_phase_reset();
    }

    fn fx_take(&mut self, ctx: &egui::Context, next: u32) {
        if self.models_settled() {
            self.screenshot_canvas(ctx);
            self.st().step = next;
        }
    }

    fn fx_save(&mut self, name: &str, png: Vec<u8>) {
        let _ = std::fs::create_dir_all(self.st().out.clone());
        let _ = std::fs::write(self.st().out.join(format!("fx_{name}.png")), &png);
        with(|f| f.shots.push((name.to_string(), png)));
    }

    fn fx_shot(&self, name: &str) -> Vec<u8> {
        with(|f| f.shots.iter().rev().find(|s| s.0 == name).map(|s| s.1.clone()).unwrap_or_default())
    }

    /// Entity world centre and radius from its stuff bounds.
    fn fx_geometry(&self, e: &Placed) -> ([f32; 3], f32) {
        self.fx_geometry_of(e.stuff, e.pos, e.rot, e.scale)
    }

    fn fx_geometry_of(&self, stuff: i32, pos: [f32; 3], rot: [f32; 4], scale: [f32; 3]) -> ([f32; 3], f32) {
        let m = self.doc.as_ref().unwrap().mcl();
        let s = &m.stuffs[stuff as usize];
        let ok = (0..3).all(|k| s.vmin[k].is_finite() && s.vmax[k].is_finite() && s.vmin[k].abs() < 1e6 && s.vmax[k].abs() < 1e6);
        let (lo, hi) = if ok { (s.vmin, s.vmax) } else { ([-50.0, 0.0, -50.0], [50.0, 100.0, 50.0]) };
        let mid = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
        let g = crate::xform::base_height(m, stuff, pos[0], pos[2]);
        let c = crate::xform::place_point(pos, rot, scale, g, mid);
        let ext = (0..3).map(|k| ((hi[k] - lo[k]) * scale[k].abs()).powi(2)).sum::<f32>().sqrt();
        (c, (ext / 2.0).clamp(30.0, 2500.0))
    }

    /// Finds the test sites in the re-opened map.
    fn fx_scan(&mut self) {
        let Some(dd) = self.r3d.as_ref().and_then(|r| r.data_dir().map(|p| p.to_path_buf())) else { return };
        let doc = self.doc.as_ref().unwrap();
        let (m, names) = (doc.mcl(), &doc.stuff_names);
        let kind_of = |e: &Placed| names.get(e.stuff as usize).map(|n| cabal_ebm::StuffKind::from_path(n));
        let mut sites = Vec::new();
        if let Some(i) = m.entities.iter().position(|e| kind_of(e) == Some(cabal_ebm::StuffKind::Glass)) {
            sites.push((("glass", i), ()));
        }
        // effect stand-ins are additive: one with dark textures (wall glows in a black void) cannot change a pixel, so take
        // the brightest sizeable one (texture luminance weighted by triangle count) that is neither tiny nor huge
        let mut fx_best: Option<(f32, usize)> = None;
        for (i, e) in m.entities.iter().enumerate().filter(|(_, e)| kind_of(e) == Some(cabal_ebm::StuffKind::Fx)) {
            let Ok(c) = crate::models::load_model(Some(&dd), &names[e.stuff as usize]) else { continue };
            if c.kind != crate::models::ModelKind::Effect || c.indices.len() < 6 || c.indices.len() >= 20000 {
                continue;
            }
            let r = self.fx_geometry(e).1;
            if !(100.0..=700.0).contains(&r) {
                continue;
            }
            let lum = |t: &crate::models::CpuTexture| t.mips.first().map_or(0.0, |m| m.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2]) as f32 * p[3] as f32 / 255.0).sum::<f32>() / (m.len() / 4).max(1) as f32);
            let sc: f32 = c.parts.iter().filter_map(|p| p.texture.and_then(|t| c.textures.get(t)).map(|t| lum(t) * p.index_count as f32)).sum();
            if fx_best.map_or(true, |b| sc > b.0) {
                fx_best = Some((sc, i));
            }
        }
        let fx_i = fx_best.map(|b| b.1);
        if let Some(i) = fx_i {
            sites.push((("effect", i), ()));
        }
        let built: Vec<Site> = sites.into_iter().map(|((label, ent), _)| Site { label, ent, centre: [0.0; 3], radius: 0.0 }).collect();
        // animated mesh models: displacement over the clip decides which one to look at
        let mut score: HashMap<i32, (f32, f32)> = HashMap::new();
        let mut skinned: std::collections::HashSet<i32> = Default::default();
        for (si, s) in m.stuffs.iter().enumerate() {
            let name = decode_cp949(&s.name);
            if cabal_ebm::StuffKind::from_path(&name) != cabal_ebm::StuffKind::Mesh {
                continue;
            }
            let Some(p) = crate::models::model_path(&dd.join("Object"), &name) else { continue };
            let Ok(e) = cabal_ebm::Ebm::load(&p) else { continue };
            let Some(a) = cabal_ebm::Animator::new(&e) else { continue };
            if a.duration() < 0.5 || a.vertex_count() < 50 {
                continue;
            }
            let (mut p0, mut pt, mut n) = (Vec::new(), Vec::new(), Vec::new());
            a.pose(0.0, &mut p0, &mut n);
            let (mut best, mut best_t) = (0.0f32, 0.0f32);
            for k in 1..8 {
                let t = a.duration() * k as f32 / 8.0;
                a.pose(t, &mut pt, &mut n);
                // shape change, not vertex travel: mean distance from each posed vertex to the nearest bind vertex, so a
                // slab that turns over by itself (large travel, same look) scores 0
                let step = (p0.len() / 400).max(1);
                let near = |v: &[f32; 3]| p0.iter().step_by(step).map(|w| (0..3).map(|c| (v[c] - w[c]).powi(2)).sum::<f32>()).fold(f32::MAX, f32::min).sqrt();
                let ds: Vec<f32> = pt.iter().step_by(step).map(near).filter(|d| d.is_finite()).collect();
                let d = ds.iter().sum::<f32>() / ds.len().max(1) as f32;
                if d > best {
                    best = d;
                    best_t = t;
                }
            }
            if best > 2.0 && e.nodes.iter().any(|n| n.skin.is_some()) {
                skinned.insert(si as i32);
            }
            if best > 2.0 {
                // characters / props with thousands of vertices are usually indoors; prefer plain map objects
                let pen = if a.vertex_count() > 3000 { 0.05 } else { 1.0 };
                score.insert(si as i32, (best * pen, best_t));
            }
        }
        let anim = m.entities.iter().enumerate().filter_map(|(i, e)| score.get(&e.stuff).map(|s| (i, e, *s))).filter(|(_, e, _)| {
            let (_, r) = self.fx_geometry(e);
            r < 1500.0
        }).max_by(|a, b| a.2 .0.total_cmp(&b.2 .0).then(b.0.cmp(&a.0)));
        let cluster_of = |c: [f32; 3]| -> [f32; 3] {
            // the spot with most animated entities within 3000 units (benchmark view)
            let pts: Vec<[f32; 3]> = m.entities.iter().filter(|x| score.contains_key(&x.stuff)).map(|x| x.pos).collect();
            let dense = pts.iter().max_by_key(|p| pts.iter().filter(|q| (p[0] - q[0]).hypot(p[2] - q[2]) < 3000.0).count()).copied().unwrap_or(c);
            [dense[0], crate::xform::client_height(m, dense[0], dense[2]) + 100.0, dense[2]]
        };
        let mut anims: Vec<AnimSite> = Vec::new();
        if let Some((_, e, (_, t1))) = anim {
            let (c, r) = self.fx_geometry(e);
            anims.push(AnimSite { label: "anim", name: names[e.stuff as usize].clone(), t1, centre: c, radius: r, cluster: cluster_of(c) });
        }
        // a skinned (bone) model: an NPC or entity whose stuff has skin weights
        let skin_pick = m.npcs.iter().map(|n| (n.stuff, n.pos, n.rot, n.scale)).chain(m.entities.iter().map(|e| (e.stuff, e.pos, e.rot, e.scale))).find(|t| skinned.contains(&t.0));
        if let Some((st, pos, rot, sc)) = skin_pick {
            let (c, r) = self.fx_geometry_of(st, pos, rot, sc);
            anims.push(AnimSite { label: "skin", name: names[st as usize].clone(), t1: score[&st].1, centre: c, radius: r, cluster: cluster_of(c) });
        }
        let mut top: Vec<(String, f32)> = score.iter().map(|(k, v)| (m.stuff_name(*k), v.0)).collect();
        top.sort_by(|a, b| b.1.total_cmp(&a.1));
        println!("selftest: info fx animated models by displacement: {}", top.iter().take(8).map(|t| format!("{} ({:.0})", t.0, t.1)).collect::<Vec<_>>().join(", "));
        let n_anim_ent = m.entities.iter().filter(|x| score.contains_key(&x.stuff)).count();
        let geo: Vec<([f32; 3], f32)> = built.iter().map(|s| self.fx_geometry(&self.doc.as_ref().unwrap().mcl().entities[s.ent])).collect();
        let sites: Vec<Site> = built.into_iter().zip(geo).map(|(s, (c, r))| Site { centre: c, radius: r, ..s }).collect();
        println!("selftest: info fx sites: {} ; animated models in the map: {} ({} placed)", sites.iter().map(|s| format!("{} #{}", s.label, s.ent)).collect::<Vec<_>>().join(", "), score.len(), n_anim_ent);
        with(|f| {
            f.sites = sites;
            f.anims = anims;
            f.anim_i = 0;
            f.site = 0;
        });
    }

    /// Checks of one effect / glass site; the "off" shot was just taken, so the renderer still has the toggle off.
    fn fx_site_checks(&mut self, label: &str, ent: usize) {
        let on = self.fx_shot(&format!("{label}_on"));
        let off = self.fx_shot(&format!("{label}_off"));
        // a glass plate spans the whole frame, an effect only the middle
        let d = if label == "glass" { diff_fraction(&on, &off) } else { diff_centre(&on, &off) };
        let msgs = {
            let doc = self.doc.as_ref().unwrap();
            let (m, names) = (doc.mcl(), &doc.stuff_names);
            let e = &m.entities[ent];
            let name = names[e.stuff as usize].clone();
            let r = self.r3d.as_ref().unwrap();
            let (c, rad) = self.fx_geometry(e);
            let o = [c[0], c[1] + rad + 200.0, c[2]];
            let down = [0.0, -1.0, 0.0];
            // toggle off: hidden and not pickable
            let hidden = r.is_hidden(&name);
            let picked_off = crate::view3d::pick_entity(m, Some(r), names, o, down).map(|x| x.1);
            // toggle on (what the next frame sees): straight down onto the object's centre must hit its stand-in mesh
            let pm = r.pick_mesh(&name);
            let hit = pm.as_ref().and_then(|pm| crate::view3d::pick_entity_mesh(m, e, pm, o, down));
            vec![
                    (d > 0.002, format!("{label}: showing vs hiding changes {:.2}% of the pixels", d * 100.0)),
                    (pm.is_some() && hit.is_some(), format!("{label} '{name}': stand-in mesh exists and a ray from above hits it ({hit:?})")),
                    (hidden && picked_off != Some(ent), format!("{label}: toggle off = hidden ({hidden}) and not pickable ({picked_off:?})")),
            ]
        };
        for (good, what) in msgs {
            self.st_check(good, &what);
        }
    }

    pub(super) fn fx_selftest(&mut self, ctx: &egui::Context) {
        match self.st().step {
            500 => {
                // the earlier steps replaced the map by a generated one: open the map under test again
                let path = std::env::args().skip_while(|a| a != "--self-test").nth(1).unwrap_or_default();
                let has_data = self.r3d.as_ref().map_or(false, |r| r.data_dir().is_some());
                if path.is_empty() || !has_data {
                    println!("selftest: info fx steps skipped (no map path / Data folder)");
                    self.st().step = 599;
                    return;
                }
                let r = self.job(ctx, "map_open", json!({"path": path, "force": true}));
                self.st_check(r.is_ok(), &format!("fx: map under test re-opened ({:?})", r.as_ref().map(|t| t.lines().next().unwrap_or("").to_string()).unwrap_or_else(|e| e.clone())));
                self.st().wait = 5;
                self.st().step = 501;
            }
            501 => {
                self.rsettings.models = true;
                self.rsettings.show_effects = true;
                self.rsettings.animate = false;
                self.rsettings.anim_paused = true;
                self.fx_scan();
                if with(|f| f.sites.is_empty() && f.anims.is_empty()) {
                    println!("selftest: info fx: map has no glass / effect / animated objects, nothing to check");
                    self.st().step = 599;
                } else {
                    self.st().step = 510;
                }
            }
            510 => {
                let Some((c, r)) = with(|f| f.sites.get(f.site).map(|s| (s.centre, s.radius))) else {
                    self.st().step = 520;
                    return;
                };
                self.rsettings.show_effects = true;
                self.fx_look_at(c, r, -55.0, 25.0);
                self.st().step = 511;
            }
            511 => self.fx_take(ctx, 512),
            512 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let label = with(|f| f.sites[f.site].label);
                    self.fx_save(&format!("{label}_on"), p);
                    self.rsettings.show_effects = false;
                    self.st().wait = 3;
                    self.fx_phase_reset();
                    self.st().step = 513;
                }
            }
            513 => self.fx_take(ctx, 514),
            514 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let (label, ent) = with(|f| (f.sites[f.site].label, f.sites[f.site].ent));
                    self.fx_save(&format!("{label}_off"), p);
                    self.rsettings.show_effects = true;
                    self.fx_site_checks(label, ent);
                    with(|f| f.site += 1);
                    self.st().wait = 3;
                    self.st().step = 510;
                }
            }
            520 => {
                let Some((c, r)) = with(|f| f.anims.get(f.anim_i).map(|a| (a.centre, a.radius))) else {
                    if with(|f| f.anims.is_empty()) {
                        println!("selftest: info fx: no animated entity found, animation checks skipped");
                        self.st().step = 599;
                    } else {
                        with(|f| f.bench_i = 0);
                        self.st().step = 530;
                    }
                    return;
                };
                self.rsettings.show_effects = true;
                self.rsettings.animate = false;
                self.fx_look_at(c, r, -60.0, 30.0);
                self.st().step = 521;
            }
            521 => self.fx_take(ctx, 522),
            522 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let l = with(|f| f.anims[f.anim_i].label);
                    self.fx_save(&format!("{l}_rest_before"), p);
                    self.rsettings.animate = true;
                    self.rsettings.anim_paused = true;
                    if let Some(r) = self.r3d.as_mut() {
                        r.anim_clock = 0.0;
                    }
                    self.st().wait = 4;
                    self.fx_phase_reset();
                    self.st().step = 523;
                }
            }
            523 => self.fx_take(ctx, 524),
            524 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let (l, t1) = with(|f| (f.anims[f.anim_i].label, f.anims[f.anim_i].t1));
                    self.fx_save(&format!("{l}_t0"), p);
                    if let Some(r) = self.r3d.as_mut() {
                        r.anim_clock = t1;
                    }
                    self.st().wait = 4;
                    self.fx_phase_reset();
                    self.st().step = 525;
                }
            }
            525 => self.fx_take(ctx, 526),
            526 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let l = with(|f| f.anims[f.anim_i].label);
                    self.fx_save(&format!("{l}_t1"), p);
                    self.rsettings.animate = false;
                    self.st().wait = 4;
                    self.fx_phase_reset();
                    self.st().step = 527;
                }
            }
            527 => self.fx_take(ctx, 528),
            528 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let (l, name, t1) = with(|f| {
                        let a = &f.anims[f.anim_i];
                        (a.label, a.name.clone(), a.t1)
                    });
                    self.fx_save(&format!("{l}_rest_after"), p);
                    let (a0, a1) = (self.fx_shot(&format!("{l}_t0")), self.fx_shot(&format!("{l}_t1")));
                    let (r0, r1) = (self.fx_shot(&format!("{l}_rest_before")), self.fx_shot(&format!("{l}_rest_after")));
                    let info = self.r3d.as_ref().and_then(|r| r.anim_info(&name));
                    self.st_check(info.is_some(), &format!("{l}: model '{name}' is loaded with a clip {info:?}"));
                    let d = diff_centre(&a0, &a1);
                    self.st_check(d > 0.001, &format!("{l}: pose at t=0 and t={t1:.2}s differ in {:.2}% of the central pixels", d * 100.0));
                    let d = diff_fraction(&r0, &r1);
                    self.st_check(d == 0.0, &format!("{l}: animate off restores the bind pose exactly (rest before vs after playing differ in {:.4}% of the pixels)", d * 100.0));
                    let d = diff_fraction(&r0, &a0);
                    println!("selftest: info {l}: animation at t=0 vs bind pose differ in {:.2}% of the pixels", d * 100.0);
                    with(|f| f.anim_i += 1);
                    self.st().step = 520;
                }
            }
            // frame times: close view and whole-map view, animation on / off
            530 => {
                let i = with(|f| f.bench_i);
                if i >= 4 {
                    let lines = with(|f| f.bench.clone());
                    for l in &lines {
                        println!("selftest: info BENCH anim {}: {} frames, {:.2} ms/frame render+GPU wait (prep {:.2} ms), {} animated models {:.2} ms posing", l.0, l.1, l.2, l.3, l.5, l.4);
                    }
                    self.rsettings.bench_wait = false;
                    self.rsettings.animate = true;
                    self.rsettings.anim_paused = false;
                    self.st().step = 599;
                    return;
                }
                let (cluster, c, r) = with(|f| f.anims.first().map(|a| (a.cluster, a.centre, a.radius)).unwrap());
                self.rsettings.animate = i % 2 == 1;
                self.rsettings.anim_paused = false;
                self.rsettings.bench_wait = true;
                if i < 2 {
                    self.fx_look_at(cluster, 1500.0, -40.0, 20.0);
                } else {
                    self.fx_look_at(c, r, -40.0, 20.0);
                    self.cam.init = false; // default whole-map camera
                }
                with(|f| {
                    f.bench_n = 0;
                    f.bench_acc = (0.0, 0.0, 0.0, 0);
                });
                self.st().step = 531;
            }
            531 => {
                if !self.models_settled() {
                    return;
                }
                self.st().wait = 20;
                self.st().step = 532;
            }
            532 => {
                let (frame, prep, anim_ms, n) = self.r3d.as_ref().map(|r| (r.stats.frame_ms, r.stats.prepare_ms, r.stats.anim_ms, r.stats.anim_models)).unwrap_or_default();
                let done = with(|f| {
                    f.bench_n += 1;
                    f.bench_acc.0 += frame;
                    f.bench_acc.1 += prep;
                    f.bench_acc.2 += anim_ms;
                    f.bench_acc.3 = f.bench_acc.3.max(n);
                    f.bench_n >= 90
                });
                if done {
                    let anim_on = self.rsettings.animate;
                    with(|f| {
                        let n = f.bench_n as f32;
                        let l = format!("{} / animation {}", if f.bench_i < 2 { "close view" } else { "whole map" }, if anim_on { "on" } else { "off" });
                        f.bench.push((l, f.bench_n, f.bench_acc.0 / n, f.bench_acc.1 / n, f.bench_acc.2 / n, f.bench_acc.3));
                        f.bench_i += 1;
                    });
                    self.st().step = 530;
                }
            }
            599 => self.st().step = 960,
            _ => {}
        }
    }
}
