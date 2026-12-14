//! File > New map...: options dialog. The map itself is built by `cabal_map_tools::new_map` (same code as `map_new` and
//! `cabal-map new`); the result becomes the current document and has no file until Save As.
use crate::app::App;
use crate::doc::Doc;
use cabal_map_tools::new_map::{parse_id_list, NewMapArgs};
use eframe::egui;
use serde_json::{json, Value};
use std::path::PathBuf;

pub struct Dialog {
    version: u32,
    height: f32,
    border: bool,
    textures: Vec<PathBuf>,
    texture_size: Option<usize>,
    donor: String,
    donor_textures: String,
    donor_env: bool,
    error: String,
}

impl Default for Dialog {
    fn default() -> Self {
        Dialog { version: 0x3EF, height: 0.0, border: false, textures: Vec::new(), texture_size: None, donor: String::new(), donor_textures: String::new(), donor_env: true, error: String::new() }
    }
}

#[derive(Default)]
pub struct NewMapState {
    pub dialog: Option<Dialog>,
}

impl Dialog {
    fn args(&self) -> Result<NewMapArgs, String> {
        let mut a = NewMapArgs { version: self.version, height: self.height, border: self.border, textures: self.textures.clone(), texture_size: self.texture_size, donor_env: self.donor_env, ..Default::default() };
        let d = self.donor.trim();
        if !d.is_empty() {
            a.donor = Some(PathBuf::from(d));
            if !self.donor_textures.trim().is_empty() {
                a.donor_textures = Some(parse_id_list(&self.donor_textures)?);
            }
        }
        Ok(a)
    }
}

impl App {
    pub fn new_map_dialog_open(&mut self) {
        self.new_map.dialog = Some(Dialog::default());
    }

    /// Builds the map from tool arguments and makes it the current document.
    fn create_new_map(&mut self, ctx: &egui::Context, args: &Value) -> Result<String, String> {
        let doc = Doc::new_map(args, self.cfg.clone(), ctx)?;
        self.adopt_doc(doc);
        self.say("new map created (Save As to write it)", false);
        ctx.request_repaint();
        let info = self.doc.as_mut().unwrap().tool("map_info", json!({}));
        Ok(info.unwrap_or_default().into_iter().filter_map(|o| if let cabal_map_tools::Out::Text(t) = o { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
    }

    pub fn ai_new_map(&mut self, ctx: &egui::Context, args: &Value) -> Result<String, String> {
        if !self.allow_ai {
            return Err("AI edits are switched off in the editor, so it will not switch documents".into());
        }
        if self.modified() && !args.get("force").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Err("the editor has unsaved changes; save them with map_save (or undo them), or pass \"force\": true to discard".into());
        }
        let info = self.create_new_map(ctx, args)?;
        Ok(format!("editor created a new map\n{info}\n{}", cabal_map_tools::new_map::CAVEAT))
    }

    pub fn new_map_ui(&mut self, ctx: &egui::Context) {
        let Some(d) = self.new_map.dialog.as_mut() else { return };
        let (mut create, mut close) = (false, false);
        let mut open = true;
        egui::Window::new("New map").open(&mut open).collapsible(false).show(ctx, |ui| {
            ui.label("A flat 256x256-cell map. Ground textures come from image files, a donor map, or both (none: a generated grass texture).");
            ui.horizontal(|ui| {
                ui.label("Format version");
                egui::ComboBox::from_id_salt("newmap_ver").selected_text(format!("0x{:X}", d.version)).show_ui(ui, |ui| {
                    for v in [0x3EDu32, 0x3EE, 0x3EF] {
                        ui.selectable_value(&mut d.version, v, format!("0x{v:X}"));
                    }
                });
                ui.label("Height");
                ui.add(egui::DragValue::new(&mut d.height).speed(1.0));
                ui.checkbox(&mut d.border, "Blocked border");
            });
            ui.separator();
            ui.label("Texture image files (PNG, BMP, DXT1 DDS); the first becomes the ground");
            let mut remove = None;
            for (i, t) in d.textures.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(t.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                    if ui.small_button("x").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = remove {
                d.textures.remove(i);
            }
            ui.horizontal(|ui| {
                if ui.button("Add image...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("Texture", &["png", "bmp", "dds"]).set_title("Ground texture").pick_files() {
                        d.textures.extend(p);
                    }
                }
                ui.label("Size");
                egui::ComboBox::from_id_salt("newmap_size").selected_text(d.texture_size.map_or("auto".to_string(), |s| s.to_string())).show_ui(ui, |ui| {
                    ui.selectable_value(&mut d.texture_size, None, "auto");
                    for s in [64usize, 128, 256, 512] {
                        ui.selectable_value(&mut d.texture_size, Some(s), s.to_string());
                    }
                });
            });
            ui.separator();
            ui.label("Texture donor map (its textures and environment are copied; the file is not changed)");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut d.donor).desired_width(380.0));
                if ui.button("...").clicked() {
                    if let Some(p) = rfd::FileDialog::new().add_filter("CABAL map", &["mcl"]).set_title("Donor .mcl").pick_file() {
                        d.donor = p.to_string_lossy().into_owned();
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("Donor texture ids (empty = all)");
                ui.add(egui::TextEdit::singleline(&mut d.donor_textures).desired_width(160.0).hint_text("1,2,3"));
                ui.checkbox(&mut d.donor_env, "Copy light, fog, water");
            });
            if !d.error.is_empty() {
                ui.colored_label(egui::Color32::from_rgb(255, 120, 120), &d.error);
            }
            ui.horizontal(|ui| {
                if ui.button("Create").clicked() {
                    create = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        close |= !open;
        if create {
            let r = d.args().and_then(|a| {
                if !self.confirm_discard() {
                    return Err("cancelled".to_string());
                }
                Ok(a)
            });
            match r {
                Err(e) => {
                    if let Some(d) = self.new_map.dialog.as_mut() {
                        d.error = e;
                    }
                }
                Ok(a) => {
                    let args = args_json(&a);
                    match self.create_new_map(ctx, &args) {
                        Ok(_) => self.new_map.dialog = None,
                        Err(e) => {
                            if let Some(d) = self.new_map.dialog.as_mut() {
                                d.error = e;
                            }
                        }
                    }
                }
            }
        } else if close {
            self.new_map.dialog = None;
        }
    }
}

/// `map_new` argument object for `a` (one code path for the dialog and the tool).
fn args_json(a: &NewMapArgs) -> Value {
    let mut v = json!({"version": a.version, "height": a.height, "border": a.border, "donor_environment": a.donor_env});
    let o = v.as_object_mut().unwrap();
    if !a.textures.is_empty() {
        o.insert("textures".into(), json!(a.textures.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()));
    }
    if let Some(s) = a.texture_size {
        o.insert("texture_size".into(), json!(s));
    }
    if let Some(d) = &a.donor {
        o.insert("donor".into(), json!(d.to_string_lossy()));
    }
    if let Some(t) = &a.donor_textures {
        o.insert("donor_textures".into(), json!(t));
    }
    v
}
