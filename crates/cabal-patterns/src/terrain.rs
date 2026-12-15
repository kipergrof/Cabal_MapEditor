//! Landforms per cell and the terrain numbers of a map.
//!
//! Rules (cell = 100 units, heights = visual surface, slope = steepest cell gradient):
//! * flat (< 8 deg): basin when the ground rises > 150 units within 20 cells in >= 7 of 8 directions and the floor is
//!   wide (less than 60 units below the 13x13-cell mean); valley (floor) when it rises on two opposite sides within 12
//!   cells and not on the two perpendicular ones, or all around a narrow floor; plateau when it drops in >= 6 directions; else plain;
//! * 8..40 deg: ridge when > 60 units above the 13x13-cell mean, valley (channel) when > 60 below, else hill;
//! * >= 40 deg: cliff;
//! * rim mountains: unwalkable sloped ground > 150 units above the median walkable height, connected to the map edge
//!   and within 32 cells of it.
use crate::extract::{MapData, N};
use crate::grid::{box_mean, label, p3, round};
use serde::{Deserialize, Serialize};

pub const FLAT_DEG: f32 = 8.0;
pub const STEEP_DEG: f32 = 40.0;
pub const RISE: f32 = 150.0;
pub const REACH: i32 = 20;
/// Valley floors need the opposite rises closer than this (cells); wider floors are plains.
pub const VALLEY_REACH: i32 = 12;
pub const CREST: f32 = 60.0;
/// Rim mountains stay within this distance of the map edge (cells); connected mountains farther in keep their shape label.
pub const RIM_BAND: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Landform {
    Void,
    Plain,
    Hill,
    Valley,
    Plateau,
    Cliff,
    Ridge,
    Rim,
    Basin,
}

pub const LANDFORMS: [Landform; 8] = [Landform::Plain, Landform::Hill, Landform::Valley, Landform::Plateau, Landform::Cliff, Landform::Ridge, Landform::Rim, Landform::Basin];

impl Landform {
    pub fn name(self) -> &'static str {
        match self {
            Landform::Void => "void",
            Landform::Plain => "plain",
            Landform::Hill => "hill",
            Landform::Valley => "valley",
            Landform::Plateau => "plateau",
            Landform::Cliff => "cliff",
            Landform::Ridge => "ridge",
            Landform::Rim => "rim",
            Landform::Basin => "basin",
        }
    }
    pub fn colour(self) -> [u8; 3] {
        match self {
            Landform::Void => [0, 0, 0],
            Landform::Plain => [150, 200, 110],
            Landform::Hill => [200, 170, 90],
            Landform::Valley => [60, 120, 200],
            Landform::Plateau => [230, 210, 140],
            Landform::Cliff => [230, 60, 40],
            Landform::Ridge => [250, 140, 30],
            Landform::Rim => [140, 90, 160],
            Landform::Basin => [90, 170, 170],
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
}

const DIRS: [(i32, i32); 8] = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)];

/// Per-cell derived terrain rasters.
pub struct TerrainGrids {
    pub hc: Vec<f32>,
    pub slope: Vec<f32>,
    pub landform: Vec<Landform>,
}

