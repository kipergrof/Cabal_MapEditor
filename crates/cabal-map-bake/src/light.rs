//! Light model and the bake itself.
//!
//! Calibrated on original lightmaps (see docs/lightmap-bake.md): `L = ambient + diffuse * max(0, N.-sun) * lit`, where N
//! is the bilinear vertex normal of the height grid and `lit` the (soft) visibility of the sun, 0 in shadow.
use crate::bvh::{Bvh, Tri, NO_ALPHA};
use crate::model::Instance;
use cabal_map::mcl::{Mcl, A_DIM, CELL, H_DIM};
use cabal_map::place::{client_height_with, place_point};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Colour-map texels per side of the whole map and per cell.
pub const TEXELS: usize = A_DIM * 8;
pub const TEXEL: f32 = CELL / 8.0;

#[derive(Clone, Debug, PartialEq)]
pub struct BakeParams {
    /// Direction the light travels (like `D3DLIGHT9.direction`), need not be normalised.
    pub sun: [f32; 3],
    /// Material ambient / diffuse (0..1). The `.mcl` does not store them; the originals used 0.13-0.36 / 0.70-0.81.
    pub ambient: f32,
    pub diffuse: f32,
    /// Share of the direct light that a full shadow removes (1 = shadows fall to the ambient level).
    pub darkness: f32,
    /// Extra blur of the shadow mask, in texels.
    pub softness: f32,
    /// Sun-disk samples per texel (soft penumbra that grows with distance) and the disk radius in degrees.
    pub samples: u32,
    pub sun_radius_deg: f32,
    /// Fraction of light that an alpha-tested (foliage) hit blocks.
    pub foliage_opacity: f32,
    /// Longest shadow considered, in world units.
    pub max_shadow: f32,
    pub terrain_shadows: bool,
    pub object_shadows: bool,
    /// Only models with the `CASTSHADOW` style bit cast.
    pub require_cast_flag: bool,
    /// Worker threads (0 = all).
    pub threads: usize,
}

impl Default for BakeParams {
    fn default() -> Self {
        BakeParams {
            sun: [0.0, -0.9326, 0.3610],
            ambient: 0.16,
            diffuse: 0.80,
            darkness: 1.0,
            softness: 1.0,
            samples: 4,
            sun_radius_deg: 0.5,
            foliage_opacity: 0.85,
            max_shadow: 8000.0,
            terrain_shadows: true,
            object_shadows: true,
            require_cast_flag: false,
            threads: 0,
        }
    }
}

impl BakeParams {
    /// Sun direction stored in the map's D3DLIGHT9 block (`direction` at byte 64); `None` when it is not a usable vector.
    pub fn sun_from_mcl(mcl: &Mcl) -> Option<[f32; 3]> {
        let l = &mcl.header.light;
        let d = [cabal_map::mcl::f32_at(l, 64), cabal_map::mcl::f32_at(l, 68), cabal_map::mcl::f32_at(l, 72)];
        let n = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        (n.is_finite() && n > 0.5 && d[1] < -0.01).then_some(d)
    }

    fn to_sun(&self) -> [f32; 3] {
        norm([-self.sun[0], -self.sun[1], -self.sun[2]])
    }
}

pub fn norm(v: [f32; 3]) -> [f32; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-9);
    [v[0] / n, v[1] / n, v[2] / n]
}

/// Texel rectangle on the 2048 x 2048 colour-map grid, half open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TexelRect {
    pub x0: usize,
    pub z0: usize,
    pub x1: usize,
    pub z1: usize,
}

