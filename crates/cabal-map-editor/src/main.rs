//! CABAL map editor GUI: 2D/3D `.mcl` editing plus the live MCP control endpoint.
mod app;
mod bake_ui;
mod autofill_ui;
mod brush;
mod browser;
mod browser_test;
mod clipboard;
mod canvas;
mod control;
mod doc;
mod env_gpu;
mod env_ui;
mod export;
mod minimap_ui;
mod new_map_ui;
mod selection;
mod selftest;
mod server_ui;
mod settings_ui;
mod util;
mod view3d;
mod walk;
mod models;
mod problems;
mod multisel;
mod sel_panel;
mod render3d;
mod texbrush;
mod thumbs;
mod xform;
mod water_gpu;
mod water_ui;

use eframe::egui;
use std::path::PathBuf;

/// `--shot name,cellX,cellZ[,dist[,pitch_deg[,yaw_deg[,lift]]]]`: a 3D screenshot of an area during the self-test.
/// `lift` raises the orbit target above the ground (world units) for eye-level views; `--shot-clean` hides the blocked overlay.
#[derive(Clone)]
pub struct Shot {
    pub name: String,
    pub cell: (f32, f32),
    pub dist: f32,
    pub pitch_deg: f32,
    pub yaw_deg: f32,
    pub lift: f32,
    pub clean: bool,
    /// `--shot-autofill`: open the auto-fill dialog around the shot cell so the preview overlay is drawn.
    pub autofill: bool,
}

pub struct Opts {
    pub shots: Vec<Shot>,
    pub bench: bool,
    /// start with this 3D ground look (textured | colour | flat)
    pub ground: Option<String>,
    /// start with this lighting mode (editor | game)
    pub lighting: Option<String>,
    pub align: Option<PathBuf>,
    pub file: Option<PathBuf>,
    pub port: u16,
    pub no_control: bool,
    pub test_mode: bool,
    pub no_ai_edits: bool,
    pub workspace: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub server_data: Option<PathBuf>,
    pub world: Option<u32>,
    pub self_test: Option<(PathBuf, PathBuf)>,
    pub problems_shot: bool,
    /// `--browser-test`: model browser test mode (see browser_test.rs).
    pub browser_test: Option<browser_test::Args>,
}

const USAGE: &str = "cabal-map-editor [file.mcl] [--port N] [--workspace DIR] [--data-dir DIR] [--server-data DIR] [--world N] [--no-control] [--no-ai-edits] [--ground textured|colour|flat] [--lighting editor|game]\n  cabal-map-editor --self-test <file.mcl> --out <dir> [--problems-shot]\n  cabal-map-editor --browser-test <Data dir> --out <dir> [--map <file.mcl>] [--bt-cols N] [--bt-rows N] [--bt-tag name] [--bt-bench N] [--bt-filter text]\n  (--test-mode: off-screen window, accepts the `shutdown` control request)";

