//! `--browser-test <Data dir> --out <dir> [--map <mcl>] [--bt-cols N --bt-rows N --bt-tag name --bt-bench N --bt-filter text]`:
//! drives the model browser in an off-screen window. Writes a contact sheet of real thumbnails, measures index time and
//! thumbnail throughput (cold and from the disk cache), and with a map exercises ghost, placement, undo and a panel screenshot.
use crate::app::{png_bytes, App, Tab};
use cabal_ebm::index::{self, Entry, Kind};
use eframe::egui;
use std::path::PathBuf;
use std::time::Instant;

pub struct Args {
    pub data: PathBuf,
    pub out: PathBuf,
    pub cols: usize,
    pub rows: usize,
    pub tag: String,
    pub bench: usize,
    pub filter: String,
}

impl Args {
    pub fn new(data: PathBuf, out: PathBuf, kv: &[(String, String)]) -> Args {
        let get = |k: &str| kv.iter().rev().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        let num = |k: &str, d: usize| get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
        Args { data, out, cols: num("--bt-cols", 8), rows: num("--bt-rows", 6), tag: get("--bt-tag").unwrap_or_else(|| "sheet".into()), bench: num("--bt-bench", 240), filter: get("--bt-filter").unwrap_or_default().to_lowercase() }
    }
}

pub struct BTest {
    pub(crate) args: Args,
    pub(crate) stage: u32,
    t0: Instant,
    pub(crate) t_stage: Instant,
    picks: Vec<Entry>,
    bench: Vec<Entry>,
    fails: Vec<String>,
    pub(crate) wait: u32,
    lines: Vec<String>,
    placed_rel: String,
    counts: (usize, usize, usize),
    cache_before: usize,
    /// Keys seen finished in the current stage (the in-memory cache evicts, so `has` alone cannot say "all done").
    seen: std::collections::HashSet<String>,
}

impl BTest {
    pub fn new(args: Args) -> BTest {
        BTest { args, stage: 0, t0: Instant::now(), t_stage: Instant::now(), picks: Vec::new(), bench: Vec::new(), fails: Vec::new(), wait: 0, lines: Vec::new(), placed_rel: String::new(), counts: (0, 0, 0), cache_before: 0, seen: Default::default() }
    }
}

/// `n` entries spread evenly over `v`.
fn spread(v: &[Entry], n: usize) -> Vec<Entry> {
    if v.is_empty() || n == 0 {
        return Vec::new();
    }
    let n = n.min(v.len());
    (0..n).map(|i| v[i * v.len() / n].clone()).collect()
}

/// Downscales a square RGBA image by 2 (box filter).
fn half(px: &[u8], n: usize) -> Vec<u8> {
    let m = n / 2;
    let mut out = vec![0u8; m * m * 4];
    for y in 0..m {
        for x in 0..m {
            for c in 0..4 {
                let s: u32 = [(0, 0), (1, 0), (0, 1), (1, 1)].iter().map(|(dx, dy)| px[((y * 2 + dy) * n + x * 2 + dx) * 4 + c] as u32).sum();
                out[(y * m + x) * 4 + c] = ((s + 2) / 4) as u8;
            }
        }
    }
    out
}

impl App {
    pub(crate) fn bt(&mut self) -> &mut BTest {
        self.browser.btest.as_mut().unwrap()
    }

    pub(crate) fn bt_check(&mut self, ok: bool, what: &str) {
        println!("browser-test: {} {}", if ok { "ok  " } else { "FAIL" }, what);
        if !ok {
            self.bt().fails.push(what.to_string());
        }
    }

    pub(crate) fn bt_note(&mut self, what: String) {
        println!("browser-test: info {what}");
        self.bt().lines.push(what);
    }

