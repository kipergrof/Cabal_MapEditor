//! Copy guard: finds areas of a map that are nearly identical to an area of a learned map, at any position, rotation
//! (90 degree steps) or mirroring. Every 8x8-cell walk pattern of the reference maps is indexed; matching patterns of
//! the checked map vote for a (map, transform, offset); a strong vote is verified cell by cell.
use crate::cache::RefGrid;
use crate::extract::N;
use crate::grid::round;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

const P: usize = 8;
/// Patterns seen more often than this in the reference set say nothing about copying (straight edges, corners).
const MAX_OCC: usize = 24;
pub const MIN_VOTES: u32 = 120;
pub const MIN_AGREE: f32 = 0.95;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CopyHit {
    pub map: String,
    /// Area of the checked map and the matching area of the reference map (cells, inclusive).
    pub rect: [u16; 4],
    pub source_rect: [u16; 4],
    /// 0..7: bit 0 swaps x/z, bit 1 mirrors x, bit 2 mirrors z (applied to the checked map).
    pub transform: u8,
    pub cells: u32,
    /// Walk attribute agreement and mean height difference after removing the mean (units).
    pub walk_agree: f32,
    pub height_diff: f32,
}

pub struct Index {
    names: Vec<String>,
    /// (pattern, map, x, z) sorted by pattern.
    entries: Vec<(u64, u16, u8, u8)>,
    grids: Vec<RefGrid>,
}

fn pattern(walk: &[bool], x: usize, z: usize) -> u64 {
    let mut m = 0u64;
    for a in 0..P {
        for b in 0..P {
            if walk[(x + a) * N + z + b] {
                m |= 1 << (a * P + b);
            }
        }
    }
    m
}

fn informative(m: u64) -> bool {
    (8..=56).contains(&m.count_ones())
}

/// Transformed copy of a grid: out[T(x, z)] = in[x, z].
pub fn transform<T: Copy + Default>(g: &[T], k: u8) -> Vec<T> {
    let mut out = vec![T::default(); N * N];
    for x in 0..N {
        for z in 0..N {
            let (tx, tz) = tcell(x, z, k);
            out[tx * N + tz] = g[x * N + z];
        }
    }
    out
}

pub fn tcell(x: usize, z: usize, k: u8) -> (usize, usize) {
    let (mut a, mut b) = if k & 1 == 1 { (z, x) } else { (x, z) };
    if k & 2 == 2 {
        a = N - 1 - a;
    }
    if k & 4 == 4 {
        b = N - 1 - b;
    }
    (a, b)
}

/// Inverse of `tcell`.
pub fn tcell_inv(a: usize, b: usize, k: u8) -> (usize, usize) {
    let (mut a, mut b) = (a, b);
    if k & 2 == 2 {
        a = N - 1 - a;
    }
    if k & 4 == 4 {
        b = N - 1 - b;
    }
    if k & 1 == 1 {
        (b, a)
    } else {
        (a, b)
    }
}

