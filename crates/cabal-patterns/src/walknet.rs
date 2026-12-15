//! Walkable structure: open areas, corridors, chokepoints, their graph, and how the playable border is made.
//!
//! Open area = walkable cells within `OPEN_R` of a cell whose distance to the nearest blocked cell is >= `OPEN_R`
//! (a morphological opening with a disk): room for a circle of 2 * OPEN_R cells. The rest of the walkable cells are
//! corridors; each corridor component links the open areas it touches. The skeleton (thinned walkable area) gives
//! corridor widths (2 x distance) and lengths.
use crate::extract::{MapData, ObjKind, N};
use crate::grid::{dilate, edt, label, p3, pct, round, thin};
use crate::terrain::TerrainGrids;
use serde::{Deserialize, Serialize};

/// Half-width (cells) an open area needs.
pub const OPEN_R: f32 = 4.0;
/// Smaller open patches count as corridor widenings.
pub const MIN_AREA: usize = 40;
/// Walkable components below this size are ignored for the graph (stray cells, decoration gaps).
pub const MIN_COMPONENT: usize = 20;
/// Border classification: look this far (cells) beyond the walkable edge, and count height steps above this (units).
const BORDER_REACH: i32 = 3;
const BORDER_STEP: f32 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Blocked,
    Open,
    Corridor,
}

pub struct WalkGrids {
    pub dist: Vec<f32>,
    pub part: Vec<Part>,
    /// Open-area id per cell (0 = none).
    pub area: Vec<u32>,
    pub skeleton: Vec<bool>,
    /// Corridor edges: (area a, area b, min width cells, position of the narrowest point).
    pub links: Vec<(u32, u32, f32, (usize, usize))>,
    /// Cells covered by an object footprint (models only).
    pub obj_cover: Vec<bool>,
    /// Border class per cell for walkable cells on the edge (index into BORDER_KINDS), else u8::MAX.
    pub border: Vec<u8>,
}

pub const BORDER_KINDS: [&str; 7] = ["map_edge", "void", "water", "rising_terrain", "drop", "objects", "unmarked"];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WalkProfile {
    /// Walkable share of the ground cells.
    pub walkable_share: f32,
    /// Walkable components of >= 20 cells; share of the walkable cells in the largest.
    pub components: u32,
    pub largest_share: f32,
    /// Distance from a walkable cell to the nearest blocked cell (cells): p10 / p50 / p90 and max.
    pub clearance: [f32; 3],
    pub clearance_max: f32,
    /// Open areas (>= 40 cells, room for a circle of 8 cells): count, size in cells p10/p50/p90, share of walkable.
    pub open_areas: u32,
    pub open_area_cells: [f32; 3],
    pub open_share: f32,
    /// Corridor width (cells, along the skeleton): p10 / p50 / p90; corridor length between areas (cells).
    pub corridor_width: [f32; 3],
    pub corridor_length: [f32; 3],
    /// Graph of open areas: links, independent loops, dead-end corridors, degree p10/p50/p90.
    pub links: u32,
    pub loops: i32,
    pub dead_ends: u32,
    pub degree: [f32; 3],
    /// Narrowest width of each link (cells): p10 / p50 / p90; links narrower than 4 cells.
    pub choke_width: [f32; 3],
    pub chokepoints: u32,
    /// Walking distance / straight distance between random walkable pairs: p50 / p90 (1 = straight).
    pub winding: [f32; 2],
    /// Distance of walkable cells from the map edge (cells): min, p10, p50.
    pub edge_distance: [f32; 3],
    /// What stops the player at the walkable border: shares of the border cells.
    pub border: Vec<(String, f32)>,
}