    fn bt_all_ready(&mut self, list: &[Entry]) -> bool {
        let Some(idx) = self.browser.index.clone() else { return false };
        let Some(t) = self.browser.thumbs.as_mut() else { return false };
        let keys: Vec<(String, String)> = list.iter().map(|e| (index::thumb_key(&idx.data_dir, e), e.rel.clone())).collect();
        let seen = &mut self.browser.btest.as_mut().unwrap().seen;
        for (k, _) in &keys {
            if t.has(k) {
                seen.insert(k.clone());
            }
        }
        let want: Vec<crate::thumbs::Want> = keys.iter().filter(|(k, _)| !seen.contains(k)).map(|(k, r)| crate::thumbs::Want { key: k.clone(), rel: r.clone() }).collect();
        let done = want.is_empty();
        t.set_wanted(want);
        done
    }

    fn bt_finish(&mut self) {
        let fails = self.bt().fails.clone();
        let secs = self.bt().t0.elapsed().as_secs_f32();
        println!("{}", if fails.is_empty() { format!("BROWSERTEST PASS ({secs:.1}s)") } else { format!("BROWSERTEST FAIL ({} failed, {secs:.1}s)", fails.len()) });
        for f in &fails {
            println!("  failed: {f}");
        }
        self.control.take();
        std::process::exit(if fails.is_empty() { 0 } else { 1 });
    }

