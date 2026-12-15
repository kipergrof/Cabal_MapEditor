//! Synthetic `.ebm` / `.ebs` files for tests (no game data needed).
use crate::parse::{SIG_ANIM, SIG_BONE, SIG_MATERIAL, SIG_MESH, SIG_SKIN};
use cabal_map::testdata::dds_dxt1;

fn f(b: &mut Vec<u8>, v: &[f32]) {
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
}

fn s(b: &mut Vec<u8>, t: &str) {
    b.extend_from_slice(&(t.len() as u16).to_le_bytes());
    b.extend_from_slice(t.as_bytes());
}

const IDENT: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// A 100x100 quad (2 triangles) with one embedded 64x64 DXT1 texture. `version` is 0x3ED..=0x3F1.
pub fn tiny_ebm(version: u32) -> Vec<u8> {
    let mut b = vec![3u8];
    b.extend_from_slice(&version.to_le_bytes());
    b.push(1);
    b.extend_from_slice(&0u32.to_le_bytes());
    f(&mut b, &[0.0, 0.0, 0.0, 100.0, 100.0, 0.0]);
    b.extend_from_slice(&100u32.to_le_bytes());
    b.extend_from_slice(&SIG_MATERIAL.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    f(&mut b, &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    s(&mut b, "tex.dds");
    let t = dds_dxt1(64, 64, [200, 60, 60]);
    b.extend_from_slice(&(t.len() as i32).to_le_bytes());
    b.extend_from_slice(&t);
    b.push(0);
    f(&mut b, &[0.0, 0.0]);
    b.extend_from_slice(&(-1i32).to_le_bytes());
    b.push(0);
    f(&mut b, &[0.0, 0.0]);
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&SIG_BONE.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&SIG_MESH.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    s(&mut b, "quad");
    f(&mut b, &IDENT);
    f(&mut b, &IDENT);
    b.extend_from_slice(&(-1i32).to_le_bytes());
    b.push(0);
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    if version >= 0x3F1 {
        s(&mut b, "");
    }
    for (x, y, u, v) in [(0.0, 0.0, 0.0, 1.0), (100.0, 0.0, 1.0, 1.0), (100.0, 100.0, 1.0, 0.0), (0.0, 100.0, 0.0, 0.0)] {
        f(&mut b, &[x, y, 0.0, 0.0, 0.0, -1.0, u, v]);
    }
    for i in [0u16, 1, 2, 0, 2, 3] {
        b.extend_from_slice(&i.to_le_bytes());
    }
    b.extend_from_slice(&SIG_SKIN.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&SIG_ANIM.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    if version == 0x3EE {
        b.extend_from_slice(&0u16.to_le_bytes());
    }
    b
}

/// Axis-aligned box `lo..hi` as 12 triangles (model space), for footprint tests.
pub fn box_geometry(lo: [f32; 3], hi: [f32; 3]) -> (Vec<[f32; 3]>, Vec<[u16; 3]>) {
    let v: Vec<[f32; 3]> = (0..8).map(|k| [if k & 1 == 0 { lo[0] } else { hi[0] }, if k & 2 == 0 { lo[1] } else { hi[1] }, if k & 4 == 0 { lo[2] } else { hi[2] }]).collect();
    let quads = [[0u16, 1, 3, 2], [4, 5, 7, 6], [0, 1, 5, 4], [2, 3, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5]];
    let tris = quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
    (v, tris)
}

/// A mesh-only `.ebm` with the given geometry (one untextured material, no bones). `styles` are the header `SS_*` bits.
pub fn mesh_ebm(version: u32, styles: u32, verts: &[[f32; 3]], tris: &[[u16; 3]]) -> Vec<u8> {
    let mut b = vec![3u8];
    b.extend_from_slice(&version.to_le_bytes());
    b.push(1);
    b.extend_from_slice(&styles.to_le_bytes());
    f(&mut b, &[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    b.extend_from_slice(&100u32.to_le_bytes());
    b.extend_from_slice(&SIG_MATERIAL.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    f(&mut b, &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    s(&mut b, "");
    b.extend_from_slice(&0i32.to_le_bytes());
    b.push(0);
    f(&mut b, &[0.0, 0.0]);
    b.extend_from_slice(&(-1i32).to_le_bytes());
    b.push(0);
    f(&mut b, &[0.0, 0.0]);
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&SIG_BONE.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&SIG_MESH.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    s(&mut b, "geo");
    f(&mut b, &IDENT);
    f(&mut b, &IDENT);
    b.extend_from_slice(&(-1i32).to_le_bytes());
    b.push(0);
    b.extend_from_slice(&(verts.len() as u16).to_le_bytes());
    b.extend_from_slice(&(tris.len() as u16).to_le_bytes());
    if version >= 0x3F1 {
        s(&mut b, "");
    }
    for v in verts {
        f(&mut b, &[v[0], v[1], v[2], 0.0, 1.0, 0.0, 0.0, 0.0]);
    }
    for t in tris {
        for i in t {
            b.extend_from_slice(&i.to_le_bytes());
        }
    }
    b.extend_from_slice(&SIG_SKIN.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b.extend_from_slice(&SIG_ANIM.to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    if version == 0x3EE {
        b.extend_from_slice(&0u16.to_le_bytes());
    }
    b
}

/// A skinned 2-bone strip with one animation (v0x3EF): rows at y = 0, 50, 100 (x = 0, 10), bone `b0` at the origin
/// drives row 0, bone `b1` (pivot at y = 100) drives row 2, row 1 is shared 50/50. In clip `idle` (1 s) `b1` turns by
/// a quarter turn about Z (stored quaternion (0, 0, sin 45, cos 45)); `b0` stays.
pub fn skinned_strip_ebm() -> Vec<u8> {
    let mut b = vec![3u8];
    b.extend_from_slice(&0x3EFu32.to_le_bytes());
    b.push(1);
    b.extend_from_slice(&0u32.to_le_bytes());
    f(&mut b, &[-100.0, 0.0, 0.0, 100.0, 100.0, 0.0]);
    b.extend_from_slice(&100u32.to_le_bytes());
    b.extend_from_slice(&SIG_MATERIAL.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    f(&mut b, &[1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
    s(&mut b, "");
    b.extend_from_slice(&0i32.to_le_bytes());
    b.push(0);
    f(&mut b, &[0.0, 0.0]);
    b.extend_from_slice(&(-1i32).to_le_bytes());
    b.push(0);
    f(&mut b, &[0.0, 0.0]);
    b.extend_from_slice(&0u32.to_le_bytes());
    // bones: nodeTMInverse = inverse of the bind world transform (translation in row 3)
    let mut inv1 = IDENT;
    inv1[13] = -100.0;
    b.extend_from_slice(&SIG_BONE.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    for (name, parent, inv) in [("b0", -1i32, IDENT), ("b1", 0, inv1)] {
        s(&mut b, name);
        b.extend_from_slice(&parent.to_le_bytes());
        f(&mut b, &inv);
        f(&mut b, &IDENT);
    }
    b.extend_from_slice(&SIG_MESH.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    s(&mut b, "strip");
    f(&mut b, &IDENT);
    f(&mut b, &IDENT);
    b.extend_from_slice(&(-1i32).to_le_bytes());
    b.push(0);
    b.extend_from_slice(&6u16.to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    for (x, y) in [(0.0, 0.0), (10.0, 0.0), (0.0, 50.0), (10.0, 50.0), (0.0, 100.0), (10.0, 100.0)] {
        f(&mut b, &[x, y, 0.0, 0.0, 0.0, -1.0, 0.0, 0.0]);
    }
    for i in [0u16, 1, 2, 1, 3, 2, 2, 3, 4, 3, 5, 4] {
        b.extend_from_slice(&i.to_le_bytes());
    }
    b.extend_from_slice(&SIG_SKIN.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    for (verts, weights) in [([0u32, 1, 2, 3], [1.0f32, 1.0, 0.5, 0.5]), ([2, 3, 4, 5], [0.5, 0.5, 1.0, 1.0])] {
        b.extend_from_slice(&4i32.to_le_bytes());
        for v in verts {
            b.extend_from_slice(&v.to_le_bytes());
        }
        f(&mut b, &weights);
    }
    b.extend_from_slice(&SIG_ANIM.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    s(&mut b, "idle");
    b.extend_from_slice(&2u16.to_le_bytes());
    let h = std::f32::consts::FRAC_1_SQRT_2;
    for (name, y, q1) in [("b0", 0.0f32, [0.0f32, 0.0, 0.0, 1.0]), ("b1", 100.0, [0.0, 0.0, h, h])] {
        s(&mut b, name);
        b.extend_from_slice(&2i32.to_le_bytes());
        for t in [0.0f32, 1.0] {
            f(&mut b, &[t, 0.0, y, 0.0]);
        }
        b.extend_from_slice(&2i32.to_le_bytes());
        f(&mut b, &[0.0, 0.0, 0.0, 0.0, 1.0]);
        f(&mut b, &[1.0, q1[0], q1[1], q1[2], q1[3]]);
    }
    b
}

/// A cross-style billboard with an embedded 32x32 DXT1 texture.
pub fn tiny_ebs() -> Vec<u8> {
    let mut b = vec![3u8];
    b.extend_from_slice(&0x3E8u32.to_le_bytes());
    b.push(0);
    b.extend_from_slice(&0u32.to_le_bytes());
    f(&mut b, &[-50.0, 0.0, -50.0, 50.0, 100.0, 50.0]);
    b.extend_from_slice(&0u32.to_le_bytes());
    s(&mut b, "grass.dds");
    let t = dds_dxt1(32, 32, [60, 180, 60]);
    b.extend_from_slice(&(t.len() as u32).to_le_bytes());
    b.extend_from_slice(&t);
    f(&mut b, &[100.0, 100.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    b.push(1);
    b.extend_from_slice(&[0u8; 68]);
    for v in [1i32, 1, 1] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// Writes the synthetic client-style tree used by `cabal_map::testdata::tiny_mcl`:
/// `Object/Object/test/house.EBM`, `tree.EBM` and `Object/Billboard/grass.ebs`.
pub fn write_tiny_objects(data_dir: &std::path::Path) {
    let o = data_dir.join("Object").join("Object").join("test");
    let bb = data_dir.join("Object").join("Billboard");
    std::fs::create_dir_all(&o).unwrap();
    std::fs::create_dir_all(&bb).unwrap();
    std::fs::write(o.join("house.EBM"), tiny_ebm(0x3ED)).unwrap();
    std::fs::write(o.join("tree.EBM"), tiny_ebm(0x3F1)).unwrap();
    std::fs::write(bb.join("grass.ebs"), tiny_ebs()).unwrap();
}