fn obj_cover(d: &MapData) -> Vec<bool> {
    let mut c = vec![false; N * N];
    for o in &d.objs {
        if o.kind != ObjKind::Model || o.radius <= 0.0 {
            continue;
        }
        let r = (o.radius * 0.8 / 100.0).min(30.0);
        let (cx, cz) = (o.x / 100.0, o.z / 100.0);
        let (x0, x1) = ((cx - r).floor().max(0.0) as usize, ((cx + r).ceil() as i64).clamp(0, N as i64) as usize);
        let (z0, z1) = ((cz - r).floor().max(0.0) as usize, ((cz + r).ceil() as i64).clamp(0, N as i64) as usize);
        for x in x0..x1 {
            for z in z0..z1 {
                let (dx, dz) = (x as f32 + 0.5 - cx, z as f32 + 0.5 - cz);
                if dx * dx + dz * dz <= r * r {
                    c[x * N + z] = true;
                }
            }
        }
    }
    c
}

/// Passage width in cells at a skeleton cell with clearance `d` (distance to the nearest blocked cell centre).
pub fn width(d: f32) -> f32 {
    (2.0 * d - 1.0).max(1.0)
}

/// Skeleton branches that end in a corridor (not inside an open area) after at least 4 cells: dead ends.
pub fn dead_ends(w: &WalkGrids) -> u32 {
    let sk = &w.skeleton;
    let nb = |i: usize| -> Vec<usize> {
        let (x, z) = ((i / N) as i32, (i % N) as i32);
        crate::grid::NB8.iter().filter_map(|(dx, dz)| {
            let (a, b) = (x + dx, z + dz);
            (a >= 0 && b >= 0 && a < N as i32 && b < N as i32 && sk[a as usize * N + b as usize]).then(|| a as usize * N + b as usize)
        }).collect()
    };
    let mut n = 0;
    for i in 0..N * N {
        if !sk[i] || w.part[i] != Part::Corridor || nb(i).len() != 1 {
            continue;
        }
        // follow the branch to a junction or an open area
        let (mut prev, mut cur, mut len) = (usize::MAX, i, 0);
        loop {
            let next: Vec<usize> = nb(cur).into_iter().filter(|&j| j != prev).collect();
            if next.len() != 1 || w.part[cur] == Part::Open || len > 400 {
                break;
            }
            prev = cur;
            cur = next[0];
            len += 1;
        }
        if len >= 4 {
            n += 1;
        }
    }
    n
}

/// Rooms by a merging watershed on the clearance: cells are added from the widest inward; two basins that meet stay
/// apart when the meeting point is narrower than `SPLIT` x the smaller basin's peak clearance.
pub const SPLIT: f32 = 0.7;

fn find(u: &mut [usize], a: usize) -> usize {
    let mut r = a;
    while u[r] != r {
        r = u[r];
    }
    let mut c = a;
    while u[c] != r {
        let nx = u[c];
        u[c] = r;
        c = nx;
    }
    r
}

