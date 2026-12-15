//! Ground textures by slope, height, landform and path, from the map's own texture table.
//!
//! Layering follows the mesh model (`terrain_mesh`): tile2 is the per-cell base, tile1 an optional detail texture,
//! and one alpha per grid corner (weight of the base) shared by the up to four cells around it. Edges are soft
//! because the higher-priority texture is laid over its neighbours as detail with an opacity that falls off with
//! distance; at each corner only one overlay texture can be faded (the alpha is shared), so where two different
//! overlays meet at a corner that corner shows the base.
use crate::grid::*;
use crate::noise::{fbm, Rng};
use crate::settings::Textures;
use cabal_map::mcl::Mcl;
use cabal_map::terrain_mesh::TerrainLayers;
use serde::Serialize;

/// Roles in overlay priority order (low to high).
pub const FLAT: usize = 0;
pub const SLOPE: usize = 1;
pub const HIGH: usize = 2;
pub const CLIFF: usize = 3;
pub const PATH: usize = 4;
pub const ROLE_NAMES: [&str; 5] = ["flat", "slope", "high", "cliff", "path"];

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Roles {
    /// Texture id per role (index = role); 0 = role unused.
    pub tex: [u8; 5],
    /// How each id was chosen ("map usage", "setting", "fallback").
    pub why: [String; 5],
}

fn usable(m: &Mcl, t: usize) -> bool {
    (1..=255).contains(&t) && t < m.textures.len() && !m.textures[t].is_empty()
}

/// Picks role textures from how the map already uses its table: for each role class of cells (flat walkable, slope,
/// cliff, path = detail textures on walkable flat ground) the texture with the best count x purity score.
pub fn assign_roles(m: &Mcl, h: &[f32], layers: &TerrainLayers, set: &Textures) -> Result<Roles, String> {
    let rise = rises(h);
    let mut n_all = vec![0f64; 256];
    let mut cls = vec![[0f64; 4]; 256]; // flat, slope, cliff, path(detail)
    for k in 0..C * C {
        let t2 = layers.tile2[k] as usize;
        let walk = m.attr[k] & 1 == 0;
        let r = rise[k];
        if t2 != 0 {
            n_all[t2] += 1.0;
            if walk && r < 20.0 {
                cls[t2][0] += 1.0;
            }
            if (45.0..130.0).contains(&r) {
                cls[t2][1] += 1.0;
            }
            if r >= 130.0 || (!walk && r >= 90.0) {
                cls[t2][2] += 1.0;
            }
        }
        let t1 = layers.tile1[k] as usize;
        if t1 != 0 && walk && r < 25.0 {
            cls[t1][3] += 1.0;
            n_all[t1] += 0.25;
        }
    }
    let best = |c: usize, exclude: &[u8]| -> Option<u8> {
        let mut b = (0.0f64, 0u8);
        for t in 1..256usize {
            if !usable(m, t) || exclude.contains(&(t as u8)) || n_all[t] == 0.0 {
                continue;
            }
            let s = cls[t][c] * cls[t][c] / n_all[t];
            if s > b.0 {
                b = (s, t as u8);
            }
        }
        (b.1 != 0).then_some(b.1)
    };
    let first = (1..m.textures.len().min(256)).find(|&t| usable(m, t)).ok_or("the map has no usable ground texture")? as u8;
    let mut r = Roles::default();
    let mut pick = |role: usize, over: Option<u8>, auto: Option<u8>, fb: u8| -> Result<u8, String> {
        let (t, why) = match (over, auto) {
            (Some(t), _) => {
                if !usable(m, t as usize) {
                    return Err(format!("texture {t} for role {} does not exist in the map's table", ROLE_NAMES[role]));
                }
                (t, "setting")
            }
            (None, Some(t)) => (t, "map usage"),
            (None, None) => (fb, "fallback"),
        };
        r.tex[role] = t;
        r.why[role] = why.to_string();
        Ok(t)
    };
    let cliff = pick(CLIFF, set.roles.cliff, best(2, &[]), first)?;
    let flat = pick(FLAT, set.roles.flat, best(0, &[cliff]).or(best(0, &[])), first)?;
    let _slope = pick(SLOPE, set.roles.slope, best(1, &[cliff, flat]), flat)?;
    let _path = pick(PATH, set.roles.path, best(3, &[flat, cliff]).or(best(0, &[flat, cliff])), flat)?;
    match set.roles.high {
        Some(t) => {
            pick(HIGH, Some(t), None, 0)?;
        }
        None => {
            r.tex[HIGH] = 0;
            r.why[HIGH] = "off".into();
        }
    }
    Ok(r)
}

