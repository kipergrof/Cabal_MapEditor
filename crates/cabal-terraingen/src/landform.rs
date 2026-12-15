//! Height synthesis: warped fractal relief, then landform features stamped on top. Heights here are relative to the
//! base level, on the 257x257 vertex grid. Every feature is shaped in domain-warped coordinates so outlines bend like
//! eroded ground instead of forming circles and noise blobs.
use crate::grid::*;
use crate::noise::{fbm, ridged, smoothstep, warp, Rng};
use crate::plan::seg_dist;
use crate::settings::{Range, Settings};

pub struct Context<'a> {
    pub seed: u64,
    pub s: &'a Settings,
    /// Region vertices (generated at all).
    pub region_v: &'a [bool],
    /// Region cells.
    pub region_c: &'a [bool],
    /// 0 at plan elements, 1 beyond `plan_clearance`: landforms fade in with it.
    pub atten: &'a [f32],
    /// Distance (cells) from each vertex to the rim edge (map border or region edge), `f32::MAX` = no rim edge near.
    pub rim_dist: &'a [f32],
    /// Distance (cells) from each vertex to the plan's elements, `f32::MAX` without a plan.
    pub plan_dist: &'a [f32],
    /// The plan has open areas or paths: they are the floors, no extra network.
    pub plan_floors: bool,
}

pub struct Synth {
    pub h: Vec<f32>,
    /// 0..1 membership of raised landforms (rim, massifs, plateaus) at each vertex: above 0.45 the ground is blocked.
    pub rim: Vec<f32>,
    /// Cells inside ravine channels (blocked).
    pub ravine: Vec<bool>,
    pub notes: Vec<String>,
}

fn count(rng: &mut Rng, r: Range, cells: usize) -> usize {
    let n = rng.range(r.min, r.max) * cells as f32 / 10_000.0;
    let whole = n.floor();
    whole as usize + (rng.f() < n - whole) as usize
}

/// Random vertex inside the region (rejection sampling over the region's bounding box).
fn region_point(rng: &mut Rng, cx: &Context, margin: f32) -> Option<(f32, f32)> {
    for _ in 0..200 {
        let (x, z) = (rng.range(margin, 256.0 - margin), rng.range(margin, 256.0 - margin));
        let k = ci((x as usize).min(C - 1), (z as usize).min(C - 1));
        if cx.region_c[k] {
            return Some((x, z));
        }
    }
    None
}

/// Wandering polyline (cells): heading drifts with noise; stops at the region edge.
fn wander(rng: &mut Rng, cx: &Context, len: f32) -> Vec<[f32; 2]> {
    let Some((mut x, mut z)) = region_point(rng, cx, 8.0) else { return Vec::new() };
    let mut a = rng.range(0.0, std::f32::consts::TAU);
    let s = rng.next_u64();
    let mut pts = vec![[x, z]];
    let step = 2.0;
    let mut l = 0.0;
    while l < len {
        a += fbm(s, l / 30.0, 0.0, 2, 0.5) * 0.35;
        x += a.cos() * step;
        z += a.sin() * step;
        l += step;
        if !(2.0..254.0).contains(&x) || !(2.0..254.0).contains(&z) || !cx.region_c[ci(x as usize, z as usize)] {
            break;
        }
        pts.push([x, z]);
    }
    pts
}

/// Min distance from (x, z) to a polyline.
fn poly_dist(pts: &[[f32; 2]], x: f32, z: f32) -> f32 {
    pts.windows(2).map(|w| seg_dist([x, z], w[0], w[1]).0).fold(f32::MAX, f32::min)
}

/// Calls `f(vertex index, x, z)` for the region vertices within `r` cells of the polyline / point bounding box.
fn each_near(cx: &Context, lo: (f32, f32), hi: (f32, f32), r: f32, mut f: impl FnMut(usize, f32, f32)) {
    let x0 = (lo.0 - r).floor().max(0.0) as usize;
    let z0 = (lo.1 - r).floor().max(0.0) as usize;
    let x1 = ((hi.0 + r).ceil() as usize).min(N - 1);
    let z1 = ((hi.1 + r).ceil() as usize).min(N - 1);
    for x in x0..=x1 {
        for z in z0..=z1 {
            let k = vi(x, z);
            if cx.region_v[k] {
                f(k, x as f32, z as f32);
            }
        }
    }
}

