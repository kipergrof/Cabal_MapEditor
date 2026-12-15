//! Animation keys and CPU skinning of `.ebm` models (format notes: docs/ebm-format.md, "Animation").
//!
//! Keys are world-space node transforms: `animTM(t) = R(conj(q(t))) * T(pos(t))` (row vectors). A bone / rigid node moves
//! its vertices by `nodeTMInverse * animTM(t)`; at the bind pose that product is identity, so the stored vertices are
//! the bind pose and a skinned vertex is the weighted sum of its bones' transforms.
use crate::parse::{Ebm, MeshNode};

pub type Mat = [f32; 16];

pub const IDENTITY: Mat = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

/// One animated node (bone or mesh node, matched by name): keys are `(time in seconds, value)`, ascending.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Track {
    pub name: String,
    pub pos: Vec<(f32, [f32; 3])>,
    pub rot: Vec<(f32, [f32; 4])>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Clip {
    pub name: String,
    pub tracks: Vec<Track>,
}

impl Clip {
    /// Time of the last key of any track; the clip loops over `0..duration`.
    pub fn duration(&self) -> f32 {
        self.tracks.iter().flat_map(|t| t.pos.iter().map(|k| k.0).chain(t.rot.iter().map(|k| k.0))).fold(0.0, f32::max)
    }
}

/// Wraps `t` into `0..duration` (a clip without length stays at 0). Negative and huge times are safe.
pub fn wrap_time(t: f32, duration: f32) -> f32 {
    if !(duration > 0.0) || !t.is_finite() {
        return 0.0;
    }
    t.rem_euclid(duration)
}

/// Segment `(i, frac)` of ascending keys that contains `t`; clamps outside the key range.
fn segment<T>(keys: &[(f32, T)], t: f32) -> (usize, f32) {
    let n = keys.len();
    if n < 2 || t <= keys[0].0 {
        return (0, 0.0);
    }
    if t >= keys[n - 1].0 {
        return (n - 1, 0.0);
    }
    let j = keys.partition_point(|k| k.0 <= t);
    let (a, b) = (keys[j - 1].0, keys[j].0);
    (j - 1, if b > a { (t - a) / (b - a) } else { 0.0 })
}

/// Linear interpolation of position keys; `None` for an empty track.
pub fn sample_pos(keys: &[(f32, [f32; 3])], t: f32) -> Option<[f32; 3]> {
    let (i, f) = segment(keys, t);
    let a = keys.get(i)?.1;
    let b = keys.get(i + 1).map_or(a, |k| k.1);
    Some([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f])
}

/// Spherical interpolation (shortest arc) of rotation keys; `None` for an empty track.
pub fn sample_rot(keys: &[(f32, [f32; 4])], t: f32) -> Option<[f32; 4]> {
    let (i, f) = segment(keys, t);
    let a = keys.get(i)?.1;
    let b = keys.get(i + 1).map_or(a, |k| k.1);
    Some(slerp(a, b, f))
}

fn slerp(a: [f32; 4], mut b: [f32; 4], f: f32) -> [f32; 4] {
    let mut d: f32 = (0..4).map(|k| a[k] * b[k]).sum();
    if d < 0.0 {
        b = [-b[0], -b[1], -b[2], -b[3]];
        d = -d;
    }
    let (wa, wb) = if d > 0.9995 {
        (1.0 - f, f)
    } else {
        let th = d.clamp(-1.0, 1.0).acos();
        let s = th.sin();
        (((1.0 - f) * th).sin() / s, (f * th).sin() / s)
    };
    let q = [0, 1, 2, 3].map(|k| a[k] * wa + b[k] * wb);
    let l = q.iter().map(|x| x * x).sum::<f32>().sqrt();
    if l > 1e-12 {
        q.map(|x| x / l)
    } else {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// Row-vector rotation matrix for a key quaternion. The stored quaternion is the inverse of the rotation it
/// describes in the usual D3DX convention (verified: with it a skinned character keeps its triangle edge lengths,
/// without it the same model tears apart), so the vector part is negated.
pub fn key_rotation(q: [f32; 4]) -> Mat {
    let (x, y, z, w) = (-q[0], -q[1], -q[2], q[3]);
    let n = (x * x + y * y + z * z + w * w).sqrt();
    if n < 1e-12 {
        return IDENTITY;
    }
    let (x, y, z, w) = (x / n, y / n, z / n, w / n);
    [
        1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + z * w), 2.0 * (x * z - y * w), 0.0,
        2.0 * (x * y - z * w), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + x * w), 0.0,
        2.0 * (x * z + y * w), 2.0 * (y * z - x * w), 1.0 - 2.0 * (x * x + y * y), 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]
}