impl TexelRect {
    pub const WHOLE: TexelRect = TexelRect { x0: 0, z0: 0, x1: TEXELS, z1: TEXELS };
    pub fn w(&self) -> usize {
        self.x1 - self.x0
    }
    pub fn h(&self) -> usize {
        self.z1 - self.z0
    }
    pub fn is_empty(&self) -> bool {
        self.x1 <= self.x0 || self.z1 <= self.z0
    }
    /// Texels of a world-space box, clamped to the map.
    pub fn from_world(min: [f32; 2], max: [f32; 2]) -> TexelRect {
        let c = |v: f32, up: bool| ((if up { (v / TEXEL).ceil() } else { (v / TEXEL).floor() }).clamp(0.0, TEXELS as f32)) as usize;
        TexelRect { x0: c(min[0], false), z0: c(min[1], false), x1: c(max[0], true), z1: c(max[1], true) }
    }
    pub fn from_cells(x0: i32, z0: i32, x1: i32, z1: i32) -> TexelRect {
        let c = |v: i32| (v.clamp(0, A_DIM as i32 - 1)) as usize * 8;
        TexelRect { x0: c(x0), z0: c(z0), x1: c(x1) + 8, z1: c(z1) + 8 }
    }
    pub fn grow(&self, n: usize) -> TexelRect {
        TexelRect { x0: self.x0.saturating_sub(n), z0: self.z0.saturating_sub(n), x1: (self.x1 + n).min(TEXELS), z1: (self.z1 + n).min(TEXELS) }
    }
    pub fn intersect(&self, o: &TexelRect) -> TexelRect {
        TexelRect { x0: self.x0.max(o.x0), z0: self.z0.max(o.z0), x1: self.x1.min(o.x1).max(self.x0.max(o.x0)), z1: self.z1.min(o.z1).max(self.z0.max(o.z0)) }
    }
    pub fn union(&self, o: &TexelRect) -> TexelRect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        TexelRect { x0: self.x0.min(o.x0), z0: self.z0.min(o.z0), x1: self.x1.max(o.x1), z1: self.z1.max(o.z1) }
    }
}

/// Light value (0..255 scale) per texel of `rect`, row-major (row = Z).
#[derive(Clone, Debug)]
pub struct LightLayer {
    pub rect: TexelRect,
    pub v: Vec<f32>,
}

impl LightLayer {
    pub fn get(&self, x: usize, z: usize) -> f32 {
        self.v[(z - self.rect.z0) * self.rect.w() + (x - self.rect.x0)]
    }
}

/// Height grid `[x * 257 + z]` with the helpers the baker needs.
pub struct HeightField<'a> {
    pub h: &'a [f32],
    /// Central-difference vertex normals, Gouraud-interpolated on the diagonal-split triangles (best fit to the originals).
    normals: Vec<[f32; 3]>,
}

impl<'a> HeightField<'a> {
    pub fn new(h: &'a [f32]) -> Self {
        let mut normals = vec![[0.0f32; 3]; H_DIM * H_DIM];
        for x in 0..H_DIM {
            for z in 0..H_DIM {
                let (xm, xp) = (x.saturating_sub(1), (x + 1).min(H_DIM - 1));
                let (zm, zp) = (z.saturating_sub(1), (z + 1).min(H_DIM - 1));
                let gx = (h[xp * H_DIM + z] - h[xm * H_DIM + z]) / ((xp - xm) as f32 * CELL);
                let gz = (h[x * H_DIM + zp] - h[x * H_DIM + zm]) / ((zp - zm) as f32 * CELL);
                normals[x * H_DIM + z] = norm([-gx, 1.0, -gz]);
            }
        }
        HeightField { h, normals }
    }
    fn at(&self, x: usize, z: usize) -> f32 {
        self.h[x * H_DIM + z]
    }
    pub fn height(&self, x: f32, z: f32) -> f32 {
        client_height_with(|ix, iz| self.at(ix, iz), x, z)
    }
    /// Gouraud-interpolated vertex normal at a world position (same triangle choice as `height`).
    pub fn normal(&self, x: f32, z: f32) -> [f32; 3] {
        let (fx, fz) = ((x / CELL).clamp(0.0, 255.999), (z / CELL).clamp(0.0, 255.999));
        let (ix, iz) = (fx as usize, fz as usize);
        let (ax, az) = (fx - ix as f32, fz - iz as f32);
        let n = |dx: usize, dz: usize| self.normals[(ix + dx) * H_DIM + iz + dz];
        let (n1, n2, n3, n4) = (n(0, 0), n(1, 0), n(0, 1), n(1, 1));
        let (wa, wb, wc, na, nb, nc) = if ax > az { (1.0 - ax, ax - az, az, n1, n2, n4) } else { (1.0 - az, az - ax, ax, n1, n3, n4) };
        let mut o = [0.0; 3];
        for k in 0..3 {
            o[k] = na[k] * wa + nb[k] * wb + nc[k] * wc;
        }
        norm(o)
    }
}

