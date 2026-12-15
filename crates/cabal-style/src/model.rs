//! Per-model facts: colours from the textures weighted by the surface that really uses each texel area (area-uniform
//! samples on the triangles, looked up through their UVs), transparency share, and shape numbers for the role rules.
use crate::color::{lab_of, Accum, Swatch, Tone};
use cabal_ebm::index::{Entry, Kind};
use cabal_ebm::{AlphaMode, Billboard, Ebm, ModelMesh, TextureRgba};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Samples per model, spread over the triangles by area.
pub const SAMPLES: usize = 4096;
/// Longest texture edge kept for sampling (nearest-texel reduction keeps alpha cut-outs crisp).
const TEX_EDGE: u32 = 128;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ModelFacts {
    pub rel: String,
    pub size: u64,
    pub mtime: u64,
    pub billboard: bool,
    /// Why the model could not be analysed (it is skipped and counted).
    pub err: Option<String>,
    /// Effective `SS_*` style bits.
    pub styles: u32,
    pub alpha: String,
    /// Bounds of the vertices (header scale applied).
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    pub tris: u32,
    /// Total triangle area, world units squared.
    pub area: f32,
    /// Area share of faces that face up or down (|ny| > 0.85) and of walls (|ny| < 0.3).
    pub flat_share: f32,
    pub wall_share: f32,
    /// Share of the surface that the client does not draw (cut-out) or blends away.
    pub clear_share: f32,
    /// Share of the surface that has a decodable texture.
    pub textured_share: f32,
    pub palette: Vec<Swatch>,
    pub tone: Tone,
    /// Lower-case texture file names.
    pub textures: Vec<String>,
    /// Mesh node names (first 12).
    pub nodes: Vec<String>,
    pub materials: u32,
    /// Any material scrolls its UVs or uses an environment map (water, energy, effects).
    pub scrolling: bool,
    pub env_map: bool,
    /// Skeleton or keyframes present.
    pub animated: bool,
}

impl ModelFacts {
    pub fn extent(&self) -> [f32; 3] {
        [0, 1, 2].map(|i| (self.hi[i] - self.lo[i]).max(0.0))
    }
    pub fn ok(&self) -> bool {
        self.err.is_none()
    }
}

pub fn alpha_word(m: AlphaMode) -> &'static str {
    match m {
        AlphaMode::Opaque => "opaque",
        AlphaMode::AlphaTest => "cutout",
        AlphaMode::Blend => "blend",
        AlphaMode::Additive => "additive",
        AlphaMode::BlendColor => "blend-colour",
    }
}

/// Reduced copy of a decoded texture.
pub struct SmallTex {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

impl SmallTex {
    pub fn of(t: &TextureRgba) -> SmallTex {
        let (w, h) = (t.width.min(TEX_EDGE).max(1), t.height.min(TEX_EDGE).max(1));
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let sy = ((y as u64 * 2 + 1) * t.height as u64 / (2 * h as u64)) as u32;
            for x in 0..w {
                let sx = ((x as u64 * 2 + 1) * t.width as u64 / (2 * w as u64)) as u32;
                rgba.extend_from_slice(&t.px(sx.min(t.width - 1), sy.min(t.height - 1)));
            }
        }
        SmallTex { w, h, rgba }
    }
    fn at(&self, u: f32, v: f32) -> [u8; 4] {
        let fu = u - u.floor();
        let fv = v - v.floor();
        let x = ((fu * self.w as f32) as u32).min(self.w - 1);
        let y = ((fv * self.h as f32) as u32).min(self.h - 1);
        let o = ((y * self.w + x) * 4) as usize;
        [self.rgba[o], self.rgba[o + 1], self.rgba[o + 2], self.rgba[o + 3]]
    }
}

/// Decoded textures shared by all workers of one scan: identical embedded images are decoded once.
#[derive(Default)]
pub struct TexMemo {
    map: Mutex<HashMap<u64, Option<Arc<SmallTex>>>>,
    pub hits: std::sync::atomic::AtomicUsize,
    pub decodes: std::sync::atomic::AtomicUsize,
}