/// `a * b` for row vectors (apply `a` first).
pub fn mat_mul(a: &Mat, b: &Mat) -> Mat {
    let mut o = [0.0f32; 16];
    for i in 0..4 {
        for j in 0..4 {
            o[i * 4 + j] = (0..4).map(|k| a[i * 4 + k] * b[k * 4 + j]).sum();
        }
    }
    o
}

/// General 4x4 inverse (Gauss-Jordan with partial pivoting); `None` when singular.
pub fn mat_inverse(m: &Mat) -> Option<Mat> {
    let mut a = [[0.0f64; 8]; 4];
    for i in 0..4 {
        for j in 0..4 {
            a[i][j] = m[i * 4 + j] as f64;
        }
        a[i][4 + i] = 1.0;
    }
    for c in 0..4 {
        let p = (c..4).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
        if a[p][c].abs() < 1e-12 {
            return None;
        }
        a.swap(c, p);
        let d = a[c][c];
        a[c].iter_mut().for_each(|v| *v /= d);
        for r in 0..4 {
            if r != c {
                let f = a[r][c];
                let row = a[c];
                a[r].iter_mut().zip(row).for_each(|(v, s)| *v -= f * s);
            }
        }
    }
    let mut o = [0.0f32; 16];
    for i in 0..4 {
        for j in 0..4 {
            o[i * 4 + j] = a[i][4 + j] as f32;
        }
    }
    Some(o)
}

/// Transform of a track at `t`. A missing channel falls back to the bind pose (`inverse(nodeTMInverse)`).
pub fn track_matrix(tr: &Track, bind_inv: &Mat, t: f32) -> Mat {
    let world = mat_inverse(bind_inv).unwrap_or(IDENTITY);
    let mut m = match sample_rot(&tr.rot, t) {
        Some(q) => key_rotation(q),
        None => world,
    };
    let p = sample_pos(&tr.pos, t).unwrap_or([world[12], world[13], world[14]]);
    m[3] = 0.0;
    m[7] = 0.0;
    m[11] = 0.0;
    m[12] = p[0];
    m[13] = p[1];
    m[14] = p[2];
    m[15] = 1.0;
    m
}

#[inline]
fn xform_point(m: &Mat, p: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|j| p[0] * m[j] + p[1] * m[4 + j] + p[2] * m[8 + j] + m[12 + j])
}

#[inline]
fn xform_dir(m: &Mat, n: [f32; 3]) -> [f32; 3] {
    [0, 1, 2].map(|j| n[0] * m[j] + n[1] * m[4 + j] + n[2] * m[8 + j])
}

/// A bone or a mesh node of the file (bones first, then nodes in file order).
struct Rig {
    inv: Mat,
    track: Option<usize>,
    /// Index into the same list, `-1` = root.
    parent: i32,
}

/// How the vertices of one mesh node move.
enum Driver {
    /// Whole node follows one rig (`rigs` index).
    Rigid(usize),
    /// Per vertex `(start, len)` into `weights` = `(rig index, weight)`; vertices without influence stay at the bind pose.
    Skinned { ranges: Vec<(u32, u16)> },
}

struct NodeRig {
    first: usize,
    count: usize,
    driver: Driver,
}