fn parse_args() -> Result<Opts, String> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut o = Opts { shots: Vec::new(), bench: false, ground: None, lighting: None, align: None, file: None, port: cabal_map_tools::endpoint::DEFAULT_PORT, no_control: false, test_mode: false, no_ai_edits: false, workspace: None, data_dir: None, server_data: None, world: None, self_test: None, problems_shot: false, browser_test: None };
    let (mut bt_data, mut bt_kv) = (None, Vec::<(String, String)>::new());
    let (mut st, mut out) = (None, None);
    let mut clean = false;
    let mut autofill = false;
    let mut i = 0;
    while i < raw.len() {
        let a = raw[i].as_str();
        let val = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            raw.get(*i).cloned().ok_or_else(|| format!("{} needs a value", a))
        };
        match a {
            "--port" => o.port = val(&mut i)?.parse().map_err(|_| "bad --port")?,
            "--workspace" => o.workspace = Some(PathBuf::from(val(&mut i)?)),
            "--data-dir" => o.data_dir = Some(PathBuf::from(val(&mut i)?)),
            "--server-data" => o.server_data = Some(PathBuf::from(val(&mut i)?)),
            "--world" => o.world = Some(val(&mut i)?.parse().map_err(|_| "bad --world")?),
            "--no-control" => o.no_control = true,
            "--no-ai-edits" => o.no_ai_edits = true,
            "--test-mode" => o.test_mode = true,
            "--bench" => o.bench = true,
            "--ground" => o.ground = Some(val(&mut i)?),
            "--problems-shot" => o.problems_shot = true,
            "--lighting" => o.lighting = Some(val(&mut i)?),
            "--shot" => {
                let v = val(&mut i)?;
                let p: Vec<&str> = v.split(',').collect();
                let f = |k: usize, d: f32| p.get(k).and_then(|x| x.trim().parse::<f32>().ok()).unwrap_or(d);
                if p.len() < 3 {
                    return Err("--shot name,cellX,cellZ[,dist[,pitch[,yaw[,lift]]]]".into());
                }
                o.shots.push(Shot { name: p[0].to_string(), cell: (f(1, 128.0), f(2, 128.0)), dist: f(3, 3500.0), pitch_deg: f(4, -45.0), yaw_deg: f(5, 0.0), lift: f(6, 0.0), clean: false, autofill: false });
            }
            "--shot-clean" => clean = true,
            "--shot-autofill" => autofill = true,
            "--align-report" => {
                o.align = Some(PathBuf::from(val(&mut i)?));
            }
            "--self-test" => st = Some(PathBuf::from(val(&mut i)?)),
            "--out" => out = Some(PathBuf::from(val(&mut i)?)),
            "--browser-test" => bt_data = Some(PathBuf::from(val(&mut i)?)),
            "--map" => o.file = Some(PathBuf::from(val(&mut i)?)),
            k if k.starts_with("--bt-") => bt_kv.push((k.to_string(), val(&mut i)?)),
            "-h" | "--help" => return Err(USAGE.into()),
            f if !f.starts_with('-') => o.file = Some(PathBuf::from(f)),
            _ => return Err(format!("unknown option {}\n{}", a, USAGE)),
        }
        i += 1;
    }
    for sh in o.shots.iter_mut() {
        sh.clean = clean;
        sh.autofill = autofill;
    }
    if let Some(d) = bt_data {
        o.data_dir = Some(d.clone());
        o.browser_test = Some(browser_test::Args::new(d, out.clone().ok_or("--browser-test needs --out <dir>")?, &bt_kv));
    }
    if let Some(s) = st {
        o.self_test = Some((s, out.ok_or("--self-test needs --out <dir>")?));
    }
    Ok(o)
}

fn main() {
    let opts = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{}", e);
            std::process::exit(2);
        }
    };
    if let Some(p) = &opts.align {
        std::process::exit(xform::align_main(p));
    }
    if opts.browser_test.is_some() {
        std::thread::spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(900));
            println!("BROWSERTEST FAIL watchdog");
            std::process::exit(1);
        });
    }
    if opts.self_test.is_some() {
        // hard watchdog: a stuck window must not hang the caller
        let secs = 100 + 45 * (opts.shots.len() as u64 + opts.bench as u64 * 2 + opts.problems_shot as u64 * 2);
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(secs));
            println!("SELFTEST FAIL timeout ({} s)", secs);
            std::process::exit(1);
        });
    }
    let mut vp = egui::ViewportBuilder::default().with_inner_size([1500.0, 900.0]).with_title("CABAL map editor").with_drag_and_drop(true);
    if opts.test_mode {
        vp = vp.with_position([-3000.0, -3000.0]).with_taskbar(false).with_inner_size(if opts.browser_test.is_some() { [1500.0, 900.0] } else { [1100.0, 700.0] });
    }
    let native = eframe::NativeOptions { viewport: vp, renderer: eframe::Renderer::Wgpu, ..Default::default() };
    let res = eframe::run_native("CABAL map editor", native, Box::new(move |cc| Ok(Box::new(app::App::new(cc, opts)))));
    if let Err(e) = res {
        eprintln!("eframe error: {}", e);
        std::process::exit(1);
    }
}
