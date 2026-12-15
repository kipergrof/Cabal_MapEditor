//! Plan enforcement on the height field: open areas become gentle floors, paths get a graded profile with a flat
//! cross-section and soft shoulders. Vertices outside the region (weight 0) never change.
use crate::grid::*;
use crate::plan::{seg_dist, OpenArea};

/// Per-cell plan class.
pub const NONE: u8 = 0;
pub const OPEN: u8 = 1;
pub const PATH: u8 = 2;

pub struct Marks {
    /// `NONE` / `OPEN` / `PATH` per cell.
    pub kind: Vec<u8>,
    /// Path weight per vertex (1 on the flat part, falling over the shoulder): drives the path texture.
    pub path_w: Vec<f32>,
    /// Open-area weight per vertex.
    pub open_w: Vec<f32>,
    /// Cells whose four corners are all on a path's flat part.
    pub path_core: Vec<bool>,
    pub notes: Vec<String>,
}

impl Marks {
    pub fn new() -> Marks {
        Marks { kind: vec![NONE; C * C], path_w: vec![0.0; N * N], open_w: vec![0.0; N * N], path_core: vec![false; C * C], notes: Vec::new() }
    }
}

fn bilinear(h: &[f32], x: f32, z: f32) -> f32 {
    let x = x.clamp(0.0, (N - 1) as f32 - 1e-3);
    let z = z.clamp(0.0, (N - 1) as f32 - 1e-3);
    let (ix, iz) = (x as usize, z as usize);
    let (u, v) = (x - ix as f32, z - iz as f32);
    h[vi(ix, iz)] * (1.0 - u) * (1.0 - v) + h[vi(ix + 1, iz)] * u * (1.0 - v) + h[vi(ix, iz + 1)] * (1.0 - u) * v + h[vi(ix + 1, iz + 1)] * u * v
}

/// How strongly the plan may change a vertex: 0 outside the region, full a little way in.
pub fn modulation(w: &[f32]) -> Vec<f32> {
    w.iter().map(|&x| (x * 3.0).min(1.0)).collect()
}

/// Turns open areas into gentle floors. `fall` = width (cells) of the blend into the surrounding ground.
pub fn open_areas(h: &mut [f32], areas: &[OpenArea], m: &[f32], fall: f32, open_rise: f32, marks: &mut Marks) {
    let low = gauss(h, N, 4);
    for (i, a) in areas.iter().enumerate() {
        let sdf: Vec<f32> = (0..N * N).map(|k| a.shape.sdf((k / N) as f32, (k % N) as f32)).collect();
        let inside: Vec<usize> = (0..N * N).filter(|&k| sdf[k] <= 0.0).collect();
        if inside.is_empty() {
            marks.notes.push(format!("open area {} ({}) covers no grid point", i, a.name));
            continue;
        }
        let mean_low = inside.iter().map(|&k| low[k]).sum::<f32>() / inside.len() as f32;
        let target = a.height.unwrap_or(mean_low);
        // keep a trace of the natural undulation for free areas, almost none for areas with a set height
        let keep = if a.height.is_some() { 0.05 } else { 0.25 };
        for k in 0..N * N {
            let w = 1.0 - crate::noise::smoothstep(0.0, fall, sdf[k]);
            if w <= 0.0 {
                continue;
            }
            let floor = target + (low[k] - mean_low) * keep;
            let t = w * m[k];
            h[k] += (floor - h[k]) * t;
            marks.open_w[k] = marks.open_w[k].max(w);
        }
        for cx in 0..C {
            for cz in 0..C {
                if a.shape.contains_cell(cx, cz) {
                    marks.kind[ci(cx, cz)] = OPEN;
                }
            }
        }
        // gentle: smooth the steep inside cells until they meet the limit
        relax(h, m, |cx, cz| a.shape.contains_cell(cx, cz), open_rise, 40);
    }
}

