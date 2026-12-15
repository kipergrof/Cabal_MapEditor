//! Water in the editor UI: environment panel (edits go through the shared `map_set_water` tool, so they are undoable and
//! visible to the AI) and the 2D overlay texture.
use crate::doc::Doc;
use cabal_map::mcl::Mcl;
use cabal_map::water::Water;
use eframe::egui::{self, Color32, TextureHandle, TextureOptions};
use serde_json::json;

pub fn panel(ui: &mut egui::Ui, doc: &mut Doc) {
    let w = Water::of(doc.mcl());
    ui.heading("Water");
    ui.label(if w.is_empty() { "No water tiles on this map.".to_string() } else { format!("{} tiles", w.tiles.len()) });
    let (mut level, mut bump, mut speed, mut op) = (w.level, w.bump, w.speed, w.operation as i32);
    let mut c = Color32::from_rgba_unmultiplied((w.argb >> 16) as u8, (w.argb >> 8) as u8, w.argb as u8, (w.argb >> 24) as u8);
    let mut edit = serde_json::Map::new();
    let l = ui.add(egui::DragValue::new(&mut level).speed(5.0).prefix("level "));
    if l.drag_stopped() || (l.changed() && !l.dragged()) {
        edit.insert("level".into(), json!(level));
    }
    if ui.color_edit_button_srgba(&mut c).changed() {
        let [r, g, b, a] = c.to_srgba_unmultiplied();
        edit.insert("color".into(), json!(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32));
    }
    let o = ui.add(egui::DragValue::new(&mut op).range(0..=16).prefix("operation "));
    if o.changed() {
        edit.insert("operation".into(), json!(op));
    }
    let b = ui.add(egui::DragValue::new(&mut bump).speed(0.002).range(0.0..=10.0).prefix("bump "));
    if b.drag_stopped() || (b.changed() && !b.dragged()) {
        edit.insert("bump".into(), json!(bump));
    }
    let s = ui.add(egui::DragValue::new(&mut speed).speed(0.02).range(0.0..=10.0).prefix("speed "));
    if s.drag_stopped() || (s.changed() && !s.dragged()) {
        edit.insert("speed".into(), json!(speed));
    }
    ui.label("Level = ReflectLevel (world Y of the sea plane). Colour is the map's water tint; operation / bump / speed are stored as is.");
    if !edit.is_empty() {
        let _ = doc.tool("map_set_water", serde_json::Value::Object(edit));
    }
}

/// 256x256 overlay of the cells that lie below a water plane; cached per document version in the egui context.
pub fn overlay(ctx: &egui::Context, key: &str, ver: u64, m: &Mcl, sf: &cabal_map::surface::Surface) -> Option<TextureHandle> {
    let id = egui::Id::NULL.with("water_overlay");
    if let Some((k, v, t)) = ctx.data(|d| d.get_temp::<(String, u64, TextureHandle)>(id)) {
        if k == key && v == ver {
            return Some(t);
        }
    }
    let w = Water::of(m);
    if w.is_empty() {
        return None;
    }
    let mut px = vec![Color32::TRANSPARENT; 256 * 256];
    for t in &w.tiles {
        let (cx0, cx1) = ((t.x0 / 100.0).floor().max(0.0) as usize, (((t.x1 / 100.0).ceil() as i64) - 1).clamp(-1, 255));
        let (cz0, cz1) = ((t.z0 / 100.0).floor().max(0.0) as usize, (((t.z1 / 100.0).ceil() as i64) - 1).clamp(-1, 255));
        for cx in cx0..=(cx1.max(-1) as usize).min(255) {
            for cz in cz0..=(cz1.max(-1) as usize).min(255) {
                if cx1 < 0 || cz1 < 0 {
                    continue;
                }
                let (x1, z1) = ((cx + 1).min(256), (cz + 1).min(256));
                let h = (sf.at(cx, cz) + sf.at(x1, cz) + sf.at(cx, z1) + sf.at(x1, z1)) / 4.0;
                if h < t.y {
                    px[cz * 256 + cx] = Color32::from_rgba_unmultiplied(30, 110, 220, 120);
                }
            }
        }
    }
    let tex = ctx.load_texture("water_overlay", egui::ColorImage::new([256, 256], px), TextureOptions::NEAREST);
    ctx.data_mut(|d| d.insert_temp(id, (key.to_string(), ver, tex.clone())));
    Some(tex)
}
