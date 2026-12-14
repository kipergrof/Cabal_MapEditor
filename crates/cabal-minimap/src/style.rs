//! Style pass: tone curve, saturation and the shape of the transparent margin. "Match originals" is calibrated on the
//! client's own minimaps (`calibrate`), "plain" leaves the render untouched.
use crate::layout::{cell_at, Layout};
use crate::raster::Raster;
use crate::Canvas;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    MatchOriginals,
    Plain,
}

impl Preset {
    pub fn parse(s: &str) -> Option<Preset> {
        match s.to_ascii_lowercase().replace('_', "-").as_str() {
            "match-originals" | "match" | "originals" => Some(Preset::MatchOriginals),
            "plain" => Some(Preset::Plain),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Preset::MatchOriginals => "match-originals",
            Preset::Plain => "plain",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    /// Multiplies the colour before the contrast curve.
    pub brightness: f32,
    /// Added to every channel (0..255 scale) after brightness; lifts dark ground without stretching it.
    pub offset: f32,
    /// Power curve on the 0..1 value (below 1 lifts the shadows and keeps the highlights).
    pub gamma: f32,
    /// Pivot-at-0.5 contrast (1 = unchanged).
    pub contrast: f32,
    pub saturation: f32,
    /// Ragged rim around the map in pixels of a 512 px file (0 = none).
    pub fringe: f32,
    /// Alpha follows the playable area (non-blocked cells grown by `margin_cells`) instead of the whole square.
    pub shape_to_walkable: bool,
    pub margin_cells: f32,
    /// Darkens the pixels towards the edge of that shape (0 = off).
    pub edge_darken: f32,
    /// Draws the border of blocked areas in a dark line (0 = off, else alpha).
    pub outline: f32,
}

impl Style {
    pub fn of(p: Preset) -> Style {
        match p {
            Preset::Plain => Style { brightness: 1.0, offset: 0.0, gamma: 1.0, contrast: 1.0, saturation: 1.0, shape_to_walkable: false, fringe: 0.0, margin_cells: 0.0, edge_darken: 0.0, outline: 0.0 },
            Preset::MatchOriginals => Style { brightness: 1.2, offset: 50.0, gamma: 1.0, contrast: 1.0, saturation: 1.6, shape_to_walkable: false, fringe: 13.0, margin_cells: 0.0, edge_darken: 0.0, outline: 0.0 },
        }
    }
}

pub fn tone(c: [f32; 3], s: &Style) -> [f32; 3] {
    let l = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
    let mut o = [0.0; 3];
    for k in 0..3 {
        let v = (l + (c[k] - l) * s.saturation) * s.brightness + s.offset;
        let g = (v / 255.0).clamp(0.0, 1.0).powf(s.gamma);
        o[k] = ((g - 0.5) * s.contrast + 0.5).clamp(0.0, 1.0) * 255.0;
    }
    o
}

/// Distance (in cells) from every cell to the nearest non-shape cell, capped; chamfer transform.
fn edge_distance(inside: &[bool], cap: f32) -> Vec<f32> {
    let mut d: Vec<f32> = inside.iter().map(|&i| if i { cap } else { 0.0 }).collect();
    let at = |d: &Vec<f32>, x: i32, y: i32| if (0..256).contains(&x) && (0..256).contains(&y) { d[(y * 256 + x) as usize] } else { 0.0 };
    for y in 0..256i32 {
        for x in 0..256i32 {
            let i = (y * 256 + x) as usize;
            let m = at(&d, x - 1, y).min(at(&d, x, y - 1)).min(at(&d, x - 1, y - 1) + 0.4).min(at(&d, x + 1, y - 1) + 0.4) + 1.0;
            d[i] = d[i].min(m);
        }
    }
    for y in (0..256i32).rev() {
        for x in (0..256i32).rev() {
            let i = (y * 256 + x) as usize;
            let m = at(&d, x + 1, y).min(at(&d, x, y + 1)).min(at(&d, x + 1, y + 1) + 0.4).min(at(&d, x - 1, y + 1) + 0.4) + 1.0;
            d[i] = d[i].min(m);
        }
    }
    d
}

/// Applies the style to a placed minimap (output space of `l`).
pub fn apply(img: &mut Canvas, r: &Raster, l: &Layout, s: &Style) {
    let shape = (s.shape_to_walkable || s.edge_darken > 0.0).then(|| {
        let walk: Vec<bool> = (0..256 * 256).map(|i| r.footprint[i] && !r.blocked[i]).collect();
        edge_distance(&walk, 12.0)
    });
    let neutral = s.brightness == 1.0 && s.offset == 0.0 && s.gamma == 1.0 && s.contrast == 1.0 && s.saturation == 1.0;
    for y in 0..img.h {
        for x in 0..img.w {
            let mut p = img.get(x, y);
            if p[3] == 0 {
                continue;
            }
            if !neutral {
                let c = tone([p[0] as f32, p[1] as f32, p[2] as f32], s);
                p = [c[0] as u8, c[1] as u8, c[2] as u8, p[3]];
            }
            if let (Some(d), Some((cx, cz))) = (&shape, cell_at(l, x, y)) {
                let dist = d[cz * 256 + cx];
                if s.shape_to_walkable {
                    let a = ((dist + s.margin_cells) / 1.5).clamp(0.0, 1.0);
                    p[3] = (p[3] as f32 * a) as u8;
                }
                if s.edge_darken > 0.0 {
                    let k = 1.0 - s.edge_darken * (1.0 - (dist / 6.0).clamp(0.0, 1.0));
                    for c in 0..3 {
                        p[c] = (p[c] as f32 * k) as u8;
                    }
                }
            }
            img.set(x, y, p);
        }
    }
    if s.outline > 0.0 {
        let blocked_px = |x: usize, y: usize| cell_at(l, x, y).map_or(false, |(cx, cz)| r.blocked[cz * 256 + cx]);
        for y in 1..img.h - 1 {
            for x in 1..img.w - 1 {
                let b = blocked_px(x, y);
                if b != blocked_px(x + 1, y) || b != blocked_px(x, y + 1) {
                    let mut p = img.get(x, y);
                    if p[3] > 0 {
                        for c in 0..3 {
                            p[c] = (p[c] as f32 * (1.0 - s.outline)) as u8;
                        }
                        img.set(x, y, p);
                    }
                }
            }
        }
    }
}
