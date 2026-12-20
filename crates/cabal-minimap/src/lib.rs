//! Top-down minimap / world-map images for CABAL maps: renderer (ground, water, objects), client file layout and style presets,
//! DDS output. File format facts: `docs/minimap-format.md`.
pub mod calibrate;
pub mod dds;
pub mod export;
pub mod hires;
pub mod layout;
pub mod models;
pub mod objects;
pub mod raster;
pub mod style;

pub use export::{export, ExportOptions, ExportResult};
pub use style::Preset;

/// RGBA8 image, straight alpha, row 0 on top.
#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Canvas {
        Canvas { w, h, rgba: vec![0; w * h * 4] }
    }
    pub fn get(&self, x: usize, y: usize) -> [u8; 4] {
        let o = (y * self.w + x) * 4;
        [self.rgba[o], self.rgba[o + 1], self.rgba[o + 2], self.rgba[o + 3]]
    }
    pub fn set(&mut self, x: usize, y: usize, c: [u8; 4]) {
        let o = (y * self.w + x) * 4;
        self.rgba[o..o + 4].copy_from_slice(&c);
    }
    /// Bilinear sample at pixel-centre coordinates (`x`, `y` in pixels, 0.5 = centre of pixel 0), premultiplied so
    /// transparent texels do not darken the edge.
    pub fn sample(&self, x: f32, y: f32) -> [f32; 4] {
        let (fx, fy) = (x - 0.5, y - 0.5);
        let (x0, y0) = (fx.floor(), fy.floor());
        let (tx, ty) = (fx - x0, fy - y0);
        let at = |ix: f32, iy: f32| self.get((ix.max(0.0) as usize).min(self.w - 1), (iy.max(0.0) as usize).min(self.h - 1));
        let (p00, p10, p01, p11) = (at(x0, y0), at(x0 + 1.0, y0), at(x0, y0 + 1.0), at(x0 + 1.0, y0 + 1.0));
        let w = [(1.0 - tx) * (1.0 - ty), tx * (1.0 - ty), (1.0 - tx) * ty, tx * ty];
        let ps = [p00, p10, p01, p11];
        let mut a = 0.0;
        let mut c = [0.0f32; 3];
        for (p, wt) in ps.iter().zip(w) {
            let pa = p[3] as f32 / 255.0;
            a += pa * wt;
            for k in 0..3 {
                c[k] += p[k] as f32 * pa * wt;
            }
        }
        if a <= 1e-6 {
            return [0.0, 0.0, 0.0, 0.0];
        }
        [c[0] / a, c[1] / a, c[2] / a, a * 255.0]
    }
    /// Box-filtered copy with the given edge (square sources only).
    pub fn scaled(&self, edge: usize) -> Canvas {
        let mut o = Canvas::new(edge, edge);
        let (kx, ky) = (self.w as f32 / edge as f32, self.h as f32 / edge as f32);
        for y in 0..edge {
            for x in 0..edge {
                let s = self.sample((x as f32 + 0.5) * kx, (y as f32 + 0.5) * ky);
                o.set(x, y, [s[0] as u8, s[1] as u8, s[2] as u8, s[3].min(255.0) as u8]);
            }
        }
        o
    }
    /// Alpha composited over a solid colour (alpha becomes 255).
    pub fn flattened(&self, bg: [u8; 3]) -> Canvas {
        let mut o = self.clone();
        for p in o.rgba.chunks_exact_mut(4) {
            let a = p[3] as f32 / 255.0;
            for k in 0..3 {
                p[k] = (p[k] as f32 * a + bg[k] as f32 * (1.0 - a)) as u8;
            }
            p[3] = 255;
        }
        o
    }
    pub fn png(&self) -> Result<Vec<u8>, Error> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.w as u32, self.h as u32);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().map_err(|e| e.to_string())?;
            w.write_image_data(&self.rgba).map_err(|e| e.to_string())?;
        }
        Ok(out)
    }
}

pub type Error = String;