fn bbox(pts: &[[f32; 2]]) -> ((f32, f32), (f32, f32)) {
    let lo = (pts.iter().map(|p| p[0]).fold(f32::MAX, f32::min), pts.iter().map(|p| p[1]).fold(f32::MAX, f32::min));
    let hi = (pts.iter().map(|p| p[0]).fold(f32::MIN, f32::max), pts.iter().map(|p| p[1]).fold(f32::MIN, f32::max));
    (lo, hi)
}

pub fn synthesize(cx: &Context) -> Synth {
    let s = cx.s;
    let mut h = vec![0.0f32; N * N];
    let mut rim = vec![0.0f32; N * N];
    let mut ravine = vec![false; C * C];
    let mut notes = Vec::new();
    let region_cells = cx.region_c.iter().filter(|&&b| b).count().max(1);

    // base: floors at a few levels with a gentle undulation, and steep massifs rising between them
    let mut rng = Rng::stream(cx.seed, 1);
    let amp = s.relief.amplitude.lerp(rng.f());
    let scale = s.relief.scale.lerp(rng.f()).max(1.0);
    let spread = s.relief.floor_spread.lerp(rng.f());
    let mshare = s.relief.massif_share.lerp(rng.f());
    let (s1, s2, s3, s4, s5, s6) = (rng.next_u64(), rng.next_u64(), rng.next_u64(), rng.next_u64(), rng.next_u64(), rng.next_u64());
    let mut mfield = vec![0.0f32; N * N];
    for x in 0..N {
        for z in 0..N {
            let k = vi(x, z);
            if !cx.region_v[k] {
                continue;
            }
            let (wx, wz) = warp(s1, x as f32, z as f32, scale * 2.0, s.relief.warp * scale);
            let und = amp * fbm(s2, wx / scale, wz / scale, 4, 0.45);
            let floor = spread * 0.5 * fbm(s3, wx / (scale * 4.0), wz / (scale * 4.0), 2, 0.5);
            h[k] = floor + und * (0.4 + 0.6 * cx.atten[k]);
            mfield[k] = fbm(s4, wx / (scale * 1.4), wz / (scale * 1.4), 4, 0.5);
        }
    }
    if mshare > 0.0 && s.relief.massif_height.max > 0.0 {
        // massifs fill the ground farthest from the floors: threshold = the (1 - share) quantile of a noisy distance
        let dfloor = floor_distance(cx, scale);
        let have_floors = dfloor.iter().any(|&d| d < 1e6);
        let field: Vec<f32> = (0..N * N)
            .map(|k| if have_floors { dfloor[k].min(200.0) + 4.0 * mfield[k] } else { mfield[k] * 20.0 })
            .collect();
        // the share is of the interior: the rim band is raised by the rim anyway
        let interior = |k: usize| cx.region_v[k] && cx.rim_dist[k] > s.rim.width.mid();
        let mut vals: Vec<f32> = (0..N * N).step_by(3).filter(|&k| interior(k)).map(|k| field[k]).collect();
        if vals.is_empty() {
            vals = (0..N * N).step_by(3).filter(|&k| cx.region_v[k]).map(|k| field[k]).collect();
        }
        let t = crate::grid::percentile(&mut vals, 1.0 - mshare);
        for x in 0..N {
            for z in 0..N {
                let k = vi(x, z);
                if !cx.region_v[k] {
                    continue;
                }
                let (fx, fz) = (x as f32, z as f32);
                // flank width 3..8 cells
                let ramp = 5.5 + 2.5 * fbm(s5 ^ 11, fx / 30.0, fz / 30.0, 2, 0.5);
                let m = smoothstep(t - 0.5, t + ramp, field[k]);
                if m <= 0.0 {
                    continue;
                }
                let hh = s.relief.massif_height.lerp((fbm(s5, fx / 50.0, fz / 50.0, 2, 0.5) * 0.5 + 0.5).clamp(0.0, 1.0));
                let (wx, wz) = warp(s6, fx, fz, scale, scale * 0.5);
                let crest = 0.6 + 0.4 * ridged(s6 ^ 3, wx / (scale * 0.9), wz / (scale * 0.9), 3);
                h[k] += hh * m.powf(1.2) * crest * cx.atten[k].max(0.15);
                // designed maps block raised ground, not only steep ground
                rim[k] = rim[k].max(m * cx.atten[k]);
            }
        }
        notes.push(format!("massifs on {:.0}% of the region", mshare * 100.0));
    }

    // hills
    let mut rng = Rng::stream(cx.seed, 2);
    let n = count(&mut rng, s.hills.count, region_cells);
    for _ in 0..n {
        let Some((px, pz)) = region_point(&mut rng, cx, 4.0) else { break };
        let (r, hh, ws) = (s.hills.radius.lerp(rng.f()), s.hills.height.lerp(rng.f()), rng.next_u64());
        each_near(cx, (px, pz), (px, pz), r * 1.5, |k, x, z| {
            let (wx, wz) = warp(ws, x, z, r * 1.2, r * 0.45);
            let d = ((wx - px).powi(2) + (wz - pz).powi(2)).sqrt() / r;
            if d < 1.0 {
                let p = (1.0 - d * d).powi(2);
                h[k] += hh * p * (0.85 + 0.3 * fbm(ws ^ 7, x / 6.0, z / 6.0, 3, 0.5)) * cx.atten[k];
            }
        });
    }
    if n > 0 {
        notes.push(format!("{n} hills"));
    }

    // plateaus with terraced steps
    let mut rng = Rng::stream(cx.seed, 3);
    let n = count(&mut rng, s.plateaus.count, region_cells);
    for _ in 0..n {
        let Some((px, pz)) = region_point(&mut rng, cx, 6.0) else { break };
        let (r, ph, ws) = (s.plateaus.radius.lerp(rng.f()), s.plateaus.height.lerp(rng.f()), rng.next_u64());
        let steps = s.plateaus.steps.lerp(rng.f()).round().max(1.0);
        each_near(cx, (px, pz), (px, pz), r * 1.6, |k, x, z| {
            let (wx, wz) = warp(ws, x, z, r * 0.9, r * 0.5);
            let d = ((wx - px).powi(2) + (wz - pz).powi(2)).sqrt() / r;
            let m = 1.0 - smoothstep(0.3, 1.0, d);
            if m > 0.0 {
                let t = m * steps;
                let tread = t.floor() + smoothstep(0.62, 1.0, t.fract());
                h[k] += ph * (tread / steps) * cx.atten[k];
                rim[k] = rim[k].max(smoothstep(0.0, 0.5, m) * cx.atten[k]);
            }
        });
    }
    if n > 0 {
        notes.push(format!("{n} plateaus"));
    }

    // basins
    let mut rng = Rng::stream(cx.seed, 4);
    let n = count(&mut rng, s.basins.count, region_cells);
    for _ in 0..n {
        let Some((px, pz)) = region_point(&mut rng, cx, 6.0) else { break };
        let (r, dd, ws) = (s.basins.radius.lerp(rng.f()), s.basins.depth.lerp(rng.f()), rng.next_u64());
        each_near(cx, (px, pz), (px, pz), r * 1.5, |k, x, z| {
            let (wx, wz) = warp(ws, x, z, r, r * 0.4);
            let d = ((wx - px).powi(2) + (wz - pz).powi(2)).sqrt() / r;
            h[k] -= dd * (1.0 - smoothstep(0.45, 1.0, d)) * cx.atten[k];
        });
    }

    // valleys: flat floor, soft banks
    let mut rng = Rng::stream(cx.seed, 5);
    let n = count(&mut rng, s.valleys.count, region_cells);
    for _ in 0..n {
        let (w, dd) = (s.valleys.width.lerp(rng.f()), s.valleys.depth.lerp(rng.f()));
        let len = rng.range(60.0, 140.0);
        let pts = wander(&mut rng, cx, len);
        if pts.len() < 3 {
            continue;
        }
        let (lo, hi) = bbox(&pts);
        each_near(cx, lo, hi, w, |k, x, z| {
            let d = poly_dist(&pts, x, z) / (w * 0.5);
            h[k] -= dd * (1.0 - smoothstep(0.35, 1.0, d)) * cx.atten[k];
        });
    }

    // ravines: narrow V cuts, blocked
    let mut rng = Rng::stream(cx.seed, 6);
    let n = count(&mut rng, s.ravines.count, region_cells);
    let mut nr = 0;
    for _ in 0..n {
        let (w, dd) = (s.ravines.width.lerp(rng.f()), s.ravines.depth.lerp(rng.f()));
        let len = rng.range(30.0, 90.0);
        let pts = wander(&mut rng, cx, len);
        if pts.len() < 3 {
            continue;
        }
        nr += 1;
        let (lo, hi) = bbox(&pts);
        each_near(cx, lo, hi, w * 2.0, |k, x, z| {
            let d = poly_dist(&pts, x, z) / (w * 0.5);
            let a = cx.atten[k];
            h[k] -= dd * (1.0 - smoothstep(0.0, 2.0, d)).powf(1.4) * a;
            let (gx, gz) = (x as usize, z as usize);
            if d < 1.0 && a > 0.5 && gx < C && gz < C {
                ravine[ci(gx, gz)] = true;
            }
        });
    }
    if nr > 0 {
        notes.push(format!("{nr} ravines"));
    }

    // cliff lines: sharp steps along warped contours of a slow noise field
    let mut rng = Rng::stream(cx.seed, 7);
    let levels = s.cliffs.levels.lerp(rng.f()).round() as usize;
    if levels > 0 {
        let (cs, ws) = (rng.next_u64(), rng.next_u64());
        let ch = s.cliffs.height.lerp(rng.f());
        let cscale = scale * 2.2;
        let field: Vec<f32> = (0..N * N)
            .map(|k| {
                let (x, z) = ((k / N) as f32, (k % N) as f32);
                let (wx, wz) = warp(ws, x, z, cscale, cscale * 0.6);
                fbm(cs, wx / cscale, wz / cscale, 3, 0.45)
            })
            .collect();
        let thresholds: Vec<f32> = (0..levels).map(|i| -0.3 + 0.6 * (i as f32 + rng.f()) / levels as f32).collect();
        for x in 0..N {
            for z in 0..N {
                let k = vi(x, z);
                if !cx.region_v[k] {
                    continue;
                }
                let gx = field[vi((x + 1).min(N - 1), z)] - field[vi(x.saturating_sub(1), z)];
                let gz = field[vi(x, (z + 1).min(N - 1))] - field[vi(x, z.saturating_sub(1))];
                // transition about 1.5 cells wide whatever the local gradient
                let e = (0.5 * (gx * gx + gz * gz).sqrt() * 0.75).max(1e-4);
                let steps: f32 = thresholds.iter().map(|t| smoothstep(t - e, t + e, field[k])).sum();
                h[k] += ch * steps * cx.atten[k];
            }
        }
        notes.push(format!("{levels} cliff levels"));
    }

    // rim mountains
    let mut rng = Rng::stream(cx.seed, 8);
    let (rs1, rs2, rs3) = (rng.next_u64(), rng.next_u64(), rng.next_u64());
    if s.rim.width.max > 0.0 && s.rim.height.max > 0.0 {
        let rough = s.rim.roughness;
        for x in 0..N {
            for z in 0..N {
                let k = vi(x, z);
                let d = cx.rim_dist[k];
                if !cx.region_v[k] || d >= s.rim.width.max + 1.0 {
                    continue;
                }
                let (fx, fz) = (x as f32, z as f32);
                let w = s.rim.width.lerp((fbm(rs1, fx / 45.0, fz / 45.0, 2, 0.5) * 0.5 + 0.5).clamp(0.0, 1.0)).max(1.0);
                let (wx, wz) = warp(rs3, fx, fz, 20.0, 6.0 * rough);
                let dn = d + fbm(rs3 ^ 5, wx / 9.0, wz / 9.0, 3, 0.5) * w * 0.25 * rough;
                let t = 1.0 - dn / w;
                if t <= 0.0 {
                    continue;
                }
                let hh = s.rim.height.lerp((fbm(rs2, fx / 60.0, fz / 60.0, 2, 0.5) * 0.5 + 0.5).clamp(0.0, 1.0));
                let crest = 1.0 - rough * 0.55 * (1.0 - ridged(rs2 ^ 9, wx / 14.0, wz / 14.0, 4));
                let p = smoothstep(0.0, 0.75, t);
                let a = cx.atten[k].max(0.25);
                h[k] += hh * p * crest * a;
                rim[k] = rim[k].max(p * a);
            }
        }
    }
    Synth { h, rim, ravine, notes }
}

