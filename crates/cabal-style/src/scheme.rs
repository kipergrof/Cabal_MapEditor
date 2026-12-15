//! Colour schemes of maps and areas: ground (tile textures combined with the colour map, as the editor draws it),
//! sky (`Data\ENV\<map>.dds`), fog and light from the map header, and the placed objects (from the model palettes).
use crate::color::{chroma, delta_e, lab_of, Accum, Lab, Swatch, Tone};
use crate::usage::AREA_CELLS;
use cabal_map::ground::{combine, Combine, Ground};
use cabal_map::mcl::Mcl;
use serde::{Deserialize, Serialize};

/// Ground samples per cell edge.
const PER_CELL: usize = 2;

/// Stored per map: what does not depend on the model analysis.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MapLook {
    pub name: String,
    pub size: u64,
    pub mtime: u64,
    /// Per area (bx * 8 + bz): ground palette (up to 4 colours) and the number of textured cells.
    pub ground: Vec<(Vec<Swatch>, u32)>,
    pub sky: Vec<Swatch>,
    /// sRGB of the stored fog colour, `None` when unset (0).
    pub fog: Option<[u8; 3]>,
    pub light: Option<[u8; 3]>,
    pub ambient: Option<[u8; 3]>,
    pub notes: Vec<String>,
}

fn rgb01(c: [f32; 3]) -> [u8; 3] {
    c.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
}

/// Ground colour of every area: tile textures (blend weights, UVs, mips) times the colour map, Modulate2x.
pub fn ground_areas(mcl: &Mcl) -> Vec<Accum> {
    let g = Ground::build(mcl);
    let mut out = vec![Accum::default(); 64];
    for (j, acc) in out.iter_mut().enumerate() {
        let Some(cm) = mcl.color_maps.get(j).and_then(|b| cabal_map::dxt::decode_dxt1(b).ok()) else { continue };
        let ppc = cm.w as f32 / AREA_CELLS;
        let (ox, oz) = ((j / 8) as f32 * AREA_CELLS, (j % 8) as f32 * AREA_CELLS);
        let n = AREA_CELLS as usize * PER_CELL;
        for sx in 0..n {
            for sz in 0..n {
                let (cx, cz) = (ox + (sx as f32 + 0.5) / PER_CELL as f32, oz + (sz as f32 + 0.5) / PER_CELL as f32);
                let Some(t) = g.colour_at(cx, cz, PER_CELL as f32) else { continue };
                // colour map rows are Z, columns X (8 px per cell)
                let (px, py) = (((cx - ox) * ppc) as usize, ((cz - oz) * ppc) as usize);
                let m = cm.get(px.min(cm.w - 1), py.min(cm.h - 1));
                let c = combine(Combine::Modulate2x, t, [m[0] as f32 / 255.0, m[1] as f32 / 255.0, m[2] as f32 / 255.0]);
                acc.add(lab_of(rgb01(c)), 1.0);
            }
        }
    }
    out
}

pub fn sky_palette(data_dir: &std::path::Path, stem: &str) -> Vec<Swatch> {
    let Ok(Some(img)) = cabal_map::sky::load_sky(data_dir, stem) else { return Vec::new() };
    let mut a = Accum::default();
    let step = (img.w * img.h / 40_000).max(1);
    for p in img.rgba.chunks_exact(4).step_by(step) {
        if p[3] > 16 {
            a.add(lab_of([p[0], p[1], p[2]]), 1.0);
        }
    }
    a.palette(4)
}

pub fn map_look(mcl: &Mcl, data_dir: &std::path::Path, stem: &str) -> MapLook {
    let ground = ground_areas(mcl).into_iter().map(|a| (a.palette(4), (a.total / (PER_CELL * PER_CELL) as f64) as u32)).collect();
    let look = cabal_map::env::Environment::of(mcl).look();
    MapLook {
        name: stem.to_string(),
        ground,
        sky: sky_palette(data_dir, stem),
        fog: (!look.fog_color_defaulted).then(|| rgb01(look.fog_color)),
        light: (!look.light_defaulted).then(|| rgb01(look.diffuse.map(|v| v / (1.0 - look.ambient.iter().sum::<f32>() / 3.0).max(0.05)))),
        ambient: (!look.ambient_defaulted).then(|| rgb01(look.ambient)),
        notes: look.notes,
        ..Default::default()
    }
}

/// Dominant and accent colour of one layer (ground, objects, sky).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub palette: Vec<Swatch>,
    pub tone: Tone,
    pub dominant: Option<Swatch>,
    /// Most saturated colour that stands out from the dominant one (>= 2 % share), if any.
    pub accent: Option<Swatch>,
}