/// Region id per walkable cell (0 = blocked), peak clearance per region, and saddles (a, b, width cells, cell).
pub fn watershed(walk: &[bool], dist: &[f32]) -> (Vec<u32>, Vec<f32>, Vec<(u32, u32, f32, (usize, usize))>) {
    let mut order: Vec<usize> = (0..N * N).filter(|&i| walk[i]).collect();
    order.sort_by(|a, b| dist[*b].partial_cmp(&dist[*a]).unwrap().then(a.cmp(b)));
    let mut uf: Vec<usize> = (0..N * N).collect();
    let mut peak = vec![0f32; N * N];
    let mut done = vec![false; N * N];
    let mut saddles: std::collections::HashMap<(usize, usize), (f32, usize)> = Default::default();
    for &c in &order {
        let (x, z) = ((c / N) as i32, (c % N) as i32);
        let mut roots: Vec<usize> = Vec::new();
        for (dx, dz) in crate::grid::NB8 {
            let (a, b) = (x + dx, z + dz);
            if a < 0 || b < 0 || a >= N as i32 || b >= N as i32 {
                continue;
            }
            let j = a as usize * N + b as usize;
            if done[j] {
                let r = find(&mut uf, j);
                if !roots.contains(&r) {
                    roots.push(r);
                }
            }
        }
        done[c] = true;
        if roots.is_empty() {
            peak[c] = dist[c];
            continue;
        }
        roots.sort_by(|a, b| peak[*b].partial_cmp(&peak[*a]).unwrap());
        let main = roots[0];
        uf[c] = main;
        for &r in &roots[1..] {
            let (rm, rr) = (find(&mut uf, main), find(&mut uf, r));
            if rm == rr {
                continue;
            }
            let small = peak[rm].min(peak[rr]);
            if dist[c] >= SPLIT * small || small < 1.5 {
                uf[rr] = rm;
                peak[rm] = peak[rm].max(peak[rr]);
            } else {
                let key = (rm.min(rr), rm.max(rr));
                let e = saddles.entry(key).or_insert((0.0, c));
                if dist[c] > e.0 {
                    *e = (dist[c], c);
                }
            }
        }
    }
    let mut id = vec![0u32; N * N];
    let mut ids: std::collections::HashMap<usize, u32> = Default::default();
    let mut peaks = vec![0f32];
    for &c in &order {
        let r = find(&mut uf, c);
        let n = ids.len() as u32 + 1;
        let k = *ids.entry(r).or_insert_with(|| {
            peaks.push(peak[r]);
            n
        });
        id[c] = k;
    }
    let mut best: std::collections::HashMap<(u32, u32), (f32, usize)> = Default::default();
    for ((a, b), (w, c)) in saddles {
        let (ra, rb) = (ids[&find(&mut uf, a)], ids[&find(&mut uf, b)]);
        if ra == rb {
            continue;
        }
        let key = (ra.min(rb), ra.max(rb));
        let e = best.entry(key).or_insert((0.0, c));
        if w > e.0 {
            *e = (w, c);
        }
    }
    let mut sad: Vec<(u32, u32, f32, (usize, usize))> = best.into_iter().map(|((a, b), (w, c))| (a, b, width(w), (c / N, c % N))).collect();
    sad.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    (id, peaks, sad)
}

