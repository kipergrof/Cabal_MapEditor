//! Entity placement exactly as the client draws it, plus the alignment report used to verify it.
//!
//! Client behaviour (observed): the object record (pos, quaternion, scale) is applied as
//! `D3DXMatrixTransformation` = S * R(q) * T with row vectors. R is the stock D3DX quaternion matrix, whose row-vector
//! product equals the usual `q v q*` rotation (checked in `d3dx_matrix_equals_quaternion_rotation`), so the editor's
//! `rotate()` is the same mapping. Y: after loading, the terrain height under (x, z) is added to `pos.y` for everything
//! except water/glass stuff. The stuff's own header scale is baked into the mesh by `cabal-ebm` (applied inside the
//! stuff render, i.e. before the entity matrix: world = local * S * R * T). Draw culling/picking uses the stuff
//! vMin/vMax copied from the `.mcl`.
use crate::util::rotate;
use cabal_map::mcl::*;

pub type V3 = [f32; 3];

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

/// World AABB of a model-space box (8 transformed corners).
#[cfg(test)]
pub fn world_bounds(pos: V3, rot: [f32; 4], scale: V3, ground: f32, lo: V3, hi: V3) -> (V3, V3) {
    let (mut mn, mut mx) = ([f32::MAX; 3], [f32::MIN; 3]);
    for k in 0..8 {
        let c = [if k & 1 == 0 { lo[0] } else { hi[0] }, if k & 2 == 0 { lo[1] } else { hi[1] }, if k & 4 == 0 { lo[2] } else { hi[2] }];
        let w = place_point(pos, rot, scale, ground, c);
        for a in 0..3 {
            mn[a] = mn[a].min(w[a]);
            mx[a] = mx[a].max(w[a]);
        }
    }
    (mn, mx)
}

