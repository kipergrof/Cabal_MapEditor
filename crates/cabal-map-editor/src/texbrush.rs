//! Terrain texture brush: tool state, the dab (shared by 2D and 3D) and the options panel with the texture palette.
use crate::app::App;
use crate::brush::{bbox, ToolState};
use cabal_map::edit::{Editor, Rect};
use cabal_map::paint_tex::{Shape, TexMode, TexPaint};
use eframe::egui::{self, vec2, RichText};

#[derive(Clone)]
pub struct TexBrush {
    pub mode: TexMode,
    pub tex: u32,
    /// Target weight of tile2 for the alpha mode.
    pub alpha: u8,
    pub strength: f32,
    pub falloff: f32,
    /// Cell under the pointer for the current dab, set by the stroke handler.
    pub center: Option<(i32, i32)>,
    /// Fingerprint of the texture table, to drop stale palette thumbnails after undo/redo.
    thumb_sig: u64,
}

impl Default for TexBrush {
    fn default() -> Self {
        TexBrush { mode: TexMode::Layer1, tex: 1, alpha: 255, strength: 1.0, falloff: 0.5, center: None, thumb_sig: 0 }
    }
}

/// One dab (or a rectangle drag, which paints whole cells at full weight).
pub fn apply(ed: &mut Editor, st: &ToolState, rects: &[Rect]) -> Result<String, String> {
    let t = &st.tex;
    let shape = match (st.rect_mode, t.center, bbox(rects)) {
        (false, Some(c), _) => Shape::Brush { cx: c.0 as f32 + 0.5, cz: c.1 as f32 + 0.5, radius: st.size as f32 / 2.0, round: st.circle },
        (_, _, Some(b)) => Shape::Rect(b),
        _ => return Err("outside the map".into()),
    };
    let p = TexPaint { mode: t.mode, tex: t.tex, alpha: t.alpha, strength: t.strength, falloff: t.falloff, shape };
    ed.paint_texture(&p).map(|(r, _)| r.summary).map_err(|e| e.0)
}

fn mode_label(m: TexMode) -> &'static str {
    match m {
        TexMode::Layer1 => "Layer 1 (detail)",
        TexMode::Layer2 => "Layer 2 (base)",
        TexMode::Alpha => "Blend alpha",
        TexMode::EraseLayer1 => "Erase layer 1",
    }
}

impl App {
    pub fn texbrush_panel(&mut self, ui: &mut egui::Ui) {
        let Some(doc) = self.doc.as_mut() else { return };
        let b = &mut self.tools.tex;
        ui.horizontal_wrapped(|ui| {
            for m in [TexMode::Layer1, TexMode::Layer2, TexMode::Alpha, TexMode::EraseLayer1] {
                ui.selectable_value(&mut b.mode, m, mode_label(m));
            }
        });
        ui.label(
            RichText::new(match b.mode {
                TexMode::Layer1 => "Paints the texture over the base; it fades in with strength and falloff.",
                TexMode::Layer2 => "Sets the base texture of the cells; a detail layer on top is faded out.",
                TexMode::Alpha => "Moves the blend of existing detail cells between layer 1 and layer 2.",
                TexMode::EraseLayer1 => "Removes the detail layer from the cells.",
            })
            .weak(),
        );
        let sig = doc.mcl().textures.iter().fold(doc.mcl().textures.len() as u64, |h, t| h.rotate_left(7) ^ (t.len() as u64) ^ t.get(128..136).map_or(0, |s| u64::from_le_bytes(s.try_into().unwrap())));
        if sig != b.thumb_sig {
            b.thumb_sig = sig;
            doc.thumbs.clear();
        }
        if matches!(b.mode, TexMode::Layer1 | TexMode::Layer2) {
            let infos = doc.ed().list_textures();
            let ctx = ui.ctx().clone();
            egui::ScrollArea::vertical().id_salt("texbrush_palette").max_height(190.0).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    for t in infos.iter().filter(|t| t.id != 0 && t.id < 256 && t.bytes > 0) {
                        let sel = b.tex as usize == t.id;
                        let tip = format!("texture {}: {}x{} {}, used by {} base / {} detail faces", t.id, t.width, t.height, t.format, t.base_faces, t.detail_faces);
                        let r = match doc.thumb(&ctx, t.id) {
                            Some(h) => ui.add(egui::Button::image(egui::Image::new((h.id(), vec2(40.0, 40.0)))).selected(sel)),
                            None => ui.add_sized([40.0, 40.0], egui::Button::new(t.id.to_string()).selected(sel)),
                        };
                        if r.on_hover_text(tip).clicked() {
                            b.tex = t.id as u32;
                        }
                    }
                });
            });
            ui.label(format!("texture {}", b.tex));
        }
        if b.mode == TexMode::Alpha {
            ui.add(egui::Slider::new(&mut b.alpha, 0..=255).text("blend (0 = layer 1, 255 = layer 2)"));
        }
        if b.mode != TexMode::EraseLayer1 {
            ui.add(egui::Slider::new(&mut b.strength, 0.05..=1.0).text("strength"));
            ui.add(egui::Slider::new(&mut b.falloff, 0.0..=1.0).text("falloff"));
        }
        let dir = cabal_map_tools::texpaint::texture_dir(doc.ed().data_dir.as_deref().or(self.cfg.data_dir.as_deref()), self.cfg.map_texture_dir.as_deref());
        let mut result: Option<(String, bool)> = None;
        ui.horizontal(|ui| {
            let add = ui.add_enabled(dir.is_some(), egui::Button::new("Add texture..."));
            let add = match &dir {
                Some(d) => add.on_hover_text(format!("PNG, BMP or DXT1 DDS from {}; converted to DXT1 with mips and appended to the map's texture table", d.display())),
                None => add.on_disabled_hover_text("needs a <Data>\\MapTexture folder (or a configured texture library)"),
            };
            if let (true, Some(d)) = (add.clicked(), &dir) {
                if let Some(f) = rfd::FileDialog::new().set_title("Add ground texture (from the texture folder)").set_directory(d).add_filter("Texture", &["png", "bmp", "dds"]).pick_file() {
                    result = Some(match cabal_map_tools::texpaint::add_file(doc.ed_mut(), d, &f.to_string_lossy(), None) {
                        Ok((id, fresh)) => {
                            b.tex = id as u32;
                            doc.changed = true;
                            (format!("texture {id} {}", if fresh { "added" } else { "is already in the table" }), false)
                        }
                        Err(e) => (e, true),
                    });
                }
            }
        });
        if let Some((m, err)) = result {
            self.say(m, err);
        }
    }
}
