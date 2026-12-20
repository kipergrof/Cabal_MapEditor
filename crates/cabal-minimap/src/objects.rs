//! CPU top-down rasteriser for placed models. Orthographic, +Y towards the camera, depth = world Y, so the highest surface
//! wins. Chosen over a GPU pass because the CLI and the MCP server run headless and it needs no adapter; a 21k-object map
//! is a few seconds on all cores.
use crate::models::{Model, ModelSource, Part, Texture};
use crate::Canvas;
use cabal_ebm::AlphaMode;
use cabal_map::mcl::{Mcl, Placed, CELL};
use std::sync::Arc;

/// Client terrain height: triangle interpolation along the (x,z)-(x+1,z+1) diagonal.
pub fn terrain_height(m: &Mcl, x: f32, z: f32) -> f32 {
    let (fx, fz) = ((x / CELL).clamp(0.0, 255.999), (z / CELL).clamp(0.0, 255.999));
    let (ix, iz) = (fx as usize, fz as usize);
    let (ax, az) = (fx - ix as f32, fz - iz as f32);
    let (h1, h2, h3, h4) = (m.hget(ix, iz), m.hget(ix + 1, iz), m.hget(ix, iz + 1), m.hget(ix + 1, iz + 1));
    if ax > az {
        h2 + (1.0 - ax) * (h1 - h2) + az * (h4 - h2)
    } else {
        h3 + ax * (h4 - h3) + (1.0 - az) * (h1 - h3)
    }
}

/// Quaternion (x, y, z, w) rotation of a vector.
pub fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
    [v[0] + w * t[0] + (y * t[2] - z * t[1]), v[1] + w * t[1] + (z * t[0] - x * t[2]), v[2] + w * t[2] + (x * t[1] - y * t[0])]
}

pub struct Instance {
    pub model: Arc<Model>,
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 3],
}

/// Placed objects that have static geometry, with the terrain height added to Y (the client does the same on load).
pub fn instances(m: &Mcl, src: &dyn ModelSource) -> Vec<Instance> {
    let mut out = Vec::new();
    for e in m.entities.iter().chain(m.stepables.iter()) {
        let Some(s) = usize::try_from(e.stuff).ok().and_then(|i| m.stuffs.get(i)) else { continue };
        let name = cabal_map::mcl::decode_cp949(&s.name);
        if let Some(model) = src.model(&name) {
            out.push(instance(m, e, model));
        }
    }
    out
}

fn instance(m: &Mcl, e: &Placed, model: Arc<Model>) -> Instance {
    let g = terrain_height(m, e.pos[0], e.pos[2]);
    Instance { model, pos: [e.pos[0], e.pos[1] + g, e.pos[2]], rot: e.rot, scale: e.scale }
}

/// Colour + depth target in map space: pixel (x, y) = cell (x / ppc, y / ppc).
pub struct Target {
    pub w: usize,
    pub h: usize,
    pub ppc: f32,
    /// Pixel offset of this target inside the full map-space image (tiled renders); 0 = the whole map.
    pub ox: f32,
    pub oy: f32,
    pub rgba: Vec<[f32; 4]>,
    pub depth: Vec<f32>,
}

impl Target {
    pub fn new(w: usize, h: usize, ppc: f32) -> Target {
        Target::at(w, h, ppc, 0.0, 0.0)
    }
    pub fn at(w: usize, h: usize, ppc: f32, ox: f32, oy: f32) -> Target {
        Target { w, h, ppc, ox, oy, rgba: vec![[0.0; 4]; w * h], depth: vec![f32::NEG_INFINITY; w * h] }
    }
}

#[derive(Clone, Copy)]
pub struct Shading {
    /// Strength of the top-light term (0 = flat albedo).
    pub light: f32,
    /// Opacity of alpha-tested and blended parts (foliage, grass); solid parts are always opaque.
    pub foliage_opacity: f32,
}