impl TexMemo {
    pub fn get(&self, bytes: &[u8]) -> Option<Arc<SmallTex>> {
        use std::sync::atomic::Ordering::Relaxed;
        let k = cabal_ebm::index::fnv64(&[&format!("{}", bytes.len())]) ^ hash_bytes(bytes);
        if let Some(t) = self.map.lock().unwrap().get(&k) {
            self.hits.fetch_add(1, Relaxed);
            return t.clone();
        }
        self.decodes.fetch_add(1, Relaxed);
        let t = cabal_ebm::tex::decode(bytes).ok().map(|t| Arc::new(SmallTex::of(&t)));
        let mut m = self.map.lock().unwrap();
        // bounded: a 10 000-model client has a few thousand distinct images of 64 KB each at most
        if m.len() > 20_000 {
            m.clear();
        }
        m.insert(k, t.clone());
        t
    }
}

fn hash_bytes(b: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    // 8-byte steps: the memo key only needs to tell different images apart
    for c in b.chunks(8) {
        let mut v = [0u8; 8];
        v[..c.len()].copy_from_slice(c);
        h ^= u64::from_le_bytes(v);
        h = h.wrapping_mul(0x100000001b3).rotate_left(29);
    }
    h
}

/// One drawable part: geometry plus the colour source of its material.
pub struct Part {
    pub mesh: ModelMesh,
    pub tex: Option<Arc<SmallTex>>,
    /// Untextured material colour (sRGB bytes) when there is no texture.
    pub flat: Option<[u8; 3]>,
}

/// Surface sampling of a set of parts. Pure, so tests can feed synthetic geometry and textures.
pub struct Surface {
    pub area: f32,
    pub flat_share: f32,
    pub wall_share: f32,
    pub clear_share: f32,
    pub textured_share: f32,
    pub colours: Accum,
}

fn tri_area_normal(a: [f32; 3], b: [f32; 3], c: [f32; 3]) -> (f32, f32) {
    let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
    let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    (0.5 * l, if l > 0.0 { (n[1] / l).abs() } else { 0.0 })
}

/// Texel weight and "clear" amount for one sample under the model's blend mode.
fn visible(mode: AlphaMode, px: [u8; 4]) -> (f32, f32) {
    let a = px[3] as f32 / 255.0;
    match mode {
        AlphaMode::Opaque => (1.0, 0.0),
        // D3DRS_ALPHAREF 200, ALPHAFUNC GREATER
        AlphaMode::AlphaTest => {
            if px[3] > 200 { (1.0, 0.0) } else { (0.0, 1.0) }
        }
        AlphaMode::Blend | AlphaMode::BlendColor => (a, 1.0 - a),
        // additive: black adds nothing
        AlphaMode::Additive => {
            let w = a * px[0].max(px[1]).max(px[2]) as f32 / 255.0;
            (w, 1.0 - w)
        }
    }
}

