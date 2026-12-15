//! Object placement: density, spacing, scale, same-model neighbours, rigid arrangements (kits), density from path to
//! wall, landmarks and what stands around NPCs and warps.
use crate::extract::{MapData, Obj, ObjKind, N};
use crate::grid::{edt, p3, pct, round};
use crate::terrain::{Landform, TerrainGrids};
use crate::walknet::{Part, Rng, WalkGrids};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Objects of the same model closer than this (units) with the same yaw are stacked duplicates.
pub const STACK_DIST: f32 = 1.0;
/// Kit search radius, offset and yaw quantum, minimum repeats.
pub const KIT_RADIUS: f32 = 1200.0;
pub const KIT_Q: f32 = 25.0;
pub const KIT_QYAW: f32 = 10.0;
pub const KIT_MIN: usize = 3;
/// Bands from the walkable path to deep inside the blocked area, in cells (negative = inside the walkable area).
pub const BANDS: [(&str, f32, f32); 5] = [("path_centre", f32::NEG_INFINITY, -3.0), ("path_edge", -3.0, 0.0), ("wall_foot", 0.0, 2.0), ("wall", 2.0, 6.0), ("deep", 6.0, f32::INFINITY)];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Relation {
    pub a: String,
    pub b: String,
    /// Offset of b in a's frame (units, a's yaw removed) and yaw of b minus yaw of a (deg).
    pub offset: [f32; 2],
    pub yaw: f32,
    pub repeats: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Kit {
    /// Models of one instance (sorted, with counts).
    pub pieces: Vec<(String, u32)>,
    pub instances: u32,
    /// Extent of an instance (units, largest side of the bounding box), p50.
    pub extent: f32,
    /// Example instance centre (cells).
    pub example: [u32; 2],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Landmark {
    pub model: String,
    pub cell: [u32; 2],
    /// Model height x scale (units).
    pub height: f32,
    /// Share of sampled walkable cells within 6000 units that see its top over the terrain.
    pub seen_from: f32,
    /// Distance to the nearest walkable cell (cells).
    pub to_walk: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Surroundings {
    pub count: u32,
    /// Walkable share and objects per 100 cells within 8 cells; share standing in an open area.
    pub walkable: [f32; 3],
    pub objects_per_100_cells: [f32; 3],
    pub in_open_area: f32,
    /// Clearance at the point (cells): p10 / p50 / p90.
    pub clearance: [f32; 3],
    /// Models found most often within 8 cells.
    pub models: Vec<(String, u32)>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelUse {
    pub model: String,
    pub count: u32,
    pub scale: [f32; 3],
    /// Share standing on walkable cells; slope under it (deg) p50 / p90; most common landform and its share.
    pub on_walkable: f32,
    pub slope_deg: [f32; 2],
    pub landform: (Landform, f32),
    /// Share whose nearest other object is the same model.
    pub same_neighbour: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ObjectProfile {
    /// Placed models (billboards and effects counted apart); stacked duplicates removed first and counted here.
    pub models: u32,
    pub billboards: u32,
    pub effects: u32,
    pub stacked_duplicates: u32,
    pub distinct_models: u32,
    /// Models per 100 ground cells; per band from path centre to deep wall (objects per 100 cells of the band).
    pub per_100_cells: f32,
    pub density_by_band: Vec<(String, f32)>,
    /// Per landform (objects per 100 cells).
    pub density_by_landform: Vec<(Landform, f32)>,
    /// Nearest-neighbour distance (units) p10 / p50 / p90.
    pub spacing: [f32; 3],
    /// Clark-Evans ratio on the occupied 16x16-cell tiles: < 1 clustered, 1 random, > 1 evenly spread.
    pub evenness: f32,
    /// Share of 8x8-cell tiles near the walkable area without any model; density variation between tiles (CV).
    pub empty_tiles: f32,
    pub tile_cv: f32,
    /// Share of models whose nearest neighbour is the same model, and the same share with models shuffled.
    pub same_model_neighbour: f32,
    pub same_model_shuffled: f32,
    pub scale: [f32; 3],
    /// Share of yaws on a multiple of 90 degrees (grid-aligned building).
    pub yaw_grid: f32,
    /// Share of models in a repeated rigid arrangement; models sharing an origin with another model.
    pub in_kits: f32,
    pub colocated: f32,
    pub relations: Vec<Relation>,
    pub kits: Vec<Kit>,
    pub landmarks: Vec<Landmark>,
    pub top_models: Vec<ModelUse>,
    /// Pairs of models seen together within 500 units much more often than chance: (a, b, lift).
    pub together: Vec<(String, String, f32)>,
    /// Pairs of common models never within 500 units of each other although chance expects it: (a, b, expected count).
    pub apart: Vec<(String, String, f32)>,
    pub around_npcs: Option<Surroundings>,
    pub around_warps: Option<Surroundings>,
}

/// Models only (no billboards / effects), stacked duplicates removed. Returns (objects, duplicates removed).
pub fn dedup_models(d: &MapData) -> (Vec<&Obj>, u32) {
    let mut seen: HashMap<(String, i64, i64, i64), ()> = HashMap::new();
    let mut out = Vec::new();
    let mut dup = 0;
    for o in d.objs.iter().filter(|o| o.kind == ObjKind::Model) {
        let k = (o.model.clone(), (o.x / STACK_DIST).round() as i64, (o.z / STACK_DIST).round() as i64, (o.yaw.rem_euclid(360.0)).round() as i64);
        if seen.insert(k, ()).is_some() {
            dup += 1;
        } else {
            out.push(o);
        }
    }
    (out, dup)
}

/// Uniform grid for neighbour queries over world x/z.
pub struct Buckets {
    cell: f32,
    map: HashMap<(i32, i32), Vec<usize>>,
}

impl Buckets {
    pub fn new(pts: &[(f32, f32)], cell: f32) -> Buckets {
        let mut map: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, p) in pts.iter().enumerate() {
            map.entry(((p.0 / cell).floor() as i32, (p.1 / cell).floor() as i32)).or_default().push(i);
        }
        Buckets { cell, map }
    }
    pub fn near(&self, p: (f32, f32), r: f32, mut f: impl FnMut(usize)) {
        let k = (r / self.cell).ceil() as i32;
        let (cx, cz) = ((p.0 / self.cell).floor() as i32, (p.1 / self.cell).floor() as i32);
        for a in cx - k..=cx + k {
            for b in cz - k..=cz + k {
                if let Some(v) = self.map.get(&(a, b)) {
                    for &i in v {
                        f(i);
                    }
                }
            }
        }
    }
}

fn nearest(pts: &[(f32, f32)], b: &Buckets) -> Vec<(usize, f32)> {
    pts.iter()
        .enumerate()
        .map(|(i, p)| {
            let mut r = 400.0;
            loop {
                let mut best = (usize::MAX, f32::MAX);
                b.near(*p, r, |j| {
                    if j != i {
                        let dd = (pts[j].0 - p.0).hypot(pts[j].1 - p.1);
                        if dd < best.1 {
                            best = (j, dd);
                        }
                    }
                });
                if best.0 != usize::MAX && best.1 <= r || r > 30000.0 {
                    return best;
                }
                r *= 2.0;
            }
        })
        .collect()
}

pub fn cell_of(o: &Obj) -> Option<usize> {
    let (x, z) = ((o.x / 100.0).floor(), (o.z / 100.0).floor());
    if x < 0.0 || z < 0.0 || x >= N as f32 || z >= N as f32 {
        return None;
    }
    Some(x as usize * N + z as usize)
}

/// Signed distance (cells) from the walkable border: negative inside the walkable area.
pub fn signed_walk_distance(d: &MapData, w: &WalkGrids) -> Vec<f32> {
    let blocked: Vec<bool> = d.walk.iter().map(|b| !b).collect();
    let out = edt(&blocked, N, false);
    (0..N * N).map(|i| if d.walk[i] { -w.dist[i] } else { out[i] }).collect()
}

/// Repeated relative placements (a -> b) and the objects that take part.
pub struct KitResult {
    pub relations: Vec<Relation>,
    pub in_kit: Vec<bool>,
    pub colocated: Vec<bool>,
    /// Pairs of objects linked by a repeated relation.
    pub edges: Vec<(usize, usize)>,
}

pub fn find_kits(objs: &[&Obj]) -> KitResult {
    let pts: Vec<(f32, f32)> = objs.iter().map(|o| (o.x, o.z)).collect();
    let b = Buckets::new(&pts, KIT_RADIUS);
    type Key = (u32, u32, i32, i32, i32);
    let mut ids: HashMap<&str, u32> = HashMap::new();
    for o in objs {
        let n = ids.len() as u32;
        ids.entry(o.model.as_str()).or_insert(n);
    }
    let mid: Vec<u32> = objs.iter().map(|o| ids[o.model.as_str()]).collect();
    let mut rel: HashMap<Key, Vec<(usize, usize)>> = HashMap::new();
    let mut pair_n: HashMap<(u32, u32), usize> = HashMap::new();
    let mut colocated = vec![false; objs.len()];
    let nyaw = (360.0 / KIT_QYAW) as i32;
    for (i, o) in objs.iter().enumerate() {
        let th = -o.yaw.to_radians();
        let (c, s) = (th.cos(), th.sin());
        b.near(pts[i], KIT_RADIUS, |j| {
            if j == i {
                return;
            }
            let (dx, dz) = (pts[j].0 - pts[i].0, pts[j].1 - pts[i].1);
            if dx * dx + dz * dz > KIT_RADIUS * KIT_RADIUS {
                return;
            }
            if dx.abs() < KIT_Q && dz.abs() < KIT_Q {
                colocated[i] = true;
            }
            let (lx, lz) = (c * dx - s * dz, s * dx + c * dz);
            let ry = ((objs[j].yaw - o.yaw).rem_euclid(360.0) / KIT_QYAW).round() as i32 % nyaw;
            rel.entry((mid[i], mid[j], (lx / KIT_Q).round() as i32, (lz / KIT_Q).round() as i32, ry)).or_default().push((i, j));
            *pair_n.entry((mid[i], mid[j])).or_default() += 1;
        });
    }
    // a relation counts when it repeats KIT_MIN times and clearly above the chance level of that model pair
    let bins = std::f32::consts::PI * KIT_RADIUS * KIT_RADIUS / (KIT_Q * KIT_Q) * nyaw as f32;
    let names: Vec<&str> = {
        let mut v = vec![""; ids.len()];
        for (k, i) in &ids {
            v[*i as usize] = k;
        }
        v
    };
    let mut in_kit = vec![false; objs.len()];
    let mut edges = Vec::new();
    let mut relations = Vec::new();
    for (k, v) in &rel {
        let distinct_a = {
            let mut a: Vec<usize> = v.iter().map(|p| p.0).collect();
            a.sort_unstable();
            a.dedup();
            a.len()
        };
        let chance = pair_n[&(k.0, k.1)] as f32 / bins;
        if distinct_a >= KIT_MIN && distinct_a as f32 >= 6.0 * chance + 2.0 {
            for &(i, j) in v {
                in_kit[i] = true;
                in_kit[j] = true;
                if i < j {
                    edges.push((i, j));
                }
            }
            if k.0 <= k.1 {
                relations.push(Relation { a: names[k.0 as usize].to_string(), b: names[k.1 as usize].to_string(), offset: [k.2 as f32 * KIT_Q, k.3 as f32 * KIT_Q], yaw: (k.4 as f32 * KIT_QYAW).rem_euclid(360.0), repeats: distinct_a as u32 });
            }
        }
    }
    relations.sort_by(|a, b| b.repeats.cmp(&a.repeats).then(a.a.cmp(&b.a)).then(a.b.cmp(&b.b)).then(a.offset[0].partial_cmp(&b.offset[0]).unwrap()));
    KitResult { relations, in_kit, colocated, edges }
}

fn kits_of(objs: &[&Obj], k: &KitResult) -> Vec<Kit> {
    let n = objs.len();
    let mut uf: Vec<usize> = (0..n).collect();
    fn f(u: &mut [usize], a: usize) -> usize {
        let mut r = a;
        while u[r] != r {
            r = u[r];
        }
        u[a] = r;
        r
    }
    for &(i, j) in &k.edges {
        let (a, b) = (f(&mut uf, i), f(&mut uf, j));
        uf[a] = b;
    }
    let mut comp: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        if k.in_kit[i] {
            let r = f(&mut uf, i);
            comp.entry(r).or_default().push(i);
        }
    }
    let mut sig: BTreeMap<Vec<(String, u32)>, Vec<(f32, [u32; 2])>> = BTreeMap::new();
    for v in comp.values() {
        if v.len() < 2 || v.len() > 40 {
            continue; // long chains (walls) are reported by their relations, not as kits
        }
        let mut cnt: BTreeMap<String, u32> = BTreeMap::new();
        let (mut x0, mut x1, mut z0, mut z1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
        for &i in v {
            *cnt.entry(objs[i].model.clone()).or_default() += 1;
            x0 = x0.min(objs[i].x);
            x1 = x1.max(objs[i].x);
            z0 = z0.min(objs[i].z);
            z1 = z1.max(objs[i].z);
        }
        sig.entry(cnt.into_iter().collect()).or_default().push(((x1 - x0).max(z1 - z0), [((x0 + x1) / 200.0) as u32, ((z0 + z1) / 200.0) as u32]));
    }
    let mut kits: Vec<Kit> = sig
        .into_iter()
        .filter(|(_, v)| v.len() >= 2)
        .map(|(pieces, v)| Kit { pieces, instances: v.len() as u32, extent: round(pct(&v.iter().map(|e| e.0).collect::<Vec<_>>(), 50.0), 0), example: v[0].1 })
        .collect();
    kits.sort_by(|a, b| (b.instances * b.pieces.iter().map(|p| p.1).sum::<u32>()).cmp(&(a.instances * a.pieces.iter().map(|p| p.1).sum::<u32>())));
    kits.truncate(12);
    kits
}

/// Line of sight over the visual terrain from an eye 170 units above `a` to point `b` (world units, y absolute).
fn visible(d: &MapData, a: (f32, f32, f32), b: (f32, f32, f32)) -> bool {
    let dist = (b.0 - a.0).hypot(b.1 - a.1);
    let steps = (dist / 100.0).ceil().max(1.0) as usize;
    for k in 1..steps {
        let t = k as f32 / steps as f32;
        let (x, z) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        let (cx, cz) = ((x / 100.0) as usize, (z / 100.0) as usize);
        if cx >= N || cz >= N {
            continue;
        }
        if d.hc(cx, cz) > a.2 + (b.2 - a.2) * t {
            return false;
        }
    }
    true
}

fn surroundings(d: &MapData, w: &WalkGrids, objs: &[&Obj], b: &Buckets, pts: &[(f32, f32)], at: &[(f32, f32)]) -> Option<Surroundings> {
    if at.is_empty() {
        return None;
    }
    let r = 8i32;
    let (mut ws, mut dens, mut clear, mut open) = (Vec::new(), Vec::new(), Vec::new(), 0usize);
    let mut models: HashMap<String, u32> = HashMap::new();
    for p in at {
        let (cx, cz) = ((p.0 / 100.0) as i32, (p.1 / 100.0) as i32);
        let (mut nw, mut nc) = (0, 0);
        for x in cx - r..=cx + r {
            for z in cz - r..=cz + r {
                if x >= 0 && z >= 0 && x < N as i32 && z < N as i32 && (x - cx).pow(2) + (z - cz).pow(2) <= r * r {
                    nc += 1;
                    nw += d.walk[x as usize * N + z as usize] as usize;
                }
            }
        }
        ws.push(nw as f32 / nc.max(1) as f32);
        let mut cnt = 0;
        b.near(*p, r as f32 * 100.0, |j| {
            if (pts[j].0 - p.0).hypot(pts[j].1 - p.1) <= r as f32 * 100.0 {
                cnt += 1;
                *models.entry(objs[j].model.clone()).or_default() += 1;
            }
        });
        dens.push(cnt as f32 * 100.0 / nc.max(1) as f32);
        if cx >= 0 && cz >= 0 && cx < N as i32 && cz < N as i32 {
            let i = cx as usize * N + cz as usize;
            clear.push(w.dist[i]);
            open += (w.part[i] == Part::Open) as usize;
        }
    }
    let mut mv: Vec<(String, u32)> = models.into_iter().collect();
    mv.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    mv.truncate(6);
    Some(Surroundings { count: at.len() as u32, walkable: p3(&ws), objects_per_100_cells: p3(&dens), in_open_area: round(open as f32 / at.len() as f32, 3), clearance: p3(&clear), models: mv })
}

pub fn profile(d: &MapData, t: &TerrainGrids, w: &WalkGrids) -> ObjectProfile {
    let (objs, dup) = dedup_models(d);
    let pts: Vec<(f32, f32)> = objs.iter().map(|o| (o.x, o.z)).collect();
    let b = Buckets::new(&pts, 400.0);
    let ng = d.ground.iter().filter(|g| **g).count().max(1) as f32;
    let cells: Vec<Option<usize>> = objs.iter().map(|o| cell_of(o)).collect();
    // bands
    let sd = signed_walk_distance(d, w);
    let mut band_cells = [0usize; 5];
    let mut band_objs = [0usize; 5];
    let band = |v: f32| BANDS.iter().position(|(_, lo, hi)| v >= *lo && v < *hi).unwrap_or(4);
    for i in 0..N * N {
        if d.ground[i] {
            band_cells[band(sd[i])] += 1;
        }
    }
    let mut lf_cells = [0usize; 9];
    let mut lf_objs = [0usize; 9];
    for i in 0..N * N {
        lf_cells[t.landform[i].index()] += 1;
    }
    for c in cells.iter().flatten() {
        band_objs[band(sd[*c])] += 1;
        lf_objs[t.landform[*c].index()] += 1;
    }
    let nn = if objs.len() >= 2 { nearest(&pts, &b) } else { Vec::new() };
    let same: Vec<bool> = nn.iter().enumerate().map(|(i, (j, _))| *j != usize::MAX && objs[*j].model == objs[i].model).collect();
    let same_share = same.iter().filter(|s| **s).count() as f32 / same.len().max(1) as f32;
    let mut rng = Rng(0x5DEECE66D ^ objs.len() as u64);
    let mut shuffled = Vec::new();
    for _ in 0..5 {
        let mut perm: Vec<usize> = (0..objs.len()).collect();
        for k in (1..perm.len()).rev() {
            perm.swap(k, rng.below(k + 1));
        }
        let hit = nn.iter().enumerate().filter(|(i, (j, _))| *j != usize::MAX && objs[perm[*j]].model == objs[perm[*i]].model).count();
        shuffled.push(hit as f32 / nn.len().max(1) as f32);
    }
    // evenness: Clark-Evans on occupied 16x16 tiles
    let mut occ = vec![false; 16 * 16];
    for c in cells.iter().flatten() {
        occ[(c / N / 16) * 16 + (c % N) / 16] = true;
    }
    let area = occ.iter().filter(|o| **o).count() as f32 * (1600.0 * 1600.0);
    let mean_nn = nn.iter().map(|e| e.1).filter(|v| v.is_finite() && *v < 1e5).sum::<f32>() / nn.len().max(1) as f32;
    let expected = 0.5 / (objs.len().max(1) as f32 / area.max(1.0)).sqrt();
    // tiles near the walkable area
    let mut tile_n = vec![0usize; 32 * 32];
    let mut tile_near = vec![false; 32 * 32];
    for i in 0..N * N {
        if sd[i] < 3.0 {
            tile_near[(i / N / 8) * 32 + (i % N) / 8] = true;
        }
    }
    for c in cells.iter().flatten() {
        tile_n[(c / N / 8) * 32 + (c % N) / 8] += 1;
    }
    let near_counts: Vec<f32> = (0..1024).filter(|&k| tile_near[k]).map(|k| tile_n[k] as f32).collect();
    let mean_t = near_counts.iter().sum::<f32>() / near_counts.len().max(1) as f32;
    let sd_t = (near_counts.iter().map(|v| (v - mean_t).powi(2)).sum::<f32>() / near_counts.len().max(1) as f32).sqrt();
    let kr = find_kits(&objs);
    let kits = kits_of(&objs, &kr);
    // landmarks: rare and tall
    let heights: Vec<f32> = objs.iter().map(|o| o.height).collect();
    let h95 = pct(&heights, 95.0).max(600.0);
    let mut per_model: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, o) in objs.iter().enumerate() {
        per_model.entry(o.model.as_str()).or_default().push(i);
    }
    let walk_cells: Vec<usize> = (0..N * N).filter(|&i| d.walk[i]).collect();
    let mut landmarks = Vec::new();
    for (m, v) in &per_model {
        if v.len() > 3 {
            continue;
        }
        for &i in v {
            let o = objs[i];
            if o.height < h95 {
                continue;
            }
            let Some(c) = cells[i] else { continue };
            let top = (o.x, o.z, o.y + o.height);
            let mut rng = Rng(0xA5A5 ^ i as u64);
            let (mut seen, mut tried) = (0, 0);
            for _ in 0..400 {
                if walk_cells.is_empty() {
                    break;
                }
                let wc = walk_cells[rng.below(walk_cells.len())];
                let (wx, wz) = ((wc / N) as f32 * 100.0 + 50.0, (wc % N) as f32 * 100.0 + 50.0);
                if (wx - o.x).hypot(wz - o.z) > 6000.0 {
                    continue;
                }
                tried += 1;
                if visible(d, (wx, wz, d.hc(wc / N, wc % N) + 170.0), top) {
                    seen += 1;
                }
            }
            let to_walk = if d.walk[c] { 0.0 } else { sd[c] };
            landmarks.push(Landmark { model: m.to_string(), cell: [(c / N) as u32, (c % N) as u32], height: round(o.height, 0), seen_from: round(seen as f32 / tried.max(1) as f32, 2), to_walk: round(to_walk.max(0.0), 1) });
        }
    }
    landmarks.sort_by(|a, b| b.height.partial_cmp(&a.height).unwrap().then(a.model.cmp(&b.model)));
    landmarks.truncate(10);
    // model use
    let mut top: Vec<(&str, &Vec<usize>)> = per_model.iter().map(|(k, v)| (*k, v)).collect();
    top.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(b.0)));
    let top_models: Vec<ModelUse> = top
        .iter()
        .take(12)
        .map(|(m, v)| {
            let cs: Vec<usize> = v.iter().filter_map(|&i| cells[i]).collect();
            let mut lf = [0usize; 9];
            for &c in &cs {
                lf[t.landform[c].index()] += 1;
            }
            let (bi, bc) = lf.iter().enumerate().max_by_key(|(_, c)| **c).unwrap();
            let sl: Vec<f32> = cs.iter().map(|&c| t.slope[c]).collect();
            ModelUse {
                model: m.to_string(),
                count: v.len() as u32,
                scale: p3(&v.iter().map(|&i| objs[i].scale).collect::<Vec<_>>()),
                on_walkable: round(cs.iter().filter(|&&c| d.walk[c]).count() as f32 / cs.len().max(1) as f32, 2),
                slope_deg: [round(pct(&sl, 50.0), 1), round(pct(&sl, 90.0), 1)],
                landform: (crate::terrain::LANDFORMS.iter().copied().chain([Landform::Void]).find(|l| l.index() == bi).unwrap_or(Landform::Void), round(*bc as f32 / cs.len().max(1) as f32, 2)),
                same_neighbour: round(v.iter().filter(|&&i| same.get(i).copied().unwrap_or(false)).count() as f32 / v.len() as f32, 2),
            }
        })
        .collect();
    // together: lift of model pairs within 500 units (models with >= 15 instances)
    let common: Vec<&str> = top.iter().filter(|(_, v)| v.len() >= 15).map(|(m, _)| *m).take(40).collect();
    let mut together = Vec::new();
    let mut apart = Vec::new();
    if common.len() >= 2 {
        let mut co: HashMap<(&str, &str), usize> = HashMap::new();
        for (i, o) in objs.iter().enumerate() {
            if !common.contains(&o.model.as_str()) {
                continue;
            }
            let mut seen_m: Vec<&str> = Vec::new();
            b.near(pts[i], 500.0, |j| {
                let m = objs[j].model.as_str();
                if j != i && m != o.model && common.contains(&m) && (pts[j].0 - pts[i].0).hypot(pts[j].1 - pts[i].1) <= 500.0 && !seen_m.contains(&m) {
                    seen_m.push(m);
                }
            });
            for m in seen_m {
                *co.entry((o.model.as_str(), m)).or_default() += 1;
            }
        }
        let area_c = ng * 10000.0;
        let disk = std::f32::consts::PI * 500.0 * 500.0;
        for (ia, a) in common.iter().enumerate() {
            for bm in &common[ia + 1..] {
                let (x, y) = if a < bm { (*a, *bm) } else { (*bm, *a) };
                if co.get(&(x, y)).copied().unwrap_or(0) + co.get(&(y, x)).copied().unwrap_or(0) == 0 {
                    let (na, nb) = (per_model[x].len() as f32, per_model[y].len() as f32);
                    let exp = na * (1.0 - (-nb * disk / area_c).exp());
                    if exp >= 5.0 {
                        apart.push((x.to_string(), y.to_string(), round(exp, 1)));
                    }
                }
            }
        }
        apart.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap().then(a.0.cmp(&b.0)));
        apart.truncate(10);
        for ((a, bm), c) in co {
            if a >= bm {
                continue;
            }
            let (na, nb) = (per_model[a].len() as f32, per_model[bm].len() as f32);
            // expected share of a-objects with at least one b within 500 units under independence
            let exp = na * (1.0 - (-nb * disk / area_c).exp());
            let lift = c as f32 / exp.max(1e-3);
            if c >= 10 && lift >= 3.0 {
                together.push((a.to_string(), bm.to_string(), round(lift, 1)));
            }
        }
        together.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap().then(a.0.cmp(&b.0)));
        together.truncate(10);
    }
    let npc_pts: Vec<(f32, f32)> = match &d.server {
        Some(s) if !s.npcs.is_empty() => s.npcs.iter().map(|(x, z)| (*x as f32 * 100.0 + 50.0, *z as f32 * 100.0 + 50.0)).collect(),
        _ => d.npcs.iter().map(|p| (p.x, p.z)).collect(),
    };
    let warp_pts: Vec<(f32, f32)> = d.server.as_ref().map(|s| s.warps.iter().map(|(x, z)| (*x as f32 * 100.0 + 50.0, *z as f32 * 100.0 + 50.0)).collect()).unwrap_or_default();
    ObjectProfile {
        models: objs.len() as u32,
        billboards: d.objs.iter().filter(|o| o.kind == ObjKind::Billboard).count() as u32,
        effects: d.objs.iter().filter(|o| o.kind == ObjKind::Effect).count() as u32,
        stacked_duplicates: dup,
        distinct_models: per_model.len() as u32,
        per_100_cells: round(objs.len() as f32 * 100.0 / ng, 2),
        density_by_band: BANDS.iter().enumerate().map(|(k, (n, _, _))| (n.to_string(), round(band_objs[k] as f32 * 100.0 / band_cells[k].max(1) as f32, 2))).collect(),
        density_by_landform: crate::terrain::LANDFORMS.iter().filter(|l| lf_cells[l.index()] > 0).map(|l| (*l, round(lf_objs[l.index()] as f32 * 100.0 / lf_cells[l.index()] as f32, 2))).collect(),
        spacing: p3(&nn.iter().map(|e| e.1).filter(|v| v.is_finite() && *v < 1e5).collect::<Vec<_>>()),
        evenness: round(if objs.len() >= 2 { mean_nn / expected } else { 0.0 }, 2),
        empty_tiles: round(near_counts.iter().filter(|c| **c == 0.0).count() as f32 / near_counts.len().max(1) as f32, 3),
        tile_cv: round(if mean_t > 0.0 { sd_t / mean_t } else { 0.0 }, 2),
        same_model_neighbour: round(same_share, 3),
        same_model_shuffled: round(shuffled.iter().sum::<f32>() / shuffled.len().max(1) as f32, 3),
        scale: p3(&objs.iter().map(|o| o.scale).collect::<Vec<_>>()),
        yaw_grid: round(objs.iter().filter(|o| {
            let r = o.yaw.rem_euclid(90.0);
            !(1.0..=89.0).contains(&r)
        }).count() as f32 / objs.len().max(1) as f32, 3),
        in_kits: round(kr.in_kit.iter().filter(|k| **k).count() as f32 / objs.len().max(1) as f32, 3),
        colocated: round(kr.colocated.iter().filter(|k| **k).count() as f32 / objs.len().max(1) as f32, 3),
        relations: kr.relations.into_iter().take(12).collect(),
        kits,
        landmarks,
        top_models,
        together,
        apart,
        around_npcs: surroundings(d, w, &objs, &b, &pts, &npc_pts),
        around_warps: surroundings(d, w, &objs, &b, &pts, &warp_pts),
    }
}
