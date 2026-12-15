//! Ground textures and colour against slope, height and landform; transition widths.
use crate::extract::{MapData, N};
use crate::grid::{p3, pct, round};
use crate::terrain::{Landform, TerrainGrids};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TextureUse {
    /// Stable key of the texture image (hash of its bytes) as hex; equal images in different maps share it.
    pub key: String,
    /// Mean colour of the texture image.
    pub rgb: [u8; 3],
    /// Share of the ground where it is the visible (dominant) texture.
    pub share: f32,
    pub walkable: f32,
    pub slope_deg: [f32; 3],
    /// Height relative to the median walkable height (units).
    pub rel_height: [f32; 3],
    /// Landform it mostly lies on, with the share.
    pub landform: (Landform, f32),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct GroundProfile {
    pub textures_used: u32,
    /// Most visible textures first (up to 8).
    pub textures: Vec<TextureUse>,
    /// How much of the texture choice slope / height / landform explain (correlation ratio 0..1).
    pub follows_slope: f32,
    pub follows_height: f32,
    pub follows_landform: f32,
    /// Blend transitions between two textures, width in cells along x / z scan lines: p10 / p50 / p90.
    pub transition_cells: [f32; 3],
    /// Share of texture changes that are hard edges (no blended cell between).
    pub hard_edges: f32,
    /// Share of ground cells with a visible detail layer blend (0.1..0.9).
    pub blended_share: f32,
    /// Baked colour-map brightness (0..255) by slope class: flat < 8, 8-25, 25-40, > 40 degrees.
    pub brightness_by_slope: [f32; 4],
    /// Mean colour-map colour of walkable / unwalkable ground.
    pub walk_rgb: [u8; 3],
    pub block_rgb: [u8; 3],
}

/// Dominant visible texture per cell (detail when its weight > 0.5).
pub fn dominant(d: &MapData) -> Vec<u64> {
    (0..N * N).map(|i| if d.tex_detail[i] != 0 && d.detail_w[i] > 0.5 { d.tex_detail[i] } else { d.tex_base[i] }).collect()
}

/// Correlation ratio eta^2 of `v` grouped by `cls`.
fn eta2(cls: &[u64], v: &[f32]) -> f32 {
    let n = v.len().max(1) as f64;
    let mean = v.iter().map(|x| *x as f64).sum::<f64>() / n;
    let tot: f64 = v.iter().map(|x| (*x as f64 - mean).powi(2)).sum();
    if tot <= 1e-9 {
        return 0.0;
    }
    let mut g: std::collections::HashMap<u64, (f64, f64)> = Default::default();
    for (c, x) in cls.iter().zip(v) {
        let e = g.entry(*c).or_default();
        e.0 += *x as f64;
        e.1 += 1.0;
    }
    let between: f64 = g.values().map(|(s, k)| k * (s / k - mean).powi(2)).sum();
    (between / tot) as f32
}

pub fn profile(d: &MapData, t: &TerrainGrids) -> GroundProfile {
    let dom = dominant(d);
    let cells: Vec<usize> = (0..N * N).filter(|&i| d.ground[i] && dom[i] != 0).collect();
    let ng = cells.len().max(1) as f32;
    let whs: Vec<f32> = (0..N * N).filter(|&i| d.walk[i]).map(|i| t.hc[i]).collect();
    let wmed = pct(&whs, 50.0);
    let mut by: std::collections::HashMap<u64, Vec<usize>> = Default::default();
    for &i in &cells {
        by.entry(dom[i]).or_default().push(i);
    }
    let mut tex: Vec<TextureUse> = by
        .iter()
        .map(|(k, v)| {
            let mut lf = [0usize; 9];
            for &i in v {
                lf[t.landform[i].index()] += 1;
            }
            let (bi, bc) = lf.iter().enumerate().max_by_key(|(_, c)| **c).unwrap();
            TextureUse {
                key: format!("{:016x}", k),
                rgb: d.tex_rgb.iter().find(|(kk, _)| kk == k).map(|(_, c)| *c).unwrap_or([0; 3]),
                share: round(v.len() as f32 / ng, 3),
                walkable: round(v.iter().filter(|&&i| d.walk[i]).count() as f32 / v.len() as f32, 3),
                slope_deg: p3(&v.iter().map(|&i| t.slope[i]).collect::<Vec<_>>()),
                rel_height: p3(&v.iter().map(|&i| t.hc[i] - wmed).collect::<Vec<_>>()),
                landform: (crate::terrain::LANDFORMS.iter().copied().chain([Landform::Void]).find(|l| l.index() == bi).unwrap_or(Landform::Void), round(*bc as f32 / v.len() as f32, 2)),
            }
        })
        .collect();
    tex.sort_by(|a, b| b.share.partial_cmp(&a.share).unwrap().then(a.key.cmp(&b.key)));
    let used = tex.len() as u32;
    tex.truncate(8);
    let cls: Vec<u64> = cells.iter().map(|&i| dom[i]).collect();
    let lfcls: Vec<u64> = cells.iter().map(|&i| t.landform[i].index() as u64).collect();
    let sl: Vec<f32> = cells.iter().map(|&i| t.slope[i]).collect();
    let hs: Vec<f32> = cells.iter().map(|&i| t.hc[i]).collect();
    // follows_landform: eta^2 of texture-as-one-hot ~ landform, approximated by symmetric use of eta on dominant ids
    let follows_landform = {
        let mut tot = 0f64;
        let mut acc = 0f64;
        for k in by.keys() {
            let v: Vec<f32> = cells.iter().map(|&i| (dom[i] == *k) as u8 as f32).collect();
            let w = v.iter().sum::<f32>() as f64;
            acc += eta2(&lfcls, &v) as f64 * w;
            tot += w;
        }
        if tot > 0.0 { (acc / tot) as f32 } else { 0.0 }
    };
    // transitions along scan lines
    let mut widths = Vec::new();
    let mut hard = 0usize;
    let mut changes = 0usize;
    for axis in 0..2 {
        for a in 0..N {
            let mut run = 0usize;
            let mut prev: Option<u64> = None;
            for b in 0..N {
                let i = if axis == 0 { a * N + b } else { b * N + a };
                if !d.ground[i] {
                    prev = None;
                    run = 0;
                    continue;
                }
                let w = d.detail_w[i];
                let blended = d.tex_detail[i] != 0 && w > 0.1 && w < 0.9;
                if blended {
                    run += 1;
                    continue;
                }
                let cur = dom[i];
                if let Some(p) = prev {
                    if p != cur {
                        changes += 1;
                        if run == 0 {
                            hard += 1;
                        } else {
                            widths.push(run as f32);
                        }
                    }
                }
                prev = Some(cur);
                run = 0;
            }
        }
    }
    let mut br = [(0f64, 0usize); 4];
    let (mut wc, mut bc) = (([0f64; 3], 0usize), ([0f64; 3], 0usize));
    for &i in &cells {
        let c = d.color[i];
        let lum = 0.299 * c[0] as f64 + 0.587 * c[1] as f64 + 0.114 * c[2] as f64;
        let k = match t.slope[i] {
            s if s < 8.0 => 0,
            s if s < 25.0 => 1,
            s if s < 40.0 => 2,
            _ => 3,
        };
        br[k].0 += lum;
        br[k].1 += 1;
        let acc = if d.walk[i] { &mut wc } else { &mut bc };
        for j in 0..3 {
            acc.0[j] += c[j] as f64;
        }
        acc.1 += 1;
    }
    let avg = |a: ([f64; 3], usize)| if a.1 == 0 { [0; 3] } else { [(a.0[0] / a.1 as f64) as u8, (a.0[1] / a.1 as f64) as u8, (a.0[2] / a.1 as f64) as u8] };
    GroundProfile {
        textures_used: used,
        textures: tex,
        follows_slope: round(eta2(&cls, &sl), 3),
        follows_height: round(eta2(&cls, &hs), 3),
        follows_landform: round(follows_landform, 3),
        transition_cells: p3(&widths),
        hard_edges: round(hard as f32 / changes.max(1) as f32, 3),
        blended_share: round(cells.iter().filter(|&&i| d.tex_detail[i] != 0 && d.detail_w[i] > 0.1 && d.detail_w[i] < 0.9).count() as f32 / ng, 3),
        brightness_by_slope: br.map(|(s, n)| if n == 0 { 0.0 } else { round((s / n as f64) as f32, 0) }),
        walk_rgb: avg(wc),
        block_rgb: avg(bc),
    }
}
