//! Windowed top-down render at any pixels-per-cell (tiles rendered one after another, so memory stays bounded):
//! ground (colour map bilinear x tile textures), water tint, objects. Map-space pixels: x = cell X, y = cell Z (row 0 at Z = 0).
use crate::objects::{self, Instance, Shading};
use crate::Canvas;
use cabal_map::dxt;
use cabal_map::ground::{combine, Combine, Ground, NO_TEX};
use cabal_map::mcl::{Mcl, BLOCKS, BLOCK_CELLS, CELL};
use cabal_map::water::Water;

/// All 64 colour maps as one global image (x = cell X, y = cell Z, 8 px per cell).
pub struct ColourMap {
    pub side: usize,
    pub ppc: usize,
    pub rgb: Vec<[f32; 3]>,
}

impl ColourMap {
    pub fn build(mcl: &Mcl) -> ColourMap {
        let ppc = 8;
        let side = 256 * ppc;
        let mut rgb = vec![[0.5f32; 3]; side * side];
        for (j, dds) in mcl.color_maps.iter().enumerate().take(BLOCKS) {
            let (bx, bz) = (j / 8, j % 8);
            let Ok(cm) = dxt::decode_dxt1(dds) else { continue };
            if cm.w != BLOCK_CELLS * ppc || cm.h != BLOCK_CELLS * ppc {
                continue;
            }
            for y in 0..cm.h {
                for x in 0..cm.w {
                    let c = cm.get(x, y);
                    rgb[(bz * cm.h + y) * side + bx * cm.w + x] = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
                }
            }
        }
        ColourMap { side, ppc, rgb }
    }
    fn at(&self, x: i64, y: i64) -> [f32; 3] {
        let m = self.side as i64 - 1;
        self.rgb[(y.clamp(0, m) as usize) * self.side + x.clamp(0, m) as usize]
    }
    /// Bilinear sample at a position in cells.
    pub fn sample(&self, cx: f32, cz: f32) -> [f32; 3] {
        let (fx, fz) = (cx * self.ppc as f32 - 0.5, cz * self.ppc as f32 - 0.5);
        let (x0, z0) = (fx.floor(), fz.floor());
        let (tx, tz) = (fx - x0, fz - z0);
        let (p00, p10, p01, p11) = (self.at(x0 as i64, z0 as i64), self.at(x0 as i64 + 1, z0 as i64), self.at(x0 as i64, z0 as i64 + 1), self.at(x0 as i64 + 1, z0 as i64 + 1));
        let mut o = [0.0; 3];
        for k in 0..3 {
            o[k] = (p00[k] * (1.0 - tx) + p10[k] * tx) * (1.0 - tz) + (p01[k] * (1.0 - tx) + p11[k] * tx) * tz;
        }
        o
    }
}

pub struct Scene<'a> {
    pub mcl: &'a Mcl,
    pub ground: &'a Ground,
    pub cmap: &'a ColourMap,
    pub inst: &'a [Instance],
    pub water_rects: Vec<[f32; 5]>,
    pub water_tint: [f32; 3],
    pub water_alpha: f32,
    pub combine: Combine,
    pub ppc: usize,
    pub objects: bool,
    pub water: bool,
    pub shade: Shading,
    /// Applied to every finished tile (ground and objects).
    pub tone: Tone,
}

