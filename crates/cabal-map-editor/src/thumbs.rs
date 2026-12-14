//! Thumbnail service of the model browser. Worker threads pick what the UI currently wants (so scrolling away drops
//! queued work), reuse PNGs from the user cache or decode the model; the UI thread renders decoded models on the GPU
//! (`Renderer3D::render_thumbnail`) and uploads the result. Rendered PNGs are written to the cache by a saver thread.
use crate::models::{self, CpuModel};
use crate::render3d::Renderer3D;
use eframe::egui;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Stored size: twice the 128 px shown, so hi-dpi screens stay sharp.
pub const PX: u32 = 256;
/// Textures kept in memory (256 KB each); the oldest unused ones are dropped beyond this.
const KEEP: usize = 600;

#[derive(Clone)]
pub struct Want {
    pub key: String,
    pub rel: String,
}

struct Shared {
    wanted: Mutex<Vec<Want>>,
    claimed: Mutex<HashSet<String>>,
    stop: AtomicBool,
    data_dir: PathBuf,
    cache_dir: PathBuf,
    bypass_cache: AtomicBool,
}

enum Msg {
    Cached(String, Vec<u8>),
    Model(String, Box<CpuModel>),
    Fail(String, String),
}

pub enum Thumb {
    Ready(egui::TextureHandle),
    Failed(String),
}

#[derive(Default, Clone)]
pub struct ThumbStats {
    pub rendered: usize,
    pub from_cache: usize,
    pub failed: usize,
    /// Time the UI thread spent in GPU render + readback.
    pub gpu_ms: f64,
}

pub struct Thumbs {
    shared: Arc<Shared>,
    rx: Receiver<Msg>,
    saver: Sender<(PathBuf, Vec<u8>)>,
    tex: HashMap<String, (Thumb, u64)>,
    /// Finished keys whose claim is released with the next work list (the old list may still name them).
    finished: Vec<String>,
    frame: u64,
    pub stats: ThumbStats,
    /// Test mode: keep the RGBA pixels of every finished thumbnail (contact sheet).
    pub keep_cpu: bool,
    pub cpu: HashMap<String, Vec<u8>>,
}

fn decode_cached(p: &Path) -> Option<Vec<u8>> {
    let img = image::open(p).ok()?.to_rgba8();
    (img.dimensions() == (PX, PX)).then(|| img.into_raw())
}

fn worker(sh: Arc<Shared>, tx: std::sync::mpsc::SyncSender<Msg>) {
    loop {
        if sh.stop.load(Ordering::Relaxed) {
            return;
        }
        let job = {
            let w = sh.wanted.lock().unwrap();
            let mut c = sh.claimed.lock().unwrap();
            let j = w.iter().find(|x| !c.contains(&x.key)).cloned();
            if let Some(j) = &j {
                c.insert(j.key.clone());
            }
            j
        };
        let Some(w) = job else {
            std::thread::sleep(Duration::from_millis(8));
            continue;
        };
        let png = sh.cache_dir.join(format!("{}.png", w.key));
        let cached = if sh.bypass_cache.load(Ordering::Relaxed) { None } else { decode_cached(&png) };
        let msg = match cached {
            Some(px) => Msg::Cached(w.key, px),
            // a decoder panic must fail one model, not silently kill the worker
            None => match std::panic::catch_unwind(|| models::load_model(Some(&sh.data_dir), &w.rel)) {
                Ok(Ok(m)) => Msg::Model(w.key, Box::new(m)),
                Ok(Err(e)) => Msg::Fail(w.key, e.reason),
                Err(_) => Msg::Fail(w.key, "decoder crashed on this file".into()),
            },
        };
        if tx.send(msg).is_err() {
            return;
        }
    }
}

impl Thumbs {
    pub fn new(data_dir: &Path, cache_dir: PathBuf) -> Thumbs {
        let shared = Arc::new(Shared { wanted: Mutex::new(Vec::new()), claimed: Mutex::new(HashSet::new()), stop: AtomicBool::new(false), data_dir: data_dir.to_path_buf(), cache_dir, bypass_cache: AtomicBool::new(false) });
        // small bound: decoded models wait here, so a slow UI thread never lets memory grow
        let (tx, rx) = sync_channel::<Msg>(6);
        let n = std::thread::available_parallelism().map_or(4, |n| n.get()).saturating_sub(2).clamp(2, 4);
        for _ in 0..n {
            let (sh, tx) = (shared.clone(), tx.clone());
            std::thread::spawn(move || worker(sh, tx));
        }
        let (saver, srx) = channel::<(PathBuf, Vec<u8>)>();
        std::thread::spawn(move || {
            for (p, rgba) in srx {
                if let Some(d) = p.parent() {
                    let _ = std::fs::create_dir_all(d);
                }
                let _ = std::fs::write(&p, cabal_ebm::index::png_rgba(PX, PX, &rgba));
            }
        });
        Thumbs { shared, rx, saver, tex: HashMap::new(), finished: Vec::new(), frame: 0, stats: ThumbStats::default(), keep_cpu: false, cpu: HashMap::new() }
    }

