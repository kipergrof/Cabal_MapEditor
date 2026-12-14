//! Environment panel: the viewport "Lighting" mode and the map's sky / fog / light values. Edits go through the shared
//! `map_set_environment` tool, so they are undoable and visible to the AI.
use crate::doc::Doc;
use crate::env_gpu::LightMode;
use crate::render3d::RenderSettings;
use cabal_map::env::Environment;
use cabal_map::mcl::decode_cp949;
use eframe::egui::{self, Color32};
use serde_json::{json, Map, Value};

fn rgb_button(ui: &mut egui::Ui, label: &str, c: [f32; 4], out: &mut Map<String, Value>, key: &str) {
    let mut col = Color32::from_rgb((c[0].clamp(0.0, 1.0) * 255.0).round() as u8, (c[1].clamp(0.0, 1.0) * 255.0).round() as u8, (c[2].clamp(0.0, 1.0) * 255.0).round() as u8);
    ui.horizontal(|ui| {
        if ui.color_edit_button_srgba(&mut col).changed() {
            // keep the stored alpha / out-of-range channels of the original colour
            out.insert(key.into(), json!([col.r() as f32 / 255.0, col.g() as f32 / 255.0, col.b() as f32 / 255.0, c[3]]));
        }
        ui.label(label);
    });
}

pub fn panel(ui: &mut egui::Ui, doc: &mut Doc, rs: &mut RenderSettings, sky_status: &str) {
    ui.heading("Lighting");
    egui::ComboBox::from_label("Mode").selected_text(rs.env.mode.label()).show_ui(ui, |ui| {
        for m in LightMode::ALL {
            ui.selectable_value(&mut rs.env.mode, m, m.label());
        }
    });
    if rs.env.mode == LightMode::Game {
        ui.horizontal(|ui| {
            ui.label("Fog range");
            if ui.selectable_label(rs.env.fog_scale == 1.0, "Game").clicked() {
                rs.env.fog_scale = 1.0;
            }
            if ui.selectable_label(rs.env.fog_scale != 1.0, "Editor").clicked() && rs.env.fog_scale == 1.0 {
                rs.env.fog_scale = 4.0;
            }
        });
        if rs.env.fog_scale != 1.0 {
            ui.add(egui::Slider::new(&mut rs.env.fog_scale, 1.0..=20.0).text("x game range"));
        }
        ui.checkbox(&mut rs.env.sky, "Sky");
        if !sky_status.is_empty() {
            ui.label(format!("Sky: {sky_status}"));
        }
    }
    let e = Environment::of(doc.mcl());
    let look = e.look();
    egui::CollapsingHeader::new("Environment (map data)").default_open(false).show(ui, |ui| {
        let mut edit = Map::new();
        ui.label("Fog");
        let (mut start, mut end) = (e.fog_start, e.fog_end);
        let mut c = [((e.fog_color >> 16) & 255) as u8, ((e.fog_color >> 8) & 255) as u8, (e.fog_color & 255) as u8];
        ui.horizontal(|ui| {
            if ui.color_edit_button_srgb(&mut c).changed() {
                // the alpha byte is not meaningful: keep it as stored
                let v = (e.fog_color & 0xFF00_0000) | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32;
                edit.insert("fog_color".into(), json!(v));
            }
            let (a, b) = (ui.add(egui::DragValue::new(&mut start).speed(20.0).prefix("start ")), ui.add(egui::DragValue::new(&mut end).speed(20.0).prefix("end ")));
            if a.drag_stopped() || (a.changed() && !a.dragged()) {
                edit.insert("fog_start".into(), json!(start));
            }
            if b.drag_stopped() || (b.changed() && !b.dragged()) {
                edit.insert("fog_end".into(), json!(end));
            }
        });
        ui.label(if look.fog.is_some() { "Fog range stored in the map." } else { "No usable fog range in the map: distance fog is off (end <= start = off)." });

        ui.label("Light");
        // sun position as seen from the ground: azimuth around Y, elevation above the horizon
        let t = look.to_light;
        let (mut az, mut el) = (t[2].atan2(t[0]).to_degrees(), t[1].clamp(-1.0, 1.0).asin().to_degrees());
        let (a, b) = ui
            .horizontal(|ui| {
                let a = ui.add(egui::DragValue::new(&mut az).speed(1.0).range(-180.0..=180.0).prefix("azimuth ").suffix("\u{b0}"));
                let b = ui.add(egui::DragValue::new(&mut el).speed(0.5).range(1.0..=90.0).prefix("elevation ").suffix("\u{b0}"));
                (a, b)
            })
            .inner;
        if a.drag_stopped() || b.drag_stopped() || ((a.changed() || b.changed()) && !a.dragged() && !b.dragged()) {
            let (ra, re) = (az.to_radians(), el.to_radians());
            // the stored direction is where the light travels
            if e.light.kind != cabal_map::env::LIGHT_DIRECTIONAL {
                edit.insert("light_type".into(), json!(cabal_map::env::LIGHT_DIRECTIONAL));
            }
            edit.insert("light_direction".into(), json!([-re.cos() * ra.cos(), -re.sin(), -re.cos() * ra.sin()]));
        }
        rgb_button(ui, "diffuse", e.light.diffuse, &mut edit, "light_diffuse");
        rgb_button(ui, "ambient", e.light.ambient, &mut edit, "light_ambient");
        for n in &look.notes {
            ui.small(format!("replaced in Game mode: {n}"));
        }

        ui.label(format!("Env objects ({})", e.objects.len()));
        let mut names: Vec<String> = e.objects.iter().map(|o| decode_cp949(&o.name)).collect();
        let mut commit = false;
        for n in names.iter_mut() {
            let r = ui.add(egui::TextEdit::singleline(n).desired_width(f32::INFINITY));
            commit |= r.lost_focus() && r.changed();
        }
        if commit {
            let list: Vec<Value> = e.objects.iter().zip(&names).map(|(o, n)| json!({"name": n, "min_time": o.min_time, "max_time": o.max_time, "frequency": o.frequency, "auto_intensity": o.auto_intensity})).collect();
            edit.insert("env_objects".into(), Value::Array(list));
        }
        ui.small("Env objects are random weather / ambient effects (.efx, .eps) or props, not the sky. The sky is Data\\ENV\\<map name>.dds.");
        if !edit.is_empty() {
            let _ = doc.tool("map_set_environment", Value::Object(edit));
        }
    });
}
