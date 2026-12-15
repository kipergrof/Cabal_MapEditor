//! Colour-map shading after generation, with the existing bake's light model (terrain light and terrain shadows).
//!
//! The colour map holds colour x light. Where the ground was generated the old colour belongs to the old terrain
//! (painted tints, old slopes), so it is replaced by one ground colour x new light; the colour is the map's own
//! median on plainly lit walkable ground, scaled so flat ground keeps that tone. Towards untouched terrain (region
//! edge blend, keep areas) the result fades into the bake's relight (old colour x new light / old light).
use crate::grid::*;
use crate::noise::{fbm, Rng};
use cabal_map::dxt;
use cabal_map::edit::Rect;
use cabal_map::mcl::{Mcl, ATTR_BLOCKED};
use cabal_map::surface::Surface;
use cabal_map_bake::apply::{self, Job, Mode, RelightLimits, Scope};
use cabal_map_bake::{BakeParams, Control, StaticModels};

fn median(mut v: Vec<u8>) -> u8 {
    if v.is_empty() {
        return 128;
    }
    v.sort_unstable();
    v[v.len() / 2]
}

/// Re-lights `after` inside `rect`. `weights` = generator vertex weights (1 = fully generated, 0 = untouched).
/// `colour_from`: map whose colour style is used (a donor, when `before` is a new map); default `before`.
pub fn shade(before: &Mcl, after: &mut Mcl, rect: Rect, weights: &[f32], seed: u64, colour_from: Option<&Mcl>) -> Result<String, String> {
    let mut params = BakeParams::default();
    if let Some(s) = BakeParams::sun_from_mcl(after) {
        params.sun = s;
    }
    params.object_shadows = false;
    let job = Job { mode: Mode::Relight, scope: Scope::Cells(rect), params, before, before_objects: false, history: &[], unlit: None, limits: RelightLimits::default() };
    let prep = apply::prepare(&job, after, &StaticModels::default(), &Control::default()).map_err(|e| e.0)?;
    let Some(prep) = prep else { return Ok("shading: nothing in scope".into()) };
    let old = prep.old.as_ref().ok_or("relight without old light")?;
    let tr = prep.rect;
    // colour source and its own light (one extra terrain-light bake of the donor)
    let donor_light;
    let (cs, cl, crect) = match colour_from {
        Some(d) => {
            let mut p = job.params.clone();
            if let Some(sd) = BakeParams::sun_from_mcl(d) {
                p.sun = sd;
            }
            let j2 = Job { mode: Mode::Relight, scope: Scope::Whole, params: p, before: d, before_objects: false, history: &[], unlit: None, limits: RelightLimits::default() };
            let p2 = apply::prepare(&j2, d, &StaticModels::default(), &Control::default()).map_err(|e| e.0)?.ok_or("donor light: nothing in scope")?;
            donor_light = p2.new;
            (d, &donor_light, donor_light.rect)
        }
        None => (before, old, tr),
    };
    let cw: Vec<f32> = (0..C * C).map(|k| (weights[vi(k / C, k % C)] + weights[vi(k / C + 1, k % C)] + weights[vi(k / C, k % C + 1)] + weights[vi(k / C + 1, k % C + 1)]) * 0.25).collect();
    // ground colour per landform class, taken from the map itself with its old light divided out
    let hb = Surface::of(cs).h;
    let ha = Surface::of(after).h;
    let class = |m: &Mcl, h: &[f32], cx: usize, cz: usize| -> usize {
        let r = cell_rise(h, cx, cz);
        let walk = m.attr[ci(cx, cz)] & ATTR_BLOCKED == 0;
        if walk && r < 20.0 { 0 } else if walk { 1 } else if r < 60.0 { 2 } else { 3 }
    };
    let images: Vec<Option<dxt::Image>> = (0..64).map(|j| dxt::decode_dxt1(&cs.color_maps[j]).ok()).collect();
    let inside = |tx: usize, tz: usize| (crect.x0..crect.x1).contains(&tx) && (crect.z0..crect.z1).contains(&tz);
    let in_new = |tx: usize, tz: usize| (tr.x0..tr.x1).contains(&tx) && (tr.z0..tr.z1).contains(&tz);
    let (mut lold, mut lnew) = (Vec::new(), Vec::new());
    for cx in (0..C).step_by(2) {
        for cz in (0..C).step_by(2) {
            let (tx, tz) = (cx * 8 + 4, cz * 8 + 4);
            if inside(tx, tz) && class(cs, &hb, cx, cz) == 0 {
                lold.push(cl.get(tx, tz));
            }
            if in_new(tx, tz) && cw[ci(cx, cz)] > 0.5 && cell_rise(&ha, cx, cz) < 15.0 {
                lnew.push(prep.new.get(tx, tz));
            }
        }
    }
    let med = |mut v: Vec<f32>, d: f32| -> f32 {
        v.sort_by(|a, b| a.total_cmp(b));
        v.get(v.len() / 2).copied().unwrap_or(d).max(1.0)
    };
    let (oref, nref) = (med(lold, 200.0), med(lnew, 200.0));
    let mut samples: Vec<[Vec<u8>; 3]> = (0..4).map(|_| [Vec::new(), Vec::new(), Vec::new()]).collect();
    for cx in 0..C {
        for cz in 0..C {
            let (tx, tz) = (cx * 8 + 4, cz * 8 + 4);
            let Some(img) = &images[cx / 32 * 8 + cz / 32] else { continue };
            if !inside(tx, tz) {
                continue;
            }
            let f = oref / cl.get(tx, tz).max(1.0);
            let p = img.get(cx % 32 * 8 + 4, cz % 32 * 8 + 4);
            let c = class(cs, &hb, cx, cz);
            for k in 0..3 {
                samples[c][k].push((p[k] as f32 * f).round().clamp(0.0, 255.0) as u8);
            }
        }
    }
    let all: [u8; 3] = [0, 1, 2].map(|k| median(samples.iter().flat_map(|s| s[k].iter().copied()).collect()));
    let colours: Vec<[f32; 3]> = samples.iter().map(|s| if s[0].len() < 50 { all.map(|v| v as f32) } else { [0, 1, 2].map(|k| median(s[k].clone()) as f32) }).collect();
    // per-cell colour of the new ground, blurred so class changes do not show as edges
    let mut chan: Vec<Vec<f32>> = (0..3).map(|k| (0..C * C).map(|c| colours[class(after, &ha, c / C, c % C)][k]).collect()).collect();
    for c in chan.iter_mut() {
        *c = gauss(c, C, 2);
    }
    let colour = all;
    let ns = Rng::stream(seed, 301).next_u64();
    let mut changed = 0usize;
    for bx in tr.x0 / 256..=(tr.x1 - 1) / 256 {
        for bz in tr.z0 / 256..=(tr.z1 - 1) / 256 {
            let j = bx * 8 + bz;
            let Ok(mut img) = dxt::decode_dxt1(&after.color_maps[j]) else { continue };
            let (x0, x1) = (tr.x0.max(bx * 256), tr.x1.min(bx * 256 + 256));
            let (z0, z1) = (tr.z0.max(bz * 256), tr.z1.min(bz * 256 + 256));
            let mut dirty = false;
            for z in z0..z1 {
                for x in x0..x1 {
                    let (n, o) = (prep.new.get(x, z), old.get(x, z));
                    let w = cw[ci(x / 8, z / 8)];
                    let cur = img.get(x - bx * 256, z - bz * 256);
                    let f = (n / o.max(1.0)).min(prep.limits.max_gain);
                    let relit = cur.map(|c| c as f32 * f);
                    // slow, faint tint variation so large floors are not one flat colour
                    let tint = 1.0 + 0.05 * fbm(ns, x as f32 / 160.0, z as f32 / 160.0, 3, 0.5);
                    let (cx, cz) = ((x / 8).min(C - 1), (z / 8).min(C - 1));
                    let fresh = [0, 1, 2].map(|k| chan[k][ci(cx, cz)] * n / nref * tint);
                    let px = [0, 1, 2].map(|k| (relit[k] + (fresh[k] - relit[k]) * w).round().clamp(0.0, 255.0) as u8);
                    if px != cur {
                        img.set(x - bx * 256, z - bz * 256, px);
                        changed += 1;
                        dirty = true;
                    }
                }
            }
            if dirty {
                dxt::encode_region(&mut after.color_maps[j], &img, x0 - bx * 256, z0 - bz * 256, x1 - bx * 256, z1 - bz * 256);
            }
        }
    }
    let cl: Vec<[u8; 3]> = colours.iter().map(|c| c.map(|v| v as u8)).collect();
    Ok(format!("shading: {} of {} texels changed, ground colour flat/walk/blocked/steep {:?} (median {:?}) at light {:.0}, bake {:.1} s", changed, tr.w() * tr.h(), cl, colour, nref, prep.seconds))
}
