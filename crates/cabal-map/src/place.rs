//! Entity placement and terrain height exactly as the client computes them. Shared by the viewport and the shadow baker.
//!
//! The object record (pos, quaternion, scale) is applied as `S * R(q) * T` with row vectors, which equals the usual
//! `q v q*` rotation. After loading, the terrain height under (x, z) is added to `pos.y` (except water/glass stuff).
use crate::mcl::*;

pub type V3 = [f32; 3];

/// Rotates `v` by the unit quaternion `q` (x, y, z, w).
pub fn rotate(q: [f32; 4], v: V3) -> V3 {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
    [v[0] + w * t[0] + (y * t[2] - z * t[1]), v[1] + w * t[1] + (z * t[0] - x * t[2]), v[2] + w * t[2] + (x * t[1] - y * t[0])]
}

/// Client terrain height: triangle interpolation along the (x,z)-(x+1,z+1) diagonal.
pub fn client_height(m: &Mcl, x: f32, z: f32) -> f32 {
    client_height_with(|ix, iz| m.hget(ix, iz), x, z)
}

pub fn client_height_with(hget: impl Fn(usize, usize) -> f32, x: f32, z: f32) -> f32 {
    let (fx, fz) = ((x / CELL).clamp(0.0, 255.999), (z / CELL).clamp(0.0, 255.999));
    let (ix, iz) = (fx as usize, fz as usize);
    let (ax, az) = (fx - ix as f32, fz - iz as f32);
    let (h1, h2, h3, h4) = (hget(ix, iz), hget(ix + 1, iz), hget(ix, iz + 1), hget(ix + 1, iz + 1));
    if ax > az {
        h2 + (1.0 - ax) * (h1 - h2) + az * (h4 - h2)
    } else {
        h3 + ax * (h4 - h3) + (1.0 - az) * (h1 - h3)
    }
}

/// World position of a model-space point of a placed object: p * S * R + T, T.y including the terrain height.
pub fn place_point(pos: V3, rot: [f32; 4], scale: V3, ground: f32, p: V3) -> V3 {
    let r = rotate(rot, [p[0] * scale[0], p[1] * scale[1], p[2] * scale[2]]);
    [r[0] + pos[0], r[1] + pos[1] + ground, r[2] + pos[2]]
}