pub fn sample_surface(parts: &[Part], mode: AlphaMode, budget: usize) -> Surface {
    let mut s = Surface { area: 0.0, flat_share: 0.0, wall_share: 0.0, clear_share: 0.0, textured_share: 0.0, colours: Accum::default() };
    let mut tris: Vec<(usize, [u32; 3], f32)> = Vec::new();
    for (pi, p) in parts.iter().enumerate() {
        let m = &p.mesh;
        for t in m.indices.chunks_exact(3) {
            let (i0, i1, i2) = (t[0] as usize, t[1] as usize, t[2] as usize);
            if i0.max(i1).max(i2) >= m.positions.len() {
                continue;
            }
            let (a, ny) = tri_area_normal(m.positions[i0], m.positions[i1], m.positions[i2]);
            if !(a > 0.0) || !a.is_finite() {
                continue;
            }
            s.area += a;
            if ny > 0.85 {
                s.flat_share += a;
            } else if ny < 0.3 {
                s.wall_share += a;
            }
            tris.push((pi, [t[0], t[1], t[2]], a));
        }
    }
    if s.area <= 0.0 {
        return s;
    }
    let (mut weight_sum, mut clear, mut textured, mut n) = (0f32, 0f32, 0f32, 0f32);
    let per = budget as f32 / s.area;
    let mut carry = 0f32;
    // R2 low-discrepancy sequence for barycentric points
    let (g1, g2) = (0.754_877_7f32, 0.569_840_3f32);
    let mut seq = 0u32;
    for (pi, t, a) in &tris {
        carry += a * per;
        let k = carry.floor() as u32;
        carry -= k as f32;
        let p = &parts[*pi];
        let m = &p.mesh;
        for _ in 0..k {
            seq += 1;
            let (mut u, mut v) = ((0.5 + g1 * seq as f32).fract(), (0.5 + g2 * seq as f32).fract());
            if u + v > 1.0 {
                (u, v) = (1.0 - u, 1.0 - v);
            }
            n += 1.0;
            let px = if let Some(tex) = &p.tex {
                let uv = |i: u32| m.uvs.get(i as usize).copied().unwrap_or([0.0; 2]);
                let (a0, a1, a2) = (uv(t[0]), uv(t[1]), uv(t[2]));
                let w0 = 1.0 - u - v;
                textured += 1.0;
                tex.at(a0[0] * w0 + a1[0] * u + a2[0] * v, a0[1] * w0 + a1[1] * u + a2[1] * v)
            } else if let Some(c) = p.flat {
                [c[0], c[1], c[2], 255]
            } else {
                continue;
            };
            let (w, cl) = visible(mode, px);
            clear += cl;
            if w > 0.0 {
                weight_sum += w;
                s.colours.add(lab_of([px[0], px[1], px[2]]), w);
            }
        }
    }
    let _ = weight_sum;
    s.flat_share /= s.area;
    s.wall_share /= s.area;
    if n > 0.0 {
        s.clear_share = clear / n;
        s.textured_share = textured / n;
    }
    s
}

fn flat_colour(d: [f32; 4]) -> Option<[u8; 3]> {
    let ok = d[..3].iter().all(|v| v.is_finite() && (0.0..=1.5).contains(v)) && d[..3].iter().any(|v| *v > 0.02);
    ok.then(|| [0, 1, 2].map(|i| (d[i].min(1.0) * 255.0 + 0.5) as u8))
}

fn tex_name(s: &str) -> String {
    s.rsplit(['\\', '/']).next().unwrap_or(s).to_lowercase()
}

