//! Self-test of the water surface (steps 800..): a top-down shot centred on a seam between two water tiles with models, entities and overlays off; the pixels across the seam must be as smooth as the pixels next to it. Skipped on maps without water.
use super::*;
use cabal_map::water::Water;

/// Mean over `rows` of the second difference of the luminance at column `x`.
fn roughness(img: &image::RgbImage, x: u32, rows: std::ops::Range<u32>) -> f64 {
    let lum = |x: u32, y: u32| {
        let p = img.get_pixel(x, y);
        0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64
    };
    rows.clone().map(|y| (lum(x, y) - (lum(x - 1, y) + lum(x + 1, y)) / 2.0).abs()).sum::<f64>() / rows.len() as f64
}

impl App {
    /// A vertical tile border with water on both sides: `(x, z)` of its middle in world units.
    fn water_seam(&self) -> Option<(f32, f32)> {
        let m = self.doc.as_ref()?.mcl();
        let w = Water::of(m);
        // the ground along the visible part of the border must lie below the surface, or the surface is hidden
        let sunk = |x: f32, z: f32, y: f32| (-3..=3).all(|k| crate::doc::ground_height(m, x, z + k as f32 * 100.0) < y - 5.0);
        w.tiles.iter().find_map(|t| {
            w.tiles.iter().filter(|u| u.x0 == t.x1 && u.y == t.y && u.z0.max(t.z0) + 600.0 < u.z1.min(t.z1)).find_map(|u| {
                let (lo, hi) = (u.z0.max(t.z0), u.z1.min(t.z1));
                [0.5, 0.25, 0.75].into_iter().map(|f| lo + (hi - lo) * f).find(|&z| sunk(t.x1, z, t.y) && sunk(t.x1 - 200.0, z, t.y) && sunk(t.x1 + 200.0, z, t.y)).map(|z| (t.x1, z))
            })
        })
    }

    pub(super) fn water_selftest(&mut self, ctx: &egui::Context) {
        match self.st().step {
            800 => {
                // the earlier steps replaced the map by a generated one: open the map under test again
                let path = std::env::args().skip_while(|a| a != "--self-test").nth(1).unwrap_or_default();
                let has_data = self.r3d.as_ref().map_or(false, |r| r.data_dir().is_some());
                if path.is_empty() || !has_data || self.job(ctx, "map_open", json!({"path": path, "force": true})).is_err() {
                    println!("selftest: info water steps skipped (no map path / Data folder)");
                    self.st().step = 600;
                    return;
                }
                self.st().wait = 5;
                self.st().step = 803;
            }
            803 => {
                let Some((x, z)) = self.water_seam() else {
                    println!("selftest: info water: no adjacent water tiles on this map, seam check skipped");
                    self.st().step = 600;
                    return;
                };
                self.tab = Tab::Map3D;
                self.rsettings.show_effects = false;
                self.layers.water = true;
                self.layers.blocks = false;
                self.layers.grid = false;
                self.layers.blocked = false;
                self.layers.entities = false;
                self.layers.npcs = false;
                self.layers.warps = false;
                self.rsettings.models = false;
                self.st_camera((x / 100.0 - 0.5, z / 100.0 - 0.5), 500.0, -85.0, 0.0);
                self.st().phase_frames = 0;
                self.st().quiet = 0;
                self.st().phase_t = Instant::now();
                self.st().step = 801;
            }
            801 => {
                if self.models_settled() {
                    self.screenshot_canvas(ctx);
                    self.st().step = 802;
                }
            }
            802 => {
                let Ok(png) = self.shot_rx.try_recv() else { return };
                let _ = std::fs::write(self.st().out.join("water_seam.png"), &png);
                let Ok(img) = image::load_from_memory(&png).map(|i| i.to_rgb8()) else {
                    self.st_check(false, "water seam: screenshot decodes");
                    self.st().step = 600;
                    return;
                };
                let (w, h) = img.dimensions();
                let (c, rows) = (w / 2, h / 3..2 * h / 3);
                let seam = (c - 2..=c + 2).map(|x| roughness(&img, x, rows.clone())).fold(0.0, f64::max);
                let side = (10..40).map(|d| roughness(&img, c + d, rows.clone())).fold(0.0, f64::max);
                self.st_check(seam <= side * 1.5 + 1.0, &format!("water seam: roughness across the tile border {seam:.2} vs {side:.2} beside it"));
                self.st().step = 600;
            }
            _ => self.st().step = 600,
        }
    }
}
