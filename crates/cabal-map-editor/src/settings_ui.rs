//! Settings dialog (first run and File > Settings): game Data folder, workspace and the optional original-editor folders.
use crate::app::App;
use cabal_map_tools::settings::{self, Settings, TestCommand};
use eframe::egui;
use std::path::PathBuf;

#[derive(Default)]
pub struct Draft {
    pub data_dir: String,
    pub workspace: String,
    pub serpent: String,
    pub server: String,
    pub textures: String,
    pub samples: String,
    pub protected: String,
    pub autosave: String,
    pub test_program: String,
    pub test_args: String,
    pub test_dir: String,
    pub test_timeout: String,
    pub allow_mcp: bool,
    pub first_run: bool,
    pub error: Option<String>,
}

fn opt(s: &str) -> Option<PathBuf> {
    let t = s.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

fn txt(p: &Option<PathBuf>) -> String {
    p.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

impl Draft {
    fn from(s: &Settings, first_run: bool) -> Draft {
        Draft {
            data_dir: txt(&s.data_dir),
            workspace: txt(&s.workspace),
            serpent: txt(&s.serpent_data_dir),
            server: txt(&s.server_data_dir),
            textures: txt(&s.map_texture_dir),
            samples: txt(&s.map_samples_dir),
            protected: s.protected_dirs.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n"),
            autosave: s.autosave_minutes_or_default().to_string(),
            test_program: s.test_command.as_ref().map(|c| c.program.clone()).unwrap_or_default(),
            test_args: s.test_command.as_ref().map(|c| c.args.join("\n")).unwrap_or_default(),
            test_dir: s.test_command.as_ref().map(|c| c.work_dir.clone()).unwrap_or_default(),
            test_timeout: s.test_command.as_ref().map_or(String::new(), |c| if c.timeout_secs > 0 { c.timeout_secs.to_string() } else { String::new() }),
            allow_mcp: s.allow_mcp_test_run,
            first_run,
            error: None,
        }
    }

    fn to_settings(&self) -> Settings {
        Settings {
            data_dir: opt(&self.data_dir),
            workspace: opt(&self.workspace),
            serpent_data_dir: opt(&self.serpent),
            server_data_dir: opt(&self.server),
            map_texture_dir: opt(&self.textures),
            map_samples_dir: opt(&self.samples),
            protected_dirs: self.protected.lines().filter_map(opt).collect(),
            autosave_minutes: self.autosave.trim().parse().ok(),
            allow_mcp_test_run: self.allow_mcp,
            test_command: Some(TestCommand {
                program: self.test_program.trim().to_string(),
                args: self.test_args.lines().map(|l| l.trim_end_matches('\r').to_string()).filter(|l| !l.is_empty()).collect(),
                work_dir: self.test_dir.trim().to_string(),
                timeout_secs: self.test_timeout.trim().parse().unwrap_or(0),
            })
            .filter(|c| c.is_set()),
        }
    }
}

impl App {
    pub fn settings_open(&mut self, first_run: bool) {
        self.settings_dlg = Some(Draft::from(&self.settings, first_run));
    }

    fn settings_apply(&mut self, s: Settings) -> Result<(), String> {
        s.save()?;
        self.cfg = s.to_config(false);
        self.settings = s;
        if let Some(doc) = self.doc.as_mut() {
            let detected = doc.sess.cfg.protected_dirs.clone();
            doc.sess.cfg = self.cfg.clone();
            for d in detected {
                if !doc.sess.cfg.protected_dirs.contains(&d) {
                    doc.sess.cfg.protected_dirs.push(d);
                }
            }
            if doc.ed().data_dir.is_none() {
                if let Some(d) = self.cfg.data_dir.clone() {
                    doc.ed_mut().data_dir = Some(d);
                    self.ebm = None;
                    self.ebm_rx = None;
                    self.reset_models();
                }
            }
        }
        Ok(())
    }

    pub fn settings_ui(&mut self, ctx: &egui::Context) {
        let Some(d) = self.settings_dlg.as_mut() else { return };
        let (mut save, mut close, mut open) = (false, false, true);
        egui::Window::new("Settings").open(&mut open).collapsible(false).default_width(640.0).show(ctx, |ui| {
            if d.first_run {
                ui.label("Welcome. Point the editor at the Data folder of your CABAL client (the one that contains Map and Object). Without it maps still open, with boxes instead of models. Everything can be changed later under File > Settings.");
            }
            let row = |ui: &mut egui::Ui, label: &str, v: &mut String, hint: &str| {
                ui.horizontal(|ui| {
                    ui.label(label);
                    ui.add(egui::TextEdit::singleline(v).desired_width(380.0).hint_text(hint));
                    if ui.button("...").clicked() {
                        if let Some(p) = rfd::FileDialog::new().set_title(label.trim()).pick_folder() {
                            *v = p.to_string_lossy().into_owned();
                        }
                    }
                });
            };
            row(ui, "Game Data folder  ", &mut d.data_dir, "client Data folder (Map, Object, ...)");
            row(ui, "Workspace         ", &mut d.workspace, &settings::default_workspace().to_string_lossy());
            row(ui, "Server Data folder", &mut d.server, "optional: Warp.scp, Mobs.scp, Data_World (spawn/NPC/warp layers; read only)");
            ui.separator();
            ui.label(egui::RichText::new("Optional: original map editor (.map export)").strong());
            row(ui, "Editor Data folder", &mut d.serpent, "enables File > Export to Serpent workspace");
            row(ui, "Texture library   ", &mut d.textures, "MapTexture folder of the original editor");
            row(ui, "Sample .map folder", &mut d.samples, "folder with original .map files");
            ui.horizontal(|ui| {
                ui.label("Autosave every");
                ui.add(egui::TextEdit::singleline(&mut d.autosave).desired_width(40.0));
                ui.label("minutes (0 = off): recovery copies of unsaved changes, never over your files");
            });
            ui.separator();
            ui.label(egui::RichText::new("Test command (Tools > Test in game, F5)").strong());
            ui.label(egui::RichText::new("Empty = the button stays disabled. Started directly, not through a shell. Only you can set it here or in the config file.").weak().small());
            ui.horizontal(|ui| {
                ui.label("Program         ");
                ui.add(egui::TextEdit::singleline(&mut d.test_program).desired_width(380.0).hint_text("path of a script or program"));
                if ui.button("...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().set_title("Test program").pick_file() {
                        d.test_program = p.to_string_lossy().into_owned();
                    }
                }
            });
            ui.label("Arguments, one per line ({map} {tmap} {server_dir} {world} {cell_x} {cell_z} {workspace} work inside a line):");
            ui.add(egui::TextEdit::multiline(&mut d.test_args).desired_rows(3).desired_width(520.0).font(egui::TextStyle::Monospace).hint_text("--map\n{map}\n--world={world}"));
            row(ui, "Working folder   ", &mut d.test_dir, "empty = <workspace>/playtest");
            ui.horizontal(|ui| {
                ui.label("Timeout");
                ui.add(egui::TextEdit::singleline(&mut d.test_timeout).desired_width(50.0).hint_text("none"));
                ui.label("seconds (empty = no limit)");
            });
            ui.checkbox(&mut d.allow_mcp, "Let the MCP link start the test command (map_playtest; it can never change the command)");
            ui.separator();
            ui.label("Protected folders (never written to; the Data folder and the folder of an opened map are always protected), one per line:");
            ui.add(egui::TextEdit::multiline(&mut d.protected).desired_rows(2).desired_width(520.0));
            ui.label(egui::RichText::new(format!("config file: {}", settings::config_path().display())).weak().small());
            if let Some(e) = &d.error {
                ui.colored_label(egui::Color32::from_rgb(255, 120, 120), e);
            }
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    save = true;
                }
                if ui.button(if d.first_run { "Skip" } else { "Cancel" }).clicked() {
                    close = true;
                }
            });
        });
        let s = save.then(|| d.to_settings());
        if let Some(s) = s {
            match self.settings_apply(s) {
                Ok(()) => {
                    self.settings_dlg = None;
                    self.say("settings saved", false);
                }
                Err(e) => {
                    if let Some(d) = self.settings_dlg.as_mut() {
                        d.error = Some(e);
                    }
                }
            }
        } else if close || !open {
            self.settings_dlg = None;
        }
    }
}
