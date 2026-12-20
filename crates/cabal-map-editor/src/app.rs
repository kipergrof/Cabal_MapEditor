use crate::brush::*;
use crate::control::{self, Control, Job};
use crate::doc::Doc;
use crate::selftest::SelfTest;
use crate::util::*;
use crate::Opts;
use cabal_map::edit::Rect as CRect;
use cabal_map::mcl::*;
use cabal_map::validate::{validate, Severity};
use cabal_map::Tmap;
use cabal_map_tools::settings::Settings;
use cabal_map_tools::{result_json, Config, Out};
use eframe::egui::{self, vec2, Color32, RichText, Vec2};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Instant;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tab {
    Map2D,
    Map3D,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RightTab {
    Entities,
    Textures,
    Changes,
    Ai,
    Models,
    Server,
}

/// Side panel width limits: a stored or content-driven width outside them is clamped.
pub const RIGHT_MIN: f32 = 240.0;
pub const RIGHT_MAX: f32 = 560.0;
const LEFT_MIN: f32 = 200.0;
const LEFT_MAX: f32 = 480.0;

/// 3D ground look.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GroundMode {
    Textured,
    ColourMap,
    Flat,
}

impl GroundMode {
    pub const ALL: [GroundMode; 3] = [GroundMode::Textured, GroundMode::ColourMap, GroundMode::Flat];
    pub fn label(self) -> &'static str {
        match self {
            GroundMode::Textured => "textured",
            GroundMode::ColourMap => "colour map only",
            GroundMode::Flat => "flat",
        }
    }
    pub fn parse(s: &str) -> Option<GroundMode> {
        match s.to_ascii_lowercase().as_str() {
            "textured" | "tex" | "ground" => Some(GroundMode::Textured),
            "colour" | "color" | "colourmap" | "colour-map" | "colormap" => Some(GroundMode::ColourMap),
            "flat" => Some(GroundMode::Flat),
            _ => None,
        }
    }
}

pub struct Layers {
    /// 3D ground look (textured / colour map only / flat)
    pub ground: GroundMode,
    /// 2D map shows the baked colour map
    pub colour: bool,
    /// 2D map shows the composed ground (tile textures + colour map)
    pub ground2d: bool,
    pub shade: bool,
    pub blocked: bool,
    pub grid: bool,
    pub blocks: bool,
    pub entities: bool,
    pub npcs: bool,
    pub warps: bool,
    pub water: bool,
    /// 3D: outline the cells whose step / collision layer lies above the drawn ground
    pub step: bool,
}

pub struct View2D {
    pub scale: f32,
    /// Offset in points from the canvas top-left to cell (0,0).
    pub origin: Vec2,
    pub rect: egui::Rect,
    pub fit: bool,
    pub focus: Option<CRect>,
}

pub enum Press {
    Stroke { last: (i32, i32), at: Instant, any: bool },
    Rect { start: (i32, i32) },
    Drag { id: usize, grab: [f32; 2], start: [f32; 3], moved: bool, rotating: bool },
    /// Gizmo handle drag: axis 0..2 = translate, 3 = yaw ring; `t0` = grab parameter (translate) or last angle (ring).
    Gizmo { id: usize, axis: usize, start: [f32; 3], t0: f32, moved: bool },
}

pub struct LogEntry {
    pub t: String,
    pub tool: String,
    pub args: String,
    pub ok: bool,
    pub note: String,
}

pub struct Issues {
    pub ver: u64,
    pub lines: Vec<(Severity, String)>,
    pub client_block_changed: bool,
}

pub struct App {
    pub test_mode: bool,
    pub cfg: Config,
    pub doc: Option<Doc>,
    pub tools: ToolState,
    pub view: View2D,
    pub tab: Tab,
    pub right: RightTab,
    pub layers: Layers,
    pub srv: crate::server_ui::ServerUi,
    pub selected: Option<usize>,
    pub ms: crate::multisel::MultiSel,
    pub hover: Option<(i32, i32, [f32; 2])>,
    pub press: Option<Press>,
    pub recent: Vec<PathBuf>,
    pub msg: (String, bool),
    pub control: Option<Control>,
    pub allow_ai: bool,
    pub ai_log: VecDeque<LogEntry>,
    pub ent_filter: String,
    pub model_filter: String,
    pub ebm: Option<Vec<String>>,
    pub ebm_rx: Option<Receiver<Vec<String>>>,
    pub issues: Option<Issues>,
    pub last_saved: Option<PathBuf>,
    pub cam: crate::view3d::Cam,
    pub r3d: Option<crate::render3d::Renderer3D>,
    pub rsettings: crate::render3d::RenderSettings,
    /// Screenshot requests waiting for the 3D view to settle (models loading): (job, queued at, queued frame).
    pub pending_shots: Vec<(Job, Instant, u64)>,
    pub frame_no: u64,
    pub vp3d: egui::Rect,
    pub pick_override: Option<Option<usize>>,
    pub rs: Option<eframe::egui_wgpu::RenderState>,
    pub mini: View2D,
    pub in_minimap: bool,
    pub selftest: Option<SelfTest>,
    /// last frame's right panel rect and tab-bar rect (self-test regression check)
    pub right_rects: (egui::Rect, egui::Rect),
    pub shot_tx: Sender<Vec<u8>>,
    pub shot_rx: Receiver<Vec<u8>>,
    pub title: String,
    pub close_ok: bool,
    pub export: crate::export::ExportState,
    pub new_map: crate::new_map_ui::NewMapState,
    pub minimap: crate::minimap_ui::MinimapState,
    pub settings: Settings,
    pub settings_dlg: Option<crate::settings_ui::Draft>,
    pub problems: crate::problems::ProblemsState,
    pub bake: crate::bake_ui::BakeUi,
    pub autofill: crate::autofill_ui::AutofillState,
    pub browser: crate::browser::Browser,
    pub walk: crate::walk::WalkMode,
    pub auto: crate::autosave_ui::Autosave,
    pub scatter: crate::scatter_ui::ScatterUi,
    pub playtest: crate::playtest_ui::PlaytestState,
}

fn recent_file() -> PathBuf {
    cabal_map_tools::endpoint::endpoint_file().with_file_name("recent.json")
}

pub fn png_bytes(w: usize, h: usize, rgba: &[u8]) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out).write_image(rgba, w as u32, h as u32, image::ExtendedColorType::Rgba8).map_err(|e| e.to_string())?;
    Ok(out)
}

fn first_text(o: &[Out]) -> String {
    o.iter().find_map(|x| if let Out::Text(t) = x { Some(t.lines().next().unwrap_or("").to_string()) } else { None }).unwrap_or_default()
}

fn text_ok(t: String) -> Result<Vec<Out>, String> {
    Ok(vec![Out::Text(t)])
}

