//! "Test in game": button, hotkey, error gate and the live output panel. The command itself comes from the settings only;
//! files, placeholders and the process are `cabal_map_tools::playtest`.
use crate::app::App;
use cabal_map::check::{self, CheckOptions, Severity};
use cabal_map::mcl::CELL;
use cabal_map::walk;
use cabal_map_tools::playtest::{self, fmt_elapsed, Run, Status, Values};
use eframe::egui::{self, vec2, Color32, RichText};
use std::time::Duration;

pub const HOTKEY: egui::Key = egui::Key::F5;
const NO_COMMAND: &str = "Set the test command in File > Settings first";

#[derive(Default)]
pub struct PlaytestState {
    pub run: Option<Run>,
    /// Waiting for a fresh map check before starting.
    pub(crate) waiting: bool,
    /// The check found errors; the dialog asks.
    pub(crate) confirm: bool,
    pub open: bool,
    /// What was prepared (files, start cell) and why a start failed; shown above the output.
    pub notes: Vec<String>,
    pub error: Option<String>,
    reported: bool,
}

fn status_text(s: &Status) -> String {
    match s {
        Status::Running => "running".into(),
        Status::Exited(c) => format!("exited, code {c}"),
        Status::Stopped => "stopped".into(),
        Status::TimedOut => "stopped: timeout".into(),
    }
}

impl App {
    /// A brush stroke or drag is going: the map is half edited, nothing may be written or run now.
    fn playtest_mid_edit(&self, ctx: &egui::Context) -> bool {
        self.doc.as_ref().map_or(false, |d| d.ed().in_stroke()) || self.press.is_some() || ctx.input(|i| i.pointer.any_down())
    }

