//! GUI side of the `.mcl -> .map` export: options dialog, worker thread with progress, result panel.
//! The conversion itself is `cabal_map_tools::export::export_map` (same code as the `map_export_map` tool and the CLI).
use crate::app::App;
use cabal_map_tools::export::{export_map, world_of_path, ExportArgs, ExportOutput};
use eframe::egui;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Instant;

#[derive(Default)]
pub struct Dialog {
    pub out_dir: String,
    pub textures: String,
    pub samples: String,
    pub data: String,
    pub keep_shop: bool,
    pub overwrite: bool,
}

pub struct Running {
    rx: Receiver<Result<ExportOutput, String>>,
    progress: Arc<Mutex<String>>,
    t0: Instant,
    /// MCP request waiting for the result (attached mode)
    reply: Option<Sender<Value>>,
}

#[derive(Default)]
pub struct ExportState {
    pub dialog: Option<Dialog>,
    pub running: Option<Running>,
    /// (ok, text) of the last export
    pub result: Option<(bool, String)>,
}

fn opt(s: &str) -> Option<PathBuf> {
    let t = s.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

fn pick(dlg: &mut String, title: &str) {
    if let Some(p) = rfd::FileDialog::new().set_title(title).pick_folder() {
        *dlg = p.to_string_lossy().into_owned();
    }
}

impl App {
    /// Opens the options dialog (defaults: empty fields = tool defaults).
    pub fn export_dialog_open(&mut self) {
        if self.doc.is_none() || self.export.running.is_some() {
            return;
        }
        let out = self.last_saved.as_ref().and_then(|p| p.parent().map(|p| p.join("map_export"))).unwrap_or_else(|| self.cfg.workspace.join("map_export"));
        self.export.dialog = Some(Dialog { out_dir: out.to_string_lossy().into_owned(), ..Default::default() });
    }

    /// Shortcut: straight into the original-editor workspace Data folder (asks before replacing an existing map).
    pub fn export_to_workspace(&mut self, ctx: &egui::Context) {
        let Some(data) = self.cfg.serpent_data_dir.clone() else { return };
        let args = ExportArgs { data_dir: Some(data), ..Default::default() };
        self.export_confirm_and_start(ctx, args);
    }

    fn export_confirm_and_start(&mut self, ctx: &egui::Context, mut args: ExportArgs) {
        let Some(doc) = &self.doc else { return };
        if let Some(w) = args.world.or_else(|| world_of_path(&doc.path)) {
            let dir = args.out_dir.clone().or_else(|| args.data_dir.as_ref().map(|d| d.join("Map")));
            if let Some(m) = dir.map(|d| d.join(format!("world_{w:02}.map"))).filter(|m| m.exists()) {
                let yes = rfd::MessageDialog::new()
                    .set_title("Replace existing files?")
                    .set_description(format!("{} already exists.\nReplace it (and any differing companion/texture files)?", m.display()))
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show();
                if yes != rfd::MessageDialogResult::Yes {
                    return;
                }
                args.overwrite = true;
            }
        }
        self.export_start(ctx, args, None);
    }

    /// Starts the worker on a snapshot of the current document. Always answers `reply` (when given).
    pub fn export_start(&mut self, ctx: &egui::Context, args: ExportArgs, reply: Option<Sender<Value>>) {
        let fail = |msg: &str, reply: Option<Sender<Value>>| {
            if let Some(r) = reply {
                let _ = r.send(json!({"content": [{"type": "text", "text": msg}], "isError": true}));
            }
        };
        let Some(doc) = &self.doc else { return fail("no map open", reply) };
        if self.export.running.is_some() {
            return fail("an export is already running", reply);
        }
        let (mcl, source, cfg) = (doc.mcl().clone(), doc.path.clone(), self.cfg.clone());
        let progress = Arc::new(Mutex::new(String::from("starting")));
        let (tx, rx) = channel();
        let (p2, ctx2) = (progress.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                export_map(&mcl, &source, &args, &cfg, &|m| {
                    *p2.lock().unwrap() = m.to_string();
                    ctx2.request_repaint();
                })
            }))
            .unwrap_or_else(|_| Err("export thread panicked".into()));
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
        self.export.running = Some(Running { rx, progress, t0: Instant::now(), reply });
        self.export.dialog = None;
        self.export.result = None;
        ctx.request_repaint();
    }

    /// Collects a finished worker; shows the result and answers the waiting MCP request.
    pub fn export_poll(&mut self, ctx: &egui::Context) {
        let Some(run) = &self.export.running else { return };
        let r = match run.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
                return;
            }
            Err(_) => Err("export thread died".into()),
        };
        let run = self.export.running.take().unwrap();
        let (ok, text) = match &r {
            Ok(o) => (o.open_errors == 0, o.summary.clone()),
            Err(e) => (false, format!("export failed: {e}")),
        };
        if let Some(reply) = run.reply {
            let _ = reply.send(json!({"content": [{"type": "text", "text": text}], "isError": r.is_err()}));
        }
        self.say(text.lines().next().unwrap_or("").to_string(), !ok);
        self.export.result = Some((ok, text));
    }

    pub fn export_ui(&mut self, ctx: &egui::Context) {
        self.export_poll(ctx);
        if let Some(run) = &self.export.running {
            let (p, secs) = (run.progress.lock().unwrap().clone(), run.t0.elapsed().as_secs());
            egui::Window::new("Exporting .map").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("{p}  ({secs} s)"));
                });
            });
        }
        let mut start: Option<ExportArgs> = None;
        let mut close = false;
        if let Some(d) = self.export.dialog.as_mut() {
            let mut open = true;
            egui::Window::new("Export .map (original editor source)").open(&mut open).collapsible(false).show(ctx, |ui| {
                ui.label("Empty fields use the configured folders (File > Settings). Without a texture library every texture is written out of the map.");
                let row = |ui: &mut egui::Ui, label: &str, v: &mut String, title: &str| {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        ui.add(egui::TextEdit::singleline(v).desired_width(380.0));
                        if ui.button("...").clicked() {
                            pick(v, title);
                        }
                    });
                };
                row(ui, "Output folder  ", &mut d.out_dir, "Output folder (.map/.m/.ms/.msr)");
                row(ui, "Texture library", &mut d.textures, "Texture library to match against");
                row(ui, "Sample maps    ", &mut d.samples, "Folder with real .map files");
                row(ui, "Editor Data     ", &mut d.data, "Original-editor Data folder (new textures go to Data\\MapTexture)");
                ui.checkbox(&mut d.keep_shop, "Keep the runtime special-shop NPC");
                ui.checkbox(&mut d.overwrite, "Replace existing files");
                ui.horizontal(|ui| {
                    if ui.button("Export").clicked() {
                        start = Some(ExportArgs { out_dir: opt(&d.out_dir), textures_dir: opt(&d.textures), samples_dir: opt(&d.samples), data_dir: opt(&d.data), keep_shop: d.keep_shop, overwrite: d.overwrite, world: None });
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            });
            close |= !open;
        }
        if close {
            self.export.dialog = None;
        }
        if let Some(a) = start {
            self.export_confirm_and_start(ctx, a);
        }
        let mut dismiss = false;
        if let Some((ok, text)) = &self.export.result {
            egui::Window::new(if *ok { "Export finished" } else { "Export: problems" }).collapsible(false).default_width(640.0).show(ctx, |ui| {
                egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                    let col = if *ok { egui::Color32::LIGHT_GREEN } else { egui::Color32::from_rgb(255, 120, 120) };
                    ui.colored_label(col, if *ok { "open check passed (0 errors)" } else { "export failed or the open check found errors" });
                    ui.add(egui::Label::new(egui::RichText::new(text.as_str()).monospace()).wrap());
                });
                if ui.button("Close").clicked() {
                    dismiss = true;
                }
            });
        }
        if dismiss {
            self.export.result = None;
        }
    }
}