pub fn grids(d: &MapData, t: &TerrainGrids) -> WalkGrids {
    let dist = edt(&d.walk, N, true);
    // open mask: room for a circle of radius OPEN_R
    let core: Vec<bool> = dist.iter().map(|v| *v >= OPEN_R).collect();
    let grown = dilate(&core, N, OPEN_R);
    let open: Vec<bool> = (0..N * N).map(|i| grown[i] && d.walk[i]).collect();
    // rooms: the open mask split at narrowings by the watershed
    let (region, _peaks, saddles) = watershed(&d.walk, &dist);
    let mut key: std::collections::HashMap<(u32, u32), u32> = Default::default();
    let (olab, _) = label(&open, N, true);
    let mut size: std::collections::HashMap<u32, usize> = Default::default();
    let mut raw = vec![0u32; N * N];
    for i in 0..N * N {
        if open[i] {
            let n = key.len() as u32 + 1;
            let k = *key.entry((olab[i], region[i])).or_insert(n);
            raw[i] = k;
            *size.entry(k).or_default() += 1;
        }
    }
    let mut remap: std::collections::HashMap<u32, u32> = Default::default();
    let mut ks: Vec<u32> = size.iter().filter(|(_, s)| **s >= MIN_AREA).map(|(k, _)| *k).collect();
    ks.sort_unstable();
    for (n, k) in ks.iter().enumerate() {
        remap.insert(*k, n as u32 + 1);
    }
    let area: Vec<u32> = raw.iter().map(|k| remap.get(k).copied().unwrap_or(0)).collect();
    let part: Vec<Part> = (0..N * N).map(|i| if !d.walk[i] { Part::Blocked } else if area[i] > 0 { Part::Open } else { Part::Corridor }).collect();
    let skeleton = thin(&d.walk, N);
    let mut best: std::collections::BTreeMap<(u32, u32), (f32, (usize, usize))> = Default::default();
    let mut put = |a: u32, b: u32, w: f32, p: (usize, usize)| {
        if a == b || a == 0 || b == 0 {
            return;
        }
        let e = best.entry((a.min(b), a.max(b))).or_insert((w, p));
        if w > e.0 {
            *e = (w, p);
        }
    };
    // rooms that touch directly: the watershed saddle between their regions is the passage
    let mut sad: std::collections::HashMap<(u32, u32), (f32, (usize, usize))> = Default::default();
    for (a, b, w, c) in &saddles {
        sad.insert((*a, *b), (*w, *c));
    }
    for x in 0..N {
        for z in 0..N {
            let i = x * N + z;
            if area[i] == 0 {
                continue;
            }
            for (dx, dz) in [(1usize, 0usize), (0, 1)] {
                let (a, b) = (x + dx, z + dz);
                if a >= N || b >= N {
                    continue;
                }
                let j = a * N + b;
                if area[j] != 0 && area[j] != area[i] {
                    let (ra, rb) = (region[i].min(region[j]), region[i].max(region[j]));
                    let (w, p) = sad.get(&(ra, rb)).copied().unwrap_or((width(dist[i]), (x, z)));
                    put(area[i], area[j], w, p);
                }
            }
        }
    }
    // corridors: each corridor component links the rooms it touches; its narrowest skeleton cell is the bottleneck
    let corr: Vec<bool> = part.iter().map(|p| *p == Part::Corridor).collect();
    let (clab, csz) = label(&corr, N, true);
    let mut touch: Vec<std::collections::BTreeSet<u32>> = vec![Default::default(); csz.len()];
    let mut narrow: Vec<(f32, (usize, usize))> = vec![(f32::MAX, (0, 0)); csz.len()];
    for x in 0..N {
        for z in 0..N {
            let c = clab[x * N + z] as usize;
            if c == 0 {
                continue;
            }
            for (dx, dz) in crate::grid::NB8 {
                let (a, b) = (x as i32 + dx, z as i32 + dz);
                if a >= 0 && b >= 0 && a < N as i32 && b < N as i32 {
                    let ar = area[a as usize * N + b as usize];
                    if ar > 0 {
                        touch[c].insert(ar);
                    }
                }
            }
            if skeleton[x * N + z] && width(dist[x * N + z]) < narrow[c].0 {
                narrow[c] = (width(dist[x * N + z]), (x, z));
            }
        }
    }
    let cen = crate::overlay::centroids(&area);
    for c in 1..csz.len() {
        let ts: Vec<u32> = touch[c].iter().copied().collect();
        let (w, p) = if narrow[c].0 == f32::MAX { (1.0, (0, 0)) } else { narrow[c] };
        // a corridor touching several rooms links them as a minimum spanning tree (by centroid distance), not a clique
        let mut inside = vec![false; ts.len()];
        if !ts.is_empty() {
            inside[0] = true;
        }
        for _ in 1..ts.len() {
            let mut bestp = (f32::MAX, 0, 0);
            for i in 0..ts.len() {
                for j in 0..ts.len() {
                    if inside[i] && !inside[j] {
                        let (a, b) = (cen[ts[i] as usize], cen[ts[j] as usize]);
                        let dd = (a.0 - b.0).hypot(a.1 - b.1);
                        if dd < bestp.0 {
                            bestp = (dd, i, j);
                        }
                    }
                }
            }
            inside[bestp.2] = true;
            put(ts[bestp.1], ts[bestp.2], w, p);
        }
    }
    let links: Vec<(u32, u32, f32, (usize, usize))> = best.into_iter().map(|((a, b), (w, p))| (a, b, w, p)).collect();
    let oc = obj_cover(d);
    let mut border = vec![u8::MAX; N * N];
    for x in 0..N as i32 {
        for z in 0..N as i32 {
            let i = x as usize * N + z as usize;
            if !d.walk[i] {
                continue;
            }
            let mut kinds: Vec<u8> = Vec::new();
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let (a, b) = (x + dx, z + dz);
                let out = a < 0 || b < 0 || a >= N as i32 || b >= N as i32;
                if !out && d.walk[a as usize * N + b as usize] {
                    continue;
                }
                let k = if out || a < 2 || b < 2 || a >= N as i32 - 2 || b >= N as i32 - 2 {
                    0
                } else {
                    let j = a as usize * N + b as usize;
                    let h0 = t.hc[i];
                    let (mut up, mut down) = (false, false);
                    for s in 1..=BORDER_REACH {
                        let (p, q) = (x + dx * s, z + dz * s);
                        if p < 0 || q < 0 || p >= N as i32 || q >= N as i32 {
                            break;
                        }
                        let h = t.hc[p as usize * N + q as usize];
                        up |= h - h0 > BORDER_STEP;
                        down |= h0 - h > BORDER_STEP;
                    }
                    if !d.ground[j] {
                        1
                    } else if d.water[j] {
                        2
                    } else if up {
                        3
                    } else if down {
                        4
                    } else if oc[j] {
                        5
                    } else {
                        6
                    }
                };
                kinds.push(k);
            }
            if let Some(k) = kinds.into_iter().min() {
                border[i] = k;
            }
        }
    }
    WalkGrids { dist, part, area, skeleton, links, obj_cover: oc, border }
}