    pub fn browser_test_tick(&mut self, ctx: &egui::Context) {
        if self.browser.btest.is_none() {
            return;
        }
        ctx.request_repaint();
        self.browser.open = true;
        if self.bt().wait > 0 {
            self.bt().wait -= 1;
            return;
        }
        if self.bt().t0.elapsed().as_secs() > 600 {
            self.bt_check(false, "timeout");
            self.bt_finish();
        }
        match self.bt().stage {
            0 => {
                let ready = self.browser.index.is_some() && !self.browser.scanning() && self.browser.thumbs.is_some() && self.r3d.is_some();
                if !ready {
                    return;
                }
                let idx = self.browser.index.clone().unwrap();
                if let Some(st) = self.browser.scan_stats.clone() {
                    self.bt_note(format!("index: {} files, {} parsed, {} reused, scan {} ms (cached copy loaded in {} ms)", st.files, st.parsed, st.reused, st.ms, self.browser.cached_load_ms.map_or("n/a".to_string(), |m| m.to_string())));
                }
                let bad = idx.entries.iter().filter(|e| e.err.is_some()).count();
                self.bt_note(format!("{} models indexed, {} unusable", idx.entries.len(), bad));
                self.bt_check(!idx.entries.is_empty(), "index is not empty");
                if self.doc.is_some() {
                    self.tab = Tab::Map3D;
                }
                let f = self.bt().args.filter.clone();
                let ok = |e: &&Entry| e.err.is_none() && (f.is_empty() || e.lower.contains(&f));
                let meshes: Vec<Entry> = idx.entries.iter().filter(ok).filter(|e| e.kind == Kind::Mesh).cloned().collect();
                let bbs: Vec<Entry> = idx.entries.iter().filter(ok).filter(|e| e.kind == Kind::Billboard).cloned().collect();
                let n = self.bt().args.cols * self.bt().args.rows;
                let nb = bbs.len().min(self.bt().args.cols);
                let mut picks = spread(&meshes, n.saturating_sub(nb));
                picks.extend(spread(&bbs, nb));
                // throughput set: different models than the sheet
                let used: std::collections::HashSet<String> = picks.iter().map(|e| e.lower.clone()).collect();
                let rest: Vec<Entry> = meshes.iter().filter(|e| !used.contains(&e.lower)).cloned().collect();
                let bn = self.bt().args.bench;
                self.bt().bench = spread(&rest, bn);
                self.bt().picks = picks;
                self.browser.grid_wants = false;
                if let Some(t) = self.browser.thumbs.as_mut() {
                    t.keep_cpu = true;
                    t.set_bypass_cache(true);
                }
                self.bt().t_stage = Instant::now();
                self.bt().stage = 1;
            }
            1 => {
                let picks = self.bt().picks.clone();
                if !self.bt_all_ready(&picks) {
                    if self.bt().t_stage.elapsed().as_secs() > 240 {
                        self.bt_check(false, "contact sheet thumbnails did not finish in 240 s");
                        self.bt().stage = 99;
                    }
                    return;
                }
                let secs = self.bt().t_stage.elapsed().as_secs_f32();
                self.bt_note(format!("contact sheet: {} thumbnails (cold, no cache) in {secs:.1} s", picks.len()));
                self.bt_write_sheet(&picks);
                self.bt().seen.clear();
                self.bt().stage = 2;
                self.bt().t_stage = Instant::now();
            }
            2 => {
                // cold throughput
                let list = self.bt().bench.clone();
                if list.is_empty() {
                    self.bt().stage = 4;
                    return;
                }
                if !self.bt_all_ready(&list) {
                    if self.frame_no % 300 == 0 {
                        let (n, fl) = self.browser.thumbs.as_ref().map_or((0, Vec::new()), |t| (t.stats.rendered, t.in_flight()));
                        println!("browser-test: progress {n} rendered, in flight: {fl:?}");
                    }
                    if self.bt().t_stage.elapsed().as_secs() > 400 {
                        self.bt_check(false, "throughput set did not finish in 400 s");
                        self.bt().stage = 99;
                    }
                    return;
                }
                let secs = self.bt().t_stage.elapsed().as_secs_f64();
                let st = self.browser.thumbs.as_ref().map(|t| t.stats.clone()).unwrap_or_default();
                let frames = self.frame_no;
                self.bt_note(format!("throughput cold: {} thumbnails in {secs:.1} s = {:.1} /s ({frames} UI frames so far) (decode on worker threads, GPU render+readback total {:.0} ms = {:.1} ms each; {} failed so far)", list.len(), list.len() as f64 / secs, st.gpu_ms, st.gpu_ms / st.rendered.max(1) as f64, st.failed));
                // wait for the PNG writer, then measure the disk-cache path
                self.bt().stage = 3;
                self.bt().t_stage = Instant::now();
            }
            3 => {
                let list = self.bt().bench.clone();
                let cache = cabal_map_tools::modeldb::thumb_cache_dir();
                let idx = self.browser.index.clone().unwrap();
                let written = list.iter().filter(|e| cache.join(format!("{}.png", index::thumb_key(&idx.data_dir, e))).is_file()).count();
                let fails = self.browser.thumbs.as_ref().map_or(0, |t| t.stats.failed);
                if written + fails < list.len() && self.bt().t_stage.elapsed().as_secs() < 30 {
                    return;
                }
                self.bt().cache_before = self.browser.thumbs.as_ref().map_or(0, |t| t.stats.from_cache);
                if let Some(t) = self.browser.thumbs.as_mut() {
                    t.forget_all();
                    t.set_bypass_cache(false);
                }
                self.bt().seen.clear();
                self.bt().t_stage = Instant::now();
                self.bt().stage = 31;
            }
            31 => {
                let list = self.bt().bench.clone();
                if !self.bt_all_ready(&list) {
                    if self.bt().t_stage.elapsed().as_secs() > 120 {
                        self.bt_check(false, "cache pass did not finish");
                        self.bt().stage = 99;
                    }
                    return;
                }
                let secs = self.bt().t_stage.elapsed().as_secs_f64();
                let hits = self.browser.thumbs.as_ref().map_or(0, |t| t.stats.from_cache) - self.bt().cache_before;
                self.bt_note(format!("throughput from disk cache: {} thumbnails in {secs:.2} s = {:.0} /s ({} served from cache PNGs)", list.len(), list.len() as f64 / secs, hits));
                self.bt_check(hits + 3 >= list.len(), "cached thumbnails are read back from the user cache folder");
                self.bt().stage = 4;
            }
            4 => {
                if self.doc.is_none() {
                    self.browser.grid_wants = true;
                    self.bt().stage = 20;
                    return;
                }
                self.browser.grid_wants = true;
                self.bt_placement_setup();
            }
            5 => {
                // ghost must be resident and drawn before the picture is taken
                let ready = self.r3d.as_ref().map_or(false, |r| r.ghost_ready());
                if !ready && self.bt().t_stage.elapsed().as_secs() < 20 {
                    return;
                }
                self.bt_check(ready, "ghost model loaded through the viewport loader");
                self.bt().wait = 6;
                self.bt().stage = 6;
            }
            6 => {
                let tx = self.shot_tx.clone();
                ctx.request_screenshot(move |img| {
                    let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    let _ = tx.send(png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
                });
                self.bt().stage = 7;
            }
            7 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let (out, tag) = (self.bt().args.out.clone(), self.bt().args.tag.clone());
                    let path = out.join(format!("panel_{tag}_ghost.png"));
                    let ok = std::fs::write(&path, &p).is_ok();
                    self.bt_check(ok, &format!("panel + ghost screenshot {}", path.display()));
                    let (stacked, fit) = self.browser.grid_stacked;
                    self.bt_check(stacked >= 2 && stacked >= fit, &format!("model grid stacks {stacked} rows, its height fits {fit}"));
                    self.bt_placement_check();
                    self.bt().wait = 8;
                    self.bt().stage = 8;
                }
            }
            8 => {
                let tx = self.shot_tx.clone();
                ctx.request_screenshot(move |img| {
                    let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    let _ = tx.send(png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
                });
                self.bt().stage = 9;
            }
            9 => {
                if let Ok(p) = self.shot_rx.try_recv() {
                    let (out, tag) = (self.bt().args.out.clone(), self.bt().args.tag.clone());
                    let path = out.join(format!("panel_{tag}_placed.png"));
                    let ok = std::fs::write(&path, &p).is_ok();
                    self.bt_check(ok, &format!("panel + placed entity screenshot {}", path.display()));
                    self.bt().stage = 20;
                }
            }
            20..=29 => self.bt_style_stage(ctx),
            _ => self.bt_finish(),
        }
    }