/// Local smoothing of the corners of cells `sel` that are steeper than `limit`; vertices with modulation 0 stay.
pub fn relax(h: &mut [f32], m: &[f32], sel: impl Fn(usize, usize) -> bool, limit: f32, iters: usize) -> usize {
    let cells: Vec<(usize, usize)> = (0..C).flat_map(|x| (0..C).map(move |z| (x, z))).filter(|&(x, z)| sel(x, z)).collect();
    let mut bad = 0;
    for _ in 0..iters {
        let steep: Vec<(usize, usize)> = cells.iter().copied().filter(|&(x, z)| cell_rise(h, x, z) > limit).collect();
        bad = steep.len();
        if bad == 0 {
            break;
        }
        let src = h.to_vec();
        for (cx, cz) in steep {
            for (x, z) in [(cx, cz), (cx + 1, cz), (cx, cz + 1), (cx + 1, cz + 1)] {
                let k = vi(x, z);
                if m[k] <= 0.0 {
                    continue;
                }
                let (mut s, mut n) = (0.0, 0.0);
                for dx in -1i32..=1 {
                    for dz in -1i32..=1 {
                        let (px, pz) = (x as i32 + dx, z as i32 + dz);
                        if (0..N as i32).contains(&px) && (0..N as i32).contains(&pz) {
                            s += src[vi(px as usize, pz as usize)];
                            n += 1.0;
                        }
                    }
                }
                h[k] = src[k] + (s / n - src[k]) * m[k];
            }
        }
    }
    bad
}

/// Raises the plan's ridges and returns their blocked membership per vertex (0..1, above 0.45 = blocked).
/// The distance to the polyline is bent by noise (amplitude 0.6 x width, wavelength ~14 cells) so the wall winds
/// like a hand-made one; the crest varies by +-25 % along it. Applied before the paths, so a path cuts a passage.
pub fn ridges(h: &mut [f32], ridges: &[crate::plan::RidgeSpec], m: &[f32], seed: u64) -> Vec<f32> {
    let mut mask = vec![0.0f32; N * N];
    // ridges meet and cross: the higher one wins instead of stacking
    let mut raise = vec![0.0f32; N * N];
    for (ri, r) in ridges.iter().enumerate() {
        let s = crate::noise::Rng::stream(seed, 70 + ri as u64).next_u64();
        let (half, height) = (r.width() * 0.5, r.height());
        let flank = r.width().max(3.0);
        let wob = r.width() * 0.6;
        let reach = half + flank + wob + 1.0;
        let (lo_x, hi_x) = (r.points.iter().map(|p| p[0]).fold(f32::MAX, f32::min), r.points.iter().map(|p| p[0]).fold(f32::MIN, f32::max));
        let (lo_z, hi_z) = (r.points.iter().map(|p| p[1]).fold(f32::MAX, f32::min), r.points.iter().map(|p| p[1]).fold(f32::MIN, f32::max));
        let x0 = (lo_x - reach).floor().max(0.0) as usize;
        let x1 = ((hi_x + reach).ceil() as usize).min(N - 1);
        let z0 = (lo_z - reach).floor().max(0.0) as usize;
        let z1 = ((hi_z + reach).ceil() as usize).min(N - 1);
        for x in x0..=x1 {
            for z in z0..=z1 {
                let (fx, fz) = (x as f32, z as f32);
                let d = r.points.windows(2).map(|w| seg_dist([fx, fz], w[0], w[1]).0).fold(f32::MAX, f32::min);
                let d = (d + wob * crate::noise::fbm(s, fx / 14.0, fz / 14.0, 3, 0.5)).max(0.0);
                if d >= half + flank {
                    continue;
                }
                let k = vi(x, z);
                let crest = height * (1.0 + 0.25 * crate::noise::fbm(s ^ 5, fx / 20.0, fz / 20.0, 2, 0.5));
                let w = 1.0 - crate::noise::smoothstep(half * 0.5, half + flank, d);
                raise[k] = raise[k].max(crest * w * m[k]);
                mask[k] = mask[k].max((1.0 - crate::noise::smoothstep(half * 0.8, half + 1.0, d)) * m[k]);
            }
        }
    }
    for k in 0..N * N {
        h[k] += raise[k];
    }
    mask
}

pub struct PathRun {
    pub points: Vec<[f32; 2]>,
    pub width: f32,
    /// Texture the path as a path (false for corridors through already walkable ground).
    pub textured: bool,
}

