//! Terrain measurements of an existing map: the numbers the presets are chosen from (`cabal-map terrain-gen --survey`)
//! and the same quantities the settings use (heights and rises in world units, widths in cells).
use crate::grid::*;
use cabal_map::mcl::Mcl;
use cabal_map::surface::Surface;
use cabal_map::terrain_mesh::extract_layers;
use serde::Serialize;

#[derive(Clone, Debug, Default, Serialize)]
pub struct MapStats {
    pub name: String,
    /// Cells with a ground face.
    pub ground_cells: usize,
    /// Walkable share of the ground cells.
    pub walk_share: f32,
    /// Visual height of walkable cells: p5, p50, p95.
    pub walk_height: [f32; 3],
    /// Rise (corner height range per cell) of walkable cells: p50, p90, p99, p99.9.
    pub walk_rise: [f32; 4],
    /// Rise of blocked ground cells: p50, p90.
    pub blocked_rise: [f32; 2],
    /// Height of blocked ground cells above the walkable median: p50, p90, p99.
    pub blocked_relief: [f32; 3],
    /// Cells from the map edge to the first walkable cell, over every edge row/column that has walkable cells: p10, p50, p90.
    pub rim_width: [f32; 3],
    /// Width (cells) of walkable corridors at their centre line (2 x distance to blocked, local maxima below 40 cells): p25, p50, p75.
    pub corridor_width: [f32; 3],
    /// Distance (cells) of blocked ground cells to the nearest walkable cell: p50, p90 (how deep mountain bands are).
    pub blocked_depth: [f32; 2],
    /// Share of ground cells by rise: < 10, 10..50, 50..150, >= 150 units.
    pub rise_share: [f32; 4],
    /// Lag (cells) at which the height autocorrelation falls below 0.5: the size of the main landforms.
    pub relief_length: f32,
    /// Height range of all ground cells: p1, p99.
    pub height_range: [f32; 2],
    /// Mean colour of the most used base texture (smallest decoded mip), as a biome hint.
    pub base_colour: [u8; 3],
    /// Textures by use: (id, share of ground cells as base, mean rise, walkable share).
    pub textures: Vec<(usize, f32, f32, f32)>,
}

pub fn survey(name: &str, m: &Mcl) -> MapStats {
    let h = Surface::of(m).h;
    let ex = extract_layers(m);
    let ground: Vec<bool> = (0..C * C).map(|k| ex.layers.tile2[k] != 0 || ex.layers.tile1[k] != 0).collect();
    let walk: Vec<bool> = (0..C * C).map(|k| ground[k] && m.attr[k] & 1 == 0).collect();
    let rise = rises(&h);
    let cell_h = |k: usize| {
        let (x, z) = (k / C, k % C);
        (h[vi(x, z)] + h[vi(x + 1, z)] + h[vi(x, z + 1)] + h[vi(x + 1, z + 1)]) * 0.25
    };
    let mut s = MapStats { name: name.to_string(), ..Default::default() };
    s.ground_cells = ground.iter().filter(|&&g| g).count();
    if s.ground_cells == 0 {
        return s;
    }
    let nwalk = walk.iter().filter(|&&w| w).count();
    s.walk_share = nwalk as f32 / s.ground_cells as f32;
    let mut wh: Vec<f32> = (0..C * C).filter(|&k| walk[k]).map(cell_h).collect();
    let mut wr: Vec<f32> = (0..C * C).filter(|&k| walk[k]).map(|k| rise[k]).collect();
    let mut br: Vec<f32> = (0..C * C).filter(|&k| ground[k] && !walk[k]).map(|k| rise[k]).collect();
    s.walk_height = [percentile(&mut wh, 0.05), percentile(&mut wh, 0.5), percentile(&mut wh, 0.95)];
    s.walk_rise = [percentile(&mut wr, 0.5), percentile(&mut wr, 0.9), percentile(&mut wr, 0.99), percentile(&mut wr, 0.999)];
    s.blocked_rise = [percentile(&mut br, 0.5), percentile(&mut br, 0.9)];
    let med = s.walk_height[1];
    let mut rel: Vec<f32> = (0..C * C).filter(|&k| ground[k] && !walk[k]).map(|k| cell_h(k) - med).collect();
    s.blocked_relief = [percentile(&mut rel, 0.5), percentile(&mut rel, 0.9), percentile(&mut rel, 0.99)];
    let mut all: Vec<f32> = (0..C * C).filter(|&k| ground[k]).map(cell_h).collect();
    s.height_range = [percentile(&mut all, 0.01), percentile(&mut all, 0.99)];
    // rim: first walkable cell from each edge
    let mut rw = Vec::new();
    for a in 0..C {
        let lines: [Box<dyn Fn(usize) -> usize>; 4] = [Box::new(move |b| ci(b, a)), Box::new(move |b| ci(C - 1 - b, a)), Box::new(move |b| ci(a, b)), Box::new(move |b| ci(a, C - 1 - b))];
        for f in &lines {
            if let Some(b) = (0..C).find(|&b| walk[f(b)]) {
                rw.push(b as f32);
            }
        }
    }
    s.rim_width = [percentile(&mut rw, 0.1), percentile(&mut rw, 0.5), percentile(&mut rw, 0.9)];
    // corridors: local maxima of the distance to blocked cells
    let blocked: Vec<bool> = walk.iter().map(|w| !w).collect();
    let d = distance(&blocked, C);
    let mut cw = Vec::new();
    for x in 1..C - 1 {
        for z in 1..C - 1 {
            let k = ci(x, z);
            if !walk[k] || d[k] > 20.0 {
                continue;
            }
            let ridge_x = d[k] >= d[ci(x - 1, z)] && d[k] >= d[ci(x + 1, z)];
            let ridge_z = d[k] >= d[ci(x, z - 1)] && d[k] >= d[ci(x, z + 1)];
            if ridge_x || ridge_z {
                cw.push(2.0 * d[k] - 1.0);
            }
        }
    }
    s.corridor_width = [percentile(&mut cw, 0.25), percentile(&mut cw, 0.5), percentile(&mut cw, 0.75)];
    let dw = distance(&walk, C);
    let mut bd: Vec<f32> = (0..C * C).filter(|&k| ground[k] && !walk[k] && dw[k] < 1e9).map(|k| dw[k]).collect();
    s.blocked_depth = [percentile(&mut bd, 0.5), percentile(&mut bd, 0.9)];
    let mut rs = [0usize; 4];
    for k in 0..C * C {
        if ground[k] {
            let r = rise[k];
            rs[if r < 10.0 { 0 } else if r < 50.0 { 1 } else if r < 150.0 { 2 } else { 3 }] += 1;
        }
    }
    s.rise_share = rs.map(|n| n as f32 / s.ground_cells as f32);
    s.relief_length = autocorr_length(&h, &ground);
    // textures
    let mut use_n = vec![0usize; 256];
    let mut use_r = vec![0.0f64; 256];
    let mut use_w = vec![0usize; 256];
    for k in 0..C * C {
        let t = ex.layers.tile2[k] as usize;
        if t != 0 {
            use_n[t] += 1;
            use_r[t] += rise[k] as f64;
            use_w[t] += walk[k] as usize;
        }
    }
    let mut ids: Vec<usize> = (1..256).filter(|&t| use_n[t] > 0).collect();
    ids.sort_by_key(|&t| std::cmp::Reverse(use_n[t]));
    s.textures = ids.iter().take(8).map(|&t| (t, use_n[t] as f32 / s.ground_cells as f32, (use_r[t] / use_n[t] as f64) as f32, use_w[t] as f32 / use_n[t] as f32)).collect();
    if let Some(&t) = ids.first() {
        s.base_colour = texture_colour(m, t).unwrap_or([0; 3]);
    }
    s
}