    fn bt_write_sheet(&mut self, picks: &[Entry]) {
        let (cols, rows) = (self.bt().args.cols, self.bt().args.rows);
        let idx = self.browser.index.clone().unwrap();
        let cell = 128usize;
        let (w, h) = (cols * (cell + 2) + 2, rows * (cell + 2) + 2);
        let mut img = vec![20u8; w * h * 4];
        for p in img.chunks_exact_mut(4) {
            p[3] = 255;
        }
        let mut list = String::new();
        let mut dark = 0;
        for (i, e) in picks.iter().enumerate() {
            let key = index::thumb_key(&idx.data_dir, e);
            let px = self.browser.thumbs.as_ref().and_then(|t| t.cpu.get(&key).cloned());
            list += &format!("{:>3}  {}  {} tris\n", i, e.rel, e.tris);
            let Some(px) = px else {
                list += "     (no thumbnail)\n";
                continue;
            };
            // a model that rendered as background only: nothing differs from the corner colour
            let bgp = [px[0], px[1], px[2]];
            let covered = px.chunks_exact(4).filter(|p| [p[0], p[1], p[2]] != bgp).count();
            if covered < 200 {
                dark += 1;
                list += "     (blank render)\n";
            }
            let small = half(&px, crate::thumbs::PX as usize);
            let (cx, cy) = (2 + (i % cols) * (cell + 2), 2 + (i / cols) * (cell + 2));
            for y in 0..cell {
                let dst = ((cy + y) * w + cx) * 4;
                img[dst..dst + cell * 4].copy_from_slice(&small[y * cell * 4..(y + 1) * cell * 4]);
            }
        }
        let out = self.bt().args.out.clone();
        let tag = self.bt().args.tag.clone();
        let _ = std::fs::create_dir_all(&out);
        let ok = std::fs::write(out.join(format!("sheet_{tag}.png")), index::png_rgba(w as u32, h as u32, &img)).is_ok() && std::fs::write(out.join(format!("sheet_{tag}.txt")), list).is_ok();
        self.bt_check(ok, &format!("contact sheet written to {}", out.join(format!("sheet_{tag}.png")).display()));
        self.bt_check(dark * 10 <= picks.len(), &format!("{} of {} thumbnails are blank renders", dark, picks.len()));
    }