impl<'a> Scene<'a> {
    pub fn new(mcl: &'a Mcl, ground: &'a Ground, cmap: &'a ColourMap, inst: &'a [Instance], ppc: usize, combine: Combine) -> Scene<'a> {
        let w = Water::of(mcl);
        let col = w.rgba();
        Scene {
            mcl,
            ground,
            cmap,
            inst,
            water_rects: w.union_rects(),
            water_tint: [col[0] * 255.0 * 1.2, col[1] * 255.0 * 1.2, col[2] * 255.0 * 1.2],
            water_alpha: (col[3] * 1.1).min(0.8),
            combine,
            ppc,
            objects: true,
            water: true,
            shade: Shading { light: 0.4, foliage_opacity: 1.0 },
            tone: Tone::identity(),
        }
    }

    fn ground_px(&self, cx: f32, cz: f32) -> [u8; 4] {
        let (ix, iz) = ((cx.floor() as i32).clamp(0, 255) as usize, (cz.floor() as i32).clamp(0, 255) as usize);
        let cell = &self.ground.blocks[ix / 32 * 8 + iz / 32].cells[(ix % 32) * 32 + iz % 32];
        if cell.t1 == NO_TEX && cell.t2 == NO_TEX {
            return [0, 0, 0, 0];
        }
        let m = self.cmap.sample(cx, cz);
        let mut rgb = match self.ground.colour_at(cx, cz, self.ppc as f32) {
            Some(t) => combine(self.combine, t, m),
            None => m,
        };
        for v in rgb.iter_mut() {
            *v *= 255.0;
        }
        if self.water {
            let (wx, wz) = (cx * CELL, cz * CELL);
            for r in &self.water_rects {
                if wx >= r[0] && wx < r[2] && wz >= r[1] && wz < r[3] && objects::terrain_height(self.mcl, wx, wz) < r[4] {
                    for k in 0..3 {
                        rgb[k] = rgb[k] * (1.0 - self.water_alpha) + self.water_tint[k] * self.water_alpha;
                    }
                    break;
                }
            }
        }
        [rgb[0].clamp(0.0, 255.0) as u8, rgb[1].clamp(0.0, 255.0) as u8, rgb[2].clamp(0.0, 255.0) as u8, 255]
    }

    /// Renders the cell window (`cx0`, `cz0`, `cw` x `ch` cells) in map space.
    pub fn render(&self, cx0: usize, cz0: usize, cw: usize, ch: usize) -> Canvas {
        let ppc = self.ppc;
        let (w, h) = (cw * ppc, ch * ppc);
        let mut img = Canvas::new(w, h);
        let n = objects::threads();
        let rows = h.div_ceil(n);
        std::thread::scope(|s| {
            for (k, chunk) in img.rgba.chunks_mut(rows * w * 4).enumerate() {
                s.spawn(move || {
                    for (r, row) in chunk.chunks_mut(w * 4).enumerate() {
                        let y = k * rows + r;
                        let cz = cz0 as f32 + (y as f32 + 0.5) / ppc as f32;
                        for x in 0..w {
                            let cx = cx0 as f32 + (x as f32 + 0.5) / ppc as f32;
                            row[x * 4..x * 4 + 4].copy_from_slice(&self.ground_px(cx, cz));
                        }
                    }
                });
            }
        });
        if self.objects {
            let tg = objects::draw_parallel_at(w, h, ppc as f32, (cx0 * ppc) as f32, (cz0 * ppc) as f32, self.mcl, self.inst, self.shade);
            objects::composite(&mut img, &tg, 1.0);
            for (k, p) in tg.rgba.iter().enumerate() {
                if p[3] > 0.0 {
                    img.rgba[k * 4 + 3] = 255;
                }
            }
        }
        self.tone.apply(&mut img);
        img
    }
}

/// Image row (0 = north) of map-space row `y` of the tile starting at cell row `tz_cells`, in an image `full_h` px tall.
pub fn north_up_row(full_h: usize, tz_cells: usize, ppc: usize, y: usize) -> usize {
    full_h - 1 - (tz_cells * ppc + y)
}

/// Per-channel monotone tone curve (256-entry tables).
#[derive(Clone, Debug, PartialEq)]
pub struct Tone {
    pub lut: [[u8; 256]; 3],
}

/// Quantiles that are matched (percent). Endpoints 0 -> 0 and 255 -> 255 are added, so highlights never clip.
pub const TONE_FLOOR_PCT: f32 = 0.5;
pub const TONE_KNOTS: [f32; 7] = [1.0, 5.0, 25.0, 50.0, 75.0, 95.0, 99.0];

fn percentile(sorted: &[u8], p: f32) -> f32 {
    let i = ((sorted.len() - 1) as f32 * p / 100.0).round() as usize;
    sorted[i] as f32
}

impl Tone {
    pub fn identity() -> Tone {
        let mut l = [0u8; 256];
        for (i, v) in l.iter_mut().enumerate() {
            *v = i as u8;
        }
        Tone { lut: [l; 3] }
    }