/// Mean colour of a texture (smallest mip level that decodes).
pub fn texture_colour(m: &Mcl, t: usize) -> Option<[u8; 3]> {
    let img = cabal_map::dxt::decode_dxt1(m.textures.get(t)?).ok()?;
    let n = (img.w * img.h).max(1) as u64;
    let mut c = [0u64; 3];
    for p in img.rgb.chunks_exact(3) {
        for k in 0..3 {
            c[k] += p[k] as u64;
        }
    }
    Some([(c[0] / n) as u8, (c[1] / n) as u8, (c[2] / n) as u8])
}

fn autocorr_length(h: &[f32], ground: &[bool]) -> f32 {
    let gv = cells_to_vertices(ground);
    let pts: Vec<usize> = (0..N * N).filter(|&k| gv[k]).collect();
    if pts.len() < 1000 {
        return 0.0;
    }
    let mean = pts.iter().map(|&k| h[k] as f64).sum::<f64>() / pts.len() as f64;
    let var = pts.iter().map(|&k| (h[k] as f64 - mean).powi(2)).sum::<f64>() / pts.len() as f64;
    if var < 1.0 {
        return 0.0;
    }
    for lag in 1..128usize {
        let (mut s, mut n) = (0.0f64, 0usize);
        for &k in pts.iter().step_by(3) {
            let (x, z) = (k / N, k % N);
            for (nx, nz) in [(x + lag, z), (x, z + lag)] {
                if nx < N && nz < N && gv[vi(nx, nz)] {
                    s += (h[k] as f64 - mean) * (h[vi(nx, nz)] as f64 - mean);
                    n += 1;
                }
            }
        }
        if n > 0 && s / n as f64 / var < 0.5 {
            return lag as f32;
        }
    }
    128.0
}

/// One summary line.
pub fn line(s: &MapStats) -> String {
    format!(
        "{:<14} walk {:>4.0}% h {:>6.0}/{:>6.0}/{:>6.0} rise50/90/99/999 {:>4.0}/{:>4.0}/{:>4.0}/{:>4.0} blk rise {:>4.0}/{:>4.0} relief {:>5.0}/{:>5.0}/{:>5.0} rim {:>3.0}/{:>3.0}/{:>3.0} depth {:>3.0}/{:>3.0} corr {:>3.0}/{:>3.0}/{:>3.0} share {:.2}/{:.2}/{:.2}/{:.2} len {:>3.0} col {:?}",
        s.name,
        s.walk_share * 100.0,
        s.walk_height[0],
        s.walk_height[1],
        s.walk_height[2],
        s.walk_rise[0],
        s.walk_rise[1],
        s.walk_rise[2],
        s.walk_rise[3],
        s.blocked_rise[0],
        s.blocked_rise[1],
        s.blocked_relief[0],
        s.blocked_relief[1],
        s.blocked_relief[2],
        s.rim_width[0],
        s.rim_width[1],
        s.rim_width[2],
        s.blocked_depth[0],
        s.blocked_depth[1],
        s.corridor_width[0],
        s.corridor_width[1],
        s.corridor_width[2],
        s.rise_share[0],
        s.rise_share[1],
        s.rise_share[2],
        s.rise_share[3],
        s.relief_length,
        s.base_colour
    )
}
