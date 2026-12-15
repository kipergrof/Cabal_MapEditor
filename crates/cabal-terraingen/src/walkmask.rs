//! Walkability from the generated ground, and the connectivity repair: required points that end up in different
//! walkable regions get a graded corridor along the cheapest route (Dijkstra over slope cost).
use crate::grid::*;
use crate::settings::Walk;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

pub struct Inputs<'a> {
    pub h: &'a [f32],
    /// Cells the generator owns (others keep their old attribute).
    pub owned: &'a [bool],
    pub old_walk: &'a [bool],
    pub rim: &'a [f32],
    pub ravine: &'a [bool],
    /// Plan cells (open areas, paths, corridors): walkable whatever the slope.
    pub forced: &'a [bool],
    pub walk: &'a Walk,
    /// The plan defines the walkable layout: generated pockets without a plan cell are blocked whatever their size.
    pub plan_only: bool,
}

pub fn in_border(cx: usize, cz: usize, border: usize) -> bool {
    cx < border || cz < border || cx >= C - border || cz >= C - border
}

/// Walkable cells of the whole map.
pub fn walkable(i: &Inputs) -> Vec<bool> {
    let w = i.walk;
    let mut cand = vec![false; C * C];
    for cx in 0..C {
        for cz in 0..C {
            let k = ci(cx, cz);
            if !i.owned[k] {
                continue;
            }
            let r = cell_rise(i.h, cx, cz);
            let rim = (i.rim[vi(cx, cz)] + i.rim[vi(cx + 1, cz)] + i.rim[vi(cx, cz + 1)] + i.rim[vi(cx + 1, cz + 1)]) * 0.25;
            cand[k] = r <= w.max_rise && rim < 0.45 && !i.ravine[k];
        }
    }
    // closing then opening by one cell: designed maps have clean walkable shapes, not slope speckle
    let soft: Vec<bool> = (0..C * C).map(|k| i.owned[k] && cell_rise(i.h, k / C, k % C) < w.cliff_rise * 0.8 && !i.ravine[k]).collect();
    let closed: Vec<bool> = {
        let d = morph(&cand, true);
        let e = morph(&d, false);
        (0..C * C).map(|k| cand[k] || (e[k] && soft[k])).collect()
    };
    let opened = morph(&morph(&closed, false), true);
    let mut cand: Vec<bool> = (0..C * C).map(|k| opened[k] && closed[k]).collect();
    // majority smoothing of the outline (never onto cliffs)
    for _ in 0..2 {
        let src = cand.clone();
        for x in 1..C - 1 {
            for z in 1..C - 1 {
                let k = ci(x, z);
                if !i.owned[k] {
                    continue;
                }
                let n = (0..9).filter(|&j| src[ci(x + j / 3 - 1, z + j % 3 - 1)]).count();
                if n >= 6 && soft[k] {
                    cand[k] = true;
                } else if n <= 3 {
                    cand[k] = false;
                }
            }
        }
    }
    // blocked holes of a few cells inside walkable ground are filled when not cliffs
    let holes: Vec<bool> = (0..C * C).map(|k| i.owned[k] && !cand[k]).collect();
    let (hl, hs) = components(&holes);
    for k in 0..C * C {
        if holes[k] && hs[hl[k] as usize] <= 24 && soft[k] {
            cand[k] = true;
        }
    }
    let mut out: Vec<bool> = (0..C * C).map(|k| if i.owned[k] { cand[k] } else { i.old_walk[k] }).collect();
    for k in 0..C * C {
        if i.owned[k] && i.forced[k] {
            out[k] = true;
        }
        // cliffs are blocked even inside the plan's shoulders, never on its own cells
        if i.owned[k] && !i.forced[k] && cell_rise(i.h, k / C, k % C) >= w.cliff_rise {
            out[k] = false;
        }
    }
    // small pockets that hold no plan cell and are not attached to untouched walkable ground
    let (lab, sizes) = components(&out);
    let mut keep = vec![false; sizes.len()];
    for k in 0..C * C {
        if out[k] && (i.forced[k] || !i.owned[k]) {
            keep[lab[k] as usize] = true;
        }
    }
    for (id, &n) in sizes.iter().enumerate() {
        if n >= w.min_area && !i.plan_only {
            keep[id] = true;
        }
    }
    for k in 0..C * C {
        if out[k] && i.owned[k] && !keep[lab[k] as usize] {
            out[k] = false;
        }
        if i.owned[k] && in_border(k / C, k % C, w.border) {
            out[k] = false;
        }
    }
    out
}