/// Facts of one index entry. Errors become `err` (the model is skipped by everything else and counted).
pub fn analyse(e: &Entry, path: &std::path::Path, memo: &TexMemo) -> ModelFacts {
    let mut f = ModelFacts { rel: e.rel.clone(), size: e.size, mtime: e.mtime, billboard: e.kind == Kind::Billboard, ..Default::default() };
    if let Some(r) = &e.err {
        f.err = Some(r.clone());
        return f;
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(x) => {
            f.err = Some(format!("read: {x}"));
            return f;
        }
    };
    let (parts, mode) = if e.kind == Kind::Billboard {
        match Billboard::parse(&bytes) {
            Ok(b) => {
                f.styles = b.styles;
                f.textures = vec![tex_name(&b.tex_name)];
                f.materials = 1;
                // decode once more for the memo key: billboards hold their image inline
                let tex = b.texture.as_ref().map(|t| Arc::new(SmallTex::of(t)));
                (vec![Part { mesh: b.mesh(), tex, flat: None }], b.alpha_mode())
            }
            Err(x) => {
                f.err = Some(x.to_string());
                return f;
            }
        }
    } else {
        let m = match Ebm::parse(&bytes).or_else(|_| Ebm::parse_lenient(&bytes)) {
            Ok(m) => m,
            Err(x) => {
                f.err = Some(x.to_string());
                return f;
            }
        };
        f.styles = m.styles();
        f.animated = !m.bones.is_empty() || !m.clips.is_empty() || !m.animations.is_empty();
        let mats = m.materials();
        f.materials = mats.len() as u32;
        f.textures = m.raw_materials.iter().filter(|r| !r.tex_name.is_empty()).map(|r| tex_name(&r.tex_name)).collect();
        f.textures.dedup();
        f.scrolling = mats.iter().any(|x| x.scroll != [0.0, 0.0] || x.layer2.as_ref().is_some_and(|l| l.scroll != [0.0, 0.0]));
        f.env_map = mats.iter().any(|x| x.env0 != 0 || x.layer2.as_ref().is_some_and(|l| l.env_map));
        f.nodes = m.nodes.iter().filter(|n| !n.vertices.is_empty()).take(12).map(|n| n.name.clone()).collect();
        // texture slot i belongs to the i-th material that carries data
        let slot_bytes: Vec<&[u8]> = m.raw_materials.iter().filter(|r| !r.tex_data.is_empty()).map(|r| r.tex_data.as_slice()).collect();
        let parts = m
            .static_meshes()
            .into_iter()
            .map(|mesh| {
                let mat = mesh.material.and_then(|i| mats.get(i));
                let tex = mat.and_then(|x| x.texture).and_then(|s| slot_bytes.get(s)).and_then(|b| memo.get(b));
                let flat = if tex.is_none() { mat.and_then(|x| flat_colour(x.diffuse)) } else { None };
                Part { mesh, tex, flat }
            })
            .collect();
        (parts, m.alpha_mode())
    };
    f.alpha = alpha_word(mode).into();
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for p in &parts {
        f.tris += (p.mesh.indices.len() / 3) as u32;
        for q in &p.mesh.positions {
            for k in 0..3 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
    }
    if f.tris == 0 || lo[0] > hi[0] {
        f.err = Some("no geometry".into());
        return f;
    }
    (f.lo, f.hi) = (lo, hi);
    let s = sample_surface(&parts, mode, SAMPLES);
    f.area = s.area;
    f.flat_share = s.flat_share;
    f.wall_share = s.wall_share;
    f.clear_share = s.clear_share;
    f.textured_share = s.textured_share;
    f.palette = s.colours.palette(6);
    f.tone = Tone::of(&s.colours.points());
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(x0: f32, x1: f32, z0: f32, z1: f32, uv: [[f32; 2]; 4]) -> ModelMesh {
        ModelMesh {
            name: "q".into(),
            positions: vec![[x0, 0.0, z0], [x1, 0.0, z0], [x1, 0.0, z1], [x0, 0.0, z1]],
            normals: vec![[0.0, 1.0, 0.0]; 4],
            uvs: uv.to_vec(),
            indices: vec![0, 1, 2, 0, 2, 3],
            material: Some(0),
        }
    }

    fn tex(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Arc<SmallTex> {
        let mut rgba = Vec::new();
        for y in 0..h {
            for x in 0..w {
                rgba.extend_from_slice(&f(x, y));
            }
        }
        Arc::new(SmallTex { w, h, rgba })
    }

    const FULL: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

    #[test]
    fn colours_follow_the_surface_not_the_texture_area() {
        // left half of the texture red, right half blue; a big quad maps only the red half, a small one the blue half
        let t = tex(16, 16, |x, _| if x < 8 { [200, 30, 30, 255] } else { [30, 60, 200, 255] });
        let red = quad(0.0, 300.0, 0.0, 100.0, [[0.0, 0.0], [0.49, 0.0], [0.49, 1.0], [0.0, 1.0]]);
        let blue = quad(0.0, 100.0, 200.0, 300.0, [[0.51, 0.0], [1.0, 0.0], [1.0, 1.0], [0.51, 1.0]]);
        let parts = vec![Part { mesh: red, tex: Some(t.clone()), flat: None }, Part { mesh: blue, tex: Some(t), flat: None }];
        let s = sample_surface(&parts, AlphaMode::Opaque, 4096);
        let p = s.colours.palette(6);
        assert_eq!(p.len(), 2, "{p:?}");
        assert_eq!(crate::color::family(p[0].lab), "red");
        assert!((p[0].share - 0.75).abs() < 0.02, "red covers 3/4 of the area: {p:?}");
        assert!((s.flat_share - 1.0).abs() < 1e-5);
    }

    #[test]
    fn transparent_texels_are_ignored_and_counted() {
        // alpha-tested leaves: 60 % of the texels are cut out (alpha < 200), they must not tint the palette
        let t = tex(10, 10, |x, _| if x < 6 { [255, 0, 255, 0] } else { [40, 120, 40, 255] });
        let parts = vec![Part { mesh: quad(0.0, 100.0, 0.0, 100.0, FULL), tex: Some(t.clone()), flat: None }];
        let s = sample_surface(&parts, AlphaMode::AlphaTest, 4096);
        let p = s.colours.palette(6);
        assert_eq!(p.len(), 1, "{p:?}");
        assert_eq!(crate::color::family(p[0].lab), "green");
        assert!((s.clear_share - 0.6).abs() < 0.03, "{}", s.clear_share);
        // opaque mode ignores alpha: the magenta shows
        let s = sample_surface(&parts, AlphaMode::Opaque, 4096);
        assert_eq!(s.colours.palette(6).len(), 2);
        assert!(s.clear_share < 1e-6);
        // half-transparent blend: weight halves, but the colour stays the only one
        let t2 = tex(4, 4, |_, _| [200, 200, 40, 128]);
        let s = sample_surface(&[Part { mesh: quad(0.0, 10.0, 0.0, 10.0, FULL), tex: Some(t2), flat: None }], AlphaMode::Blend, 1000);
        assert!((s.clear_share - 0.498).abs() < 0.01);
        assert!((s.colours.total / 1000.0 - 0.502).abs() < 0.02, "{}", s.colours.total);
    }

    #[test]
    fn tiled_uvs_wrap_and_untextured_parts_use_the_material_colour() {
        let t = tex(2, 1, |x, _| if x == 0 { [250, 250, 250, 255] } else { [20, 20, 20, 255] });
        // UV 0..4 repeats the 2-texel image 4 times: half white, half black
        let parts = vec![
            Part { mesh: quad(0.0, 100.0, 0.0, 100.0, [[0.0, 0.0], [4.0, 0.0], [4.0, 1.0], [0.0, 1.0]]), tex: Some(t), flat: None },
            Part { mesh: quad(0.0, 100.0, 0.0, 100.0, FULL), tex: None, flat: Some([200, 40, 40]) },
        ];
        let s = sample_surface(&parts, AlphaMode::Opaque, 4000);
        let p = s.colours.palette(6);
        assert_eq!(p.len(), 3, "{p:?}");
        for sw in &p {
            assert!((sw.share - if crate::color::family(sw.lab) == "red" { 0.5 } else { 0.25 }).abs() < 0.03, "{p:?}");
        }
        assert!((s.textured_share - 0.5).abs() < 0.02);
    }

    #[test]
    fn additive_black_is_invisible() {
        let t = tex(4, 4, |x, _| if x < 2 { [0, 0, 0, 255] } else { [255, 220, 120, 255] });
        let s = sample_surface(&[Part { mesh: quad(0.0, 10.0, 0.0, 10.0, FULL), tex: Some(t), flat: None }], AlphaMode::Additive, 2000);
        let p = s.colours.palette(6);
        assert_eq!(p.len(), 1, "{p:?}");
        assert!(p[0].lab[0] > 0.8);
        assert!((s.clear_share - 0.5).abs() < 0.05);
    }
}