/// Alpha-test record of a scene triangle.
struct AlphaRef {
    tex: *const crate::model::AlphaTex,
    uv: [[f32; 2]; 3],
}
unsafe impl Send for AlphaRef {}
unsafe impl Sync for AlphaRef {}

/// Occluders of one bake: instance triangles plus the terrain triangles that can shadow the region.
pub struct Scene {
    bvh: Bvh,
    alphas: Vec<AlphaRef>,
    /// Keeps the alpha textures alive.
    _instances: Vec<Instance>,
    pub tri_count: usize,
    pub instance_count: usize,
}

fn aabb_of(inst: &Instance) -> ([f32; 3], [f32; 3]) {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for t in &inst.caster.tris {
        for p in &t.p {
            let w = place_point(inst.pos, inst.rot, inst.scale, inst.ground, *p);
            for k in 0..3 {
                lo[k] = lo[k].min(w[k]);
                hi[k] = hi[k].max(w[k]);
            }
        }
    }
    (lo, hi)
}

/// World xz box in which a caster can shadow `rect`: the rect swept towards the sun by `reach`.
fn occluder_zone(rect: &TexelRect, to_sun: [f32; 3], reach: f32) -> ([f32; 2], [f32; 2]) {
    let (lo, hi) = ([rect.x0 as f32 * TEXEL, rect.z0 as f32 * TEXEL], [rect.x1 as f32 * TEXEL, rect.z1 as f32 * TEXEL]);
    let hz = (to_sun[0] * to_sun[0] + to_sun[2] * to_sun[2]).sqrt().max(1e-6);
    let up = to_sun[1].max(0.05);
    let len = (reach * hz / up).min(reach * 20.0).min(reach);
    let d = [to_sun[0] / hz * len, to_sun[2] / hz * len];
    ([lo[0].min(lo[0] + d[0]), lo[1].min(lo[1] + d[1])], [hi[0].max(hi[0] + d[0]), hi[1].max(hi[1] + d[1])])
}

impl Scene {
    /// Builds the occluder set for bake `rect`. `instances` are all placed models of the map.
    pub fn build(hf: &HeightField, instances: &[Instance], rect: &TexelRect, p: &BakeParams) -> Scene {
        let to_sun = p.to_sun();
        let (zlo, zhi) = occluder_zone(rect, to_sun, p.max_shadow);
        let mut tris: Vec<Tri> = Vec::new();
        let mut alphas: Vec<AlphaRef> = Vec::new();
        let mut kept: Vec<Instance> = Vec::new();
        if p.object_shadows {
            for inst in instances {
                if p.require_cast_flag && !inst.caster.cast_flag {
                    continue;
                }
                let (lo, hi) = aabb_of(inst);
                if hi[0] < zlo[0] || lo[0] > zhi[0] || hi[2] < zlo[1] || lo[2] > zhi[1] {
                    continue;
                }
                for t in &inst.caster.tris {
                    let w = [0, 1, 2].map(|i| place_point(inst.pos, inst.rot, inst.scale, inst.ground, t.p[i]));
                    let alpha = match &t.alpha {
                        Some((ti, uv)) => {
                            alphas.push(AlphaRef { tex: &inst.caster.textures[*ti as usize] as *const _, uv: *uv });
                            alphas.len() as u32 - 1
                        }
                        None => NO_ALPHA,
                    };
                    tris.push(Tri { a: w[0], e1: sub(w[1], w[0]), e2: sub(w[2], w[0]), alpha });
                }
                kept.push(inst.clone());
            }
        }
        let instance_count = kept.len();
        if p.terrain_shadows {
            let c0 = ((zlo[0] / CELL).floor().max(0.0)) as usize;
            let c1 = ((zhi[0] / CELL).ceil().min(A_DIM as f32)) as usize;
            let d0 = ((zlo[1] / CELL).floor().max(0.0)) as usize;
            let d1 = ((zhi[1] / CELL).ceil().min(A_DIM as f32)) as usize;
            for cx in c0..c1 {
                for cz in d0..d1 {
                    let v = |dx: usize, dz: usize| [(cx + dx) as f32 * CELL, hf.at(cx + dx, cz + dz), (cz + dz) as f32 * CELL];
                    let (h00, h10, h01, h11) = (v(0, 0), v(1, 0), v(0, 1), v(1, 1));
                    // diagonal (x,z)-(x+1,z+1), as in client_height
                    tris.push(Tri { a: h00, e1: sub(h10, h00), e2: sub(h11, h00), alpha: NO_ALPHA });
                    tris.push(Tri { a: h00, e1: sub(h11, h00), e2: sub(h01, h00), alpha: NO_ALPHA });
                }
            }
        }
        let tri_count = tris.len();
        // alpha references are indexed in `tris` order; the BVH reorders triangles but keeps the stored index
        Scene { bvh: Bvh::build(tris), alphas, _instances: kept, tri_count, instance_count }
    }

