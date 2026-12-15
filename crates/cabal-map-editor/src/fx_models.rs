//! Static, translucent stand-ins for effect and glass stuff (`.efx .eps .els .egs .efk .mfx .gls`): the referenced
//! mesh / billboard when there is one, else a textured quad from the file's own texture, else a tinted bounds box.
//! No emitters or key animation: they show where the object is and roughly what it looks like.
use crate::models::{cpu_texture, finish, load_path, model_path, CpuModel, CpuPart, CpuTexture, LoadError, ModelKind};
use cabal_ebm::{AlphaMode, Fx, StuffKind};
use std::path::Path;

/// Members of a group / key list drawn per object (a few are enough to show the look).
const MAX_REFS: usize = 6;

fn quad(lo: [f32; 3], hi: [f32; 3], axis_y: bool) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>) {
    let mid = [(lo[0] + hi[0]) / 2.0, (lo[2] + hi[2]) / 2.0];
    let (hx, hz) = ((hi[0] - lo[0]) / 2.0, (hi[2] - lo[2]) / 2.0);
    let (mut p, mut n, mut uv, mut idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut add = |c: [[f32; 3]; 4], nrm: [f32; 3]| {
        let b = p.len() as u32;
        p.extend_from_slice(&c);
        n.extend([nrm; 4]);
        uv.extend([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        idx.extend([b, b + 1, b + 2, b, b + 2, b + 3]);
    };
    if axis_y {
        // vertical crossed pair (a particle sprite seen from any side); v = 0 at the top
        let (h0, h1) = (lo[1], hi[1].max(lo[1] + 1.0));
        let w = hx.max(hz);
        add([[mid[0] - w, h1, mid[1]], [mid[0] + w, h1, mid[1]], [mid[0] + w, h0, mid[1]], [mid[0] - w, h0, mid[1]]], [0.0, 0.0, 1.0]);
        add([[mid[0], h1, mid[1] - w], [mid[0], h1, mid[1] + w], [mid[0], h0, mid[1] + w], [mid[0], h0, mid[1] - w]], [1.0, 0.0, 0.0]);
    } else {
        let y = lo[1] + 0.5;
        add([[mid[0] - hx, y, mid[1] - hz], [mid[0] + hx, y, mid[1] - hz], [mid[0] + hx, y, mid[1] + hz], [mid[0] - hx, y, mid[1] + hz]], [0.0, 1.0, 0.0]);
    }
    (p, n, uv, idx)
}

fn one_texel(rgba: [u8; 4]) -> CpuTexture {
    CpuTexture { w: 1, h: 1, mips: vec![rgba.to_vec()] }
}

fn piece(geo: (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>), tex: CpuTexture, mode: AlphaMode) -> CpuModel {
    let n = geo.3.len() as u32;
    finish(geo.0, geo.1, geo.2, geo.3, vec![CpuPart { first_index: 0, index_count: n, texture: Some(0), mode }], vec![tex], ModelKind::Effect)
}

/// Concatenates models into one (vertex / texture indices rebased); the result is an `Effect`.
pub fn merge(models: Vec<CpuModel>) -> CpuModel {
    let (mut p, mut n, mut uv, mut idx, mut parts, mut tex) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for m in models {
        let (vb, ib, tb) = (p.len() as u32, idx.len() as u32, tex.len());
        p.extend(m.positions);
        n.extend(m.normals);
        uv.extend(m.uvs);
        idx.extend(m.indices.iter().map(|i| i + vb));
        parts.extend(m.parts.into_iter().map(|c| CpuPart { first_index: c.first_index + ib, texture: c.texture.map(|t| t + tb), ..c }));
        tex.extend(m.textures);
    }
    finish(p, n, uv, idx, parts, tex, ModelKind::Effect)
}

fn offset(m: &mut CpuModel, d: [f32; 3]) {
    for p in &mut m.positions {
        for k in 0..3 {
            p[k] += d[k];
        }
    }
}

/// Blend class of the effect: its own style bits win; without any blend bit the part keeps the mode of its mesh.
fn apply_mode(m: &mut CpuModel, fx: AlphaMode) {
    if crate::models::is_blend(fx) {
        for p in &mut m.parts {
            p.mode = fx;
        }
    }
    m.pick = std::sync::Arc::new(crate::models::PickMesh { positions: m.positions.clone(), indices: m.indices.clone() });
}

/// Texture-only objects (`.eps`, `.els`) as quads; `None` when the file has no texture.
fn texture_sprite(fx: &Fx) -> Option<CpuModel> {
    let t = fx.texture.as_ref()?;
    let mode = match fx.alpha_mode() {
        AlphaMode::Opaque | AlphaMode::AlphaTest => AlphaMode::Additive,
        m => m,
    };
    let ct = cpu_texture(t);
    let (lo, hi) = (fx.header.vmin, fx.header.vmax);
    let sane = (0..3).all(|k| lo[k].is_finite() && hi[k].is_finite() && hi[k] >= lo[k] && hi[k] - lo[k] < 1.0e5);
    let (lo, hi) = if sane && hi[0] - lo[0] > 1.0 { (lo, hi) } else { ([-50.0, 0.0, -50.0], [50.0, 100.0, 50.0]) };
    Some(piece(quad(lo, hi, fx.kind == StuffKind::Particle), ct, mode))
}

fn bounds_box(fx: &Fx) -> CpuModel {
    let (lo, hi) = (fx.header.vmin, fx.header.vmax);
    let sane = (0..3).all(|k| lo[k].is_finite() && hi[k].is_finite() && hi[k] >= lo[k] && hi[k] - lo[k] < 1.0e5);
    let (lo, hi) = if sane { (lo, hi) } else { ([-50.0, 0.0, -50.0], [50.0, 100.0, 50.0]) };
    let corner = |k: usize| [if k & 1 == 0 { lo[0] } else { hi[0] }, if k & 2 == 0 { lo[1] } else { hi[1] }, if k & 4 == 0 { lo[2] } else { hi[2] }];
    let faces: [[usize; 4]; 6] = [[0, 1, 3, 2], [4, 5, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5], [0, 1, 5, 4], [2, 3, 7, 6]];
    let (mut p, mut n, mut uv, mut idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for f in faces {
        let b = p.len() as u32;
        p.extend(f.iter().map(|k| corner(*k)));
        n.extend([[0.0, 1.0, 0.0]; 4]);
        uv.extend([[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        idx.extend([b, b + 1, b + 2, b, b + 2, b + 3]);
    }
    piece((p, n, uv, idx), one_texel([200, 190, 120, 70]), AlphaMode::Blend)
}

/// A file a `.efx` / `.egs` / `.efk` / `.mfx` points at (path relative to the Data folder).
fn load_ref(data_dir: &Path, r: &str) -> Option<CpuModel> {
    let path = model_path(data_dir, r)?;
    match StuffKind::from_path(r) {
        k @ (StuffKind::Mesh | StuffKind::Billboard) => load_path(&path, k).ok().map(|mut m| {
            m.anim = None;
            m
        }),
        k @ (StuffKind::Particle | StuffKind::Lightmap) => texture_sprite(&Fx::parse(k, &std::fs::read(path).ok()?).ok()?),
        _ => None,
    }
}

/// Decodes an effect / glass object below `<data dir>\Object`. Pure function (worker threads).
pub fn load_effect(data_dir: &Path, name: &str, kind: StuffKind) -> Result<CpuModel, LoadError> {
    let fail = |s: String| LoadError { reason: s, unsupported_kind: false };
    let path = model_path(&data_dir.join("Object"), name).ok_or_else(|| fail(format!("file not found under {}\\Object", data_dir.display())))?;
    let fx = Fx::load(&path).map_err(|e| fail(e.to_string()))?;
    let mode = fx.alpha_mode();
    let mut out = match kind {
        StuffKind::Glass => {
            // thin plate: the header bounds are the plate (y = -1..1); drawn as one tinted translucent quad
            let [w, d] = fx.glass_size.unwrap_or([1000.0, 1000.0]);
            let (w, d) = (if w.is_finite() { w.clamp(1.0, 1.0e5) } else { 1000.0 }, if d.is_finite() { d.clamp(1.0, 1.0e5) } else { 1000.0 });
            let geo = quad([-w / 2.0, 0.0, -d / 2.0], [w / 2.0, 0.0, d / 2.0], false);
            // `quad` already lifts the plate 0.5 so it is not coplanar with a floor at the same height
            piece(geo, one_texel([170, 205, 230, 90]), AlphaMode::Blend)
        }
        StuffKind::Particle | StuffKind::Lightmap => texture_sprite(&fx).unwrap_or_else(|| bounds_box(&fx)),
        _ => {
            let mut parts: Vec<CpuModel> = fx.refs.iter().take(MAX_REFS).filter_map(|r| load_ref(data_dir, r)).collect();
            if kind == StuffKind::Flock {
                // a flock roams inside its bounds: show one member at the centre
                let (lo, hi) = (fx.header.vmin, fx.header.vmax);
                let mid = [0, 1, 2].map(|k| if lo[k].is_finite() && hi[k].is_finite() { (lo[k] + hi[k]) / 2.0 } else { 0.0 });
                parts.truncate(1);
                parts.iter_mut().for_each(|m| offset(m, mid));
            }
            if parts.is_empty() {
                bounds_box(&fx)
            } else {
                merge(parts)
            }
        }
    };
    apply_mode(&mut out, mode);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir_with(files: &[(&str, Vec<u8>)]) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!("cabal_fx_models_{}_{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        for (rel, b) in files {
            let p = d.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        }
        d
    }

    fn glass_bytes() -> Vec<u8> {
        let mut b = vec![3u8, 0xe8, 3, 0, 0, 9, 2, 0, 0, 0];
        for v in [-500.0f32, -1.0, -500.0, 500.0, 1.0, 500.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&[0x3f, 0xb0, 0, 0]);
        b.extend_from_slice(&1000.0f32.to_le_bytes());
        b.extend_from_slice(&1000.0f32.to_le_bytes());
        b.extend_from_slice(&[0, 0, 0, 0x2a]);
        b
    }

    #[test]
    fn glass_becomes_a_translucent_plate() {
        let d = dir_with(&[("Object/Object/snow/glass.gls", glass_bytes())]);
        let m = load_effect(&d, "Object\\snow\\glass.gls", StuffKind::Glass).unwrap();
        assert_eq!((m.kind, m.indices.len(), m.parts[0].mode), (ModelKind::Effect, 6, AlphaMode::Blend));
        assert!(m.positions.iter().all(|p| (p[1] - 0.5).abs() < 1e-5 && p[0].abs() <= 500.0));
        assert!(m.pick.indices.len() == 6, "the plate can be picked");
    }

    #[test]
    fn fx_draws_its_mesh_with_the_fx_blend_mode() {
        let mut efx = vec![3u8, 0xeb, 3, 0, 0, 6, 0xcc, 0x10, 0, 0];
        for v in [-10.0f32, 0.0, -10.0, 10.0, 20.0, 10.0] {
            efx.extend_from_slice(&v.to_le_bytes());
        }
        efx.extend_from_slice(&[0u8; 4]);
        efx.extend_from_slice(&1.0f32.to_le_bytes());
        efx.extend_from_slice(&[0, 0]);
        efx.extend_from_slice(&[0u8; 12]);
        efx.extend_from_slice(&1u16.to_le_bytes());
        let r = "object\\object\\fx\\flame.ebm";
        efx.extend_from_slice(&(r.len() as u16).to_le_bytes());
        efx.extend_from_slice(r.as_bytes());
        let d = dir_with(&[("Object/Object/fx/a.efx", efx), ("object/object/fx/flame.ebm", cabal_ebm::testdata::tiny_ebm(0x3ED))]);
        let m = load_effect(&d, "Object\\fx\\a.efx", StuffKind::Fx).unwrap();
        assert_eq!(m.kind, ModelKind::Effect);
        assert!(m.parts.iter().all(|p| p.mode == AlphaMode::Additive), "SS_RADIATING = additive");
        assert_eq!(m.indices.len(), 6);
        // a missing member falls back to the tinted bounds box
        let d2 = dir_with(&[("Object/Object/fx/a.efx", std::fs::read(d.join("Object/Object/fx/a.efx")).unwrap()), ("x", vec![0])]);
        let b = load_effect(&d2, "Object\\fx\\a.efx", StuffKind::Fx).unwrap();
        assert_eq!(b.indices.len(), 36);
    }

    #[test]
    fn merge_rebases_indices_and_textures() {
        let a = bounds_box(&Fx::parse(StuffKind::Glass, &glass_bytes()).unwrap());
        let b = bounds_box(&Fx::parse(StuffKind::Glass, &glass_bytes()).unwrap());
        let (na, nt) = (a.positions.len() as u32, a.textures.len());
        let m = merge(vec![a, b]);
        assert_eq!(m.textures.len(), 2 * nt);
        assert!(m.parts[1].texture == Some(nt) && m.parts[1].first_index == 36);
        assert!(m.indices[36..].iter().all(|i| *i >= na));
    }
}
