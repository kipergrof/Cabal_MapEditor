//! Client file layout of a minimap: the whole 256x256-cell map drawn north-up (+Z towards the top of the image, +X to the
//! right) into a square canvas with a transparent margin. Measured against the originals, see `docs/minimap-format.md`.
use crate::raster::Raster;
use crate::Canvas;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    /// Output edge in pixels (the client files are 512, a few EP39 ones 1024).
    pub size: usize,
    /// Edge of the drawn map in output pixels (all 256 cells).
    pub map_px: f32,
    /// Top-left corner of the drawn map in output pixels.
    pub origin: [f32; 2],
}

impl Layout {
    /// The layout measured on the original 512 px files, scaled to `size`.
    pub fn client(size: usize) -> Layout {
        let k = size as f32 / 512.0;
        Layout { size, map_px: MAP_PX_512 * k, origin: [ORIGIN_512 * k, ORIGIN_512 * k] }
    }
    /// Output pixels per cell.
    pub fn px_per_cell(&self) -> f32 {
        self.map_px / 256.0
    }
    /// Output pixel (centre) of a cell corner coordinate (`cx`, `cz` in cells, 0..256).
    pub fn cell_to_px(&self, cx: f32, cz: f32) -> [f32; 2] {
        let s = self.px_per_cell();
        [self.origin[0] + cx * s, self.origin[1] + (256.0 - cz) * s]
    }
    /// Inverse of `cell_to_px`.
    pub fn px_to_cell(&self, x: f32, y: f32) -> [f32; 2] {
        let s = self.px_per_cell();
        [(x - self.origin[0]) / s, 256.0 - (y - self.origin[1]) / s]
    }
}

/// Edge of the drawn map in a 512 px file and its margin (fitted on the originals, `calibrate`).
pub const MAP_PX_512: f32 = 440.0;
pub const ORIGIN_512: f32 = 36.0;

fn hash(x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x27d4_eb2d) ^ (y as u32).wrapping_mul(0x1656_67b1);
    h ^= h >> 15;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    (h & 0xffff) as f32 / 65535.0
}

/// Smooth 2D value noise, 0..1.
fn noise(x: f32, y: f32) -> f32 {
    let (ix, iy) = (x.floor() as i32, y.floor() as i32);
    let (fx, fy) = (x - ix as f32, y - iy as f32);
    let (sx, sy) = (fx * fx * (3.0 - 2.0 * fx), fy * fy * (3.0 - 2.0 * fy));
    let (a, b) = (hash(ix, iy) * (1.0 - sx) + hash(ix + 1, iy) * sx, hash(ix, iy + 1) * (1.0 - sx) + hash(ix + 1, iy + 1) * sx);
    a * (1.0 - sy) + b * sy
}

/// Samples `r` (map space, row 0 at z = 0) into the client layout. Pixels outside the map stay transparent; the map's own
/// pixels are opaque. 4x4 supersampling per output pixel. `fringe` (output pixels) adds a ragged rim of faded edge colour
/// around the map, like the painted border of the client's own files; 0 = none.
pub fn place(r: &Raster, l: &Layout, fringe: f32) -> Canvas {
    let mut out = Canvas::new(l.size, l.size);
    let ppc = r.ppc as f32;
    const N: usize = 4;
    for y in 0..l.size {
        for x in 0..l.size {
            let mut acc = [0.0f32; 3];
            let mut cover = 0.0f32;
            for sy in 0..N {
                for sx in 0..N {
                    let c = l.px_to_cell(x as f32 + (sx as f32 + 0.5) / N as f32, y as f32 + (sy as f32 + 0.5) / N as f32);
                    if c[0] < 0.0 || c[1] < 0.0 || c[0] >= 256.0 || c[1] >= 256.0 {
                        continue;
                    }
                    let s = r.image.sample(c[0] * ppc, c[1] * ppc);
                    for k in 0..3 {
                        acc[k] += s[k];
                    }
                    cover += 1.0;
                }
            }
            if cover > 0.0 {
                out.set(x, y, [(acc[0] / cover) as u8, (acc[1] / cover) as u8, (acc[2] / cover) as u8, (255.0 * cover / (N * N) as f32) as u8]);
            } else if fringe > 0.0 {
                // distance outside the square map in output pixels, colour of the nearest edge cell
                let c = l.px_to_cell(x as f32 + 0.5, y as f32 + 0.5);
                let (ex, ez) = (c[0].clamp(0.0, 255.99), c[1].clamp(0.0, 255.99));
                let s = l.px_per_cell();
                let d = ((c[0] - ex).powi(2) + (c[1] - ez).powi(2)).sqrt() * s;
                let reach = fringe * (0.35 + 0.9 * noise(x as f32 * 0.11, y as f32 * 0.11) * (0.6 + 0.4 * noise(x as f32 * 0.37, y as f32 * 0.37)));
                if d < reach {
                    // average a patch pulled in from the edge so the colour does not smear in single-cell streaks
                    let (bx, bz) = (c[0].clamp(5.0, 250.99), c[1].clamp(5.0, 250.99));
                    let mut e = [0.0f32; 4];
                    for (ox, oz) in [(-4.0, -4.0), (0.0, -4.0), (4.0, -4.0), (-4.0, 0.0), (0.0, 0.0), (4.0, 0.0), (-4.0, 4.0), (0.0, 4.0), (4.0, 4.0)] {
                        let q = r.image.sample((bx + oz * 0.0 + ox).clamp(0.0, 255.9) * ppc, (bz + oz).clamp(0.0, 255.9) * ppc);
                        for k in 0..4 {
                            e[k] += q[k] / 9.0;
                        }
                    }
                    let g = 0.299 * e[0] + 0.587 * e[1] + 0.114 * e[2];
                    // rock-like: pull the colour towards grey and darken a little, fade out at the ragged boundary
                    let grain = 0.7 + 0.4 * noise(x as f32 * 0.6, y as f32 * 0.6);
                    let rock = [0, 1, 2].map(|k| ((e[k] * 0.5 + g * 0.5) * 0.8 * grain).min(255.0) as u8);
                    let a = (1.0 - (d / reach).powi(2)).clamp(0.0, 1.0);
                    out.set(x, y, [rock[0], rock[1], rock[2], (255.0 * a.sqrt()) as u8]);
                }
            }
        }
    }
    out
}

/// Per-pixel cell lookup in output space: `Some((cx, cz))` of the cell under an output pixel centre.
pub fn cell_at(l: &Layout, x: usize, y: usize) -> Option<(usize, usize)> {
    let c = l.px_to_cell(x as f32 + 0.5, y as f32 + 0.5);
    (c[0] >= 0.0 && c[1] >= 0.0 && c[0] < 256.0 && c[1] < 256.0).then(|| (c[0] as usize, c[1] as usize))
}
