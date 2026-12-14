//! Right-panel controls for the selection: select commands, group transform entry, snap, clipboard.
use crate::app::App;
use crate::multisel::{Nudge, PivotMode};
use crate::selection::SelMode;
use cabal_map::group::{GroupSpec, Snap};
use eframe::egui::{self, RichText};

impl App {
    /// Draws the selection tools; returns true when a group (2+ entities) is selected and the single-entity
    /// properties should be skipped.
    pub fn ms_panel(&mut self, ui: &mut egui::Ui) -> bool {
        if self.doc.is_none() {
            return false;
        }
        let n = self.ms.sel.len();
        egui::CollapsingHeader::new(RichText::new(if n > 1 { format!("Selection: {} entities", n) } else { "Selection tools".to_string() }).strong()).default_open(true).id_salt("ms_tools").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui.button("All").on_hover_text("Ctrl+A (visible layers, entity-list filter)").clicked() {
                    self.ms_select_all();
                }
                if ui.button("None").on_hover_text("Esc").clicked() {
                    self.ms_select_none();
                }
                if ui.button("Invert").clicked() {
                    self.ms_invert();
                }
                if ui.add_enabled(n > 0, egui::Button::new("Same model")).clicked() {
                    self.ms_select_same_model();
                }
            });
            ui.horizontal(|ui| {
                let r = ui.add(egui::TextEdit::singleline(&mut self.ms.pattern).hint_text("name, tree*.ebm").desired_width(120.0));
                let go = ui.button("Select").on_hover_text("Replace the selection; Shift = add. Text without * or ? matches a part of the model path").clicked();
                if go || (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) {
                    let add = ui.input(|i| i.modifiers.shift);
                    self.ms_select_pattern(if add { SelMode::Add } else { SelMode::Replace });
                }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label("Pivot");
                ui.selectable_value(&mut self.ms.pivot_mode, PivotMode::Centroid, "centroid");
                ui.selectable_value(&mut self.ms.pivot_mode, PivotMode::Last, "last selected");
            });
            ui.checkbox(&mut self.ms.individual, "Rotate / scale each in place").on_hover_text("Off: positions move around the pivot too");
            ui.horizontal_wrapped(|ui| {
                ui.label("Arrow keys");
                ui.selectable_value(&mut self.ms.nudge, Nudge::Cell, "1 cell");
                ui.selectable_value(&mut self.ms.nudge, Nudge::Half, "1/2");
                ui.selectable_value(&mut self.ms.nudge, Nudge::Fine, "fine");
            })
            .response
            .on_hover_text("Ctrl+arrow = half cell, Shift+arrow = 10 units, PageUp/PageDown = height");
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.ms.snap, Snap::Origin, "origin on ground").on_hover_text("relative Y = 0");
                ui.selectable_value(&mut self.ms.snap, Snap::Bottom, "bounds bottom on ground").on_hover_text("lowest point of the model box touches the terrain");
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.ms.align_slope, "align to slope");
                if ui.add_enabled(n > 0, egui::Button::new("Snap to ground")).on_hover_text("End").clicked() {
                    self.ms_snap_ground();
                }
            });
            ui.horizontal(|ui| {
                let ctx = ui.ctx().clone();
                if ui.add_enabled(n > 0, egui::Button::new("Copy")).on_hover_text("Ctrl+C").clicked() {
                    self.ms_copy(&ctx, false);
                }
                if ui.add_enabled(n > 0, egui::Button::new("Cut")).on_hover_text("Ctrl+X").clicked() {
                    self.ms_copy(&ctx, true);
                }
                let has = self.ms.clip_text.is_some();
                if ui.add_enabled(has, egui::Button::new("Paste")).on_hover_text("Ctrl+V: at the pointer / view centre").clicked() {
                    let t = self.ms.clip_text.clone().unwrap_or_default();
                    self.ms_paste(&t, false);
                }
                if ui.add_enabled(has, egui::Button::new("In place")).on_hover_text("Paste at the copied position").clicked() {
                    let t = self.ms.clip_text.clone().unwrap_or_default();
                    self.ms_paste(&t, true);
                }
            });
            if n > 1 {
                ui.separator();
                self.ms_group_entry(ui);
            }
        });
        n > 1
    }

    fn ms_group_entry(&mut self, ui: &mut egui::Ui) {
        if let Some(p) = self.ms_pivot_rel() {
            ui.label(RichText::new(format!("pivot ({:.0}, {:.0}, {:.0}), Y relative to the terrain", p[0], p[1], p[2])).weak());
        }
        ui.horizontal(|ui| {
            for (k, n) in ["dx", "dy", "dz"].iter().enumerate() {
                ui.add(egui::DragValue::new(&mut self.ms.delta[k]).speed(5.0).prefix(*n));
            }
            if ui.button("Move").clicked() {
                let spec = GroupSpec { translate: self.ms.delta, ..self.ms_spec() };
                self.ms_apply_spec(spec, "move");
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut self.ms.rot_deg).speed(1.0).suffix(" deg"));
            if ui.button("Rotate").on_hover_text("yaw about the pivot; positive turns +Z toward +X").clicked() {
                let spec = GroupSpec { yaw_deg: self.ms.rot_deg, ..self.ms_spec() };
                self.ms_apply_spec(spec, "rotate");
            }
            ui.add(egui::DragValue::new(&mut self.ms.scale_k).speed(0.01).range(0.01..=100.0).prefix("x"));
            if ui.button("Scale").clicked() {
                let spec = GroupSpec { scale: self.ms.scale_k, ..self.ms_spec() };
                self.ms_apply_spec(spec, "scale");
            }
        });
        ui.horizontal(|ui| {
            ui.add(egui::DragValue::new(&mut self.ms.height).speed(5.0).prefix("height "));
            if ui.button("Set height above ground").clicked() {
                let h = self.ms.height;
                self.ms_set_height(h);
            }
        });
        ui.horizontal(|ui| {
            if ui.button("Duplicate").on_hover_text("Ctrl+D").clicked() {
                self.ms_duplicate();
            }
            if ui.button("Delete").on_hover_text("Del").clicked() {
                self.ms_delete();
            }
        });
    }

    /// Edit-menu entries.
    pub fn ms_edit_menu(&mut self, ui: &mut egui::Ui) {
        let has = self.doc.is_some();
        let n = self.ms.sel.len();
        ui.separator();
        if ui.add_enabled(has, egui::Button::new("Select all  (Ctrl+A)")).clicked() {
            ui.close();
            self.ms_select_all();
        }
        if ui.add_enabled(has, egui::Button::new("Invert selection")).clicked() {
            ui.close();
            self.ms_invert();
        }
        if ui.add_enabled(n > 0, egui::Button::new("Select none  (Esc)")).clicked() {
            ui.close();
            self.ms_select_none();
        }
        if ui.add_enabled(n > 0, egui::Button::new("Select same model")).clicked() {
            ui.close();
            self.ms_select_same_model();
        }
        ui.separator();
        let ctx = ui.ctx().clone();
        if ui.add_enabled(n > 0, egui::Button::new("Copy  (Ctrl+C)")).clicked() {
            ui.close();
            self.ms_copy(&ctx, false);
        }
        if ui.add_enabled(n > 0, egui::Button::new("Cut  (Ctrl+X)")).clicked() {
            ui.close();
            self.ms_copy(&ctx, true);
        }
        if ui.add_enabled(self.ms.clip_text.is_some(), egui::Button::new("Paste  (Ctrl+V)")).clicked() {
            ui.close();
            let t = self.ms.clip_text.clone().unwrap_or_default();
            self.ms_paste(&t, false);
        }
        if ui.add_enabled(n > 0, egui::Button::new("Snap to ground  (End)")).clicked() {
            ui.close();
            self.ms_snap_ground();
        }
    }
}