/// Korean NPC / model names: adds a Windows system font as fallback when one exists (no font files are bundled).
fn install_cjk_font(ctx: &egui::Context) {
    let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    for f in ["malgun.ttf", "gulim.ttc", "batang.ttc", "msgothic.ttc"] {
        let p = win.join("Fonts").join(f);
        if let Ok(bytes) = std::fs::read(&p) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("cjk".into(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
            for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(fam).or_default().push("cjk".into());
            }
            ctx.set_fonts(fonts);
            return;
        }
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, o: Opts) -> App {
        let first_run = Settings::is_first_run();
        let mut settings = Settings::resolved();
        if let Some(w) = &o.workspace {
            settings.workspace = Some(w.clone());
        }
        if let Some(d) = &o.data_dir {
            settings.data_dir = Some(d.clone());
        }
        if let Some(d) = &o.server_data {
            settings.server_data_dir = Some(d.clone());
        }
        let cfg = settings.to_config(false);
        let (shot_tx, shot_rx) = channel();
        let ctx = cc.egui_ctx.clone();
        install_cjk_font(&ctx);
        let control = if o.no_control {
            None
        } else {
            match control::start(ctx.clone(), o.port) {
                Ok(c) => Some(c),
                Err(e) => {
                    eprintln!("control endpoint disabled: {}", e);
                    None
                }
            }
        };
        let recent: Vec<PathBuf> = std::fs::read(recent_file())
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
            .unwrap_or_default()
            .into_iter()
            .map(PathBuf::from)
            .collect();
        let mut app = App {
            test_mode: o.test_mode,
            cfg,
            doc: None,
            tools: ToolState::default(),
            view: View2D { scale: 3.0, origin: vec2(0.0, 0.0), rect: egui::Rect::NOTHING, fit: true, focus: None },
            tab: Tab::Map3D,
            right: RightTab::Entities,
            layers: Layers { ground: GroundMode::Textured, colour: true, ground2d: false, shade: false, blocked: true, grid: false, blocks: true, entities: true, npcs: true, warps: true, water: true, step: false },
            srv: crate::server_ui::ServerUi::new(o.world),
            selected: None,
            ms: Default::default(),
            hover: None,
            press: None,
            recent,
            msg: ("Open a .mcl or .map (File > Open, drag a file here, or pass it on the command line).".into(), false),
            control,
            allow_ai: !o.no_ai_edits,
            ai_log: VecDeque::new(),
            ent_filter: String::new(),
            model_filter: String::new(),
            ebm: None,
            ebm_rx: None,
            issues: None,
            last_saved: None,
            cam: crate::view3d::Cam::default(),
            r3d: None,
            rsettings: crate::render3d::RenderSettings::default(),
            pending_shots: Vec::new(),
            frame_no: 0,
            vp3d: egui::Rect::NOTHING,
            pick_override: None,
            rs: cc.wgpu_render_state.clone(),
            mini: View2D { scale: 1.0, origin: vec2(0.0, 0.0), rect: egui::Rect::NOTHING, fit: true, focus: None },
            in_minimap: false,
            selftest: None,
            right_rects: (egui::Rect::NOTHING, egui::Rect::NOTHING),
            shot_tx,
            shot_rx,
            title: String::new(),
            close_ok: false,
            export: crate::export::ExportState::default(),
            new_map: Default::default(),
            minimap: Default::default(),
            settings,
            settings_dlg: None,
            problems: Default::default(),
            bake: Default::default(),
            autofill: Default::default(),
            browser: crate::browser::Browser::new(),
            walk: Default::default(),
            auto: crate::autosave_ui::Autosave::new(o.self_test.is_none(), &ctx),
            scatter: Default::default(),
            playtest: Default::default(),
        };
        app.autosave_open_dialog(true);
        if first_run && !o.test_mode && o.self_test.is_none() && o.file.is_none() {
            app.settings_open(true);
        }
        if let Some(m) = o.lighting.as_deref().and_then(crate::env_gpu::LightMode::parse) {
            app.rsettings.env.mode = m;
        }
        if let Some(g) = o.ground.as_deref().and_then(GroundMode::parse) {
            app.layers.ground = g;
        }
        let first = match &o.self_test {
            Some((f, _)) => Some(f.clone()),
            None => o.file.clone(),
        };
        if let Some(f) = first {
            app.open_path(&ctx, &f);
        }
        if let Some(bt) = o.browser_test {
            app.browser.btest = Some(crate::browser_test::BTest::new(bt));
        }
        if let Some((src, out)) = o.self_test {
            if o.problems_shot {
                app.problems.shot = Some(crate::problems::ShotJob::new(out.clone()));
            }
            app.selftest = Some(SelfTest::new(out, o.shots.clone(), o.bench, src));
        }
        app
    }

    pub fn say(&mut self, m: impl Into<String>, err: bool) {
        self.msg = (m.into(), err);
    }

    /// Makes `d` the current document and resets everything that belongs to the previous one.
    pub fn adopt_doc(&mut self, d: Doc) {
        self.autosave_leave_doc();
        self.autosave_new_doc();
        self.doc = Some(d);
        self.selected = None;
        self.press = None;
        self.view.fit = true;
        self.issues = None;
        self.problems.reset_for_new_doc();
        self.ebm = None;
        self.ebm_rx = None;
        self.last_saved = None;
        self.mini.fit = true;
        self.cam.init = false;
        self.walk_reset();
        self.reset_models();
        self.scatter.stroke = None;
        self.scatter.preview = None;
    }

    pub fn open_path(&mut self, ctx: &egui::Context, p: &Path) {
        match Doc::open(p, self.cfg.clone(), ctx) {
            Ok(d) => {
                self.adopt_doc(d);
                self.recent.retain(|r| r != p);
                self.recent.insert(0, p.to_path_buf());
                self.recent.truncate(10);
                let list: Vec<String> = self.recent.iter().map(|r| r.to_string_lossy().into_owned()).collect();
                if let Some(dir) = recent_file().parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(recent_file(), serde_json::to_vec(&list).unwrap_or_default());
                self.say(format!("opened {}", p.display()), false);
                ctx.request_repaint();
            }
            Err(e) => self.say(format!("open failed: {}", e), true),
        }
    }

    /// Rebuilds the model source for the current document's data dir and drops cached GPU models.
    pub fn reset_models(&mut self) {
        let dd = self.doc.as_ref().and_then(|d| d.ed().data_dir.clone());
        if let Some(r) = self.r3d.as_mut() {
            r.reset_map();
            r.set_data_dir(dd);
        }
    }

    pub fn shot_rect(&self) -> egui::Rect {
        if self.tab == Tab::Map3D { self.vp3d } else { self.view.rect }
    }

    pub fn modified(&self) -> bool {
        self.doc.as_ref().map_or(false, |d| d.modified) || self.srv_modified()
    }

    /// Asks before discarding unsaved changes (skipped in test mode).
    pub fn confirm_discard(&self) -> bool {
        if !self.modified() || self.test_mode || self.selftest.is_some() {
            return true;
        }
        rfd::MessageDialog::new()
            .set_title("Unsaved changes")
            .set_description("The map has unsaved changes (the file on disk is never overwritten; use Save As). Discard them? A recovery copy is kept for 7 days (File > Recover...).")
            .set_buttons(rfd::MessageButtons::YesNo)
            .show()
            == rfd::MessageDialogResult::Yes
    }

    pub fn default_map_dir(&self) -> Option<PathBuf> {
        self.cfg.data_dir.as_ref().map(|d| d.join("Map")).filter(|d| d.is_dir())
    }

    fn action_open(&mut self, ctx: &egui::Context) {
        if !self.confirm_discard() {
            return;
        }
        let mut d = rfd::FileDialog::new().add_filter("CABAL map (.mcl) or original source (.map)", &["mcl", "map"]).set_title("Open .mcl / .map");
        if let Some(dir) = self.default_map_dir() {
            d = d.set_directory(dir);
        }
        if let Some(p) = d.pick_file() {
            self.open_path(ctx, &p);
        }
    }

    pub fn save_to(&mut self, out: &Path) -> Result<String, String> {
        let Some(doc) = self.doc.as_mut() else { return Err("no map open".into()) };
        let o = doc.tool("map_save", json!({"out_path": out.to_string_lossy()}))?;
        doc.unsaved = false;
        doc.modified = !doc.ed().diff().is_empty();
        self.last_saved = Some(out.to_path_buf());
        self.autosave_saved();
        Ok(o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
    }

    pub fn action_save_as_now(&mut self) {
        let Some(doc) = &self.doc else { return };
        let _ = std::fs::create_dir_all(&self.cfg.workspace);
        let mut name = doc.name.clone();
        // never offer the original file as the target
        if self.cfg.workspace.join(&name) == doc.path {
            name = format!("{}_recovered.mcl", name.trim_end_matches(".mcl"));
        }
        let dlg = rfd::FileDialog::new().set_title("Save As (never the opened file)").set_directory(&self.cfg.workspace).set_file_name(name).add_filter("CABAL map", &["mcl"]);
        if let Some(p) = dlg.save_file() {
            match self.save_to(&p) {
                Ok(t) => self.say(t.replace('\n', "  |  "), t.contains("WARNING")),
                Err(e) => self.say(format!("save refused: {}", e), true),
            }
        }
    }

    fn action_export_tmap(&mut self) {
        let Some(doc) = &self.doc else { return };
        let n = crate::doc::world_number(&doc.name);
        let mut d = rfd::FileDialog::new().set_title("Base server tmap (read only)").add_filter("tmap", &["bin"]);
        if let Some(n) = n {
            d = d.set_file_name(format!("world{}-tmap.bin", n));
        }
        let Some(base) = d.pick_file() else { return };
        let out_dir = self.last_saved.as_ref().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| self.cfg.workspace.clone());
        let out = out_dir.join(base.file_name().unwrap_or_default());
        let res = (|| -> Result<String, String> {
            let doc = self.doc.as_ref().ok_or("no map open")?;
            doc.sess.check_target(&out, &[base.as_path()])?;
            let mut t = Tmap::load(&base).map_err(|e| e.0)?;
            let before = t.diff_blocked(&doc.mcl().attr).len();
            let nw = t.sync_from_attr(&doc.mcl().attr);
            std::fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
            t.save(&out).map_err(|e| e.0)?;
            Ok(format!("tmap written {} (mismatches {}, dwords {})", out.display(), before, nw))
        })();
        match res {
            Ok(t) => self.say(t, false),
            Err(e) => self.say(format!("tmap export refused: {}", e), true),
        }
    }

    pub fn undo(&mut self) {
        self.ms_close_nudge();
        let n0 = self.doc.as_ref().map_or(0, |d| d.mcl().entities.len());
        if let Some(d) = self.doc.as_mut() {
            let _ = d.ed_mut().undo();
            d.changed = true;
        }
        self.ms_after_history(n0);
    }
    pub fn redo(&mut self) {
        self.ms_close_nudge();
        let n0 = self.doc.as_ref().map_or(0, |d| d.mcl().entities.len());
        if let Some(d) = self.doc.as_mut() {
            let _ = d.ed_mut().redo();
            d.changed = true;
        }
        self.ms_after_history(n0);
    }
    pub fn delete_selected(&mut self) {
        self.ms_delete();
    }
    pub fn clone_selected(&mut self) {
        self.ms_duplicate();
    }

    /// Centres the 2D view on a cell rect (applied when the canvas rect is known).
    pub fn focus(&mut self, r: CRect) {
        self.view.focus = Some(r);
        self.cam.focus_rect = Some(r);
    }

    // ---- control endpoint (the AI link) -----------------------------------------------------------------------

    fn log_ai(&mut self, tool: &str, args: &Value, ok: bool, note: &str) {
        let mut a = args.to_string();
        if a.len() > 140 {
            a.truncate(140);
            a += "...";
        }
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let t = format!("{:02}:{:02}:{:02}", secs / 3600 % 24, secs / 60 % 60, secs % 60);
        self.ai_log.push_back(LogEntry { t, tool: tool.into(), args: a, ok, note: note.chars().take(160).collect() });
        while self.ai_log.len() > 300 {
            self.ai_log.pop_front();
        }
    }

    fn err_json(msg: &str) -> Value {
        result_json(Err(msg.to_string()))
    }

    fn entity_focus_rect(&self, id: usize) -> Result<CRect, String> {
        let doc = self.doc.as_ref().ok_or("no map open")?;
        let e = doc.mcl().entities.get(id).ok_or(format!("entity {} does not exist", id))?;
        let (cx, cz) = (cell_of(e.pos[0]), cell_of(e.pos[2]));
        Ok(CRect::new((cx - 12).max(0), (cz - 12).max(0), (cx + 12).min(255), (cz + 12).min(255)))
    }

    /// Runs one tool call from the control endpoint on the UI thread; the reply may arrive later (screenshots).
    pub fn run_job(&mut self, ctx: &egui::Context, job: Job) {
        let Job { tool, args, reply } = job;
        let log_args = args.clone();
        if tool == "shutdown" {
            if self.test_mode {
                self.close_ok = true;
                let _ = reply.send(result_json(text_ok("shutting down".into())));
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                let _ = reply.send(Self::err_json("shutdown is only available in --test-mode"));
            }
            return;
        }
        if self.test_mode && (tool == "autosave_offers" || tool == "autosave_restore") {
            let r = self.autosave_test_tool(ctx, &tool, &args);
            let _ = reply.send(result_json(r.and_then(text_ok)));
            return;
        }
        if tool == "map_new" {
            let r = self.ai_new_map(ctx, &args);
            self.log_ai(&tool, &log_args, r.is_ok(), r.as_ref().map(|s| s.as_str()).unwrap_or_else(|e| e.as_str()));
            let _ = reply.send(result_json(r.and_then(text_ok)));
            return;
        }
        if cabal_map_tools::modeldb::is_model_tool(&tool) {
            let r = self.model_tool(&tool, &args);
            self.log_ai(&tool, &log_args, r.is_ok(), r.as_ref().map(|_| "ok").unwrap_or_else(|e| e.as_str()));
            let _ = reply.send(result_json(r));
            return;
        }
        if tool == "map_open" {
            let r = self.ai_open(ctx, &args);
            self.log_ai(&tool, &log_args, r.is_ok(), r.as_ref().map(|s| s.as_str()).unwrap_or_else(|e| e.as_str()));
            let _ = reply.send(result_json(r.and_then(text_ok)));
            return;
        }
        if self.doc.is_none() {
            self.log_ai(&tool, &log_args, false, "no map open");
            let _ = reply.send(Self::err_json("no map open in the editor: call map_open (or open a file in the window)"));
            return;
        }
        if tool == "map_playtest" {
            let r = self.playtest_ai(ctx, &args);
            self.log_ai(&tool, &log_args, r.is_ok(), r.as_ref().map(|s| s.as_str()).unwrap_or_else(|e| e.as_str()));
            let _ = reply.send(result_json(r.and_then(text_ok)));
            return;
        }
        if cabal_map_tools::is_edit_tool(&tool) && !self.allow_ai {
            self.log_ai(&tool, &log_args, false, "edits disabled");
            let _ = reply.send(Self::err_json("AI edits are switched off in the editor (status bar: 'Allow AI edits'). Ask the user to enable them."));
            return;
        }
        if tool == "map_export_map" {
            // long job: runs on a worker thread, the reply is sent when it finishes
            match cabal_map_tools::export::args_from_json(&args, &self.cfg) {
                Ok(a) => {
                    self.log_ai(&tool, &log_args, true, "started");
                    self.export_start(ctx, a, Some(reply));
                }
                Err(e) => {
                    self.log_ai(&tool, &log_args, false, &e);
                    let _ = reply.send(Self::err_json(&e));
                }
            }
            return;
        }
        match tool.as_str() {
            "map_focus" => {
                let r = (|| -> Result<String, String> {
                    let rect = if let Some(v) = args.get("entity").and_then(|v| v.as_u64()) {
                        let r = self.entity_focus_rect(v as usize)?;
                        self.selected = Some(v as usize);
                        r
                    } else if let Some(a) = args.get("rect").and_then(|v| v.as_array()).filter(|a| a.len() == 4) {
                        let v: Vec<i32> = a.iter().map(|x| x.as_i64().unwrap_or(0) as i32).collect();
                        CRect::new(v[0].min(v[2]).max(0), v[1].min(v[3]).max(0), v[0].max(v[2]).min(255), v[1].max(v[3]).min(255))
                    } else {
                        return Err("give 'rect' [x0,z0,x1,z1] or 'entity'".into());
                    };
                    self.focus(rect);
                    Ok(format!("view focused on cells {},{} .. {},{}", rect.x0, rect.z0, rect.x1, rect.z1))
                })();
                self.log_ai(&tool, &log_args, r.is_ok(), r.as_ref().map(|s| s.as_str()).unwrap_or_else(|e| e.as_str()));
                let _ = reply.send(result_json(r.and_then(text_ok)));
            }
            "map_camera" => {
                let r = (|| -> Result<String, String> {
                    let c = args.get("cell").and_then(|v| v.as_array()).filter(|a| a.len() == 2).ok_or("give 'cell' [cx, cz]")?;
                    let (cx, cz) = (c[0].as_f64().ok_or("cell must be numbers")? as f32, c[1].as_f64().ok_or("cell must be numbers")? as f32);
                    if !(0.0..256.0).contains(&cx) || !(0.0..256.0).contains(&cz) {
                        return Err("cell must be inside the map (0..256)".into());
                    }
                    let num = |k: &str, d: f32| args.get(k).and_then(|v| v.as_f64()).map_or(d, |v| v as f32);
                    let (dist, pitch, yaw, lift) = (num("dist", 14.0).clamp(1.0, 300.0), num("pitch", -30.0).clamp(-89.0, 10.0), num("yaw", 45.0), num("lift", 120.0));
                    let (x, z) = (cx * 100.0 + 50.0, cz * 100.0 + 50.0);
                    let ground = self.doc.as_ref().map_or(0.0, |d| d.surface().height(x, z));
                    self.tab = Tab::Map3D;
                    self.cam.init = true;
                    self.cam.focus_rect = None;
                    self.cam.mode = crate::view3d::CamMode::Orbit;
                    self.cam.target = [x, ground + lift, z];
                    self.cam.dist = dist * 100.0;
                    self.cam.pitch = pitch.to_radians();
                    self.cam.yaw = yaw.to_radians();
                    // blocked=false shows the map as a player sees it (no red walkability layer)
                    if let Some(b) = args.get("blocked").and_then(|v| v.as_bool()) {
                        self.layers.blocked = b;
                    }
                    Ok(format!("3D camera on cell [{cx:.0},{cz:.0}] from {dist:.0} cells, pitch {pitch:.0}, yaw {yaw:.0}; call map_view screenshot=true to see it"))
                })();
                self.log_ai(&tool, &log_args, r.is_ok(), r.as_ref().map(|s| s.as_str()).unwrap_or_else(|e| e.as_str()));
                let _ = reply.send(result_json(r.and_then(text_ok)));
            }
            "map_select" => {
                let r = self.ms_ai_select(&args);
                self.log_ai(&tool, &log_args, r.is_ok(), r.as_ref().map(|s| s.as_str()).unwrap_or_else(|e| e.as_str()));
                let _ = reply.send(result_json(r.and_then(text_ok)));
            }
            "map_view" if args.get("screenshot").and_then(|v| v.as_bool()).unwrap_or(false) => {
                self.log_ai(&tool, &log_args, true, "viewport screenshot");
                let crop = self.shot_rect();
                let ppp = ctx.pixels_per_point();
                ctx.request_screenshot(move |img| {
                    let r = img.region(&crop, Some(ppp));
                    let rgba: Vec<u8> = r.pixels().iter().flat_map(|c| c.to_array()).collect();
                    let res = match png_bytes(r.resolution()[0], r.resolution()[1], &rgba) {
                        Ok(p) => result_json(Ok(vec![Out::Text(format!("editor viewport screenshot {}x{} px", r.resolution()[0], r.resolution()[1])), Out::Image(p)])),
                        Err(e) => result_json(Err(e)),
                    };
                    let _ = reply.send(res);
                });
            }
            _ => {
                let before = self.doc.as_ref().unwrap().ed().undo_depth();
                let r = self.doc.as_mut().unwrap().tool(&tool, args);
                let after = self.doc.as_ref().unwrap().ed().undo_depth();
                // the undo depth stays put once the history is full, so edit tools count too
                if before != after || cabal_map_tools::is_edit_tool(&tool) {
                    // entity ids shift on delete/undo: drop a selection that may point elsewhere now
                    self.ms_after_tool(&tool);
                }
                if tool == "map_save" {
                    if let (Ok(_), Some(o)) = (&r, log_args.get("out_path").and_then(|v| v.as_str())) {
                        let p = PathBuf::from(o);
                        self.last_saved = Some(if p.is_absolute() { p } else { self.cfg.workspace.join(p) });
                        self.autosave_saved();
                    }
                }
                let mut r = r;
                if tool == "map_info" {
                    let line = self.autosave_info_line();
                    if let Ok(o) = r.as_mut() {
                        o.push(Out::Text(line));
                    }
                }
                let note = match &r {
                    Ok(o) => first_text(o),
                    Err(e) => e.clone(),
                };
                self.log_ai(&tool, &log_args, r.is_ok(), &note);
                let _ = reply.send(result_json(r));
            }
        }
        ctx.request_repaint();
    }

    fn ai_open(&mut self, ctx: &egui::Context, args: &Value) -> Result<String, String> {
        let path = args.get("path").and_then(|v| v.as_str()).ok_or("missing string argument 'path'")?;
        if !path.to_lowercase().ends_with(".mcl") && !path.to_lowercase().ends_with(".map") {
            return Err("path must be a .mcl or .map file".into());
        }
        if !self.allow_ai {
            return Err("AI edits are switched off in the editor, so it will not switch documents".into());
        }
        let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
        if self.modified() && !force {
            return Err("the editor has unsaved changes; save them with map_save (or undo them), or pass \"force\": true to discard".into());
        }
        let p = PathBuf::from(path);
        if !p.is_file() {
            return Err(format!("{}: not a file", path));
        }
        self.open_path(ctx, &p);
        if self.doc.as_ref().map_or(false, |d| d.path == p) {
            let info = self.doc.as_mut().unwrap().tool("map_info", json!({}));
            let mut s = format!("editor opened {}\n", p.display());
            for x in info.unwrap_or_default() {
                if let Out::Text(t) = x {
                    s += &t;
                }
            }
            Ok(s)
        } else {
            Err(self.msg.0.clone())
        }
    }

    /// Screenshot of the canvas area -> PNG bytes through `shot_rx`.
    pub fn screenshot_canvas(&self, ctx: &egui::Context) {
        let crop = self.shot_rect();
        let ppp = ctx.pixels_per_point();
        let tx = self.shot_tx.clone();
        ctx.request_screenshot(move |img| {
            let r = img.region(&crop, Some(ppp));
            let rgba: Vec<u8> = r.pixels().iter().flat_map(|c| c.to_array()).collect();
            let _ = tx.send(png_bytes(r.resolution()[0], r.resolution()[1], &rgba).unwrap_or_default());
        });
        ctx.request_repaint();
    }

    fn poll_ebm(&mut self) {
        if let Some(rx) = &self.ebm_rx {
            if let Ok(v) = rx.try_recv() {
                self.ebm = Some(v);
                self.ebm_rx = None;
            }
        }
    }

    pub fn scan_ebm(&mut self) {
        if self.ebm.is_some() || self.ebm_rx.is_some() {
            return;
        }
        let Some(dir) = self.doc.as_ref().and_then(|d| d.ed().data_dir.clone()) else {
            self.ebm = Some(Vec::new());
            return;
        };
        let (tx, rx) = channel();
        self.ebm_rx = Some(rx);
        std::thread::spawn(move || {
            fn walk(d: &Path, base: &Path, out: &mut Vec<String>, budget: &mut usize) {
                let Ok(rd) = std::fs::read_dir(d) else { return };
                for e in rd.flatten() {
                    if *budget == 0 {
                        return;
                    }
                    *budget -= 1;
                    let p = e.path();
                    if p.is_dir() {
                        walk(&p, base, out, budget);
                    } else if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("ebm")) {
                        out.push(p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('/', "\\"));
                    }
                }
            }
            let mut v = Vec::new();
            let mut budget = 400_000usize;
            walk(&dir.join("Object"), &dir, &mut v, &mut budget);
            v.sort();
            let _ = tx.send(v);
        });
    }

    fn set_title(&mut self, ctx: &egui::Context) {
        let t = match &self.doc {
            Some(d) => format!("{}{} - CABAL map editor", d.name, if d.modified { " *" } else { "" }),
            None => "CABAL map editor".into(),
        };
        if t != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(t.clone()));
            self.title = t;
        }
    }

    // ---- UI ---------------------------------------------------------------------------------------------------

    fn hotkeys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        use egui::{Key, Modifiers};
        self.playtest_hotkey(ctx);
        if self.walk_hotkeys(ctx) {
            return;
        }
        self.ms_hotkeys(ctx);
        let (undo, redo, dup, save, open, del) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::Z),
                i.consume_key(Modifiers::COMMAND, Key::Y) || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z),
                i.consume_key(Modifiers::COMMAND, Key::D),
                i.consume_key(Modifiers::COMMAND, Key::S),
                i.consume_key(Modifiers::COMMAND, Key::O),
                i.key_pressed(Key::Delete),
            )
        });
        if undo && !self.srv_hotkey(false) {
            self.undo();
        }
        if redo && !self.srv_hotkey(true) {
            self.redo();
        }
        if dup {
            self.clone_selected();
        }
        if save {
            self.action_save_as();
        }
        if open {
            self.action_open(ctx);
        }
        if del && self.tools.tool == Tool::Select {
            self.delete_selected();
        }
        let pick = ctx.input(|i| {
            let m = i.modifiers;
            if m.command || m.alt || i.pointer.secondary_down() {
                return None;
            }
            crate::brush::TOOL_KEYS
                .into_iter()
                .find(|(k, _)| i.key_pressed(*k))
                .map(|(_, t)| t)
        });
        if let Some(t) = pick {
            self.tools.tool = t;
        }
        if ctx.input(|i| i.key_pressed(Key::G) && !i.modifiers.command) {
            self.layers.grid = !self.layers.grid;
        }
        if ctx.input(|i| i.key_pressed(Key::F) && !i.modifiers.command) {
            self.cam.focus_sel = true;
        }
        if ctx.input(|i| i.key_pressed(Key::Home)) {
            self.view.fit = true;
        }
    }

    fn menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                if ui.button("New map...").clicked() {
                    ui.close();
                    self.new_map_dialog_open();
                }
                if ui.button("Open...  (Ctrl+O)").clicked() {
                    ui.close();
                    self.action_open(ctx);
                }
                ui.add_enabled_ui(!self.recent.is_empty(), |ui| {
                    ui.menu_button("Recent", |ui| {
                        for p in self.recent.clone() {
                            if ui.button(p.to_string_lossy()).clicked() {
                                ui.close();
                                if self.confirm_discard() {
                                    self.open_path(ctx, &p);
                                }
                            }
                        }
                    });
                });
                if ui.button("Recover...").on_hover_text("Recovery copies of a crashed session and of discarded changes").clicked() {
                    ui.close();
                    self.autosave_open_dialog(false);
                    if self.auto.dlg.is_none() {
                        self.say("nothing to recover", false);
                    }
                }
                ui.separator();
                let has = self.doc.is_some();
                if ui.add_enabled(has, egui::Button::new("Save As...  (Ctrl+S)")).clicked() {
                    ui.close();
                    self.action_save_as();
                }
                if ui.add_enabled(has, egui::Button::new("Set model Data dir...")).on_hover_text("folder that contains Object\\ (default: found next to the map)").clicked() {
                    ui.close();
                    if let Some(p) = rfd::FileDialog::new().set_title("Data directory (contains Object)").pick_folder() {
                        if let Some(d) = self.doc.as_mut() {
                            d.ed_mut().data_dir = Some(p);
                        }
                        self.ebm = None;
                        self.ebm_rx = None;
                        self.reset_models();
                        if let Some(d) = self.doc.as_mut() {
                            d.changed = true;
                        }
                    }
                }
                if ui.add_enabled(has, egui::Button::new("Export server tmap...")).clicked() {
                    ui.close();
                    self.action_export_tmap();
                }
                if ui.add_enabled(has && self.export.running.is_none(), egui::Button::new("Export .map (original editor source)...")).clicked() {
                    ui.close();
                    self.export_dialog_open();
                }
                if ui.add_enabled(has, egui::Button::new("Export minimap...")).on_hover_text("renders the map top-down into the client's UI\\Map\\<world>_Max.dds").clicked() {
                    ui.close();
                    self.minimap_dialog_open();
                }
                if self.cfg.serpent_data_dir.is_some() && ui.add_enabled(has && self.export.running.is_none(), egui::Button::new("Export to Serpent workspace")).on_hover_text("writes Map\\world_NN.* and new textures to MapTexture in the configured original-editor Data folder").clicked() {
                    ui.close();
                    self.export_to_workspace(ctx);
                }
                ui.separator();
                if ui.button("Settings...").clicked() {
                    ui.close();
                    self.settings_open(false);
                }
                if ui.button("Quit").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                let (u, r) = self.doc.as_ref().map_or((0, 0), |d| d.ed().undo_depth());
                if ui.add_enabled(u > 0, egui::Button::new("Undo  (Ctrl+Z)")).clicked() {
                    ui.close();
                    self.undo();
                }
                if ui.add_enabled(r > 0, egui::Button::new("Redo  (Ctrl+Y)")).clicked() {
                    ui.close();
                    self.redo();
                }
                ui.separator();
                if ui.add_enabled(self.selected.is_some(), egui::Button::new("Clone entity  (Ctrl+D)")).clicked() {
                    ui.close();
                    self.clone_selected();
                }
                if ui.add_enabled(self.selected.is_some(), egui::Button::new("Delete entity  (Del)")).clicked() {
                    ui.close();
                    self.delete_selected();
                }
                self.ms_edit_menu(ui);
            });
            ui.menu_button("Tools", |ui| {
                if ui.add_enabled(self.doc.is_some(), egui::Button::new("Bake shadows...")).on_hover_text("re-light the colour maps after moving objects or editing terrain").clicked() {
                    ui.close();
                    self.bake_dialog_open();
                }
                self.autofill_menu(ui);
                self.walk_menu(ui);
                self.playtest_menu(ui);
            });
            ui.menu_button("View", |ui| {
                if ui.button("Fit whole map  (Home)").clicked() {
                    ui.close();
                    self.view.fit = true;
                }
                ui.checkbox(&mut self.layers.grid, "Cell grid  (G)");
                ui.selectable_value(&mut self.tab, Tab::Map3D, "3D view");
                ui.selectable_value(&mut self.tab, Tab::Map2D, "2D map");
                ui.checkbox(&mut self.problems.open, "Problems panel");
                crate::fx_ui::view_menu(ui, &mut self.rsettings, self.r3d.as_ref().map_or(0, |r| r.stats.anim_models));
            });
        });
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!self.walk.active, |ui| {
                for t in Tool::ALL {
                    if ui.selectable_label(self.tools.tool == t, t.short()).on_hover_text(t.label()).clicked() {
                        self.tools.tool = t;
                    }
                }
            });
            self.walk_toolbar(ui);
            self.playtest_toolbar(ui);
            ui.separator();
            let (u, r) = self.doc.as_ref().map_or((0, 0), |d| d.ed().undo_depth());
            if ui.add_enabled(u > 0, egui::Button::new("Undo")).clicked() {
                self.undo();
            }
            if ui.add_enabled(r > 0, egui::Button::new("Redo")).clicked() {
                self.redo();
            }
            ui.separator();
            ui.selectable_value(&mut self.tab, Tab::Map3D, "3D view");
            ui.selectable_value(&mut self.tab, Tab::Map2D, "2D map");
            ui.separator();
            ui.toggle_value(&mut self.browser.open, "Models").on_hover_text("Model browser with thumbnails (M)");
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let err = self.msg.1;
            let txt: String = self.msg.0.chars().take(150).collect();
            ui.label(RichText::new(txt).color(if err { Color32::from_rgb(255, 120, 120) } else { ui.visuals().text_color() }));
            if let Some(t) = self.ms_status() {
                ui.separator();
                ui.label(RichText::new(t).strong());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.problems_badge(ui);
                ui.separator();
                self.autosave_status(ui);
                ui.checkbox(&mut self.allow_ai, "Allow AI edits").on_hover_text("Off: the MCP link may only read (view/list/validate); edit tools return an error");
                match &self.control {
                    Some(c) => ui.label(RichText::new(format!("AI link 127.0.0.1:{}", c.port)).weak()),
                    None => ui.label(RichText::new("AI link off").weak()),
                };
                ui.separator();
                if let (Some(d), Some((cx, cz, w))) = (&self.doc, self.hover) {
                    let m = d.mcl();
                    let (ux, uz) = (cx.clamp(0, 255) as usize, cz.clamp(0, 255) as usize);
                    let a = m.aget(ux, uz);
                    ui.label(format!(
                        "cell ({},{})  world ({:.0},{:.0})  ground {:.1}  attr 0x{:02x}{}  block {}",
                        cx,
                        cz,
                        w[0],
                        w[1],
                        d.ground(w[0], w[1]),
                        a,
                        if a & 1 != 0 { " BLOCKED" } else { "" },
                        ux / 32 * 8 + uz / 32
                    ));
                }
            });
        });
    }

    fn left_panel(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading(self.tools.tool.label());
            self.tool_options(ui);
            self.ms_panel(ui);
            ui.separator();
            ui.heading("Layers");
            let l = &mut self.layers;
            egui::ComboBox::from_label("3D ground").selected_text(l.ground.label()).show_ui(ui, |ui| {
                for m in GroundMode::ALL {
                    ui.selectable_value(&mut l.ground, m, m.label());
                }
            });
            ui.checkbox(&mut l.colour, "Colour map (2D)");
            ui.checkbox(&mut l.ground2d, "Ground textures (2D, slower)");
            ui.checkbox(&mut l.shade, "Height shading");
            ui.checkbox(&mut l.blocked, "Blocked / attribute overlay");
            ui.checkbox(&mut l.grid, "Cell grid (G)");
            ui.checkbox(&mut l.blocks, "Block grid + numbers");
            ui.checkbox(&mut l.entities, "Entity footprints");
            ui.checkbox(&mut l.npcs, "NPC markers");
            ui.checkbox(&mut l.warps, "Warp rects");
            ui.checkbox(&mut l.water, "Water");
            ui.checkbox(&mut l.step, "Step / collision height (3D)").on_hover_text("Outlines the cells where the walk layer lies above the drawn ground (house floors, stairs). Off by default.");
            self.srv_layer_checks(ui);
            ui.separator();
            if let Some(d) = self.doc.as_mut() {
                crate::water_ui::panel(ui, d);
                ui.separator();
                crate::env_ui::panel(ui, d, &mut self.rsettings, self.r3d.as_ref().map_or("", |r| r.env.sky_status.as_str()));
                ui.separator();
            }
            ui.heading("3D models");
            let rs = &mut self.rsettings;
            ui.checkbox(&mut rs.models, "Load .ebm / .ebs models (off = boxes)");
            ui.checkbox(&mut rs.show_unsupported, "Show unsupported objects as boxes").on_hover_text("water, fx, particles, glass, groups ... are not drawn by this editor; the toggle shows their stuff bounds as muted boxes (effects and glass have their own toggle in the View menu)");
            ui.checkbox(&mut rs.cull_small, "Cull sub-pixel objects");
            ui.add(egui::Slider::new(&mut rs.draw_distance, 2000.0..=60000.0).logarithmic(true).text("draw distance"));
            ui.add(egui::Slider::new(&mut rs.gpu_budget_mb, 64..=4096).logarithmic(true).text("GPU MB")).on_hover_text("Memory for loaded models. Models in view may use up to twice this; after that the rest stay boxes. Raise it on maps with very large models.");
            ui.add(egui::Slider::new(&mut rs.max_loads, 1..=8).text("parallel loads"));
            ui.separator();
            self.properties(ui);
        });
    }

    fn tool_options(&mut self, ui: &mut egui::Ui) {
        let st = &mut self.tools;
        match st.tool {
            Tool::Select => {
                ui.label("Click an entity (Shift+click adds, Ctrl+click toggles, drag on empty space = box select). Drag = move on the ground, R + drag = rotate, Del = delete, Ctrl+D = clone, Ctrl+A/C/X/V, arrows = nudge, End = snap to ground. Right/middle drag pans, wheel zooms.");
            }
            Tool::Add => {
                ui.label("Pick a model, click on the map to place it (y = 0, relative to the ground).");
                ui.add(egui::DragValue::new(&mut st.add_yaw).speed(1.0).suffix(" deg yaw"));
                ui.add(egui::DragValue::new(&mut st.add_scale).speed(0.01).range(0.01..=50.0).prefix("scale "));
                ui.label(RichText::new(if st.add_model.is_empty() { "(no model chosen)".to_string() } else { st.add_model.clone() }).strong());
            }
            Tool::Walk => {
                ui.radio_value(&mut st.walk_blocked, true, "Paint blocked");
                ui.radio_value(&mut st.walk_blocked, false, "Paint walkable");
                egui::ComboBox::from_label("attribute bit").selected_text(format!("0x{:02x}", st.attr_bit)).show_ui(ui, |ui| {
                    for (b, n) in [(1u32, "0x01 blocked"), (2, "0x02 no battle"), (4, "0x04 town"), (8, "0x08 low attack"), (16, "0x10 high attack")] {
                        ui.selectable_value(&mut st.attr_bit, b, n);
                    }
                });
            }
            Tool::Height => {
                ui.horizontal_wrapped(|ui| {
                    for (m, n) in [(HeightMode::Raise, "Raise"), (HeightMode::Lower, "Lower"), (HeightMode::Flatten, "Flatten"), (HeightMode::Smooth, "Smooth")] {
                        ui.selectable_value(&mut st.height_mode, m, n);
                    }
                });
                ui.add(egui::DragValue::new(&mut st.strength).speed(0.5).range(0.5..=500.0).prefix("strength ").suffix(" u"));
                ui.label("Acts on the vertex grid of the brush's bounding square. Flatten uses the height under the first click.");
            }
            Tool::Floor => {
                ui.label(format!("texture {} (pick in the Textures tab)", st.tex_id));
                egui::ComboBox::from_label("layer").selected_text(format!("{:?}", st.layer)).show_ui(ui, |ui| {
                    for (l, n) in [(cabal_map::edit::Layer::Base, "Base"), (cabal_map::edit::Layer::Detail, "Detail"), (cabal_map::edit::Layer::Both, "Both")] {
                        ui.selectable_value(&mut st.layer, l, n);
                    }
                });
            }
            Tool::Texture => {}
            Tool::Scatter => {}
            Tool::Paint => {
                ui.horizontal(|ui| {
                    ui.color_edit_button_srgb(&mut st.color);
                    ui.checkbox(&mut st.eyedropper, "Eyedropper (or Alt+click)");
                });
                ui.add(egui::Slider::new(&mut st.opacity, 0.05..=1.0).text("opacity"));
            }
            Tool::CloneColor => {
                ui.radio_value(&mut st.clone_mode, CloneMode::PickSource, "Pick source rect (drag)");
                ui.radio_value(&mut st.clone_mode, CloneMode::Paste, "Paste at click (top-left)");
                ui.add(egui::Slider::new(&mut st.opacity, 0.05..=1.0).text("opacity"));
                match st.clone_src {
                    Some(r) => ui.label(format!("source {},{} .. {},{}", r.x0, r.z0, r.x1, r.z1)),
                    None => ui.label("no source yet"),
                };
            }
        }
        if st.tool.is_brush() {
            ui.add(egui::Slider::new(&mut st.size, 1..=64).text("brush size (cells)"));
            ui.horizontal(|ui| {
                ui.checkbox(&mut st.circle, "Round");
                ui.checkbox(&mut st.rect_mode, "Rectangle drag");
            });
        }
        if self.tools.tool == Tool::Add {
            self.model_picker(ui);
        }
        if self.tools.tool == Tool::Texture {
            self.texbrush_panel(ui);
        }
        if self.tools.tool == Tool::Scatter {
            self.scatter_panel(ui);
        }
    }

    fn model_picker(&mut self, ui: &mut egui::Ui) {
        self.poll_ebm();
        self.scan_ebm();
        ui.horizontal(|ui| {
            ui.label("filter");
            ui.text_edit_singleline(&mut self.model_filter);
        });
        let f = self.model_filter.to_lowercase();
        let mut items: Vec<(String, bool)> = Vec::new();
        if let Some(d) = &self.doc {
            for n in &d.stuff_names {
                if n.to_lowercase().contains(&f) {
                    items.push((n.clone(), true));
                }
            }
        }
        match &self.ebm {
            Some(v) => {
                let known: std::collections::HashSet<String> = items.iter().map(|i| i.0.to_lowercase()).collect();
                for n in v.iter().filter(|n| n.to_lowercase().contains(&f) && !known.contains(&n.to_lowercase())).take(2000) {
                    items.push((n.clone(), false));
                }
            }
            None => {
                ui.label(RichText::new("scanning .EBM files...").weak());
            }
        }
        ui.label(RichText::new(format!("{} models ([map] = in this map's table)", items.len())).weak());
        egui::ScrollArea::vertical().max_height(260.0).id_salt("models").show_rows(ui, 18.0, items.len(), |ui, range| {
            for i in range {
                let (n, inmap) = &items[i];
                let txt = format!("{}{}", if *inmap { "[map] " } else { "" }, n);
                if ui.selectable_label(self.tools.add_model == *n, txt).clicked() {
                    self.tools.add_model = n.clone();
                }
            }
        });
    }

    fn properties(&mut self, ui: &mut egui::Ui) {
        if self.ms.sel.len() > 1 {
            return;
        }
        ui.heading("Selected entity");
        let (Some(id), Some(doc)) = (self.selected, self.doc.as_mut()) else {
            ui.label("none");
            return;
        };
        let Some(e) = doc.mcl().entities.get(id).cloned() else {
            self.selected = None;
            return;
        };
        ui.label(RichText::new(format!("#{}  {}", id, doc.mcl().stuff_name(e.stuff))).strong());
        let mut pos = e.pos;
        let mut yaw = yaw_deg(e.rot);
        let mut sc = e.scale;
        let mut err: Option<String> = None;
        // one undo step per drag: strokes group the per-frame edits
        let begin = |doc: &mut Doc, r: &egui::Response| {
            if r.drag_started() {
                doc.ed_mut().begin_stroke();
            }
        };
        let end = |doc: &mut Doc, r: &egui::Response| {
            if r.drag_stopped() {
                doc.ed_mut().end_stroke(true);
            }
        };
        ui.horizontal(|ui| {
            for (k, n) in ["x", "y", "z"].iter().enumerate() {
                let r = ui.add(egui::DragValue::new(&mut pos[k]).speed(5.0).prefix(*n));
                begin(doc, &r);
                if r.changed() {
                    if let Err(er) = doc.ed_mut().move_entity(id, cabal_map::edit::MoveOp::To(pos)) {
                        err = Some(er.0);
                    }
                    doc.changed = true;
                }
                end(doc, &r);
            }
        });
        let r = ui.add(egui::DragValue::new(&mut yaw).speed(1.0).suffix(" deg yaw"));
        begin(doc, &r);
        if r.changed() {
            let _ = doc.ed_mut().rotate_entity(id, yaw - yaw_deg(e.rot), 0.0, 0.0, false);
            doc.changed = true;
        }
        end(doc, &r);
        ui.horizontal(|ui| {
            for (k, n) in ["sx", "sy", "sz"].iter().enumerate() {
                let r = ui.add(egui::DragValue::new(&mut sc[k]).speed(0.01).range(0.01..=100.0).prefix(*n));
                begin(doc, &r);
                if r.changed() {
                    let _ = doc.ed_mut().scale_entity(id, sc, true);
                    doc.changed = true;
                }
                end(doc, &r);
            }
        });
        ui.label(RichText::new(format!("rot quat ({:.3},{:.3},{:.3},{:.3})  cell ({},{})", e.rot[0], e.rot[1], e.rot[2], e.rot[3], cell_of(e.pos[0]), cell_of(e.pos[2]))).weak());
        if let Some(er) = err {
            self.msg = (er, true);
        }
        ui.horizontal(|ui| {
            if ui.button("Clone").clicked() {
                self.clone_selected();
            }
            if ui.button("Delete").clicked() {
                self.delete_selected();
            }
            if ui.button("Focus").clicked() {
                let (cx, cz) = (cell_of(e.pos[0]), cell_of(e.pos[2]));
                self.focus(CRect::new((cx - 10).max(0), (cz - 10).max(0), (cx + 10).min(255), (cz + 10).min(255)));
            }
        });
    }

    fn right_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        if self.tab == Tab::Map3D && self.doc.is_some() {
            // secondary 2D map: navigation + the same tools; double-click moves the 3D camera
            let w = ui.available_width().min(420.0);
            ui.label(RichText::new("Minimap (double-click = fly there)").weak().small());
            std::mem::swap(&mut self.view, &mut self.mini);
            self.in_minimap = true;
            ui.allocate_ui(vec2(w, w), |ui| self.canvas_ui(ui));
            self.in_minimap = false;
            std::mem::swap(&mut self.view, &mut self.mini);
            ui.separator();
        }
        let tabs = ui.horizontal(|ui| {
            for (t, n) in [(RightTab::Entities, "Entities"), (RightTab::Textures, "Textures"), (RightTab::Changes, "Changes"), (RightTab::Models, "Models"), (RightTab::Server, "Server"), (RightTab::Ai, "AI activity")] {
                ui.selectable_value(&mut self.right, t, n);
            }
        });
        self.right_rects.1 = tabs.response.rect;
        ui.separator();
        match self.right {
            RightTab::Entities => self.entity_list(ui),
            RightTab::Textures => self.texture_list(ui, ctx),
            RightTab::Changes => self.changes(ui),
            RightTab::Ai => self.ai_panel(ui),
            RightTab::Models => self.models_panel(ui),
            RightTab::Server => self.server_panel(ui),
        }
    }

    fn entity_list(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label("filter");
            ui.text_edit_singleline(&mut self.ent_filter);
        });
        let Some(doc) = &self.doc else { return };
        let f = self.ent_filter.to_lowercase();
        // in the 3D tab the minimap shows the whole map, so the list covers it
        let vw = if self.tab == Tab::Map3D { &self.mini } else { &self.view };
        let v = vw.rect;
        let scale = vw.scale.max(0.01);
        let (c0x, c0z) = (-vw.origin.x / scale, -vw.origin.y / scale);
        let (c1x, c1z) = (c0x + v.width() / scale, c0z + v.height() / scale);
        let mcl = doc.mcl();
        let ids: Vec<usize> = doc
            .feet
            .iter()
            .filter(|ft| ft.max[0] >= c0x && ft.min[0] <= c1x && ft.max[1] >= c0z && ft.min[1] <= c1z)
            .filter(|ft| f.is_empty() || mcl.stuff_name(mcl.entities[ft.id].stuff).to_lowercase().contains(&f))
            .map(|ft| ft.id)
            .collect();
        ui.label(RichText::new(format!("{} entities in view{}", ids.len(), if f.is_empty() { "" } else { " (filtered)" })).weak());
        let mut clicked = None;
        egui::ScrollArea::vertical().id_salt("elist").show_rows(ui, 18.0, ids.len(), |ui, range| {
            for i in range {
                let id = ids[i];
                let e = &mcl.entities[id];
                let n = mcl.stuff_name(e.stuff);
                let short = n.rsplit('\\').next().unwrap_or(&n).to_string();
                if ui.selectable_label(self.is_selected(id), format!("#{} {}", id, short)).on_hover_text(&n).clicked() {
                    clicked = Some(id);
                }
            }
        });
        if let Some(id) = clicked {
            let m = ui.input(|i| i.modifiers);
            if m.shift || m.ctrl {
                self.ms.sel.apply(crate::selection::SelMode::from_mods(m.shift, m.ctrl), &[id]);
                self.selected = self.ms.sel.primary();
            } else {
                self.selected = Some(id);
            }
            if let Ok(r) = self.entity_focus_rect(id) {
                self.focus(r);
            }
        }
    }

    fn texture_list(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let Some(doc) = self.doc.as_mut() else { return };
        let infos = doc.ed().list_textures();
        ui.label(RichText::new("Click a texture to use it with the Floor tool.").weak());
        let mut pick = None;
        let cur = self.tools.tex_id as usize;
        // fixed-size cells: the panel width never depends on the content, and only visible rows get a thumbnail
        let (cell, gap) = (vec2(84.0, 88.0), ui.spacing().item_spacing);
        let cols = (((ui.available_width() - ui.spacing().scroll.allocated_width() + gap.x) / (cell.x + gap.x)) as usize).max(1);
        let rows = infos.len().div_ceil(cols);
        egui::ScrollArea::vertical().id_salt("tex").auto_shrink([false, false]).show_rows(ui, cell.y, rows, |ui, range| {
            for row in range {
                ui.horizontal(|ui| {
                    for t in infos.iter().skip(row * cols).take(cols) {
                        ui.allocate_ui(cell, |ui| {
                            ui.vertical(|ui| {
                                let sel = cur == t.id;
                                match doc.thumb(ctx, t.id) {
                                    Some(h) => {
                                        let r = ui.add(egui::Button::image(egui::Image::new((h.id(), vec2(64.0, 64.0)))).selected(sel));
                                        if r.clicked() {
                                            pick = Some(t.id);
                                        }
                                        r.on_hover_text(format!("texture {}: {}x{} {} {} bytes", t.id, t.width, t.height, t.format, t.bytes));
                                    }
                                    None => {
                                        if ui.add_sized([64.0, 64.0], egui::Button::new(format!("{}\n{}", t.id, t.format)).selected(sel)).clicked() {
                                            pick = Some(t.id);
                                        }
                                    }
                                }
                                ui.label(RichText::new(format!("#{}  {}/{}", t.id, t.base_faces, t.detail_faces)).small());
                            });
                        });
                    }
                });
            }
        });
        if let Some(i) = pick {
            self.tools.tex_id = i as u32;
            self.tools.tool = Tool::Floor;
        }
    }

    fn changes(&mut self, ui: &mut egui::Ui) {
        let Some(doc) = &self.doc else { return };
        let busy = ui.input(|i| i.pointer.any_down());
        let ver = doc.ver;
        if !busy && self.issues.as_ref().map_or(true, |i| i.ver != ver) {
            let mcl = doc.mcl();
            let issues = validate(mcl, None, Some(doc.orig_bytes()));
            let new_bytes = mcl.to_bytes(&doc.name);
            let changed = client_block_md5(&new_bytes) != client_block_md5(doc.orig_bytes());
            self.issues = Some(Issues { ver, lines: issues.iter().map(|i| (i.severity, i.to_string())).collect(), client_block_changed: changed });
        }
        egui::ScrollArea::vertical().id_salt("chg").show(ui, |ui| {
            ui.monospace(doc.ed().diff().text());
            ui.separator();
            if let Some(is) = &self.issues {
                if is.client_block_changed {
                    ui.colored_label(Color32::from_rgb(255, 170, 60), "WARNING: bytes [40,552) changed - regenerate the client's xdata.enc checksum of this block");
                } else {
                    ui.label("client xdata block [40,552) unchanged: xdata.enc stays valid");
                }
                let errs = is.lines.iter().filter(|l| l.0 == Severity::Error).count();
                ui.label(format!("validation: {} issue(s), {} error(s)", is.lines.len(), errs));
                for (sev, t) in &is.lines {
                    let c = if *sev == Severity::Error { Color32::from_rgb(255, 110, 110) } else { Color32::from_rgb(230, 200, 90) };
                    ui.colored_label(c, t);
                }
            }
        });
    }

    fn models_panel(&mut self, ui: &mut egui::Ui) {
        let Some(r) = &self.r3d else {
            ui.label("Open the 3D viewport first.");
            return;
        };
        let (s, rows) = (r.stats.clone(), r.model_report());
        ui.label(format!("GPU: {}", r.adapter_info));
        ui.label(format!(
            "{} models in the map: {} loaded, {} loading, {} failed, {} non-geometry kinds. GPU models {:.0} / {} MB, evicted {}.",
            rows.len(), s.ready, s.loading, s.failed, s.unsupported, s.gpu_bytes as f64 / 1048576.0, self.rsettings.gpu_budget_mb, s.evicted_total
        ));
        ui.label(RichText::new(format!("data dir: {}", r.data_dir().map(|p| p.display().to_string()).unwrap_or_else(|| "(none: File > Settings, set the game Data folder)".into()))).weak().small());
        ui.separator();
        egui::ScrollArea::vertical().id_salt("models").show(ui, |ui| {
            for row in rows.iter().filter(|r| r.failed || r.state.starts_with("not geometry") || r.state == "loading") {
                let c = if row.failed { Color32::from_rgb(255, 130, 110) } else { ui.visuals().weak_text_color() };
                ui.label(RichText::new(format!("{} x{}", row.name, row.instances)).color(c).small());
                ui.label(RichText::new(format!("    {}", row.state)).color(c).small());
            }
            ui.separator();
            for row in rows.iter().filter(|r| r.state.starts_with("ok")) {
                ui.label(RichText::new(format!("{} x{}  {:.0} KB", row.name, row.instances, row.bytes as f64 / 1024.0)).small());
            }
        });
    }

    fn ai_panel(&mut self, ui: &mut egui::Ui) {
        match &self.control {
            Some(c) => ui.label(format!("Control endpoint 127.0.0.1:{} (token in {})", c.port, cabal_map_tools::endpoint::endpoint_file().display())),
            None => ui.label("Control endpoint is off (--no-control or the port could not be opened)."),
        };
        ui.checkbox(&mut self.allow_ai, "Allow AI edits");
        ui.separator();
        egui::ScrollArea::vertical().id_salt("ailog").stick_to_bottom(true).show(ui, |ui| {
            for e in &self.ai_log {
                let c = if e.ok { ui.visuals().text_color() } else { Color32::from_rgb(255, 120, 120) };
                ui.label(RichText::new(format!("{} {} {}", e.t, e.tool, e.args)).color(c).small());
                if !e.note.is_empty() {
                    ui.label(RichText::new(format!("    {}", e.note)).weak().small());
                }
            }
            if self.ai_log.is_empty() {
                ui.label("No AI calls yet.");
            }
        });
    }
}