/// Evaluates one clip of a model into positions / normals in the same vertex order as `Ebm::static_meshes()`.
pub struct Animator {
    clip: Clip,
    rigs: Vec<Rig>,
    /// v0x3ED files store keys relative to the parent node; later versions store world transforms.
    local_keys: bool,
    nodes: Vec<NodeRig>,
    weights: Vec<(u16, f32)>,
    bind_pos: Vec<[f32; 3]>,
    bind_nrm: Vec<[f32; 3]>,
    scale: f32,
    duration: f32,
}

fn drawable(n: &MeshNode) -> bool {
    !n.vertices.is_empty() && !n.indices.is_empty()
}

/// First version whose keys are world transforms (0x3ED keys are parent-relative; the data shows no exception).
pub const FIRST_WORLD_KEY_VERSION: u32 = 0x3EF;

impl Animator {
    /// First clip that moves at least one drawable vertex; `None` for static models.
    pub fn new(e: &Ebm) -> Option<Animator> {
        e.clips.iter().find_map(|c| Self::with_clip(e, c))
    }

    pub fn with_clip(e: &Ebm, clip: &Clip) -> Option<Animator> {
        let find = |name: &str| clip.tracks.iter().position(|t| t.name == name);
        let mut rigs: Vec<Rig> = e.bones.iter().map(|b| Rig { inv: b.node_tm_inverse, track: find(&b.name), parent: b.parent }).collect();
        rigs.extend(e.nodes.iter().map(|n| Rig { inv: n.node_tm_inverse, track: find(&n.name), parent: n.parent }));
        let nb = e.bones.len();
        let mut nodes = Vec::new();
        let (mut weights, mut bind_pos, mut bind_nrm) = (Vec::new(), Vec::new(), Vec::new());
        let mut moving = false;
        for (ni, n) in e.nodes.iter().enumerate().filter(|(_, n)| drawable(n)) {
            let first = bind_pos.len();
            bind_pos.extend(n.vertices.iter().map(|v| v.p));
            bind_nrm.extend(n.vertices.iter().map(|v| v.n));
            let driver = match &n.skin {
                Some(s) => {
                    let mut per: Vec<Vec<(u16, f32)>> = vec![Vec::new(); n.vertices.len()];
                    for (b, (vs, ws)) in s.influences.iter().enumerate() {
                        for (&v, &w) in vs.iter().zip(ws) {
                            if let Some(list) = per.get_mut(v as usize) {
                                if w > 0.0 && w.is_finite() && b < nb {
                                    list.push((b as u16, w));
                                }
                            }
                        }
                    }
                    let mut ranges = Vec::with_capacity(per.len());
                    for list in per {
                        let sum: f32 = list.iter().map(|x| x.1).sum();
                        ranges.push((weights.len() as u32, list.len() as u16));
                        weights.extend(list.into_iter().map(|(b, w)| (b, w / sum)));
                    }
                    Driver::Skinned { ranges }
                }
                None => Driver::Rigid(nb + ni),
            };
            nodes.push(NodeRig { first, count: n.vertices.len(), driver });
        }
        let local_keys = e.header.version < FIRST_WORLD_KEY_VERSION;
        let a = Animator { clip: clip.clone(), rigs, local_keys, nodes, weights, bind_pos, bind_nrm, scale: e.scale(), duration: clip.duration() };
        // moving = some drawable vertex is driven by a rig that is animated
        let animated: Vec<bool> = (0..a.rigs.len()).map(|i| a.is_animated(i)).collect();
        for n in &a.nodes {
            moving |= match &n.driver {
                Driver::Rigid(r) => animated[*r],
                Driver::Skinned { ranges } => ranges.iter().any(|&(st, len)| a.weights[st as usize..st as usize + len as usize].iter().any(|(b, _)| animated[*b as usize])),
            };
        }
        (moving && a.duration > 0.0).then_some(a)
    }

    /// A rig moves when it has a track, or (parent-relative keys) when an ancestor does.
    fn is_animated(&self, i: usize) -> bool {
        let (mut cur, mut guard) = (i as i32, 0);
        while cur >= 0 && (cur as usize) < self.rigs.len() && guard < 64 {
            let r = &self.rigs[cur as usize];
            if r.track.is_some() {
                return true;
            }
            if !self.local_keys {
                return false;
            }
            cur = r.parent;
            guard += 1;
        }
        false
    }

