//! "Find similar places": the learned windows closest to an area, by feature distance, refined by comparing the coarse
//! walk / height layout under the 8 rotations and mirrorings.
use crate::areas::{self, Window};
use crate::cache::RefGrid;
use crate::extract::N;
use crate::merged::{nearest_group, MergedProfile};
use serde::{Deserialize, Serialize};

const POOL: usize = 8;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Place {
    pub map: String,
    /// Cell rectangle [x0, z0, x1, z1] (inclusive).
    pub rect: [u16; 4],
    /// 0-100: features (60 %) and layout (40 %, when grids are available).
    pub score: u32,
    pub feature_score: u32,
    pub layout_score: Option<u32>,
    pub group: Option<String>,
}

/// Coarse layout of a rectangle: POOL x POOL blocks of (walk share, mean height).
pub fn layout(walk: &[bool], hc: &[f32], x0: usize, z0: usize, w: usize, h: usize) -> Vec<(f32, f32)> {
    let mut out = vec![(0f32, 0f32); POOL * POOL];
    for a in 0..POOL {
        for b in 0..POOL {
            let (xa, xb) = (x0 + a * w / POOL, x0 + ((a + 1) * w / POOL).max(a * w / POOL + 1));
            let (za, zb) = (z0 + b * h / POOL, z0 + ((b + 1) * h / POOL).max(b * h / POOL + 1));
            let (mut s, mut hs, mut n) = (0f32, 0f32, 0f32);
            for x in xa..xb.min(N) {
                for z in za..zb.min(N) {
                    s += walk[x * N + z] as u8 as f32;
                    hs += hc[x * N + z];
                    n += 1.0;
                }
            }
            out[a * POOL + b] = (s / n.max(1.0), hs / n.max(1.0));
        }
    }
    let mean = out.iter().map(|p| p.1).sum::<f32>() / out.len() as f32;
    out.iter().map(|p| (p.0, p.1 - mean)).collect()
}

/// 0..1 similarity of two layouts, best over the 8 rotations / mirrorings of `b`.
pub fn layout_similarity(a: &[(f32, f32)], b: &[(f32, f32)]) -> f32 {
    let mut best = 0f32;
    for k in 0..8u8 {
        let (mut dw, mut dh) = (0f32, 0f32);
        for x in 0..POOL {
            for z in 0..POOL {
                let (mut p, mut q) = if k & 1 == 1 { (z, x) } else { (x, z) };
                if k & 2 == 2 {
                    p = POOL - 1 - p;
                }
                if k & 4 == 4 {
                    q = POOL - 1 - q;
                }
                let (u, v) = (a[x * POOL + z], b[p * POOL + q]);
                dw += (u.0 - v.0).abs();
                dh += ((u.1 - v.1).abs() / 300.0).min(1.0);
            }
        }
        let n = (POOL * POOL) as f32;
        best = best.max(1.0 - 0.7 * dw / n - 0.3 * dh / n);
    }
    best
}

pub struct Candidate<'a> {
    pub map: &'a str,
    pub windows: &'a [Window],
    pub grid: Option<&'a RefGrid>,
}

/// Best `n` places for the query features (and layout, when given). `skip` = (map, rect) to leave out (the query).
pub fn search(q: &[f32], q_layout: Option<&[(f32, f32)]>, cands: &[Candidate], m: &MergedProfile, n: usize, skip: Option<(&str, [u16; 4])>) -> Vec<Place> {
    let mut all: Vec<(f32, usize, usize)> = Vec::new();
    for (ci, c) in cands.iter().enumerate() {
        for (wi, w) in c.windows.iter().enumerate() {
            if let Some((sm, r)) = skip {
                let overl = sm == c.map && (w.x as i32) <= r[2] as i32 && (w.x + w.size) as i32 > r[0] as i32 && (w.z as i32) <= r[3] as i32 && (w.z + w.size) as i32 > r[1] as i32;
                if overl {
                    continue;
                }
            }
            all.push((areas::distance(q, &w.f, &m.feature_scale), ci, wi));
        }
    }
    all.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    all.truncate((n * 8).max(40));
    let mut out: Vec<Place> = all
        .iter()
        .map(|(d, ci, wi)| {
            let c = &cands[*ci];
            let w = &c.windows[*wi];
            let fs = areas::similarity(*d);
            let ls = match (q_layout, c.grid) {
                (Some(ql), Some(g)) => Some((layout_similarity(ql, &layout(&g.walk, &g.hc, w.x as usize, w.z as usize, w.size as usize, w.size as usize)) * 100.0).round()),
                _ => None,
            };
            let score = match ls {
                Some(l) => 0.6 * fs + 0.4 * l,
                None => fs,
            };
            Place {
                map: c.map.to_string(),
                rect: [w.x, w.z, w.x + w.size - 1, w.z + w.size - 1],
                score: score.round() as u32,
                feature_score: fs as u32,
                layout_score: ls.map(|v| v as u32),
                group: nearest_group(m, &w.f).map(|(g, _)| m.groups[g].name.clone()),
            }
        })
        .collect();
    out.sort_by(|a, b| b.score.cmp(&a.score).then(a.map.cmp(&b.map)));
    // at most two places per map so the list shows variety
    let mut per: std::collections::HashMap<String, usize> = Default::default();
    out.retain(|p| {
        let c = per.entry(p.map.clone()).or_default();
        *c += 1;
        *c <= 2
    });
    out.truncate(n);
    out
}