fn sample(t: &Texture, u: f32, v: f32, lod: f32) -> [f32; 4] {
    let l = (lod.max(0.0).round() as usize).min(t.mips.len() - 1);
    let (w, h) = ((t.w >> l).max(1), (t.h >> l).max(1));
    let x = ((u - u.floor()) * w as f32) as usize % w;
    let y = ((v - v.floor()) * h as f32) as usize % h;
    let o = (y * w + x) * 4;
    let m = &t.mips[l];
    [m[o] as f32, m[o + 1] as f32, m[o + 2] as f32, m[o + 3] as f32]
}

struct V {
    x: f32,
    y: f32,
    h: f32,
    u: f32,
    v: f32,
    l: f32,
}

fn draw_part(tg: &mut Target, model: &Model, part: &Part, world: &[V], terrain: &dyn Fn(f32, f32) -> f32, blended_pass: bool, foliage: f32) {
    let blended = matches!(part.mode, AlphaMode::Blend);
    if matches!(part.mode, AlphaMode::Additive | AlphaMode::BlendColor) || blended != blended_pass {
        return;
    }
    let tex = part.texture.map(|t| &model.textures[t]);
    for t in model.indices[part.first..part.first + part.count].chunks_exact(3) {
        let (a, b, c) = (&world[t[0] as usize], &world[t[1] as usize], &world[t[2] as usize]);
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if area.abs() < 1e-4 {
            continue;
        }
        let x0 = a.x.min(b.x).min(c.x).floor().max(0.0) as usize;
        let x1 = (a.x.max(b.x).max(c.x).ceil().max(0.0) as usize).min(tg.w - 1);
        let y0 = a.y.min(b.y).min(c.y).floor().max(0.0) as usize;
        let y1 = (a.y.max(b.y).max(c.y).ceil().max(0.0) as usize).min(tg.h - 1);
        if a.x.max(b.x).max(c.x) < 0.0 || a.y.max(b.y).max(c.y) < 0.0 {
            continue;
        }
        let lod = tex.map_or(0.0, |t| {
            let uv_area = ((b.u - a.u) * (c.v - a.v) - (b.v - a.v) * (c.u - a.u)).abs() * (t.w * t.h) as f32;
            0.5 * (uv_area / area.abs()).max(1.0).log2()
        });
        for y in y0..=y1 {
            for x in x0..=x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let w0 = ((b.x - px) * (c.y - py) - (b.y - py) * (c.x - px)) / area;
                let w1 = ((c.x - px) * (a.y - py) - (c.y - py) * (a.x - px)) / area;
                let w2 = 1.0 - w0 - w1;
                if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                    continue;
                }
                let h = w0 * a.h + w1 * b.h + w2 * c.h;
                let o = y * tg.w + x;
                if h <= tg.depth[o] || h < terrain((px + tg.ox) / tg.ppc * CELL, (py + tg.oy) / tg.ppc * CELL) - 30.0 {
                    continue;
                }
                let mut col = [part.diffuse[0] * 255.0, part.diffuse[1] * 255.0, part.diffuse[2] * 255.0, 255.0];
                if let Some(t) = tex {
                    let s = sample(t, w0 * a.u + w1 * b.u + w2 * c.u, w0 * a.v + w1 * b.v + w2 * c.v, lod);
                    col = [s[0] * part.diffuse[0], s[1] * part.diffuse[1], s[2] * part.diffuse[2], s[3]];
                }
                match part.mode {
                    AlphaMode::AlphaTest if col[3] <= 200.0 => continue,
                    AlphaMode::Blend if col[3] <= 1.0 => continue,
                    AlphaMode::Opaque => col[3] = 255.0,
                    _ => {}
                }
                let l = w0 * a.l + w1 * b.l + w2 * c.l;
                let (a_, dst) = (col[3] / 255.0, tg.rgba[o]);
                let src = [col[0] * l, col[1] * l, col[2] * l];
                let cover = if matches!(part.mode, AlphaMode::Opaque) { 255.0 } else { 255.0 * foliage };
                tg.rgba[o] = if blended { [src[0] * a_ + dst[0] * (1.0 - a_), src[1] * a_ + dst[1] * (1.0 - a_), src[2] * a_ + dst[2] * (1.0 - a_), cover] } else { [src[0], src[1], src[2], cover] };
                tg.depth[o] = h;
            }
        }
    }
}