pub fn grids(d: &MapData) -> TerrainGrids {
    let mut hc = vec![0f32; N * N];
    let mut slope = vec![0f32; N * N];
    for x in 0..N {
        for z in 0..N {
            hc[x * N + z] = d.hc(x, z);
            slope[x * N + z] = d.slope_deg(x, z);
        }
    }
    let mean6 = box_mean(&hc, N, 6);
    let at = |x: i32, z: i32| hc[x.clamp(0, N as i32 - 1) as usize * N + z.clamp(0, N as i32 - 1) as usize];
    let mut lf = vec![Landform::Plain; N * N];
    for x in 0..N as i32 {
        for z in 0..N as i32 {
            let i = x as usize * N + z as usize;
            let h = hc[i];
            let (mut up, mut dn, mut near) = ([false; 8], [false; 8], [false; 8]);
            for (k, (dx, dz)) in DIRS.iter().enumerate() {
                let (mut mx, mut mn) = (f32::MIN, f32::MAX);
                for s in 1..=REACH {
                    let v = at(x + dx * s, z + dz * s);
                    mx = mx.max(v);
                    mn = mn.min(v);
                    if s == VALLEY_REACH {
                        near[k] = mx - h > RISE;
                    }
                }
                up[k] = mx - h > RISE;
                dn[k] = h - mn > RISE;
            }
            let (nu, nd) = (up.iter().filter(|b| **b).count(), dn.iter().filter(|b| **b).count());
            let opp = (0..4).any(|k| near[k] && near[k + 4] && !near[(k + 2) % 8] && !near[(k + 6) % 8]);
            let t6 = h - mean6[i];
            let s = slope[i];
            lf[i] = if s < FLAT_DEG {
                if nu >= 7 && t6 > -CREST {
                    Landform::Basin
                } else if opp || nu >= 7 {
                    Landform::Valley
                } else if nd >= 6 {
                    Landform::Plateau
                } else {
                    Landform::Plain
                }
            } else if s >= STEEP_DEG {
                Landform::Cliff
            } else if t6 >= CREST {
                Landform::Ridge
            } else if t6 <= -CREST {
                Landform::Valley
            } else {
                Landform::Hill
            };
        }
    }
    // rim mountains
    let wh: Vec<f32> = (0..N * N).filter(|&i| d.walk[i]).map(|i| hc[i]).collect();
    if !wh.is_empty() {
        let wmed = crate::grid::pct(&wh, 50.0);
        let hi: Vec<bool> = (0..N * N).map(|i| !d.walk[i] && hc[i] > wmed + RISE).collect();
        let (lab, sizes) = label(&hi, N, true);
        let mut edge = vec![false; sizes.len()];
        for k in 0..N {
            for i in [k, (N - 1) * N + k, k * N, k * N + N - 1] {
                edge[lab[i] as usize] = lab[i] != 0;
            }
        }
        for i in 0..N * N {
            let (x, z) = (i / N, i % N);
            if edge[lab[i] as usize] && slope[i] >= FLAT_DEG && x.min(z).min(N - 1 - x).min(N - 1 - z) < RIM_BAND {
                lf[i] = Landform::Rim;
            }
        }
    }
    for i in 0..N * N {
        if !d.ground[i] {
            lf[i] = Landform::Void;
        }
    }
    TerrainGrids { hc, slope, landform: lf }
}