    fn bt_placement_setup(&mut self) {
        let idx = self.browser.index.clone().unwrap();
        let Some(doc) = self.doc.as_ref() else { return };
        let known: std::collections::HashSet<String> = doc.stuff_names.iter().map(|n| n.replace('/', "\\").to_lowercase()).collect();
        let m = doc.mcl();
        // a model the map does not use yet (so the table entry creation is exercised), nearest to the middle of the list
        let cand: Vec<&Entry> = idx.entries.iter().filter(|e| e.err.is_none() && e.kind == Kind::Mesh && !known.contains(&e.lower) && e.tris > 300 && e.tris < 20000 && e.size_class() == index::SizeClass::Medium).collect();
        let Some(e) = cand.get(cand.len() / 2) else {
            self.bt_check(false, "no model outside the map table to place");
            self.bt().stage = 99;
            return;
        };
        let rel = e.rel.clone();
        let c = (m.entities.iter().map(|e| e.pos[0]).sum::<f32>() / m.entities.len().max(1) as f32).clamp(1500.0, 24000.0);
        let z = (m.entities.iter().map(|e| e.pos[2]).sum::<f32>() / m.entities.len().max(1) as f32).clamp(1500.0, 24000.0);
        let g = crate::doc::ground_height(m, c, z);
        self.bt().counts = (m.entities.len(), m.stuffs.len(), doc.ed().undo_depth().0);
        self.bt().placed_rel = rel.clone();
        self.cam.init = true;
        self.cam.mode = crate::view3d::CamMode::Orbit;
        self.cam.target = [c, g, z];
        self.cam.dist = (e.extent().iter().cloned().fold(0.0, f32::max) * 3.0).clamp(500.0, 6000.0);
        self.cam.pitch = (-35.0f32).to_radians();
        self.cam.yaw = 0.4;
        self.browser.armed = Some(rel);
        self.browser.roll();
        self.browser.pointer_override = Some([c, g, z]);
        self.bt().t_stage = Instant::now();
        self.bt().stage = 5;
    }

    fn bt_placement_check(&mut self) {
        let rel = self.bt().placed_rel.clone();
        let (n_ent, n_stuff, undo0) = self.bt().counts;
        let hit = self.browser.pointer_override.unwrap();
        // drop = the same call the pointer release makes
        self.browser.drag = None;
        self.browser_place(&rel, hit);
        let doc = self.doc.as_ref().unwrap();
        let (e1, s1, u1) = (doc.mcl().entities.len(), doc.mcl().stuffs.len(), doc.ed().undo_depth().0);
        let last = cabal_map::mcl::decode_cp949(&doc.mcl().stuffs.last().unwrap().name);
        self.bt_check(e1 == n_ent + 1 && s1 == n_stuff + 1 && u1 == undo0 + 1, &format!("one placement = +1 entity, +1 table entry, +1 undo step ({n_ent}->{e1}, {n_stuff}->{s1}, {undo0}->{u1})"));
        self.bt_check(last == rel && !last.to_lowercase().starts_with("object\\object\\"), &format!("table path is '{last}'"));
        self.browser_place(&rel, [hit[0] + 300.0, hit[1], hit[2]]);
        let doc = self.doc.as_ref().unwrap();
        self.bt_check(doc.mcl().entities.len() == n_ent + 2 && doc.mcl().stuffs.len() == n_stuff + 1, "second placement adds an entity but no second table entry");
        // keep one placed entity visible for the second screenshot, check undo of the other
        self.undo();
        let doc = self.doc.as_ref().unwrap();
        self.bt_check(doc.mcl().entities.len() == n_ent + 1 && doc.mcl().stuffs.len() == n_stuff + 1, "undo removes exactly the last placement");
        self.browser.armed = None;
        self.browser.pointer_override = None;
        if let Some(r) = self.r3d.as_mut() {
            r.set_ghost(None);
        }
    }
}