/// Geodesic distances (8-neighbour, diagonal sqrt 2) from `src` over walkable cells.
fn geodesic(walk: &[bool], src: usize) -> Vec<f32> {
    let mut dist = vec![f32::INFINITY; N * N];
    let mut heap = std::collections::BinaryHeap::new();
    dist[src] = 0.0;
    heap.push((std::cmp::Reverse(0u32), src));
    while let Some((std::cmp::Reverse(dq), i)) = heap.pop() {
        let dcur = dq as f32 / 100.0;
        if dcur > dist[i] + 1e-3 {
            continue;
        }
        let (x, z) = ((i / N) as i32, (i % N) as i32);
        for (dx, dz) in crate::grid::NB8 {
            let (a, b) = (x + dx, z + dz);
            if a < 0 || b < 0 || a >= N as i32 || b >= N as i32 {
                continue;
            }
            let j = a as usize * N + b as usize;
            if !walk[j] {
                continue;
            }
            if dx != 0 && dz != 0 && (!walk[a as usize * N + z as usize] || !walk[x as usize * N + b as usize]) {
                continue;
            }
            let nd = dist[i] + if dx != 0 && dz != 0 { std::f32::consts::SQRT_2 } else { 1.0 };
            if nd < dist[j] {
                dist[j] = nd;
                heap.push((std::cmp::Reverse((nd * 100.0) as u32), j));
            }
        }
    }
    dist
}

/// Deterministic pseudo-random sequence (splitmix64, good from any seed) so profiles are reproducible.
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    pub fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
}