/// Numbers of one landform.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LandformStats {
    /// Share of the ground cells (0..1).
    pub share: f32,
    /// Share of this landform's cells that are walkable.
    pub walkable: f32,
    /// Patch size in cells (8-connected patches of >= 4 cells): p10 / p50 / p90, and the number of such patches.
    pub patch_cells: [f32; 3],
    pub patches: u32,
    /// Height relative to the median walkable height (units): p10 / p50 / p90.
    pub rel_height: [f32; 3],
    /// Slope in degrees: p10 / p50 / p90.
    pub slope_deg: [f32; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct TerrainProfile {
    /// "relief" when the map has real height shapes, "flat" when the floor is flat and walls are objects.
    pub kind: String,
    /// Height range of the ground (units): p2 / p50 / p98, and of the walkable cells (p5 / p50 / p95).
    pub height: [f32; 3],
    pub walk_height: [f32; 3],
    /// Slope on walkable / unwalkable ground cells (deg): p10 / p50 / p90.
    pub walk_slope_deg: [f32; 3],
    pub block_slope_deg: [f32; 3],
    /// Share of walkable cells steeper than 25 degrees.
    pub walk_steep_share: f32,
    /// Mean height of the outer 24-cell band minus the median walkable height (units): rim mountains make it high.
    pub edge_rise: f32,
    pub landforms: std::collections::BTreeMap<Landform, LandformStats>,
    /// How often landform A borders landform B (share of all 4-neighbour pairs with different labels), top pairs.
    pub neighbours: Vec<(Landform, Landform, f32)>,
}

pub fn profile(d: &MapData, g: &TerrainGrids) -> TerrainProfile {
    let ground: Vec<usize> = (0..N * N).filter(|&i| d.ground[i]).collect();
    let walk: Vec<usize> = ground.iter().copied().filter(|&i| d.walk[i]).collect();
    let block: Vec<usize> = ground.iter().copied().filter(|&i| !d.walk[i]).collect();
    let hs: Vec<f32> = ground.iter().map(|&i| g.hc[i]).collect();
    let whs: Vec<f32> = walk.iter().map(|&i| g.hc[i]).collect();
    let wmed = crate::grid::pct(&whs, 50.0);
    let sl = |v: &[usize]| p3(&v.iter().map(|&i| g.slope[i]).collect::<Vec<_>>());
    let ng = ground.len().max(1) as f32;
    let mut lfs = std::collections::BTreeMap::new();
    for lf in LANDFORMS {
        let mask: Vec<bool> = (0..N * N).map(|i| g.landform[i] == lf).collect();
        let cells: Vec<usize> = (0..N * N).filter(|&i| mask[i]).collect();
        if cells.is_empty() {
            continue;
        }
        let (_, sizes) = label(&mask, N, true);
        let ps: Vec<f32> = sizes.iter().skip(1).filter(|s| **s >= 4).map(|s| *s as f32).collect();
        lfs.insert(
            lf,
            LandformStats {
                share: round(cells.len() as f32 / ng, 3),
                walkable: round(cells.iter().filter(|&&i| d.walk[i]).count() as f32 / cells.len() as f32, 3),
                patch_cells: p3(&ps),
                patches: ps.len() as u32,
                rel_height: p3(&cells.iter().map(|&i| g.hc[i] - wmed).collect::<Vec<_>>()),
                slope_deg: p3(&cells.iter().map(|&i| g.slope[i]).collect::<Vec<_>>()),
            },
        );
    }
    let mut pairs = std::collections::BTreeMap::new();
    let mut total = 0usize;
    for x in 0..N {
        for z in 0..N {
            let a = g.landform[x * N + z];
            for (bx, bz) in [(x + 1, z), (x, z + 1)] {
                if bx >= N || bz >= N {
                    continue;
                }
                let b = g.landform[bx * N + bz];
                if a != b && a != Landform::Void && b != Landform::Void {
                    *pairs.entry(if a < b { (a, b) } else { (b, a) }).or_insert(0usize) += 1;
                    total += 1;
                }
            }
        }
    }
    let mut nb: Vec<(Landform, Landform, f32)> = pairs.into_iter().map(|((a, b), c)| (a, b, round(c as f32 / total.max(1) as f32, 3))).collect();
    nb.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
    nb.truncate(8);
    let relief = crate::grid::pct(&hs, 95.0) - crate::grid::pct(&hs, 5.0);
    let steep_ground = ground.iter().filter(|&&i| g.slope[i] >= 25.0).count() as f32 / ng;
    TerrainProfile {
        kind: if relief > 300.0 && steep_ground > 0.05 { "relief".into() } else { "flat".into() },
        height: [round(crate::grid::pct(&hs, 2.0), 0), round(crate::grid::pct(&hs, 50.0), 0), round(crate::grid::pct(&hs, 98.0), 0)],
        walk_height: [round(crate::grid::pct(&whs, 5.0), 0), round(wmed, 0), round(crate::grid::pct(&whs, 95.0), 0)],
        walk_slope_deg: sl(&walk),
        block_slope_deg: sl(&block),
        edge_rise: {
            let band: Vec<f32> = ground.iter().copied().filter(|&i| { let (x, z) = (i / N, i % N); x.min(z).min(N - 1 - x).min(N - 1 - z) < 24 }).map(|i| g.hc[i]).collect();
            round(if band.is_empty() || whs.is_empty() { 0.0 } else { band.iter().sum::<f32>() / band.len() as f32 - wmed }, 0)
        },
        walk_steep_share: round(walk.iter().filter(|&&i| g.slope[i] > 25.0).count() as f32 / walk.len().max(1) as f32, 3),
        landforms: lfs,
        neighbours: nb,
    }
}