/// Distance (cells) to the floors: the plan's elements, or a generated network of clearings joined by winding
/// corridors (spanning tree plus a few loops). `f32::MAX` where there are none.
fn floor_distance(cx: &Context, scale: f32) -> Vec<f32> {
    let s = cx.s;
    let mut d = vec![f32::MAX; N * N];
    if cx.plan_floors {
        return cx.plan_dist.to_vec();
    }
    let region_cells = cx.region_c.iter().filter(|&&b| b).count().max(1);
    let mut rng = Rng::stream(cx.seed, 9);
    let n = count(&mut rng, s.floors.count, region_cells);
    let mut nodes: Vec<(f32, f32, f32)> = Vec::new();
    let keep_off = s.rim.width.min.max(4.0) + 4.0;
    for _ in 0..n * 30 {
        if nodes.len() >= n {
            break;
        }
        let r = s.floors.radius.lerp(rng.f());
        let Some((x, z)) = region_point(&mut rng, cx, 2.0) else { break };
        if cx.rim_dist[vi(x as usize, z as usize)] < keep_off + r * 0.5 {
            continue;
        }
        if nodes.iter().all(|&(a, b, rr)| ((a - x).powi(2) + (b - z).powi(2)).sqrt() > (r + rr) * 1.2) {
            nodes.push((x, z, r));
        }
    }
    if nodes.is_empty() {
        return d;
    }
    // spanning tree (Prim) plus loops between near neighbours
    let dist = |a: usize, b: usize| ((nodes[a].0 - nodes[b].0).powi(2) + (nodes[a].1 - nodes[b].1).powi(2)).sqrt();
    let mut edges: Vec<(usize, usize)> = Vec::new();
    let mut inside = vec![false; nodes.len()];
    inside[0] = true;
    for _ in 1..nodes.len() {
        let mut best = (f32::MAX, 0, 0);
        for a in 0..nodes.len() {
            for b in 0..nodes.len() {
                if inside[a] && !inside[b] && dist(a, b) < best.0 {
                    best = (dist(a, b), a, b);
                }
            }
        }
        inside[best.2] = true;
        edges.push((best.1, best.2));
    }
    let extra = (nodes.len() as f32 * s.floors.loops).round() as usize;
    let mut cand: Vec<(f32, usize, usize)> = Vec::new();
    for a in 0..nodes.len() {
        for b in a + 1..nodes.len() {
            if !edges.contains(&(a, b)) && !edges.contains(&(b, a)) {
                cand.push((dist(a, b), a, b));
            }
        }
    }
    cand.sort_by(|p, q| p.0.total_cmp(&q.0));
    edges.extend(cand.iter().take(extra).map(|c| (c.1, c.2)));
    let ws = rng.next_u64();
    for (i, &(x, z, r)) in nodes.iter().enumerate() {
        each_near(cx, (x, z), (x, z), r * 1.5 + 8.0, |k, px, pz| {
            let ang = (pz - z).atan2(px - x);
            let rr = r * (1.0 + 0.3 * fbm(ws ^ i as u64, ang.cos() * 1.5 + i as f32 * 7.0, ang.sin() * 1.5, 2, 0.5));
            let dd = ((px - x).powi(2) + (pz - z).powi(2)).sqrt() - rr;
            d[k] = d[k].min(dd.max(0.0));
        });
    }
    for &(a, b) in &edges {
        let w = s.floors.corridor.lerp(rng.f());
        let (p, q) = ((nodes[a].0, nodes[a].1), (nodes[b].0, nodes[b].1));
        let len = ((q.0 - p.0).powi(2) + (q.1 - p.1).powi(2)).sqrt().max(1.0);
        let (nx, nz) = (-(q.1 - p.1) / len, (q.0 - p.0) / len);
        let seed = rng.next_u64();
        let steps = (len / 3.0).ceil() as usize;
        let pts: Vec<[f32; 2]> = (0..=steps)
            .map(|i| {
                let t = i as f32 / steps as f32;
                // lateral wander, zero at both ends
                let off = fbm(seed, t * len / (scale * 1.5), 0.0, 2, 0.5) * len * 0.22 * (t * (1.0 - t) * 4.0);
                [p.0 + (q.0 - p.0) * t + nx * off, p.1 + (q.1 - p.1) * t + nz * off]
            })
            .collect();
        let (lo, hi) = bbox(&pts);
        each_near(cx, lo, hi, w + 8.0, |k, x, z| {
            let dd = poly_dist(&pts, x, z) - w * 0.5;
            d[k] = d[k].min(dd.max(0.0));
        });
    }
    d
}