    /// Clip length in seconds.
    pub fn duration(&self) -> f32 {
        self.duration
    }

    pub fn clip_name(&self) -> &str {
        &self.clip.name
    }

    pub fn vertex_count(&self) -> usize {
        self.bind_pos.len()
    }

    /// World transform of rig `i` at `t`; with parent-relative keys the chain is composed (child first, then parent).
    fn world(&self, i: usize, t: f32, depth: u32) -> Mat {
        let r = &self.rigs[i];
        let bind_world = mat_inverse(&r.inv).unwrap_or(IDENTITY);
        let parent = (self.local_keys && depth < 64 && r.parent >= 0 && (r.parent as usize) < self.rigs.len() && r.parent as usize != i).then_some(r.parent as usize);
        let local = match (r.track, parent) {
            (Some(k), _) => track_matrix(&self.clip.tracks[k], &r.inv, t),
            // no key: stays where it was bound relative to its parent
            (None, Some(p)) => mat_mul(&bind_world, &self.rigs[p].inv),
            (None, None) => bind_world,
        };
        match parent {
            Some(p) => mat_mul(&local, &self.world(p, t, depth + 1)),
            None => local,
        }
    }

    /// Per rig: `nodeTMInverse * worldTM(t)`; identity for rigs that do not move.
    pub fn rig_matrices(&self, t: f32) -> Vec<Mat> {
        let t = wrap_time(t, self.duration);
        (0..self.rigs.len())
            .map(|i| {
                if !self.is_animated(i) {
                    return IDENTITY;
                }
                let m = mat_mul(&self.rigs[i].inv, &self.world(i, t, 0));
                // a few shipped files hold NaN keys / matrices: that node stays at its bind pose
                if m.iter().all(|c| c.is_finite()) { m } else { IDENTITY }
            })
            .collect()
    }

    /// Posed positions (model scale applied, like `static_meshes`) and normals at clip time `t` (looped).
    pub fn pose(&self, t: f32, pos: &mut Vec<[f32; 3]>, nrm: &mut Vec<[f32; 3]>) {
        let mats = self.rig_matrices(t);
        pos.clear();
        nrm.clear();
        pos.reserve(self.bind_pos.len());
        nrm.reserve(self.bind_pos.len());
        let s = self.scale;
        for n in &self.nodes {
            let range = n.first..n.first + n.count;
            match &n.driver {
                Driver::Rigid(r) => {
                    let m = &mats[*r];
                    pos.extend(self.bind_pos[range.clone()].iter().map(|p| xform_point(m, *p).map(|c| c * s)));
                    nrm.extend(self.bind_nrm[range].iter().map(|v| unit(xform_dir(m, *v), *v)));
                }
                Driver::Skinned { ranges } => {
                    for (k, &(start, len)) in ranges.iter().enumerate() {
                        let (p, v) = (self.bind_pos[n.first + k], self.bind_nrm[n.first + k]);
                        if len == 0 {
                            pos.push([p[0] * s, p[1] * s, p[2] * s]);
                            nrm.push(v);
                            continue;
                        }
                        let (mut ap, mut an) = ([0.0f32; 3], [0.0f32; 3]);
                        for &(b, w) in &self.weights[start as usize..start as usize + len as usize] {
                            let m = &mats[b as usize];
                            let (q, d) = (xform_point(m, p), xform_dir(m, v));
                            for j in 0..3 {
                                ap[j] += q[j] * w;
                                an[j] += d[j] * w;
                            }
                        }
                        pos.push(ap.map(|c| c * s));
                        nrm.push(unit(an, v));
                    }
                }
            }
        }
    }
}

