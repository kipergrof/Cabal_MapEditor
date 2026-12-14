//! File > Export minimap...: options, preview and export of the client's `UI/Map/<N>_Max.dds`.
//! The rendering is `cabal_map_tools::minimap` (same code as the `map_export_minimap` tool and `cabal-map minimap`).
use crate::app::App;
use cabal_map_tools::minimap::{export_minimap, world_from_name, MinimapArgs};
use cabal_minimap::dds::Format;
use cabal_minimap::{Canvas, ExportOptions, Preset};
use eframe::egui;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

pub struct Dialog {
    pub world: String,
    pub preset: Preset,
    pub format: Format,
    pub size: usize,
    pub mips: bool,
    pub objects: bool,
    pub water: bool,
    pub overwrite: bool,
    pub out_dir: String,
    pub data_dir: String,
    pub tune: String,
    preview: Option<egui::TextureHandle>,
    status: Option<(bool, String)>,
}

enum Job {
    Preview(Receiver<Result<(Canvas, Vec<String>), String>>),
    Export(Receiver<Result<(String, Canvas), String>>),
}

#[derive(Default)]
pub struct MinimapState {
    pub dialog: Option<Dialog>,
    job: Option<Job>,
}

fn opt(s: &str) -> Option<PathBuf> {
    let t = s.trim();
    (!t.is_empty()).then(|| PathBuf::from(t))
}

fn to_image(c: &Canvas) -> egui::ColorImage {
    let f = c.flattened([60, 60, 60]);
    egui::ColorImage::from_rgba_unmultiplied([f.w, f.h], &f.rgba)
}

impl Dialog {
    fn args(&self, cfg_data: Option<PathBuf>) -> MinimapArgs {
        MinimapArgs {
            out_dir: opt(&self.out_dir),
            world: self.world.trim().parse().ok(),
            preset: self.preset,
            format: self.format,
            size: self.size,
            mips: self.mips,
            objects: self.objects,
            water: self.water,
            height_shade: None,
            data_dir: opt(&self.data_dir).or(cfg_data),
            overwrite: self.overwrite,
            tune: self.tune.clone(),
        }
    }
}

impl App {
    pub fn minimap_dialog_open(&mut self) {
        let Some(doc) = &self.doc else { return };
        if self.minimap.dialog.is_some() {
            return;
        }
        let data = doc.ed().data_dir.clone().or_else(|| self.cfg.data_dir.clone());
        self.minimap.dialog = Some(Dialog {
            world: world_from_name(&doc.path).map(|w| w.to_string()).unwrap_or_default(),
            preset: Preset::MatchOriginals,
            format: Format::Dxt3,
            size: 512,
            mips: true,
            objects: true,
            water: true,
            overwrite: false,
            out_dir: self.cfg.workspace.join("minimap").to_string_lossy().into_owned(),
            data_dir: data.map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
            tune: String::new(),
            preview: None,
            status: None,
        });
    }