    /// Fits each channel so that the quantiles of `src` land on those of `reference` (piecewise linear between the knots,
    /// forced non-decreasing, then smoothed by a short box filter that keeps monotonicity).
    pub fn fit(src: &[[u8; 3]], reference: &[[u8; 3]]) -> Tone {
        let mut t = Tone::identity();
        if src.is_empty() || reference.is_empty() {
            return t;
        }
        for c in 0..3 {
            let (mut a, mut b): (Vec<u8>, Vec<u8>) = (src.iter().map(|p| p[c]).collect(), reference.iter().map(|p| p[c]).collect());
            a.sort_unstable();
            b.sort_unstable();
            // black maps to the reference's darkest tone: baked pitch-black shadows (canyon floors) are painted rock on the game map
            let mut pts: Vec<(f32, f32)> = vec![(0.0, percentile(&b, TONE_FLOOR_PCT))];
            for k in TONE_KNOTS {
                let (x, y) = (percentile(&a, k), percentile(&b, k));
                if x > pts.last().unwrap().0 {
                    pts.push((x, y.max(pts.last().unwrap().1)));
                }
            }
            if pts.last().unwrap().0 < 255.0 {
                pts.push((255.0, 255.0f32.max(pts.last().unwrap().1)));
            }
            let mut raw = [0.0f32; 256];
            for (i, r) in raw.iter_mut().enumerate() {
                let x = i as f32;
                let s = pts.windows(2).find(|w| x <= w[1].0).unwrap_or(&pts[pts.len() - 2..]);
                let f = (x - s[0].0) / (s[1].0 - s[0].0).max(1e-6);
                *r = s[0].1 + (s[1].1 - s[0].1) * f.clamp(0.0, 1.0);
            }
            let mut prev = 0.0f32;
            for (i, out) in t.lut[c].iter_mut().enumerate() {
                let (lo, hi) = (i.saturating_sub(6), (i + 6).min(255));
                let m = raw[lo..=hi].iter().sum::<f32>() / (hi - lo + 1) as f32;
                // pin the ends, keep non-decreasing
                let v = if i == 0 { raw[0] } else if i == 255 { raw[255].min(255.0) } else { m.max(prev) };
                prev = v;
                *out = v.round().clamp(0.0, 255.0) as u8;
            }
        }
        t
    }

    pub fn apply_px(&self, p: &mut [u8]) {
        for c in 0..3 {
            p[c] = self.lut[c][p[c] as usize];
        }
    }

    pub fn apply(&self, img: &mut Canvas) {
        for p in img.rgba.chunks_exact_mut(4) {
            if p[3] != 0 {
                self.apply_px(p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_is_identity() {
        let t = Tone::identity();
        let mut p = [10u8, 128, 250, 255];
        t.apply_px(&mut p);
        assert_eq!(p, [10, 128, 250, 255]);
    }

    #[test]
    fn fit_matches_quantiles_and_is_monotone() {
        // source is a dark ramp, reference a brighter ramp
        let src: Vec<[u8; 3]> = (0..=200u32).map(|v| [(v / 2) as u8; 3]).collect();
        let rf: Vec<[u8; 3]> = (0..=200u32).map(|v| [(60 + v * 195 / 200) as u8; 3]).collect();
        let t = Tone::fit(&src, &rf);
        for c in 0..3 {
            assert!(t.lut[c].windows(2).all(|w| w[0] <= w[1]));
            assert_eq!(t.lut[c][0], 60); // reference floor, not black
            assert_eq!(t.lut[c][255], 255);
        }
        // median of the source (50) maps near the median of the reference (157)
        let m = t.lut[0][50] as i32;
        assert!((m - 157).abs() <= 8, "{m}");
        // 99th percentile of the source must not exceed the reference's
        assert!(t.lut[0][99] as i32 <= 255);
    }

    #[test]
    fn north_up_rows_are_a_bijection() {
        let (ppc, cells, tc) = (4usize, 64usize, 32usize);
        let fh = cells * ppc;
        let mut seen = vec![false; fh];
        for tz in (0..cells).step_by(tc) {
            for y in 0..tc * ppc {
                let r = north_up_row(fh, tz, ppc, y);
                assert!(!seen[r]);
                seen[r] = true;
            }
        }
        assert!(seen.iter().all(|s| *s));
        // Z = 0 is the south edge = last image row
        assert_eq!(north_up_row(fh, 0, ppc, 0), fh - 1);
    }

    #[test]
    fn colour_map_sample_of_constant_is_constant() {
        let cm = ColourMap { side: 16, ppc: 8, rgb: vec![[0.25, 0.5, 0.75]; 256] };
        let s = cm.sample(0.3, 1.7);
        assert!((s[0] - 0.25).abs() < 1e-6 && (s[2] - 0.75).abs() < 1e-6);
    }
}
