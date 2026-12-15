//! Monster spawns relative to terrain and walkable structure (needs the server Data folder).
use crate::extract::{MapData, N};
use crate::grid::{p3, round};
use crate::walknet::{Part, WalkGrids};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SpawnProfile {
    pub spawns: u32,
    /// Rectangle size (cells) p10 / p50 / p90.
    pub rect_cells: [f32; 3],
    /// Share of the rectangle cells that are walkable, in an open area, in a corridor (means over spawns).
    pub walkable: f32,
    pub in_open_area: f32,
    pub in_corridor: f32,
    /// Clearance at the centre (cells) p10 / p50 / p90.
    pub clearance: [f32; 3],
    /// Distance from the centre to the nearest NPC (cells) p10 / p50 / p90.
    pub to_npc: [f32; 3],
    /// Rank correlation of monster level with the distance to the nearest NPC (-1..1; > 0 = stronger farther out).
    pub level_vs_distance: Option<f32>,
    /// Open areas with at least one spawn centre / all open areas.
    pub open_areas_used: f32,
}

fn ranks(v: &[f32]) -> Vec<f32> {
    let mut idx: Vec<usize> = (0..v.len()).collect();
    idx.sort_by(|a, b| v[*a].partial_cmp(&v[*b]).unwrap());
    let mut r = vec![0f32; v.len()];
    let mut i = 0;
    while i < idx.len() {
        let mut j = i;
        while j + 1 < idx.len() && v[idx[j + 1]] == v[idx[i]] {
            j += 1;
        }
        for k in i..=j {
            r[idx[k]] = (i + j) as f32 / 2.0;
        }
        i = j + 1;
    }
    r
}

pub fn spearman(a: &[f32], b: &[f32]) -> f32 {
    let (ra, rb) = (ranks(a), ranks(b));
    let n = a.len() as f32;
    let (ma, mb) = (ra.iter().sum::<f32>() / n, rb.iter().sum::<f32>() / n);
    let (mut c, mut va, mut vb) = (0f32, 0f32, 0f32);
    for k in 0..a.len() {
        c += (ra[k] - ma) * (rb[k] - mb);
        va += (ra[k] - ma).powi(2);
        vb += (rb[k] - mb).powi(2);
    }
    if va <= 0.0 || vb <= 0.0 {
        0.0
    } else {
        c / (va * vb).sqrt()
    }
}

pub fn profile(d: &MapData, w: &WalkGrids) -> Option<SpawnProfile> {
    let s = d.server.as_ref()?;
    if s.spawns.is_empty() {
        return None;
    }
    let (mut sizes, mut wk, mut op, mut co, mut cl, mut tn, mut lv) = (Vec::new(), 0f32, 0f32, 0f32, Vec::new(), Vec::new(), Vec::new());
    let mut used = std::collections::BTreeSet::new();
    for (r, _species, level) in &s.spawns {
        let (x0, z0, x1, z1) = (r[0].max(0), r[1].max(0), r[2].min(N as i32 - 1), r[3].min(N as i32 - 1));
        if x1 < x0 || z1 < z0 {
            continue;
        }
        let (mut n, mut nw, mut no, mut nc) = (0f32, 0f32, 0f32, 0f32);
        for x in x0..=x1 {
            for z in z0..=z1 {
                let i = x as usize * N + z as usize;
                n += 1.0;
                nw += d.walk[i] as u8 as f32;
                no += (w.part[i] == Part::Open) as u8 as f32;
                nc += (w.part[i] == Part::Corridor) as u8 as f32;
            }
        }
        sizes.push(n);
        wk += nw / n;
        op += no / n;
        co += nc / n;
        let (cx, cz) = (((x0 + x1) / 2) as usize, ((z0 + z1) / 2) as usize);
        let ci = cx * N + cz;
        cl.push(w.dist[ci]);
        if w.area[ci] > 0 {
            used.insert(w.area[ci]);
        }
        let dn = s.npcs.iter().map(|(nx, nz)| ((*nx as f32 - cx as f32).powi(2) + (*nz as f32 - cz as f32).powi(2)).sqrt()).fold(f32::MAX, f32::min);
        if dn < f32::MAX {
            tn.push(dn);
            if let Some(l) = level {
                lv.push((*l as f32, dn));
            }
        }
    }
    let k = sizes.len().max(1) as f32;
    let areas = w.area.iter().copied().max().unwrap_or(0).max(1) as f32;
    Some(SpawnProfile {
        spawns: sizes.len() as u32,
        rect_cells: p3(&sizes),
        walkable: round(wk / k, 3),
        in_open_area: round(op / k, 3),
        in_corridor: round(co / k, 3),
        clearance: p3(&cl),
        to_npc: p3(&tn),
        level_vs_distance: if lv.len() >= 8 { Some(round(spearman(&lv.iter().map(|p| p.0).collect::<Vec<_>>(), &lv.iter().map(|p| p.1).collect::<Vec<_>>()), 2)) } else { None },
        open_areas_used: round(used.len() as f32 / areas, 3),
    })
}