/// Draws all instances into `tg`. Opaque and alpha-tested parts first, blended parts after (no sorting).
pub fn draw(tg: &mut Target, mcl: &Mcl, inst: &[Instance], shade: Shading) {
    let terrain = |x: f32, z: f32| terrain_height(mcl, x, z);
    let ppc = tg.ppc;
    for pass in [false, true] {
        for i in inst {
            let m = &i.model;
            let world: Vec<V> = (0..m.positions.len())
                .map(|k| {
                    let p = m.positions[k];
                    let r = rotate(i.rot, [p[0] * i.scale[0], p[1] * i.scale[1], p[2] * i.scale[2]]);
                    let n = rotate(i.rot, m.normals[k]);
                    let nl = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-6);
                    // a surface facing the camera (+Y) is fully lit; walls seen edge-on keep a floor so they do not turn black
                    let up = (n[1] / nl).abs();
                    V { x: (r[0] + i.pos[0]) / CELL * ppc - tg.ox, y: (r[2] + i.pos[2]) / CELL * ppc - tg.oy, h: r[1] + i.pos[1], u: m.uvs[k][0], v: m.uvs[k][1], l: 1.0 - shade.light + shade.light * (0.55 + 0.45 * up) }
                })
                .collect();
            let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
            for v in &world {
                lo = [lo[0].min(v.x), lo[1].min(v.y)];
                hi = [hi[0].max(v.x), hi[1].max(v.y)];
            }
            if hi[0] < 0.0 || hi[1] < 0.0 || lo[0] > tg.w as f32 || lo[1] > tg.h as f32 {
                continue;
            }
            for part in &m.parts {
                draw_part(tg, m, part, &world, &terrain, pass, shade.foliage_opacity);
            }
        }
    }
}

/// Number of threads for the object pass.
pub fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).min(8)
}

/// Renders instances with all cores: each worker draws a share into its own target, the targets are merged by depth.
/// Blended parts are drawn per worker and merged the same way (order between workers is by height, not by draw order).
pub fn draw_parallel(w: usize, h: usize, ppc: f32, mcl: &Mcl, inst: &[Instance], shade: Shading) -> Target {
    draw_parallel_at(w, h, ppc, 0.0, 0.0, mcl, inst, shade)
}

/// Same for a window whose top-left pixel is (`ox`, `oy`) of the full map-space image.
#[allow(clippy::too_many_arguments)]
pub fn draw_parallel_at(w: usize, h: usize, ppc: f32, ox: f32, oy: f32, mcl: &Mcl, inst: &[Instance], shade: Shading) -> Target {
    let n = threads().min(inst.len().max(1));
    let chunk = inst.len().div_ceil(n).max(1);
    let mut parts: Vec<Target> = Vec::new();
    std::thread::scope(|s| {
        let hs: Vec<_> = inst
            .chunks(chunk)
            .map(|c| {
                s.spawn(move || {
                    let mut t = Target::at(w, h, ppc, ox, oy);
                    draw(&mut t, mcl, c, shade);
                    t
                })
            })
            .collect();
        for h in hs {
            parts.push(h.join().unwrap());
        }
    });
    let mut it = parts.into_iter();
    let mut out = it.next().unwrap_or_else(|| Target::at(w, h, ppc, ox, oy));
    for p in it {
        for k in 0..out.depth.len() {
            if p.depth[k] > out.depth[k] {
                out.depth[k] = p.depth[k];
                out.rgba[k] = p.rgba[k];
            }
        }
    }
    out
}

/// Composites a finished object target over a ground canvas (same size, RGBA8); the target's alpha is the coverage.
pub fn composite(ground: &mut Canvas, tg: &Target, gain: f32) {
    for (k, px) in tg.rgba.iter().enumerate() {
        if px[3] > 0.0 {
            let (o, a) = (k * 4, px[3] / 255.0);
            for c in 0..3 {
                let v = (px[c] * gain).clamp(0.0, 255.0);
                ground.rgba[o + c] = (v * a + ground.rgba[o + c] as f32 * (1.0 - a)) as u8;
            }
        }
    }
}