fn unit(v: [f32; 3], fallback: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-9 && l.is_finite() {
        [v[0] / l, v[1] / l, v[2] / l]
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3)
    }

    #[test]
    fn position_keys_interpolate_and_clamp() {
        let k = vec![(0.0, [0.0, 0.0, 0.0]), (2.0, [10.0, 20.0, 30.0]), (4.0, [10.0, 20.0, 30.0])];
        assert_eq!(sample_pos(&k, 1.0), Some([5.0, 10.0, 15.0]));
        assert_eq!(sample_pos(&k, -3.0), Some([0.0, 0.0, 0.0]));
        assert_eq!(sample_pos(&k, 9.0), Some([10.0, 20.0, 30.0]));
        assert_eq!(sample_pos(&k[..1], 1.0), Some([0.0, 0.0, 0.0]));
        assert_eq!(sample_pos(&[], 1.0), None);
        // duplicate key times (a zero-length segment) must not divide by zero
        let d = vec![(1.0, [1.0, 0.0, 0.0]), (1.0, [3.0, 0.0, 0.0]), (2.0, [5.0, 0.0, 0.0])];
        assert!(sample_pos(&d, 1.0).unwrap()[0].is_finite());
    }

    #[test]
    fn rotation_keys_slerp_the_short_way() {
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let k = vec![(0.0, [0.0, 0.0, 0.0, 1.0]), (1.0, [0.0, 0.0, h, h])];
        let mid = sample_rot(&k, 0.5).unwrap();
        let a = (std::f32::consts::FRAC_PI_4 / 2.0).sin_cos();
        assert!((mid[2] - a.0).abs() < 1e-4 && (mid[3] - a.1).abs() < 1e-4, "{mid:?}");
        // q and -q are the same rotation: the interpolation must not swing through the long arc
        let neg = vec![(0.0, [0.0, 0.0, 0.0, 1.0]), (1.0, [0.0, 0.0, -h, -h])];
        let m = sample_rot(&neg, 0.5).unwrap();
        assert!(m[3] > 0.9 && (m[2] - a.0).abs() < 1e-4, "{m:?}");
    }

    #[test]
    fn time_wraps_into_the_clip() {
        assert!((wrap_time(5.5, 4.0) - 1.5).abs() < 1e-6);
        assert!((wrap_time(-0.5, 4.0) - 3.5).abs() < 1e-6);
        assert_eq!(wrap_time(3.0, 0.0), 0.0);
        assert_eq!(wrap_time(f32::NAN, 4.0), 0.0);
        let c = Clip { name: "x".into(), tracks: vec![Track { name: "a".into(), pos: vec![(0.0, [0.0; 3]), (4.0, [8.0, 0.0, 0.0])], rot: vec![] }] };
        let looped = |t: f32| sample_pos(&c.tracks[0].pos, wrap_time(t, c.duration())).unwrap()[0];
        assert!((looped(1.0) - 2.0).abs() < 1e-5 && (looped(5.0) - 2.0).abs() < 1e-5 && (looped(401.0) - 2.0).abs() < 1e-3);
    }

    #[test]
    fn inverse_and_product_compose() {
        let mut t = IDENTITY;
        t[12..15].copy_from_slice(&[3.0, -4.0, 5.0]);
        let r = key_rotation([0.0, 0.3, 0.0, 0.954]);
        let m = mat_mul(&r, &t);
        let id = mat_mul(&m, &mat_inverse(&m).unwrap());
        assert!((0..16).all(|i| (id[i] - IDENTITY[i]).abs() < 1e-4), "{id:?}");
        assert!(mat_inverse(&[0.0; 16]).is_none());
        // child of a parent: parent rotation then translation applies to the child's offset (hierarchy composition)
        let parent = mat_mul(&key_rotation([0.0, 0.0, -std::f32::consts::FRAC_1_SQRT_2, std::f32::consts::FRAC_1_SQRT_2]), &t);
        let mut child = IDENTITY;
        child[12] = 10.0;
        let w = mat_mul(&child, &parent);
        // key rotation (0,0,-s,c) with the conjugate convention = +90 degrees about Z: (10,0,0) -> (0,10,0) + (3,-4,5)
        assert!(close([w[12], w[13], w[14]], [3.0, 6.0, 5.0]), "{:?}", &w[12..15]);
    }
}

#[cfg(test)]
mod strip_tests {
    use super::*;
    use crate::testdata::skinned_strip_ebm;

