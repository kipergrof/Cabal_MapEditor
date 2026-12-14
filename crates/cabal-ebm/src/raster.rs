//! Tiny software rasteriser for eyeballing parsed models (z-buffer, perspective-correct UV, alpha test).
use crate::tex::TextureRgba;
use crate::{AlphaMode, Ebm};

pub struct Image {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

type V3 = [f32; 3];
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt().max(1e-9);
    [a[0] / l, a[1] / l, a[2] / l]
}

struct Sv {
    x: f32,
    y: f32,
    iz: f32, // 1/z for perspective-correct interpolation
    u: f32,
    v: f32,
    l: f32,
}

/// Camera orbits the model centre; yaw 0 views from -Z towards +Z in the game's left-handed Y-up space.
pub fn render(ebm: &Ebm, size: u32, yaw_deg: f32, pitch_deg: f32) -> Image {
    let (w, h) = (size as usize, size as usize);
    let mut col = vec![0u8; w * h * 4];
    for y in 0..h {
        let t = y as f32 / h as f32;
        let c = (70.0 + 50.0 * t) as u8;
        for x in 0..w {
            col[(y * w + x) * 4..][..4].copy_from_slice(&[c, c, (c as f32 * 1.1) as u8, 255]);
        }
    }
    let mut zb = vec![f32::MAX; w * h];
    let meshes = ebm.static_meshes();
    let mats = ebm.materials();
    let texs = ebm.textures();
    let Some((lo, hi)) = ebm.computed_bounds() else {
        return Image { w: size, h: size, rgba: col };
    };
    let c = [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0];
    let radius = (dot(sub(hi, lo), sub(hi, lo)).sqrt() / 2.0).max(1e-3);
    let (yw, pt) = (yaw_deg.to_radians(), pitch_deg.to_radians());
    let d = [yw.sin() * pt.cos(), pt.sin(), -yw.cos() * pt.cos()];
    let dist = radius * 2.6;
    let eye = [c[0] + d[0] * dist, c[1] + d[1] * dist, c[2] + d[2] * dist];
    let fwd = norm(sub(c, eye));
    let right = norm(cross([0.0, 1.0, 0.0], fwd));
    let up = cross(fwd, right);
    let f = (size as f32) * 0.5 / (22.0f32.to_radians()).tan(); // ~44 deg fov
    let light = norm([0.4, 0.8, -0.5]);

    for pass in 0..2 {
        // pass 0: opaque + alpha-test; pass 1: blended, after (no sorting)
        for m in &meshes {
            let mat = m.material.and_then(|i| mats.get(i));
            let mode = mat.map(|m| m.alpha_mode).unwrap_or(AlphaMode::Opaque);
            let blended = matches!(mode, AlphaMode::Blend | AlphaMode::Additive | AlphaMode::BlendColor);
            if blended != (pass == 1) {
                continue;
            }
            let tex: Option<&TextureRgba> = mat.and_then(|m| m.texture).and_then(|t| texs.get(t));
            let diff = mat.map(|m| m.diffuse).unwrap_or([1.0; 4]);
            let sv: Vec<Option<Sv>> = (0..m.positions.len())
                .map(|i| {
                    let r = sub(m.positions[i], eye);
                    let (x, y, z) = (dot(r, right), dot(r, up), dot(r, fwd));
                    if z < 0.05 {
                        return None;
                    }
                    let n = norm(m.normals[i]);
                    Some(Sv {
                        x: size as f32 * 0.5 + f * x / z,
                        y: size as f32 * 0.5 - f * y / z,
                        iz: 1.0 / z,
                        u: m.uvs[i][0],
                        v: m.uvs[i][1],
                        l: 0.0f32.max(dot(n, light).abs()) * 0.6 + 0.4,
                    })
                })
                .collect();
            for t in m.indices.chunks_exact(3) {
                let (Some(a), Some(b), Some(cc)) = (&sv[t[0] as usize], &sv[t[1] as usize], &sv[t[2] as usize]) else {
                    continue;
                };
                let area = (b.x - a.x) * (cc.y - a.y) - (b.y - a.y) * (cc.x - a.x);
                if area.abs() < 1e-6 {
                    continue;
                }
                let (x0, x1) = (a.x.min(b.x).min(cc.x).floor().max(0.0) as usize, a.x.max(b.x).max(cc.x).ceil().min(w as f32 - 1.0) as usize);
                let (y0, y1) = (a.y.min(b.y).min(cc.y).floor().max(0.0) as usize, a.y.max(b.y).max(cc.y).ceil().min(h as f32 - 1.0) as usize);
                for y in y0..=y1 {
                    for x in x0..=x1 {
                        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                        let w0 = ((b.x - px) * (cc.y - py) - (b.y - py) * (cc.x - px)) / area;
                        let w1 = ((cc.x - px) * (a.y - py) - (cc.y - py) * (a.x - px)) / area;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let iz = w0 * a.iz + w1 * b.iz + w2 * cc.iz;
                        let z = 1.0 / iz;
                        if z >= zb[y * w + x] {
                            continue;
                        }
                        let u = (w0 * a.u * a.iz + w1 * b.u * b.iz + w2 * cc.u * cc.iz) / iz;
                        let v = (w0 * a.v * a.iz + w1 * b.v * b.iz + w2 * cc.v * cc.iz) / iz;
                        let l = w0 * a.l + w1 * b.l + w2 * cc.l;
                        let mut px_rgba = [diff[0], diff[1], diff[2], 1.0].map(|c| (c * 255.0).min(255.0));
                        if let Some(t) = tex {
                            let tx = ((u - u.floor()) * t.width as f32) as u32 % t.width;
                            let ty = ((v - v.floor()) * t.height as f32) as u32 % t.height;
                            let s = t.px(tx, ty);
                            // D3D modulate diffuse (white in practice) with the texel
                            px_rgba = [0, 1, 2, 3].map(|k| s[k] as f32 * if k < 3 { diff[k].min(1.0) } else { 1.0 });
                        }
                        match mode {
                            // D3DRS_ALPHAFUNC is GREATER
                            AlphaMode::AlphaTest if px_rgba[3] <= 200.0 => continue,
                            AlphaMode::Blend | AlphaMode::Additive | AlphaMode::BlendColor if px_rgba[3] <= 1.0 => continue,
                            AlphaMode::Opaque => px_rgba[3] = 255.0,
                            _ => {}
                        }
                        let o = (y * w + x) * 4;
                        let a_ = px_rgba[3] / 255.0;
                        for k in 0..3 {
                            let src = px_rgba[k] * l;
                            let dst = col[o + k] as f32;
                            col[o + k] = match mode {
                                AlphaMode::Additive => (dst + src * a_).min(255.0),
                                AlphaMode::Blend | AlphaMode::BlendColor => src * a_ + dst * (1.0 - a_),
                                _ => src,
                            } as u8;
                        }
                        // SB_ALPHA keeps z-write on; radiating/colour-blend turn it off
                        if !matches!(mode, AlphaMode::Additive | AlphaMode::BlendColor) {
                            zb[y * w + x] = z;
                        }
                    }
                }
            }
        }
    }
    Image { w: size, h: size, rgba: col }
}
