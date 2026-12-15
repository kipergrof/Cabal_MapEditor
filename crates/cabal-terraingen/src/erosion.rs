//! Erosion-like smoothing: particle (droplet) hydraulic erosion carves gullies down slopes and fills hollows; thermal
//! erosion lets over-steep material slide. Both run sequentially from a seeded generator, so they are deterministic.
use crate::grid::*;
use crate::noise::Rng;
use crate::settings::Erosion;

const RADIUS: i32 = 2;

/// Bilinear height and gradient at (x, z) in vertex units; heights in cells (units / 100).
fn sample(h: &[f32], x: f32, z: f32) -> (f32, f32, f32) {
    let (ix, iz) = (x as usize, z as usize);
    let (u, v) = (x - ix as f32, z - iz as f32);
    let (a, b, c, d) = (h[vi(ix, iz)], h[vi(ix + 1, iz)], h[vi(ix, iz + 1)], h[vi(ix + 1, iz + 1)]);
    let gx = (b - a) * (1.0 - v) + (d - c) * v;
    let gz = (c - a) * (1.0 - u) + (d - b) * u;
    (a * (1.0 - u) * (1.0 - v) + b * u * (1.0 - v) + c * (1.0 - u) * v + d * u * v, gx, gz)
}

/// Hydraulic erosion on `h` (units) limited to vertices with `mask`; `per10k` droplets per 10,000 masked vertices.
pub fn hydraulic(h: &mut [f32], mask: &[bool], e: &Erosion, seed: u64) {
    let cells: Vec<usize> = (0..N * N).filter(|&k| mask[k] && k / N < N - 1 && k % N < N - 1).collect();
    if cells.is_empty() || e.droplets == 0 || e.strength <= 0.0 {
        return;
    }
    let n = (e.droplets as usize * cells.len()) / 10_000;
    for v in h.iter_mut() {
        *v /= 100.0;
    }
    // brush weights
    let mut brush = Vec::new();
    let mut wsum = 0.0;
    for dx in -RADIUS..=RADIUS {
        for dz in -RADIUS..=RADIUS {
            let d = ((dx * dx + dz * dz) as f32).sqrt();
            if d <= RADIUS as f32 {
                let w = 1.0 - d / RADIUS as f32 * 0.9;
                brush.push((dx, dz, w));
                wsum += w;
            }
        }
    }
    for b in brush.iter_mut() {
        b.2 /= wsum;
    }
    let (inertia, capacity, min_slope, erode, deposit, evap, gravity) = (0.05f32, 4.0 * e.strength, 0.01f32, 0.3f32, 0.3f32, 0.02f32, 4.0f32);
    let mut rng = Rng::stream(seed, 101);
    for _ in 0..n {
        let start = cells[rng.below(cells.len())];
        let (mut x, mut z) = ((start / N) as f32 + rng.f(), (start % N) as f32 + rng.f());
        let (mut dx, mut dz, mut speed, mut water, mut sed) = (0.0f32, 0.0f32, 1.0f32, 1.0f32, 0.0f32);
        for _ in 0..40 {
            let (ix, iz) = (x as usize, z as usize);
            if ix >= N - 1 || iz >= N - 1 || !mask[vi(ix, iz)] {
                break;
            }
            let (u, v) = (x - ix as f32, z - iz as f32);
            let (hh, gx, gz) = sample(h, x, z);
            dx = dx * inertia - gx * (1.0 - inertia);
            dz = dz * inertia - gz * (1.0 - inertia);
            let l = (dx * dx + dz * dz).sqrt();
            if l < 1e-6 {
                break;
            }
            dx /= l;
            dz /= l;
            let (nx, nz) = (x + dx, z + dz);
            if !(0.0..(N - 1) as f32).contains(&nx) || !(0.0..(N - 1) as f32).contains(&nz) {
                break;
            }
            let (nh, _, _) = sample(h, nx, nz);
            let dh = nh - hh;
            let cap = (-dh).max(min_slope) * speed * water * capacity;
            if sed > cap || dh > 0.0 {
                // deposit on the four corners of the current cell
                let amt = if dh > 0.0 { dh.min(sed) } else { (sed - cap) * deposit };
                sed -= amt;
                h[vi(ix, iz)] += amt * (1.0 - u) * (1.0 - v);
                h[vi(ix + 1, iz)] += amt * u * (1.0 - v);
                h[vi(ix, iz + 1)] += amt * (1.0 - u) * v;
                h[vi(ix + 1, iz + 1)] += amt * u * v;
            } else {
                let amt = ((cap - sed) * erode).min(-dh);
                for &(bx, bz, w) in &brush {
                    let (px, pz) = (ix as i32 + bx, iz as i32 + bz);
                    if px < 0 || pz < 0 || px >= N as i32 || pz >= N as i32 {
                        continue;
                    }
                    let k = vi(px as usize, pz as usize);
                    if !mask[k] {
                        continue;
                    }
                    let take = amt * w;
                    h[k] -= take;
                    sed += take;
                }
            }
            speed = (speed * speed + dh.abs() * gravity).sqrt().min(8.0);
            water *= 1.0 - evap;
            x = nx;
            z = nz;
        }
    }
    for v in h.iter_mut() {
        *v *= 100.0;
    }
}

/// Thermal erosion: where a vertex is more than `talus` above a 4-neighbour, part of the excess slides down.
pub fn thermal(h: &mut [f32], mask: &[bool], e: &Erosion) {
    for _ in 0..e.thermal_passes {
        let src = h.to_vec();
        for x in 0..N {
            for z in 0..N {
                let k = vi(x, z);
                if !mask[k] {
                    continue;
                }
                for (nx, nz) in [(x.wrapping_sub(1), z), (x + 1, z), (x, z.wrapping_sub(1)), (x, z + 1)] {
                    if nx >= N || nz >= N || !mask[vi(nx, nz)] {
                        continue;
                    }
                    let d = src[k] - src[vi(nx, nz)];
                    if d > e.talus {
                        let m = (d - e.talus) * 0.125;
                        h[k] -= m;
                        h[vi(nx, nz)] += m;
                    }
                }
            }
        }
    }
}