pub struct PaintIn<'a> {
    pub h: &'a [f32],
    pub walk: &'a [bool],
    /// Cells the generator may retexture.
    pub owned: &'a [bool],
    pub path_w: &'a [f32],
    pub base: f32,
    pub cliff_rise: f32,
    pub seed: u64,
}

/// Role per owned cell (`usize::MAX` elsewhere).
pub fn classify(p: &PaintIn, set: &Textures, roles: &Roles) -> Vec<usize> {
    let mut rng = Rng::stream(p.seed, 201);
    let (n1, n2) = (rng.next_u64(), rng.next_u64());
    let mut role = vec![usize::MAX; C * C];
    // slope classes on a lightly blurred rise: texture edges follow landforms, not single steep cells
    let rise = blur(&rises(p.h), C, 1);
    for cx in 0..C {
        for cz in 0..C {
            let k = ci(cx, cz);
            if !p.owned[k] {
                continue;
            }
            let (x, z) = (cx as f32 + 0.5, cz as f32 + 0.5);
            let jitter = set.edge_noise * fbm(n1, x / 4.0, z / 4.0, 3, 0.5);
            let r = rise[k] * (1.0 + 0.35 * jitter);
            let pw = (p.path_w[vi(cx, cz)] + p.path_w[vi(cx + 1, cz)] + p.path_w[vi(cx, cz + 1)] + p.path_w[vi(cx + 1, cz + 1)]) * 0.25;
            let hc = (p.h[vi(cx, cz)] + p.h[vi(cx + 1, cz + 1)]) * 0.5;
            role[k] = if pw >= 0.55 + 0.2 * set.edge_noise * fbm(n2, x / 3.0, z / 3.0, 2, 0.5) {
                PATH
            } else if r >= p.cliff_rise * 0.8 || (!p.walk[k] && r >= set.slope_rise * 1.8) {
                CLIFF
            } else if roles.tex[HIGH] != 0 && hc - p.base >= set.high_above * (1.0 + 0.1 * jitter) {
                HIGH
            } else if r >= set.slope_rise {
                SLOPE
            } else {
                FLAT
            };
        }
    }
    // majority filter: no single-cell speckles
    let src = role.clone();
    for cx in 1..C - 1 {
        for cz in 1..C - 1 {
            let k = ci(cx, cz);
            if src[k] == usize::MAX || src[k] == PATH {
                continue;
            }
            let mut cnt = [0u8; 5];
            for dx in 0..3 {
                for dz in 0..3 {
                    let v = src[ci(cx + dx - 1, cz + dz - 1)];
                    if v < 5 {
                        cnt[v] += 1;
                    }
                }
            }
            let (bi, bn) = cnt.iter().enumerate().max_by_key(|&(i, &n)| (n, i)).map(|(i, &n)| (i, n)).unwrap();
            if cnt[src[k]] <= 2 && bn >= 5 {
                role[k] = bi;
            }
        }
    }
    role
}