/// Grades and flattens paths. Along-path grade is limited to `path_rise * 0.45` per cell, so a cell with its four
/// corners on the flat cross-section stays below `path_rise` even on diagonals.
pub fn paths(h: &mut [f32], runs: &[PathRun], m: &[f32], path_rise: f32, marks: &mut Marks) {
    let grade = path_rise * 0.45;
    let mut best_w = vec![0.0f32; N * N];
    for (pi, r) in runs.iter().enumerate() {
        // centreline samples every half cell
        let mut pts: Vec<[f32; 2]> = Vec::new();
        for w in r.points.windows(2) {
            let l = ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt();
            let n = (l / 0.5).ceil().max(1.0) as usize;
            for i in 0..n {
                let t = i as f32 / n as f32;
                pts.push([w[0][0] + (w[1][0] - w[0][0]) * t, w[0][1] + (w[1][1] - w[0][1]) * t]);
            }
        }
        pts.push(*r.points.last().unwrap());
        let mut prof: Vec<f32> = pts.iter().map(|p| bilinear(h, p[0], p[1])).collect();
        let pinned: Vec<bool> = pts.iter().map(|p| bilinear(m, p[0], p[1]) <= 0.0).collect();
        // smooth along the path (about 4 cells), pinned samples stay
        for _ in 0..3 {
            let src = prof.clone();
            for j in 0..prof.len() {
                if pinned[j] {
                    continue;
                }
                let (a, b) = (j.saturating_sub(8), (j + 8).min(prof.len() - 1));
                prof[j] = src[a..=b].iter().sum::<f32>() / (b - a + 1) as f32;
            }
        }
        let step = grade * 0.5;
        let mut fail = false;
        for _ in 0..4 {
            for j in 1..prof.len() {
                if !pinned[j] {
                    prof[j] = prof[j].clamp(prof[j - 1] - step, prof[j - 1] + step);
                }
            }
            for j in (0..prof.len() - 1).rev() {
                if !pinned[j] {
                    prof[j] = prof[j].clamp(prof[j + 1] - step, prof[j + 1] + step);
                }
            }
        }
        for j in 1..prof.len() {
            if (prof[j] - prof[j - 1]).abs() > step + 0.01 {
                fail = true;
            }
        }
        if fail {
            marks.notes.push(format!("path {pi}: pinned ends (region edge or keep area) are too far apart in height for the grade limit"));
        }
        let half = r.width * 0.5;
        let shoulder = (r.width * 0.75).max(3.0);
        let (lo_x, hi_x) = (pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min), pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max));
        let (lo_z, hi_z) = (pts.iter().map(|p| p[1]).fold(f32::MAX, f32::min), pts.iter().map(|p| p[1]).fold(f32::MIN, f32::max));
        let reach = half + 0.5 + shoulder;
        let x0 = (lo_x - reach).floor().max(0.0) as usize;
        let x1 = ((hi_x + reach).ceil() as usize).min(N - 1);
        let z0 = (lo_z - reach).floor().max(0.0) as usize;
        let z1 = ((hi_z + reach).ceil() as usize).min(N - 1);
        for x in x0..=x1 {
            for z in z0..=z1 {
                let p = [x as f32, z as f32];
                let (mut d, mut val) = (f32::MAX, 0.0);
                for j in 0..pts.len() - 1 {
                    let (dd, t) = seg_dist(p, pts[j], pts[j + 1]);
                    if dd < d {
                        d = dd;
                        val = prof[j] + (prof[j + 1] - prof[j]) * t;
                    }
                }
                let w = 1.0 - crate::noise::smoothstep(half + 0.5, reach, d);
                let k = vi(x, z);
                // applied run by run, so a later path meets the earlier ones at their graded height
                if w > best_w[k] {
                    best_w[k] = w;
                    h[k] += (val - h[k]) * w * m[k];
                }
                if r.textured {
                    marks.path_w[k] = marks.path_w[k].max(w);
                }
            }
        }
        for cx in x0.min(C - 1)..=x1.min(C - 1) {
            for cz in z0.min(C - 1)..=z1.min(C - 1) {
                let c = [cx as f32 + 0.5, cz as f32 + 0.5];
                let d = (0..pts.len() - 1).map(|j| seg_dist(c, pts[j], pts[j + 1]).0).fold(f32::MAX, f32::min);
                if d <= half {
                    marks.kind[ci(cx, cz)] = PATH;
                }
            }
        }
    }
    for cx in 0..C {
        for cz in 0..C {
            let full = [(cx, cz), (cx + 1, cz), (cx, cz + 1), (cx + 1, cz + 1)].iter().all(|&(x, z)| best_w[vi(x, z)] >= 0.999 && m[vi(x, z)] >= 0.999);
            if full {
                marks.path_core[ci(cx, cz)] = true;
            }
        }
    }
}