pub fn profile(d: &MapData, w: &WalkGrids) -> WalkProfile {
    let walk: Vec<usize> = (0..N * N).filter(|&i| d.walk[i]).collect();
    let nw = walk.len().max(1) as f32;
    let ng = d.ground.iter().filter(|b| **b).count().max(1) as f32;
    let (clab, csz) = label(&d.walk, N, true);
    let comps: Vec<usize> = csz.iter().skip(1).copied().filter(|s| *s >= MIN_COMPONENT).collect();
    let largest = csz.iter().skip(1).copied().max().unwrap_or(0);
    let areas = w.area.iter().copied().max().unwrap_or(0) as usize;
    let mut asz = vec![0usize; areas + 1];
    for a in &w.area {
        asz[*a as usize] += 1;
    }
    let open_cells: usize = asz.iter().skip(1).sum();
    let skel_corr: Vec<f32> = (0..N * N).filter(|&i| w.skeleton[i] && w.part[i] == Part::Corridor).map(|i| width(w.dist[i])).collect();
    // corridor lengths: skeleton cells per corridor component that links areas
    let corr: Vec<bool> = w.part.iter().map(|p| *p == Part::Corridor).collect();
    let (cl, csz2) = label(&corr, N, true);
    let mut slen = vec![0usize; csz2.len()];
    for i in 0..N * N {
        if w.skeleton[i] && cl[i] > 0 {
            slen[cl[i] as usize] += 1;
        }
    }
    let lens: Vec<f32> = slen.iter().skip(1).filter(|l| **l >= 2).map(|l| *l as f32).collect();
    let mut deg = vec![0usize; areas + 1];
    for (a, b, _, _) in &w.links {
        deg[*a as usize] += 1;
        deg[*b as usize] += 1;
    }
    // graph components among areas (union-find)
    let mut uf: Vec<usize> = (0..=areas).collect();
    for (a, b, _, _) in &w.links {
        let (ra, rb) = (find(&mut uf, *a as usize), find(&mut uf, *b as usize));
        uf[ra] = rb;
    }
    let gcomp = (1..=areas).filter(|&a| find(&mut uf, a) == a).count();
    let loops = w.links.len() as i32 - areas as i32 + gcomp as i32;
    let dead = dead_ends(w);
    let chokes: Vec<f32> = w.links.iter().map(|l| l.2).collect();
    // winding: geodesic / straight for pairs inside the largest component
    let big = (1..csz.len()).max_by_key(|&k| csz[k]).unwrap_or(0) as u32;
    let in_big: Vec<usize> = walk.iter().copied().filter(|&i| clab[i] == big).collect();
    let mut wind = Vec::new();
    if in_big.len() > 50 {
        let mut rng = Rng(0x9E3779B97F4A7C15 ^ in_big.len() as u64);
        for _ in 0..6 {
            let s = in_big[rng.below(in_big.len())];
            let g = geodesic(&d.walk, s);
            for _ in 0..60 {
                let t = in_big[rng.below(in_big.len())];
                let (sx, sz, tx, tz) = ((s / N) as f32, (s % N) as f32, (t / N) as f32, (t % N) as f32);
                let straight = ((sx - tx).powi(2) + (sz - tz).powi(2)).sqrt();
                if straight >= 20.0 && g[t].is_finite() {
                    wind.push(g[t] / straight);
                }
            }
        }
    }
    let ed: Vec<f32> = walk.iter().map(|&i| {
        let (x, z) = (i / N, i % N);
        x.min(z).min(N - 1 - x).min(N - 1 - z) as f32
    }).collect();
    let mut bc = [0usize; 7];
    for b in &w.border {
        if (*b as usize) < 7 {
            bc[*b as usize] += 1;
        }
    }
    let bt = bc.iter().sum::<usize>().max(1) as f32;
    let dists: Vec<f32> = walk.iter().map(|&i| w.dist[i]).collect();
    WalkProfile {
        walkable_share: round(walk.len() as f32 / ng, 3),
        components: comps.len() as u32,
        largest_share: round(largest as f32 / nw, 3),
        clearance: p3(&dists),
        clearance_max: round(dists.iter().copied().fold(0.0, f32::max), 1),
        open_areas: areas as u32,
        open_area_cells: p3(&asz.iter().skip(1).map(|s| *s as f32).collect::<Vec<_>>()),
        open_share: round(open_cells as f32 / nw, 3),
        corridor_width: p3(&skel_corr),
        corridor_length: p3(&lens),
        links: w.links.len() as u32,
        loops,
        dead_ends: dead,
        degree: p3(&deg.iter().skip(1).map(|v| *v as f32).collect::<Vec<_>>()),
        choke_width: p3(&chokes),
        chokepoints: chokes.iter().filter(|c| **c < 4.0).count() as u32,
        winding: [round(pct(&wind, 50.0), 2), round(pct(&wind, 90.0), 2)],
        edge_distance: [ed.iter().copied().fold(f32::MAX, f32::min).min(999.0), round(pct(&ed, 10.0), 0), round(pct(&ed, 50.0), 0)],
        border: BORDER_KINDS.iter().enumerate().map(|(k, n)| (n.to_string(), round(bc[k] as f32 / bt, 3))).collect(),
    }
}