pub fn blocked(m: &Mcl, x: f32, z: f32) -> Option<bool> {
    if x < 0.0 || z < 0.0 || x >= 25600.0 || z >= 25600.0 {
        return None;
    }
    Some(m.aget((x / CELL) as usize, (z / CELL) as usize) & 1 != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hypothesis {
    /// The derivation above.
    Client,
    /// Quaternion conjugated: yaw sign flipped.
    YawFlipped,
    /// X mirrored in model space (handedness).
    MirroredX,
    /// An extra +90 degree yaw.
    Yaw90,
    /// The client transform but the object moved 1.5 cells: the chance baseline.
    Shifted,
}

impl Hypothesis {
    pub const ALL: [Hypothesis; 5] = [Hypothesis::Client, Hypothesis::YawFlipped, Hypothesis::MirroredX, Hypothesis::Yaw90, Hypothesis::Shifted];
    pub fn label(self) -> &'static str {
        match self {
            Hypothesis::Client => "client transform",
            Hypothesis::YawFlipped => "yaw sign flipped",
            Hypothesis::MirroredX => "X mirrored",
            Hypothesis::Yaw90 => "extra yaw +90",
            Hypothesis::Shifted => "shifted 150/90 (baseline)",
        }
    }
    pub fn place(self, e: &Placed, ground: f32, p: V3) -> V3 {
        match self {
            Hypothesis::Client => place_point(e.pos, e.rot, e.scale, ground, p),
            Hypothesis::YawFlipped => place_point(e.pos, [-e.rot[0], -e.rot[1], -e.rot[2], e.rot[3]], e.scale, ground, p),
            Hypothesis::MirroredX => place_point(e.pos, e.rot, e.scale, ground, [-p[0], p[1], p[2]]),
            Hypothesis::Yaw90 => {
                let s = std::f32::consts::FRAC_1_SQRT_2;
                let q = cabal_map::edit::quat_mul([0.0, s, 0.0, s], e.rot);
                place_point(e.pos, q, e.scale, ground, p)
            }
            Hypothesis::Shifted => {
                let w = place_point(e.pos, e.rot, e.scale, ground, p);
                [w[0] + 150.0, w[1], w[2] + 90.0]
            }
        }
    }
}

#[derive(Default, Clone, Debug)]
pub struct AlignRow {
    pub samples: u64,
    /// Samples whose own cell (on the wall plane) is blocked.
    pub on_blocked: u64,
}

impl AlignRow {
    pub fn pct_on(&self) -> f64 {
        if self.samples == 0 { 0.0 } else { 100.0 * self.on_blocked as f64 / self.samples as f64 }
    }
}

/// Wall alignment statistic of one placed model: tall (>= 150 u), near-vertical triangles are sampled every 50 u along
/// their horizontal extent; a sample counts when the cell it lies in is blocked (the game blocks the cells that walls
/// stand on). A wrong rotation / mirror / offset moves the walls onto walkable cells and lowers the share.
pub fn wall_alignment(m: &Mcl, e: &Placed, ground: f32, positions: &[V3], indices: &[u32], hyp: Hypothesis, out: &mut AlignRow) {
    for t in indices.chunks_exact(3) {
        let w: Vec<V3> = t.iter().map(|&i| hyp.place(e, ground, positions[i as usize])).collect();
        let (a, b, c) = (w[0], w[1], w[2]);
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let nl = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if nl < 1.0 || n[1].abs() / nl > 0.15 {
            continue;
        }
        let ymin = a[1].min(b[1]).min(c[1]);
        let ymax = a[1].max(b[1]).max(c[1]);
        if ymax - ymin < 150.0 {
            continue;
        }
        // horizontal extent: the farthest pair of vertices in XZ
        let (mut best, mut pa, mut pb) = (0.0f32, a, b);
        for (p, q) in [(a, b), (b, c), (a, c)] {
            let d = (p[0] - q[0]).powi(2) + (p[2] - q[2]).powi(2);
            if d > best {
                best = d;
                pa = p;
                pb = q;
            }
        }
        let len = best.sqrt();
        if len < 60.0 {
            continue;
        }
        let hn = ((n[0] * n[0] + n[2] * n[2]) as f32).sqrt().max(1e-6);
        let (nx, nz) = (n[0] / hn, n[2] / hn);
        let steps = (len / 50.0).ceil() as usize;
        for s in 0..=steps {
            let f = s as f32 / steps as f32;
            let (px, pz) = (pa[0] + (pb[0] - pa[0]) * f, pa[2] + (pb[2] - pa[2]) * f);
            let (s1, s2) = (blocked(m, px + nx * 70.0, pz + nz * 70.0), blocked(m, px - nx * 70.0, pz - nz * 70.0));
            if let (Some(_), Some(_), Some(s0)) = (s1, s2, blocked(m, px, pz)) {
                out.samples += 1;
                out.on_blocked += s0 as u64;
            }
        }
    }
}

/// `cabal-map-editor --align-report <mcl>`: wall alignment statistic per hypothesis (no window).
pub fn align_main(path: &std::path::Path) -> i32 {
    let m = match Mcl::load(path) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{}: {}", path.display(), e.0);
            return 2;
        }
    };
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let Some(dd) = abs.ancestors().nth(2).filter(|d| d.join("Object").is_dir()).map(|d| d.to_path_buf()) else {
        eprintln!("no Data\\Object next to the map");
        return 2;
    };
    let mut survey: std::collections::BTreeMap<String, (usize, usize)> = std::collections::BTreeMap::new();
    let mut inst_per_stuff = vec![0usize; m.stuffs.len()];
    for e in m.entities.iter().chain(m.stepables.iter()) {
        if let Some(c) = usize::try_from(e.stuff).ok().and_then(|i| inst_per_stuff.get_mut(i)) {
            *c += 1;
        }
    }
    let meshes: Vec<Option<crate::models::CpuModel>> = m
        .stuffs
        .iter()
        .enumerate()
        .map(|(si, s)| {
            let name = decode_cp949(&s.name);
            let kind = cabal_ebm::StuffKind::from_path(&name);
            let label = crate::models::kind_label(kind).to_string();
            let n = inst_per_stuff[si];
            let ent = survey.entry(label).or_insert((0, 0));
            match crate::models::load_model(Some(&dd), &name) {
                Ok(c) => {
                    ent.0 += n;
                    if c.kind == crate::models::ModelKind::Mesh { Some(c) } else { None }
                }
                Err(e) => {
                    ent.1 += n;
                    if !e.unsupported_kind {
                        eprintln!("  load failed: {} ({})", name, e.reason);
                    }
                    None
                }
            }
        })
        .collect();
    let mut rows: Vec<AlignRow> = Hypothesis::ALL.iter().map(|_| AlignRow::default()).collect();
    // second table: only objects whose yaw is not 0/180 degrees (a sign or mirror error is invisible on those)
    let mut rows_rot: Vec<AlignRow> = Hypothesis::ALL.iter().map(|_| AlignRow::default()).collect();
    let (mut n_ent, mut n_mesh) = (0usize, 0usize);
    for e in m.entities.iter().chain(m.stepables.iter()) {
        n_ent += 1;
        let Some(Some(cm)) = usize::try_from(e.stuff).ok().and_then(|i| meshes.get(i)) else { continue };
        n_mesh += 1;
        let g = client_height(&m, e.pos[0], e.pos[2]);
        let rotated = e.rot[1].abs() > 0.12 && e.rot[1].abs() < 0.99;
        for (k, h) in Hypothesis::ALL.iter().enumerate() {
            wall_alignment(&m, e, g, &cm.positions, &cm.indices, *h, &mut rows[k]);
            if rotated {
                wall_alignment(&m, e, g, &cm.positions, &cm.indices, *h, &mut rows_rot[k]);
            }
        }
    }
    println!("{}: stuff kinds (instances loaded / not loaded):", path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default());
    for (k, (ok, bad)) in &survey {
        println!("  {:<18} {:>6} / {:>6}", k, ok, bad);
    }
    if let Some(e) = m.entities.iter().find(|e| m.stuffs.get(e.stuff as usize).is_some_and(|s| decode_cp949(&s.name).to_lowercase().ends_with(".ebs"))) {
        println!("  first billboard instance at cell ({}, {})", (e.pos[0] / CELL) as i32, (e.pos[2] / CELL) as i32);
    }
    let blocked_cells = m.attr.iter().filter(|a| **a & 1 != 0).count();
    let world = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    println!("{}: {} entities+stepables, {} with a mesh; base rate: {:.1}% of cells blocked; wall samples = points along tall vertical triangles", world, n_ent, n_mesh, 100.0 * blocked_cells as f64 / m.attr.len() as f64);
    for (title, set) in [("all objects", &rows), ("objects with yaw not 0/180 only", &rows_rot)] {
        println!(" {}:", title);
        for (h, r) in Hypothesis::ALL.iter().zip(set.iter()) {
            println!("  {:<28} samples {:>8}  wall cell blocked {:>6.2}%", h.label(), r.samples, r.pct_on());
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn yaw(deg: f32) -> [f32; 4] {
        cabal_map::edit::quat_from_euler_deg(deg, 0.0, 0.0)
    }

    #[test]
    fn d3dx_matrix_equals_quaternion_rotation() {
        // D3DXMatrixRotationQuaternion rows (row vectors: v' = v * M) for an arbitrary unit quaternion
        let q = cabal_map::edit::quat_from_euler_deg(37.0, 12.0, -50.0);
        let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
        let m = [
            [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w)],
            [2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w)],
            [2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y)],
        ];
        for v in [[1.0f32, 0.0, 0.0], [0.0, 1.0, 0.0], [0.3, -2.0, 5.0]] {
            let d3dx = [
                v[0] * m[0][0] + v[1] * m[1][0] + v[2] * m[2][0],
                v[0] * m[0][1] + v[1] * m[1][1] + v[2] * m[2][1],
                v[0] * m[0][2] + v[1] * m[1][2] + v[2] * m[2][2],
            ];
            let r = rotate(q, v);
            for k in 0..3 {
                assert!((d3dx[k] - r[k]).abs() < 1e-4, "{d3dx:?} vs {r:?}");
            }
        }
    }

    #[test]
    fn yaw_90_turns_plus_x_to_minus_z() {
        // D3DXMatrixRotationY(90 deg) on a row vector: (1,0,0) -> (0,0,-1)
        let r = rotate(yaw(90.0), [1.0, 0.0, 0.0]);
        assert!(r[0].abs() < 1e-5 && r[1].abs() < 1e-5 && (r[2] + 1.0).abs() < 1e-5, "{r:?}");
    }

    #[test]
    fn known_entity_world_bounds() {
        // model box x -100..300, y 0..500, z -50..50; scale (2,1,3); yaw 90; at (1000, 40, 2000) on ground 200
        let (mn, mx) = world_bounds([1000.0, 40.0, 2000.0], yaw(90.0), [2.0, 1.0, 3.0], 200.0, [-100.0, 0.0, -50.0], [300.0, 500.0, 50.0]);
        // scaled box x -200..600, z -150..150; yaw 90 maps (x, z) -> (z, -x): world x = z, world z = -x
        let want_mn = [1000.0 - 150.0, 240.0, 2000.0 - 600.0];
        let want_mx = [1000.0 + 150.0, 740.0, 2000.0 + 200.0];
        for k in 0..3 {
            assert!((mn[k] - want_mn[k]).abs() < 0.01 && (mx[k] - want_mx[k]).abs() < 0.01, "axis {k}: {mn:?} {mx:?}");
        }
    }

    #[test]
    fn client_height_matches_the_terrain_triangles() {
        // a plane h = 10 x + 20 z (cell units) is represented exactly by both triangles
        let plane = |x: usize, z: usize| 10.0 * x as f32 + 20.0 * z as f32;
        let h = client_height_with(plane, 150.0, 130.0);
        assert!((h - (15.0 + 26.0)).abs() < 0.01, "{h}");
    }
}