    /// Fraction of light that reaches `o` from direction `d` (unit, towards the sun).
    fn transmittance(&self, o: [f32; 3], d: [f32; 3], foliage: f32, max_t: f32) -> f32 {
        let mut t = 1.0f32;
        let blocked = self.bvh.any_hit(o, d, 0.0, max_t, &mut |tri, u, v| {
            if tri.alpha == NO_ALPHA {
                t = 0.0;
                return true;
            }
            let a = &self.alphas[tri.alpha as usize];
            let (w0, w1, w2) = (1.0 - u - v, u, v);
            let uu = a.uv[0][0] * w0 + a.uv[1][0] * w1 + a.uv[2][0] * w2;
            let vv = a.uv[0][1] * w0 + a.uv[1][1] * w1 + a.uv[2][1] * w2;
            // SAFETY: the texture lives in `_instances`
            if unsafe { &*a.tex }.sample(uu, vv) >= 200 {
                t *= 1.0 - foliage;
                return t < 0.02;
            }
            false
        });
        if blocked {
            0.0
        } else {
            t
        }
    }
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn hash(x: u32, z: u32, i: u32) -> u32 {
    let mut h = x.wrapping_mul(0x9E3779B1) ^ z.wrapping_mul(0x85EBCA77) ^ i.wrapping_mul(0xC2B2AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A2D39);
    h ^ (h >> 15)
}

/// Sun direction jittered inside the sun disk (deterministic per texel and sample).
fn jitter(to_sun: [f32; 3], radius: f32, x: u32, z: u32, i: u32, n: u32) -> [f32; 3] {
    if radius <= 0.0 || n <= 1 {
        return to_sun;
    }
    let h = hash(x, z, i);
    // stratified radius / rotated angle so few samples still cover the disk
    let r = radius * (((i as f32) + 0.5) / n as f32).sqrt();
    let a = (h & 0xFFFF) as f32 / 65536.0 * std::f32::consts::TAU;
    let up = if to_sun[1].abs() < 0.99 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
    let u = norm(cross(to_sun, up));
    let v = cross(to_sun, u);
    norm([0, 1, 2].map(|k| to_sun[k] + r * (a.cos() * u[k] + a.sin() * v[k])))
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// Progress / cancellation shared with the UI thread.
#[derive(Default)]
pub struct Control {
    pub cancel: AtomicBool,
    pub rows_done: AtomicUsize,
    pub rows_total: AtomicUsize,
}

impl Control {
    pub fn fraction(&self) -> f32 {
        let t = self.rows_total.load(Ordering::Relaxed).max(1);
        self.rows_done.load(Ordering::Relaxed) as f32 / t as f32
    }
}

/// Rotation helper re-exported for tests that build instances.
pub fn yaw_quat(deg: f32) -> [f32; 4] {
    let h = deg.to_radians() * 0.5;
    [0.0, h.sin(), 0.0, h.cos()]
}

/// Bakes the light of `rect`. Returns `None` when cancelled.
pub fn bake(hf: &HeightField, scene: &Scene, p: &BakeParams, rect: TexelRect, ctl: &Control) -> Option<LightLayer> {
    if rect.is_empty() {
        return Some(LightLayer { rect, v: Vec::new() });
    }
    let blur = p.softness.max(0.0).ceil() as usize;
    let work = rect.grow(blur);
    let (w, h) = (work.w(), work.h());
    let to_sun = p.to_sun();
    let n = p.samples.max(1);
    let radius = p.sun_radius_deg.to_radians().tan();
    let threads = if p.threads == 0 { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) } else { p.threads }.min(h).max(1);
    ctl.rows_total.store(h, Ordering::Relaxed);
    ctl.rows_done.store(0, Ordering::Relaxed);
    let next = AtomicUsize::new(0);
    let max_t = p.max_shadow / (to_sun[0] * to_sun[0] + to_sun[2] * to_sun[2]).sqrt().max(0.05);
    let rows: Vec<Vec<(usize, Vec<(f32, f32)>)>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|_| {
                s.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let r = next.fetch_add(1, Ordering::Relaxed);
                        if r >= h || ctl.cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let tz = work.z0 + r;
                        let mut row = Vec::with_capacity(w);
                        for tx in work.x0..work.x1 {
                            let (wx, wz) = ((tx as f32 + 0.5) * TEXEL, (tz as f32 + 0.5) * TEXEL);
                            let nrm = hf.normal(wx, wz);
                            let nl = (nrm[0] * to_sun[0] + nrm[1] * to_sun[1] + nrm[2] * to_sun[2]).max(0.0);
                            let mut lit = 1.0;
                            if nl > 0.0 && !scene.bvh.is_empty() {
                                let y = hf.height(wx, wz);
                                let o = [wx + nrm[0] * 2.0, y + nrm[1] * 2.0, wz + nrm[2] * 2.0];
                                let mut acc = 0.0;
                                for i in 0..n {
                                    let d = jitter(to_sun, radius, tx as u32, tz as u32, i, n);
                                    acc += scene.transmittance(o, d, p.foliage_opacity, max_t);
                                }
                                lit = acc / n as f32;
                            }
                            row.push((lit, nl));
                        }
                        out.push((r, row));
                        ctl.rows_done.fetch_add(1, Ordering::Relaxed);
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    if ctl.cancel.load(Ordering::Relaxed) {
        return None;
    }
    let mut lit = vec![0.0f32; w * h];
    let mut nl = vec![0.0f32; w * h];
    for (r, row) in rows.into_iter().flatten() {
        for (x, (l, n)) in row.into_iter().enumerate() {
            lit[r * w + x] = l;
            nl[r * w + x] = n;
        }
    }
    if p.softness > 0.0 {
        box_blur(&mut lit, w, h, p.softness);
    }
    let (ox, oz) = (rect.x0 - work.x0, rect.z0 - work.z0);
    let mut v = Vec::with_capacity(rect.w() * rect.h());
    for z in 0..rect.h() {
        for x in 0..rect.w() {
            let i = (z + oz) * w + x + ox;
            let shadow = 1.0 - lit[i];
            let direct = p.diffuse * nl[i] * (1.0 - p.darkness * shadow);
            v.push(((p.ambient + direct) * 255.0).clamp(0.0, 255.0));
        }
    }
    Some(LightLayer { rect, v })
}

/// Separable box blur (two passes approximate a smooth kernel); `radius` is the total radius in texels.
fn box_blur(a: &mut [f32], w: usize, h: usize, radius: f32) {
    let rr = radius / std::f32::consts::SQRT_2;
    let (r, f) = (rr.floor() as isize, rr - rr.floor());
    let mut tmp = vec![0.0f32; a.len()];
    for _ in 0..2 {
        for z in 0..h {
            for x in 0..w as isize {
                let (mut s, mut ws) = (0.0, 0.0);
                for d in -r - 1..=r + 1 {
                    let wt = if d.abs() <= r { 1.0 } else { f };
                    s += a[z * w + (x + d).clamp(0, w as isize - 1) as usize] * wt;
                    ws += wt;
                }
                tmp[z * w + x as usize] = s / ws;
            }
        }
        for z in 0..h as isize {
            for x in 0..w {
                let (mut s, mut ws) = (0.0, 0.0);
                for d in -r - 1..=r + 1 {
                    let wt = if d.abs() <= r { 1.0 } else { f };
                    s += tmp[(z + d).clamp(0, h as isize - 1) as usize * w + x] * wt;
                    ws += wt;
                }
                a[z as usize * w + x] = s / ws;
            }
        }
    }
}