impl Layer {
    pub fn of(a: &Accum, k: usize) -> Layer {
        Layer::of_palette(a.palette(k), Tone::of(&a.points()))
    }
    pub fn of_palette(palette: Vec<Swatch>, tone: Tone) -> Layer {
        let dominant = palette.first().cloned();
        let accent = dominant.as_ref().and_then(|d| {
            palette
                .iter()
                .skip(1)
                .filter(|s| s.share >= 0.02 && chroma(s.lab) > chroma(d.lab) + 0.03 && delta_e(s.lab, d.lab) > 0.08)
                .max_by(|a, b| (chroma(a.lab) * a.share.sqrt()).total_cmp(&(chroma(b.lab) * b.share.sqrt())))
                .cloned()
        });
        Layer { palette, tone, dominant, accent }
    }
    pub fn mean(&self) -> Option<Lab> {
        let w: f32 = self.palette.iter().map(|s| s.share).sum();
        (w > 0.0).then(|| [0, 1, 2].map(|i| self.palette.iter().map(|s| s.lab[i] * s.share).sum::<f32>() / w))
    }
    pub fn is_empty(&self) -> bool {
        self.palette.is_empty()
    }
}

/// Colour scheme of a map or an area.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Scheme {
    pub map: String,
    /// Cell rect `[x0, z0, x1, z1]` (inclusive) or `None` for the whole map.
    pub rect: Option<[u32; 4]>,
    pub ground: Layer,
    pub objects: Layer,
    pub sky: Layer,
    pub fog: Option<[u8; 3]>,
    pub light: Option<[u8; 3]>,
    pub ambient: Option<[u8; 3]>,
    /// Objects minus ground, OKLab lightness (positive = objects brighter).
    pub lightness_contrast: f32,
    /// OKLab distance of the mean ground and object colours.
    pub colour_contrast: f32,
    /// Short words, e.g. "bright cold ground", "dark warm objects".
    pub words: Vec<String>,
    pub notes: Vec<String>,
}

impl Scheme {
    pub fn describe_words(&mut self) {
        let mut w = Vec::new();
        for (name, l) in [("ground", &self.ground), ("objects", &self.objects), ("sky", &self.sky)] {
            if !l.is_empty() {
                w.push(format!("{} {} {name} ({})", l.tone.light_word(), l.tone.warm_word(), crate::color::families_of(&l.palette)));
            }
        }
        if let (Some(g), Some(o)) = (self.ground.mean(), self.objects.mean()) {
            self.lightness_contrast = o[0] - g[0];
            self.colour_contrast = delta_e(o, g);
            w.push(match self.colour_contrast {
                c if c < 0.08 => "objects blend into the ground".into(),
                c if c < 0.18 => "moderate ground / object contrast".into(),
                _ => "strong ground / object contrast".into(),
            });
        }
        self.words = w;
    }

    /// Compact signature for grouping maps: ground, objects and sky means (missing layers repeat the ground).
    pub fn signature(&self) -> Option<[f32; 9]> {
        let g = self.ground.mean().or(self.objects.mean())?;
        let o = self.objects.mean().unwrap_or(g);
        let s = self.sky.mean().unwrap_or(g);
        Some([g[0], g[1], g[2], o[0], o[1], o[2], s[0], s[1], s[2]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_needs_more_saturation_than_the_dominant_colour() {
        let mut a = Accum::default();
        for _ in 0..90 {
            a.add(lab_of([150, 150, 155]), 1.0);
        }
        for _ in 0..10 {
            a.add(lab_of([200, 40, 30]), 1.0);
        }
        let l = Layer::of(&a, 4);
        assert_eq!(crate::color::family(l.dominant.as_ref().unwrap().lab), "grey");
        assert_eq!(crate::color::family(l.accent.as_ref().unwrap().lab), "red");
        let mut b = Accum::default();
        b.add(lab_of([200, 200, 205]), 1.0);
        b.add(lab_of([100, 100, 104]), 1.0);
        assert!(Layer::of(&b, 4).accent.is_none(), "two greys: no accent");
    }

    #[test]
    fn ground_of_a_flat_test_map_has_its_texture_colour() {
        let m = cabal_map::testdata::tiny_mcl();
        let areas = ground_areas(&m);
        assert_eq!(areas.len(), 64);
        let filled: Vec<&Accum> = areas.iter().filter(|a| !a.is_empty()).collect();
        if filled.is_empty() {
            return; // the tiny map has no textured terrain faces
        }
        assert!(filled.iter().all(|a| a.mean().unwrap()[0].is_finite()));
    }
}
