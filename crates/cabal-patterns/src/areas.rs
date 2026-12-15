//! Area descriptors: a feature vector per window of cells that does not change under rotation or mirroring, used for
//! template groups, "find similar places" and area scores.
use crate::extract::{MapData, N};
use crate::grid::pct;
use crate::terrain::{TerrainGrids, LANDFORMS};
use crate::walknet::{Part, WalkGrids};
use serde::{Deserialize, Serialize};

pub const WIN: usize = 32;
pub const STRIDE: usize = 16;

/// Names of the feature vector entries (units in brackets); the order is the vector order.
pub const FEATURES: [&str; 26] = [
    "walkable share",
    "open-area share",
    "corridor share",
    "mean clearance on walkable cells [cells]",
    "flat share (< 8 deg)",
    "gentle share (8-25 deg)",
    "steep share (25-40 deg)",
    "cliff share (>= 40 deg)",
    "relief p95-p5 [100 units]",
    "plain",
    "hill",
    "valley",
    "plateau",
    "cliff",
    "ridge",
    "rim",
    "basin",
    "walk border cells per cell",
    "walkable pieces",
    "models per 100 cells [log2(1+x)]",
    "share of models in kits",
    "water share",
    "walkable share in the centre disk",
    "walkable share in the outer ring",
    "void share",
    "height above the map's walkable median [100 units]",
];
pub const NF: usize = FEATURES.len();

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Window {
    /// Top-left cell and size (cells).
    pub x: u16,
    pub z: u16,
    pub size: u16,
    pub f: Vec<f32>,
}

/// Per-cell model counts and kit membership (models only, stacked duplicates removed).
pub struct ObjRaster {
    pub count: Vec<u16>,
    pub kit: Vec<u16>,
}

pub fn obj_raster(d: &MapData) -> ObjRaster {
    let (objs, _) = crate::objects::dedup_models(d);
    let k = crate::objects::find_kits(&objs);
    let mut count = vec![0u16; N * N];
    let mut kit = vec![0u16; N * N];
    for (i, o) in objs.iter().enumerate() {
        if let Some(c) = crate::objects::cell_of(o) {
            count[c] = count[c].saturating_add(1);
            if k.in_kit[i] {
                kit[c] = kit[c].saturating_add(1);
            }
        }
    }
    ObjRaster { count, kit }
}