    pub fn set_bypass_cache(&self, b: bool) {
        self.shared.bypass_cache.store(b, Ordering::Relaxed);
    }

    pub fn get(&mut self, key: &str) -> Option<&Thumb> {
        let f = self.frame;
        self.tex.get_mut(key).map(|e| {
            e.1 = f;
            &e.0
        })
    }

    pub fn has(&self, key: &str) -> bool {
        self.tex.contains_key(key)
    }

    pub fn forget_all(&mut self) {
        self.tex.clear();
        self.cpu.clear();
    }

    /// Replaces the work list (nearest first); finished and failed keys are skipped.
    pub fn set_wanted(&mut self, list: Vec<Want>) {
        let list: Vec<Want> = list.into_iter().filter(|w| !self.tex.contains_key(&w.key)).take(64).collect();
        let mut w = self.shared.wanted.lock().unwrap();
        *w = list;
        let mut c = self.shared.claimed.lock().unwrap();
        for k in self.finished.drain(..) {
            c.remove(&k);
        }
    }

    /// Paths being worked on right now (progress / stall diagnostics).
    pub fn in_flight(&self) -> Vec<String> {
        let w = self.shared.wanted.lock().unwrap();
        let c = self.shared.claimed.lock().unwrap();
        w.iter().filter(|x| c.contains(&x.key) && !self.finished.contains(&x.key)).map(|x| x.rel.clone()).collect()
    }

    pub fn pending(&self) -> usize {
        let w = self.shared.wanted.lock().unwrap();
        let c = self.shared.claimed.lock().unwrap();
        w.iter().filter(|x| !self.tex.contains_key(&x.key) || c.contains(&x.key)).count()
    }

    /// Uploads finished work; renders at most `budget` worth of GPU time per call. Returns true while more may arrive.
    pub fn pump(&mut self, ctx: &egui::Context, r3d: &mut Renderer3D, budget: Duration) -> bool {
        self.frame += 1;
        let t0 = Instant::now();
        while let Ok(msg) = self.rx.try_recv() {
            let (key, rgba) = match msg {
                Msg::Cached(k, px) => {
                    self.stats.from_cache += 1;
                    (k, Ok(px))
                }
                Msg::Model(k, m) => {
                    let t = Instant::now();
                    let r = r3d.render_thumbnail(&m, PX);
                    self.stats.gpu_ms += t.elapsed().as_secs_f64() * 1000.0;
                    if let Ok(px) = &r {
                        self.stats.rendered += 1;
                        let _ = self.saver.send((self.shared.cache_dir.join(format!("{k}.png")), px.clone()));
                    }
                    (k, r)
                }
                Msg::Fail(k, e) => (k, Err(e)),
            };
            self.finished.push(key.clone());
            let thumb = match rgba {
                Ok(px) => {
                    let img = egui::ColorImage::from_rgba_unmultiplied([PX as usize, PX as usize], &px);
                    if self.keep_cpu {
                        self.cpu.insert(key.clone(), px);
                    }
                    Thumb::Ready(ctx.load_texture(format!("thumb_{key}"), img, egui::TextureOptions::LINEAR))
                }
                Err(e) => {
                    self.stats.failed += 1;
                    Thumb::Failed(e)
                }
            };
            self.tex.insert(key, (thumb, self.frame));
            if t0.elapsed() >= budget {
                break;
            }
        }
        if self.tex.len() > KEEP {
            let mut order: Vec<(u64, String)> = self.tex.iter().filter(|(_, v)| v.1 + 2 < self.frame).map(|(k, v)| (v.1, k.clone())).collect();
            order.sort();
            for (_, k) in order.into_iter().take(self.tex.len() - KEEP + 100) {
                self.tex.remove(&k);
            }
        }
        self.pending() > 0
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}