    fn near(a: [f32; 3], b: [f32; 3]) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() < 1e-3)
    }

    #[test]
    fn two_bone_strip_skins_at_the_ends_and_in_between() {
        let e = Ebm::parse(&skinned_strip_ebm()).unwrap();
        assert_eq!((e.bones.len(), e.clips.len(), e.clips[0].tracks.len()), (2, 1, 2));
        let a = Animator::new(&e).expect("animated");
        assert_eq!((a.vertex_count(), a.duration()), (6, 1.0));
        let (mut p, mut n) = (Vec::new(), Vec::new());
        // bind pose at t = 0 (and at the loop point)
        a.pose(0.0, &mut p, &mut n);
        let rest: Vec<[f32; 3]> = e.static_meshes()[0].positions.clone();
        assert!(p.iter().zip(&rest).all(|(x, y)| near(*x, *y)), "{p:?}");
        // t just below the clip end: b1 has turned a quarter turn about its pivot (0,100,0)
        a.pose(0.999_99, &mut p, &mut n);
        assert!(near(p[0], [0.0, 0.0, 0.0]) && near(p[1], [10.0, 0.0, 0.0]), "row 0 follows b0 only: {p:?}");
        assert!(near(p[4], [0.0, 100.0, 0.0]) && near(p[5], [0.0, 90.0, 0.0]), "row 2 follows b1 only: {p:?}");
        assert!(near(p[3], [-20.0, 70.0, 0.0]), "row 1 is the 50/50 blend: {:?}", p[3]);
        assert!(n.iter().all(|v| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2] - 1.0).abs() < 1e-3));
        // looping: one full period later the pose is the same
        let (mut q, mut m) = (Vec::new(), Vec::new());
        a.pose(0.4, &mut p, &mut n);
        a.pose(3.4, &mut q, &mut m);
        assert!(p.iter().zip(&q).all(|(x, y)| near(*x, *y)));
    }

    #[test]
    fn old_files_compose_parent_relative_keys_down_the_hierarchy() {
        let mut e = Ebm::parse(&skinned_strip_ebm()).unwrap();
        e.header.version = 0x3ED;
        // parent b0 slides 5 units along x; the child keeps its own (parent-relative) turn
        let mut clip = e.clips[0].clone();
        clip.tracks[0].pos[1].1 = [5.0, 0.0, 0.0];
        let a = Animator::with_clip(&e, &clip).unwrap();
        let (mut p, mut n) = (Vec::new(), Vec::new());
        a.pose(0.999_99, &mut p, &mut n);
        assert!(near(p[0], [5.0, 0.0, 0.0]), "{p:?}");
        assert!(near(p[4], [5.0, 100.0, 0.0]) && near(p[5], [5.0, 90.0, 0.0]), "child inherits the parent move: {p:?}");
        // same data read as world keys (0x3EF): the child ignores the parent
        e.header.version = 0x3EF;
        let b = Animator::with_clip(&e, &clip).unwrap();
        b.pose(0.999_99, &mut p, &mut n);
        assert!(near(p[4], [0.0, 100.0, 0.0]), "{p:?}");
    }

    #[test]
    fn truncated_animation_chunk_is_an_error_not_a_panic() {
        let b = skinned_strip_ebm();
        let anim_at = b.windows(4).rposition(|w| w == crate::parse::SIG_ANIM.to_le_bytes()).unwrap();
        for cut in 0..b.len() {
            let r = Ebm::parse(&b[..cut]);
            assert!(r.is_err(), "prefix of {cut} bytes parsed");
            if cut > anim_at {
                assert!(matches!(r, Err(crate::Error::Truncated { .. })), "cut {cut}: {r:?}");
            }
        }
        // absurd key counts must not allocate or overflow
        let mut bad = b.clone();
        let at = b.len() - (2 * 20 + 4 + 2 * 16 + 4); // pos key count of the last track
        bad[at..at + 4].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(Ebm::parse(&bad).is_err());
        assert!(Ebm::parse(&b).is_ok());
    }
}