/// Cheapest 8-connected cell route from any `from` cell to `goal` that avoids `forbidden` cells. Cost per step:
/// distance x (1 + rise / 40), extra for rims and ravines, 0.3 x distance on already walkable cells.
pub fn route(h: &[f32], walk: &[bool], rim: &[f32], ravine: &[bool], forbidden: &[bool], from: &[usize], goal: usize) -> Option<Vec<usize>> {
    let mut dist = vec![u32::MAX; C * C];
    let mut prev = vec![u32::MAX; C * C];
    let mut heap = BinaryHeap::new();
    for &s in from {
        dist[s] = 0;
        heap.push(Reverse((0u32, s)));
    }
    let cost = |k: usize| -> f32 {
        let (x, z) = (k / C, k % C);
        if walk[k] {
            return 0.3;
        }
        let r = cell_rise(h, x, z);
        1.0 + r / 40.0 + if rim[vi(x, z)] > 0.45 { 8.0 } else { 0.0 } + if ravine[k] { 30.0 } else { 0.0 }
    };
    while let Some(Reverse((d, k))) = heap.pop() {
        if d > dist[k] {
            continue;
        }
        if k == goal {
            let mut out = vec![k];
            let mut c = k;
            while prev[c] != u32::MAX {
                c = prev[c] as usize;
                out.push(c);
            }
            out.reverse();
            return Some(out);
        }
        let (x, z) = ((k / C) as i32, (k % C) as i32);
        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let (nx, nz) = (x + dx, z + dz);
            if nx < 0 || nz < 0 || nx >= C as i32 || nz >= C as i32 {
                continue;
            }
            let n = ci(nx as usize, nz as usize);
            if forbidden[n] {
                continue;
            }
            let step = if dx != 0 && dz != 0 { 1.414 } else { 1.0 };
            let nd = d.saturating_add((cost(n) * step * 100.0) as u32);
            if nd < dist[n] {
                dist[n] = nd;
                prev[n] = k as u32;
                heap.push(Reverse((nd, n)));
            }
        }
    }
    None
}

/// Cell route -> smooth polyline (cells): every 4th cell, then two Chaikin passes, so corridors do not zig-zag.
pub fn smooth_route(cells: &[usize]) -> Vec<[f32; 2]> {
    let mut pts: Vec<[f32; 2]> = cells.iter().step_by(4).map(|&k| [(k / C) as f32 + 0.5, (k % C) as f32 + 0.5]).collect();
    let last = cells[cells.len() - 1];
    let end = [(last / C) as f32 + 0.5, (last % C) as f32 + 0.5];
    if pts.last() != Some(&end) {
        pts.push(end);
    }
    for _ in 0..2 {
        if pts.len() < 3 {
            break;
        }
        let mut q = vec![pts[0]];
        for w in pts.windows(2) {
            q.push([w[0][0] * 0.75 + w[1][0] * 0.25, w[0][1] * 0.75 + w[1][1] * 0.25]);
            q.push([w[0][0] * 0.25 + w[1][0] * 0.75, w[0][1] * 0.25 + w[1][1] * 0.75]);
        }
        q.push(*pts.last().unwrap());
        pts = q;
    }
    pts
}

/// One step of 4-neighbour dilation (`grow`) or erosion of a cell mask; outside the map counts as the cell itself.
fn morph(m: &[bool], grow: bool) -> Vec<bool> {
    (0..C * C)
        .map(|k| {
            let (x, z) = (k / C, k % C);
            let nb = [(x.wrapping_sub(1), z), (x + 1, z), (x, z.wrapping_sub(1)), (x, z + 1)];
            let vals = nb.iter().filter(|&&(a, b)| a < C && b < C).map(|&(a, b)| m[ci(a, b)]);
            if grow { m[k] || vals.clone().any(|v| v) } else { m[k] && vals.clone().all(|v| v) }
        })
        .collect()
}