/// Writes tile1/tile2/alpha of the owned cells into `lay` (other cells and the corners they need stay as they are).
pub fn paint(lay: &mut TerrainLayers, role: &[usize], roles: &Roles, set: &Textures, owned: &[bool], seed: u64) -> usize {
    let prio_of_tex = |t: u8| -> usize { (0..5).rev().find(|&r| roles.tex[r] == t).unwrap_or(0) };
    // base texture per cell: owned = role texture, else the old base
    let base: Vec<u8> = (0..C * C).map(|k| if owned[k] { roles.tex[role[k]] } else { lay.tile2[k] }).collect();
    let mut n = 0;
    for k in 0..C * C {
        if owned[k] {
            if lay.tile2[k] != base[k] {
                n += 1;
            }
            lay.tile2[k] = base[k];
        }
    }
    if set.blend <= 0.0 {
        for k in 0..C * C {
            if owned[k] {
                lay.tile1[k] = 0;
            }
        }
        return n;
    }
    // influence of every distinct base texture, blurred to the blend width, with noisy edges
    let mut texs: Vec<u8> = base.iter().copied().filter(|&t| t != 0).collect();
    texs.sort();
    texs.dedup();
    // fade over about `blend` cells beyond the seam: wider than one stair step of the cell partition, so it hides it
    let rad = (set.blend.round() as usize).max(1);
    let mut rng = Rng::stream(seed, 202);
    let ns = rng.next_u64();
    let noise: Vec<f32> = (0..N * N).map(|k| set.edge_noise * 0.18 * fbm(ns, (k / N) as f32 / 3.0, (k % N) as f32 / 3.0, 2, 0.5)).collect();
    // per corner: the strongest texture that ranks above the weakest base around the corner
    let mut best_v = vec![0.0f32; N * N];
    let mut overlay = vec![0u8; N * N];
    let mut op = vec![0.0f32; N * N];
    let min_prio: Vec<usize> = (0..N * N)
        .map(|k| {
            let (x, z) = (k / N, k % N);
            [(x.wrapping_sub(1), z.wrapping_sub(1)), (x, z.wrapping_sub(1)), (x.wrapping_sub(1), z), (x, z)].iter().filter(|&&(a, b)| a < C && b < C).map(|&(a, b)| prio_of_tex(base[ci(a, b)])).min().unwrap_or(0)
        })
        .collect();
    for &t in &texs {
        let ind: Vec<f32> = (0..C * C).map(|k| (base[k] == t) as u8 as f32).collect();
        let f = gauss(&ind, C, rad);
        let pt = prio_of_tex(t);
        for x in 0..N {
            for z in 0..N {
                let k = vi(x, z);
                if pt <= min_prio[k] {
                    continue;
                }
                // corner value = mean of the blurred cells around it
                let (mut s, mut c) = (0.0, 0.0);
                for (a, b) in [(x.wrapping_sub(1), z.wrapping_sub(1)), (x, z.wrapping_sub(1)), (x.wrapping_sub(1), z), (x, z)] {
                    if a < C && b < C {
                        s += f[ci(a, b)];
                        c += 1.0;
                    }
                }
                let v = s / c;
                let strength = (v + noise[k]) * 3.0;
                if v > 0.03 && strength > 0.05 && (v > best_v[k] + 1e-4 || ((v - best_v[k]).abs() <= 1e-4 && pt > prio_of_tex(overlay[k]))) {
                    best_v[k] = v;
                    overlay[k] = t;
                    op[k] = strength.min(1.0);
                }
            }
        }
    }
    // per cell: the highest-priority overlay among its corners, if above its own base
    let corners = |cx: usize, cz: usize| [vi(cx, cz), vi(cx + 1, cz), vi(cx, cz + 1), vi(cx + 1, cz + 1)];
    for cx in 0..C {
        for cz in 0..C {
            let k = ci(cx, cz);
            if !owned[k] {
                continue;
            }
            let pb = prio_of_tex(base[k]);
            // the overlay that covers most of the cell
            let mut sums: Vec<(u8, f32)> = Vec::new();
            for g in corners(cx, cz) {
                let t = overlay[g];
                if t != 0 && t != base[k] && prio_of_tex(t) > pb && op[g] > 0.0 {
                    match sums.iter_mut().find(|e| e.0 == t) {
                        Some(e) => e.1 += op[g],
                        None => sums.push((t, op[g])),
                    }
                }
            }
            let best = sums.iter().max_by(|a, b| a.1.total_cmp(&b.1).then(prio_of_tex(a.0).cmp(&prio_of_tex(b.0)))).map(|e| e.0);
            lay.tile1[k] = best.unwrap_or(0);
        }
    }
    // corner alphas (weight of the base): fixed where an untouched detail cell uses the corner
    for x in 0..N {
        for z in 0..N {
            let cells: Vec<usize> = [(x.wrapping_sub(1), z.wrapping_sub(1)), (x, z.wrapping_sub(1)), (x.wrapping_sub(1), z), (x, z)].iter().filter(|&&(a, b)| a < C && b < C).map(|&(a, b)| ci(a, b)).collect();
            if cells.iter().any(|&c| !owned[c] && lay.tile1[c] != 0) || !cells.iter().any(|&c| owned[c]) {
                continue;
            }
            let g = vi(x, z);
            let users: Vec<u8> = cells.iter().filter(|&&c| lay.tile1[c] != 0).map(|&c| lay.tile1[c]).collect();
            lay.alpha[g] = if users.iter().all(|&t| t == overlay[g]) && overlay[g] != 0 { (255.0 * (1.0 - op[g])).round() as u8 } else { 255 };
        }
    }
    n
}
