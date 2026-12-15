//! View-menu controls for model animation and effect / glass objects.
use crate::render3d::RenderSettings;
use eframe::egui;

pub fn view_menu(ui: &mut egui::Ui, rs: &mut RenderSettings, playing: usize) {
    ui.separator();
    ui.checkbox(&mut rs.animate, "Animate models").on_hover_text("play the first animation of models (doors, flags, creatures); off = bind pose");
    ui.add_enabled_ui(rs.animate, |ui| {
        ui.horizontal(|ui| {
            ui.checkbox(&mut rs.anim_paused, "Pause");
            ui.add(egui::Slider::new(&mut rs.anim_speed, 0.0..=4.0).text("time scale"));
        });
    });
    ui.label(egui::RichText::new(format!("{playing} model(s) animating")).weak().small());
    ui.checkbox(&mut rs.show_effects, "Effects and glass").on_hover_text("effect (.efx .eps .els .egs .efk .mfx) and glass (.gls) objects as static translucent stand-ins; no particles");
}