    pub fn minimap_ui(&mut self, ctx: &egui::Context) {
        // collect a finished worker
        if let Some(job) = &self.minimap.job {
            let mut finished = None;
            match job {
                Job::Preview(rx) => match rx.try_recv() {
                    Ok(r) => finished = Some(r.map(|(c, notes)| (c, notes.join("; ")))),
                    Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
                    Err(_) => finished = Some(Err("render thread died".into())),
                },
                Job::Export(rx) => match rx.try_recv() {
                    Ok(r) => finished = Some(r.map(|(t, c)| (c, t))),
                    Err(std::sync::mpsc::TryRecvError::Empty) => ctx.request_repaint_after(std::time::Duration::from_millis(200)),
                    Err(_) => finished = Some(Err("export thread died".into())),
                },
            }
            if let Some(r) = finished {
                self.minimap.job = None;
                if let Some(d) = self.minimap.dialog.as_mut() {
                    match r {
                        Ok((img, text)) => {
                            d.preview = Some(ctx.load_texture("minimap_preview", to_image(&img), egui::TextureOptions::LINEAR));
                            d.status = Some((true, text));
                        }
                        Err(e) => d.status = Some((false, e)),
                    }
                }
            }
        }
        let busy = self.minimap.job.is_some();
        let (mut do_preview, mut do_export, mut close) = (false, false, false);
        if let Some(d) = self.minimap.dialog.as_mut() {
            let mut open = true;
            egui::Window::new("Export minimap").open(&mut open).collapsible(false).default_width(560.0).show(ctx, |ui| {
                ui.label("Writes <output>/UI/Map/<world>_Max.dds (what the client loads for the world map) and a PNG preview. Never writes the Data folder.");
                egui::Grid::new("mm_grid").num_columns(2).show(ui, |ui| {
                    ui.label("World number");
                    ui.add(egui::TextEdit::singleline(&mut d.world).hint_text("from world_NN.mcl").desired_width(120.0));
                    ui.end_row();
                    ui.label("Preset");
                    egui::ComboBox::from_id_salt("mm_preset").selected_text(d.preset.name()).show_ui(ui, |ui| {
                        ui.selectable_value(&mut d.preset, Preset::MatchOriginals, "match-originals");
                        ui.selectable_value(&mut d.preset, Preset::Plain, "plain");
                    });
                    ui.end_row();
                    ui.label("Format");
                    egui::ComboBox::from_id_salt("mm_format").selected_text(d.format.name()).show_ui(ui, |ui| {
                        for f in [Format::Dxt3, Format::Dxt1, Format::Argb8888] {
                            ui.selectable_value(&mut d.format, f, f.name());
                        }
                    });
                    ui.end_row();
                    ui.label("Size");
                    egui::ComboBox::from_id_salt("mm_size").selected_text(d.size.to_string()).show_ui(ui, |ui| {
                        for s in [256usize, 512, 1024] {
                            ui.selectable_value(&mut d.size, s, s.to_string());
                        }
                    });
                    ui.end_row();
                    ui.label("Output folder");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut d.out_dir).desired_width(380.0));
                        if ui.button("...").clicked() {
                            if let Some(p) = rfd::FileDialog::new().set_title("Output folder").pick_folder() {
                                d.out_dir = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Data folder (models)");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut d.data_dir).desired_width(380.0));
                        if ui.button("...").clicked() {
                            if let Some(p) = rfd::FileDialog::new().set_title("Game Data folder").pick_folder() {
                                d.data_dir = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Tuning");
                    ui.add(egui::TextEdit::singleline(&mut d.tune).hint_text("optional, e.g. offset=40,object_opacity=1").desired_width(380.0));
                    ui.end_row();
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut d.objects, "Objects");
                    ui.checkbox(&mut d.water, "Water");
                    ui.checkbox(&mut d.mips, "Mip levels");
                    ui.checkbox(&mut d.overwrite, "Replace existing files");
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Preview")).clicked() {
                        do_preview = true;
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Export")).clicked() {
                        do_export = true;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                    if busy {
                        ui.spinner();
                    }
                });
                if let Some((ok, t)) = &d.status {
                    let col = if *ok { egui::Color32::LIGHT_GREEN } else { egui::Color32::from_rgb(255, 120, 120) };
                    ui.add(egui::Label::new(egui::RichText::new(t.as_str()).color(col).monospace()).wrap());
                }
                if let Some(tex) = &d.preview {
                    ui.add(egui::Image::new(tex).fit_to_exact_size(egui::vec2(384.0, 384.0)));
                }
            });
            close |= !open;
        }
        if close {
            self.minimap.dialog = None;
            return;
        }
        if do_preview || do_export {
            self.minimap_start(ctx, do_export);
        }
    }

    fn minimap_start(&mut self, ctx: &egui::Context, export: bool) {
        let (Some(doc), Some(d)) = (&self.doc, &self.minimap.dialog) else { return };
        let (mcl, source) = (doc.mcl().clone(), doc.path.clone());
        let mut cfg = self.cfg.clone();
        cfg.protected_dirs.extend(cabal_map_tools::settings::detect_data_dir(&source));
        let args = d.args(self.cfg.data_dir.clone());
        let ctx2 = ctx.clone();
        if export {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| export_minimap(&mcl, &source, &args, &cfg).map(|o| (o.summary, o.image)))).unwrap_or_else(|_| Err("export thread panicked".into()));
                let _ = tx.send(r);
                ctx2.request_repaint();
            });
            self.minimap.job = Some(Job::Export(rx));
        } else {
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut o = ExportOptions::new(args.world.or_else(|| world_from_name(&source)).unwrap_or(0));
                    o.preset = args.preset;
                    o.size = args.size;
                    o.objects = args.objects;
                    o.water = args.water;
                    o.tune = args.tune.clone();
                    o.data_dir = args.data_dir.clone().or_else(|| cabal_map_tools::settings::detect_data_dir(&source));
                    Ok(cabal_minimap::export::render_image(&mcl, &o))
                }))
                .unwrap_or_else(|_| Err("render thread panicked".into()));
                let _ = tx.send(r);
                ctx2.request_repaint();
            });
            self.minimap.job = Some(Job::Preview(rx));
        }
    }
}