    fn playtest_blocker(&self) -> Option<&'static str> {
        if self.doc.is_none() {
            return Some("Open a map first");
        }
        if !self.settings.test_command.as_ref().map_or(false, |c| c.is_set()) {
            return Some(NO_COMMAND);
        }
        if self.playtest.run.as_ref().map_or(false, |r| r.running()) {
            return Some("A test run is still going: stop it first");
        }
        None
    }

    pub fn playtest_menu(&mut self, ui: &mut egui::Ui) {
        let b = self.playtest_blocker();
        let r = ui.add_enabled(b.is_none(), egui::Button::new("Test in game  (F5)"));
        let r = if let Some(h) = b { r.on_disabled_hover_text(h) } else { r.on_hover_text("writes the map to <workspace>/playtest (not a save) and runs your test command") };
        if r.clicked() {
            ui.close();
            self.playtest_request();
        }
        if ui.add_enabled(self.playtest.run.is_some(), egui::Button::new("Show test output")).clicked() {
            ui.close();
            self.playtest.open = true;
        }
    }

    pub fn playtest_toolbar(&mut self, ui: &mut egui::Ui) {
        let b = self.playtest_blocker();
        let r = ui.add_enabled(b.is_none(), egui::Button::new("Test"));
        let r = if let Some(h) = b { r.on_disabled_hover_text(h) } else { r.on_hover_text("Test in game (F5): writes the map to <workspace>/playtest and runs your test command") };
        if r.clicked() {
            self.playtest_request();
        }
    }

    pub fn playtest_hotkey(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, HOTKEY)) {
            match self.playtest_blocker() {
                None => self.playtest_request(),
                Some(h) => self.say(h, true),
            }
        }
    }

    /// Entry point of button, menu and hotkey: checks the map first, then starts (or asks when it has errors).
    pub fn playtest_request(&mut self) {
        if let Some(h) = self.playtest_blocker() {
            self.say(h, true);
            return;
        }
        self.playtest.waiting = true;
        self.playtest.confirm = false;
        self.problems_want_fresh();
    }

    /// Start cell: walk marker, else the selected entity or server item, else the 3D camera target; moved to the nearest walkable cell.
    pub fn playtest_start_cell(&self) -> Option<walk::Cell> {
        let doc = self.doc.as_ref()?;
        let m = doc.mcl();
        let cell = if self.walk.placed {
            walk::cell_of(self.walk.pos[0], self.walk.pos[1])
        } else if let Some(e) = self.selected.and_then(|i| m.entities.get(i)) {
            walk::cell_of(e.pos[0], e.pos[2])
        } else if let Some(c) = self.srv.sel.and_then(|it| self.srv_item_cell(it)) {
            (c.0 as i32, c.1 as i32)
        } else {
            walk::cell_of(self.cam.target[0], self.cam.target[2])
        };
        playtest::nearest_walkable(&m.attr, cell)
    }

    /// Writes the files and starts the command. Not a save: the document keeps its unsaved state.
    fn playtest_start(&mut self) -> Result<String, String> {
        self.playtest.error = None;
        self.playtest.notes.clear();
        let cmd = self.settings.test_command.clone().filter(|c| c.is_set()).ok_or(NO_COMMAND)?;
        if self.doc.as_ref().map_or(false, |d| d.ed().in_stroke()) {
            return Err("a brush stroke is in progress: finish it first".into());
        }
        let cell = self.playtest_start_cell();
        let workspace = self.cfg.workspace.clone();
        let doc = self.doc.as_mut().ok_or("no map open")?;
        let files = playtest::prepare_files(&mut doc.sess)?;
        let v = Values { map: Some(files.map.clone()), tmap: files.tmap.clone(), server_dir: Some(files.server_dir.clone()), world: files.world, cell, workspace: Some(workspace) };
        let resolved = playtest::resolve(&cmd, &v, &files.dir)?;
        self.playtest.notes.push(files.summary());
        if let Some(c) = cell {
            self.playtest.notes.push(format!("start cell {},{} (world {:.0},{:.0})", c.0, c.1, (c.0 as f32 + 0.5) * CELL, (c.1 as f32 + 0.5) * CELL));
        }
        let run = Run::start(&resolved)?;
        self.playtest.notes.push(format!("> {}", run.command));
        self.playtest.run = Some(run);
        self.playtest.reported = false;
        self.playtest.open = true;
        let m = format!("test started: {}", files.summary());
        self.say(m.clone(), false);
        Ok(m)
    }

    pub(crate) fn playtest_begin(&mut self) {
        if let Err(e) = self.playtest_start() {
            self.playtest.error = Some(e.clone());
            self.playtest.run = None;
            self.playtest.open = true;
            self.say(format!("test not started: {e}"), true);
        }
    }

    /// MCP tool `map_playtest`: only when the user switched it on in the settings; never changes the command.
    pub fn playtest_ai(&mut self, _ctx: &egui::Context, args: &serde_json::Value) -> Result<String, String> {
        if !self.settings.allow_mcp_test_run {
            return Err("map_playtest is switched off. The user can allow it with 'Let the MCP link start the test command' in File > Settings".into());
        }
        match args.get("action").and_then(|v| v.as_str()).unwrap_or("start") {
            "status" => {
                let r = self.playtest.run.as_ref().ok_or("no test run yet")?;
                let (lines, dropped) = r.output();
                let tail: Vec<&str> = lines.iter().rev().take(30).rev().map(|s| s.as_str()).collect();
                Ok(format!("{} after {} ({} earlier line(s) dropped)\n{}", status_text(&r.status()), fmt_elapsed(r.elapsed()), dropped + (lines.len() - tail.len()) as u64, tail.join("\n")))
            }
            "stop" => {
                self.playtest.run.as_ref().ok_or("no test run yet")?.stop();
                Ok("stop requested".into())
            }
            "start" => {
                if let Some(h) = self.playtest_blocker() {
                    return Err(h.into());
                }
                let doc = self.doc.as_ref().ok_or("no map open")?;
                let errors: Vec<String> = if self.problems_fresh() {
                    self.problems.findings.iter().filter(|f| f.severity == Severity::Error).map(|f| f.message.clone()).collect()
                } else {
                    let orig: Vec<u8> = doc.orig_bytes().iter().take(552).copied().collect();
                    check::check(doc.mcl(), &CheckOptions { original: Some(&orig), ..Default::default() }).into_iter().filter(|f| f.severity == Severity::Error).map(|f| f.message).collect()
                };
                if !errors.is_empty() {
                    return Err(format!("the map check found {} error(s), nothing started (the user can still run it with 'run anyway'): {}", errors.len(), errors.iter().take(5).cloned().collect::<Vec<_>>().join("; ")));
                }
                self.playtest_start().inspect_err(|e| self.playtest.error = Some(e.clone()))
            }
            a => Err(format!("unknown action '{a}' (start, status, stop)")),
        }
    }

    pub fn playtest_ui(&mut self, ctx: &egui::Context) {
        if self.playtest.waiting && self.problems_fresh() && self.playtest_mid_edit(ctx) {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.playtest.waiting && self.problems_fresh() {
            self.playtest.waiting = false;
            if self.problems.count(Severity::Error) == 0 {
                self.playtest_begin();
            } else {
                self.playtest.confirm = true;
            }
        } else if self.playtest.waiting {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.playtest.confirm {
            self.playtest_confirm(ctx);
        }
        if let Some(r) = &self.playtest.run {
            if r.running() {
                ctx.request_repaint_after(Duration::from_millis(250));
            } else if !self.playtest.reported {
                self.playtest.reported = true;
                let (t, bad) = (format!("test {} after {}", status_text(&r.status()), fmt_elapsed(r.elapsed())), !matches!(r.status(), Status::Exited(0)));
                self.say(t, bad);
            }
        }
        if self.playtest.open {
            self.playtest_panel(ctx);
        }
    }

    fn playtest_confirm(&mut self, ctx: &egui::Context) {
        let errors: Vec<String> = self.problems.findings.iter().filter(|f| f.severity == Severity::Error).map(|f| f.message.clone()).collect();
        let w = self.problems.count(Severity::Warning);
        let mut choice = None;
        egui::Window::new("The map has errors").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0)).show(ctx, |ui| {
            ui.label(format!("{} error(s) and {} warning(s). The game may reject or crash on a map with errors.", errors.len(), w));
            for m in errors.iter().take(8) {
                ui.colored_label(Color32::from_rgb(255, 110, 110), format!("- {m}"));
            }
            if errors.len() > 8 {
                ui.label(RichText::new(format!("... and {} more", errors.len() - 8)).weak());
            }
            ui.horizontal(|ui| {
                if ui.button("Run anyway").clicked() {
                    choice = Some(0);
                }
                if ui.button("Show problems").clicked() {
                    choice = Some(1);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(2);
                }
            });
        });
        match choice {
            Some(0) => {
                self.playtest.confirm = false;
                self.playtest_begin();
            }
            Some(1) => {
                self.playtest.confirm = false;
                self.problems.open = true;
                self.problems.show = [true, true, false];
            }
            Some(_) => self.playtest.confirm = false,
            None => {}
        }
    }

    fn playtest_panel(&mut self, ctx: &egui::Context) {
        let mut open = true;
        let mut stop = false;
        let run = self.playtest.run.as_ref();
        let (lines, dropped) = run.map_or((Vec::new(), 0), |r| r.output());
        egui::Window::new("Test in game").open(&mut open).anchor(egui::Align2::RIGHT_BOTTOM, vec2(-12.0, -40.0)).default_size([560.0, 240.0]).min_width(320.0).show(ctx, |ui| {
            ui.horizontal(|ui| {
                match run.map(|r| (r.status(), r.elapsed())) {
                    Some((s, t)) => {
                        let col = match &s {
                            Status::Running => Color32::from_rgb(120, 200, 255),
                            Status::Exited(0) => Color32::from_rgb(120, 220, 120),
                            _ => Color32::from_rgb(255, 120, 120),
                        };
                        ui.label(RichText::new(status_text(&s)).strong().color(col));
                        ui.label(format!("{}", fmt_elapsed(t)));
                        if s == Status::Running {
                            ui.spinner();
                        }
                    }
                    None => {
                        ui.label(RichText::new("not started").strong().color(Color32::from_rgb(255, 120, 120)));
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(run.map_or(false, |r| r.running()), egui::Button::new("Stop")).on_hover_text("ends the started program and the programs it started").clicked() {
                        stop = true;
                    }
                });
            });
            for n in &self.playtest.notes {
                ui.label(RichText::new(n).weak().small());
            }
            if let Some(e) = &self.playtest.error {
                ui.colored_label(Color32::from_rgb(255, 120, 120), e);
            }
            ui.separator();
            if dropped > 0 {
                ui.label(RichText::new(format!("... {dropped} earlier line(s) dropped")).weak().small());
            }
            egui::ScrollArea::vertical().id_salt("playtest_out").auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                for l in &lines {
                    ui.label(RichText::new(l).monospace().small());
                }
            });
        });
        if stop {
            if let Some(r) = &self.playtest.run {
                r.stop();
            }
        }
        if !open {
            self.playtest.open = false;
        }
    }
}