impl Index {
    pub fn build(refs: Vec<(String, RefGrid)>) -> Index {
        let mut entries = Vec::new();
        let mut names = Vec::new();
        let mut grids = Vec::new();
        for (mi, (name, g)) in refs.into_iter().enumerate() {
            for x in 0..=N - P {
                for z in 0..=N - P {
                    let m = pattern(&g.walk, x, z);
                    if informative(m) {
                        entries.push((m, mi as u16, x as u8, z as u8));
                    }
                }
            }
            names.push(name);
            grids.push(g);
        }
        entries.sort_unstable();
        Index { names, entries, grids }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn lookup(&self, m: u64) -> &[(u64, u16, u8, u8)] {
        let lo = self.entries.partition_point(|e| e.0 < m);
        let hi = self.entries.partition_point(|e| e.0 <= m);
        &self.entries[lo..hi]
    }

    /// Copies of the reference maps inside `walk` / `hc`; `skip` = reference map names to ignore (the map itself).
    pub fn check(&self, walk: &[bool], hc: &[f32], skip: &[&str]) -> Vec<CopyHit> {
        let mut hits = Vec::new();
        for k in 0..8u8 {
            let tw = transform(walk, k);
            let th = transform(hc, k);
            let mut votes: HashMap<(u16, i16, i16), (u32, [usize; 4])> = HashMap::new();
            for x in 0..=N - P {
                for z in 0..=N - P {
                    let m = pattern(&tw, x, z);
                    if !informative(m) {
                        continue;
                    }
                    let l = self.lookup(m);
                    if l.is_empty() || l.len() > MAX_OCC {
                        continue;
                    }
                    for &(_, mi, rx, rz) in l {
                        if skip.contains(&self.names[mi as usize].as_str()) {
                            continue;
                        }
                        let e = votes.entry((mi, rx as i16 - x as i16, rz as i16 - z as i16)).or_insert((0, [usize::MAX, usize::MAX, 0, 0]));
                        e.0 += 1;
                        e.1 = [e.1[0].min(x), e.1[1].min(z), e.1[2].max(x + P - 1), e.1[3].max(z + P - 1)];
                    }
                }
            }
            for ((mi, dx, dz), (n, bb)) in votes {
                if n < MIN_VOTES {
                    continue;
                }
                let g = &self.grids[mi as usize];
                let same = |x: usize, z: usize| -> Option<bool> {
                    let (rx, rz) = (x as i32 + dx as i32, z as i32 + dz as i32);
                    (rx >= 0 && rz >= 0 && rx < N as i32 && rz < N as i32).then(|| tw[x * N + z] == g.walk[rx as usize * N + rz as usize])
                };
                // windows at the rim of a copy match partly by chance: trim edge rows / columns below 90 % agreement
                let mut bb = bb;
                loop {
                    let rate = |cells: Vec<(usize, usize)>| -> f32 {
                        let v: Vec<bool> = cells.into_iter().filter_map(|(x, z)| same(x, z)).collect();
                        v.iter().filter(|b| **b).count() as f32 / v.len().max(1) as f32
                    };
                    if bb[2] <= bb[0] + 8 || bb[3] <= bb[1] + 8 {
                        break;
                    }
                    let sides = [
                        rate((bb[1]..=bb[3]).map(|z| (bb[0], z)).collect()),
                        rate((bb[0]..=bb[2]).map(|x| (x, bb[1])).collect()),
                        rate((bb[1]..=bb[3]).map(|z| (bb[2], z)).collect()),
                        rate((bb[0]..=bb[2]).map(|x| (x, bb[3])).collect()),
                    ];
                    let (worst, r) = sides.iter().enumerate().fold((0, 2.0f32), |a, (i, v)| if *v < a.1 { (i, *v) } else { a });
                    if r >= 0.9 {
                        break;
                    }
                    match worst {
                        0 => bb[0] += 1,
                        1 => bb[1] += 1,
                        2 => bb[2] -= 1,
                        _ => bb[3] -= 1,
                    }
                }
                let (mut agree, mut cells) = (0usize, 0usize);
                let (mut hs, mut hr) = (Vec::new(), Vec::new());
                for x in bb[0]..=bb[2] {
                    for z in bb[1]..=bb[3] {
                        let (rx, rz) = (x as i32 + dx as i32, z as i32 + dz as i32);
                        if rx < 0 || rz < 0 || rx >= N as i32 || rz >= N as i32 {
                            continue;
                        }
                        let j = rx as usize * N + rz as usize;
                        cells += 1;
                        agree += (tw[x * N + z] == g.walk[j]) as usize;
                        hs.push(th[x * N + z]);
                        hr.push(g.hc[j]);
                    }
                }
                let ag = agree as f32 / cells.max(1) as f32;
                if ag < MIN_AGREE || cells < 16 * 16 {
                    continue;
                }
                let (ms, mr) = (hs.iter().sum::<f32>() / hs.len() as f32, hr.iter().sum::<f32>() / hr.len() as f32);
                let hd = hs.iter().zip(&hr).map(|(a, b)| ((a - ms) - (b - mr)).abs()).sum::<f32>() / hs.len() as f32;
                let (a0, b0) = tcell_inv(bb[0], bb[1], k);
                let (a1, b1) = tcell_inv(bb[2], bb[3], k);
                hits.push(CopyHit {
                    map: self.names[mi as usize].clone(),
                    rect: [a0.min(a1) as u16, b0.min(b1) as u16, a0.max(a1) as u16, b0.max(b1) as u16],
                    source_rect: [(bb[0] as i32 + dx as i32) as u16, (bb[1] as i32 + dz as i32) as u16, (bb[2] as i32 + dx as i32) as u16, (bb[3] as i32 + dz as i32) as u16],
                    transform: k,
                    cells: cells as u32,
                    walk_agree: round(ag, 3),
                    height_diff: round(hd, 1),
                });
            }
        }
        // keep the largest hit per area: drop hits whose rect lies mostly inside a bigger one
        hits.sort_by(|a, b| b.cells.cmp(&a.cells).then(a.map.cmp(&b.map)));
        let mut out: Vec<CopyHit> = Vec::new();
        for h in hits {
            let inside = out.iter().any(|o| overlap(&h.rect, &o.rect) > 0.7 * area(&h.rect));
            if !inside {
                out.push(h);
            }
        }
        out.truncate(20);
        out
    }
}

fn area(r: &[u16; 4]) -> f32 {
    ((r[2] - r[0] + 1) as f32) * ((r[3] - r[1] + 1) as f32)
}

fn overlap(a: &[u16; 4], b: &[u16; 4]) -> f32 {
    let w = (a[2].min(b[2]) as i32 - a[0].max(b[0]) as i32 + 1).max(0);
    let h = (a[3].min(b[3]) as i32 - a[1].max(b[1]) as i32 + 1).max(0);
    (w * h) as f32
}