/// Features of the cell rectangle [x0, x1) x [z0, z1).
pub fn features(d: &MapData, t: &TerrainGrids, w: &WalkGrids, o: &ObjRaster, wmed: f32, x0: usize, z0: usize, x1: usize, z1: usize) -> Vec<f32> {
    let mut f = vec![0f32; NF];
    let n = ((x1 - x0) * (z1 - z0)).max(1) as f32;
    let (cx, cz) = ((x0 + x1) as f32 / 2.0, (z0 + z1) as f32 / 2.0);
    let rad = ((x1 - x0).min(z1 - z0)) as f32 / 2.0;
    let (mut nw, mut clear, mut models, mut kits) = (0f32, 0f32, 0f32, 0f32);
    let (mut cin, mut win, mut cout, mut wout) = (0f32, 0f32, 0f32, 0f32);
    let mut hs = Vec::with_capacity(n as usize);
    let mut mask = vec![false; (x1 - x0) * (z1 - z0)];
    for x in x0..x1 {
        for z in z0..z1 {
            let i = x * N + z;
            let wk = d.walk[i];
            mask[(x - x0) * (z1 - z0) + z - z0] = wk;
            nw += wk as u8 as f32;
            if wk {
                clear += t_dist(w, i);
            }
            f[1] += (w.part[i] == Part::Open) as u8 as f32;
            f[2] += (w.part[i] == Part::Corridor) as u8 as f32;
            let s = t.slope[i];
            f[4 + if s < 8.0 { 0 } else if s < 25.0 { 1 } else if s < 40.0 { 2 } else { 3 }] += 1.0;
            if let Some(k) = LANDFORMS.iter().position(|l| *l == t.landform[i]) {
                f[9 + k] += 1.0;
            }
            if wk {
                let edge = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)].iter().any(|(dx, dz)| {
                    let (a, b) = (x as i32 + dx, z as i32 + dz);
                    a >= 0 && b >= 0 && a < N as i32 && b < N as i32 && !d.walk[a as usize * N + b as usize]
                });
                f[17] += edge as u8 as f32;
            }
            models += o.count[i] as f32;
            kits += o.kit[i] as f32;
            f[21] += d.water[i] as u8 as f32;
            f[24] += (!d.ground[i]) as u8 as f32;
            hs.push(t.hc[i]);
            let r = ((x as f32 + 0.5 - cx).powi(2) + (z as f32 + 0.5 - cz).powi(2)).sqrt();
            if r < rad * 0.5 {
                cin += 1.0;
                win += wk as u8 as f32;
            } else if r < rad {
                cout += 1.0;
                wout += wk as u8 as f32;
            }
        }
    }
    f[0] = nw / n;
    for k in [1, 2, 4, 5, 6, 7, 9, 10, 11, 12, 13, 14, 15, 16, 17, 21, 24] {
        f[k] /= n;
    }
    f[3] = if nw > 0.0 { clear / nw } else { 0.0 };
    f[8] = (pct(&hs, 95.0) - pct(&hs, 5.0)) / 100.0;
    let (_, sizes) = crate::grid::label(&mask, z1 - z0, true);
    f[18] = sizes.iter().skip(1).filter(|s| **s >= 4).count() as f32;
    f[19] = (1.0 + models * 100.0 / n).log2();
    f[20] = if models > 0.0 { kits / models } else { 0.0 };
    f[22] = if cin > 0.0 { win / cin } else { 0.0 };
    f[23] = if cout > 0.0 { wout / cout } else { 0.0 };
    f[25] = (pct(&hs, 50.0) - wmed) / 100.0;
    f
}

fn t_dist(w: &WalkGrids, i: usize) -> f32 {
    w.dist[i].min(16.0)
}

/// Windows of WIN cells every STRIDE cells; windows without any ground are skipped.
pub fn windows(d: &MapData, t: &TerrainGrids, w: &WalkGrids, o: &ObjRaster) -> Vec<Window> {
    let whs: Vec<f32> = (0..N * N).filter(|&i| d.walk[i]).map(|i| t.hc[i]).collect();
    let wmed = pct(&whs, 50.0);
    let mut out = Vec::new();
    let mut x = 0;
    while x + WIN <= N {
        let mut z = 0;
        while z + WIN <= N {
            let g = (x..x + WIN).flat_map(|a| (z..z + WIN).map(move |b| a * N + b)).filter(|&i| d.ground[i]).count();
            if g * 2 >= WIN * WIN {
                out.push(Window { x: x as u16, z: z as u16, size: WIN as u16, f: features(d, t, w, o, wmed, x, z, x + WIN, z + WIN) });
            }
            z += STRIDE;
        }
        x += STRIDE;
    }
    out
}

/// Feature scale used for distances: spread of each feature over a reference set (robust, never 0).
pub fn scales(all: &[&[f32]]) -> Vec<f32> {
    (0..NF)
        .map(|k| {
            let v: Vec<f32> = all.iter().map(|f| f[k]).collect();
            let s = (pct(&v, 90.0) - pct(&v, 10.0)) / 2.0;
            s.max(0.05)
        })
        .collect()
}

pub fn distance(a: &[f32], b: &[f32], scale: &[f32]) -> f32 {
    let mut s = 0f32;
    for k in 0..NF {
        let d = (a[k] - b[k]) / scale[k];
        s += d.min(4.0).powi(2);
    }
    (s / NF as f32).sqrt()
}

/// Similarity 0..100 from a scaled distance (0 -> 100, 1 -> ~37).
pub fn similarity(dist: f32) -> f32 {
    (100.0 * (-dist).exp()).round()
}