impl eframe::App for App {
    fn on_exit(&mut self) {
        self.autosave_exit();
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let mut jobs = Vec::new();
        if let Some(c) = &self.control {
            while let Ok(j) = c.rx.try_recv() {
                jobs.push(j);
            }
        }
        // `map_view {screenshot}` waits (max 15 s) until the 3D view has drawn a few frames and no model is loading
        let is_shot = |j: &Job| j.tool == "map_view" && j.args.get("screenshot").and_then(|v| v.as_bool()).unwrap_or(false);
        let fno = self.frame_no;
        let (shots, rest): (Vec<Job>, Vec<Job>) = jobs.into_iter().partition(is_shot);
        for j in shots {
            if self.tab == Tab::Map3D {
                self.pending_shots.push((j, Instant::now(), fno));
            } else {
                self.run_job(ctx, j);
            }
        }
        let busy = self.r3d.as_ref().map_or(false, |r| r.busy);
        let mut keep = Vec::new();
        for (j, t0, f0) in std::mem::take(&mut self.pending_shots) {
            if (!busy && fno >= f0 + 4) || t0.elapsed().as_secs() >= 15 {
                self.run_job(ctx, j);
            } else {
                keep.push((j, t0, f0));
            }
        }
        if !keep.is_empty() {
            ctx.request_repaint();
        }
        self.pending_shots = keep;
        for j in rest {
            self.run_job(ctx, j);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.frame_no += 1;
        let ctx = ui.ctx().clone();
        if self.rs.is_none() {
            self.rs = frame.wgpu_render_state().cloned();
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if let Some(p) = dropped.into_iter().find(|p| p.extension().map_or(false, |e| e.eq_ignore_ascii_case("mcl") || e.eq_ignore_ascii_case("map"))) {
            if self.confirm_discard() {
                self.open_path(&ctx, &p);
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.close_ok && self.modified() && self.selftest.is_none() && !self.test_mode {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.confirm_discard() {
                self.close_ok = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        let want_ground = self.layers.ground2d && self.tab == Tab::Map2D;
        if let Some(d) = self.doc.as_mut() {
            d.refresh(&ctx);
            if want_ground && d.refresh_ground2d(&ctx, 6) {
                ctx.request_repaint();
            }
        }
        self.srv_tick();
        self.autosave_tick(&ctx);
        self.scatter_tick();
        self.set_title(&ctx);
        self.ms_frame(&ctx);
        self.hotkeys(&ctx);
        egui::Panel::top("menu").show(ui, |ui| {
            self.menu(ui, &ctx);
            self.toolbar(ui);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        self.problems_tick(&ctx);
        self.problems_panel(ui);
        // declared before the side panels so it spans the full window width
        self.browser_panel(ui);
        egui::Panel::left("left").default_size(270.0).size_range(LEFT_MIN..=LEFT_MAX).show(ui, |ui| self.left_panel(ui));
        let right = egui::Panel::right("right").default_size(310.0).size_range(RIGHT_MIN..=RIGHT_MAX).show(ui, |ui| self.right_panel(ui, &ctx));
        self.right_rects.0 = right.response.rect;
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if self.doc.is_none() {
                ui.centered_and_justified(|ui| {
                    ui.label(RichText::new("Open a .mcl or .map: File > Open, or drop a file here").size(20.0));
                });
                return;
            }
            match self.tab {
                Tab::Map2D => self.canvas_ui(ui),
                Tab::Map3D => {
                    let rs = self.rs.clone();
                    self.view3d_ui(ui, rs.as_ref());
                }
            }
        });
        if let Some(d) = self.doc.as_mut() {
            d.refresh(&ctx);
        }
        self.export_ui(&ctx);
        self.bake_ui(&ctx);
        self.new_map_ui(&ctx);
        self.minimap_ui(&ctx);
        self.settings_ui(&ctx);
        self.playtest_ui(&ctx);
        self.problems_save_dialog(&ctx);
        self.autofill_ui(&ctx);
        self.autosave_dialog(&ctx);
        self.selftest_tick(&ctx);
        if self.doc.as_ref().map_or(false, |d| d.changed) {
            ctx.request_repaint();
        }
    }
}
