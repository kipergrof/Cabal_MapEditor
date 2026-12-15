//! Group edits on placed models: translate / rotate / scale about a pivot, snap to ground, and batch edit operations
//! that are exactly one undo step (transform, delete, clone).
//!
//! An entity's Y is stored relative to the terrain: the client adds the terrain height under (x, z) when it draws the
//! model. All maths here works on that stored (relative) Y; the terrain only enters through `snap`.
use crate::edit::{Editor, Report};
use crate::mcl::*;
use crate::surface::Surface;
use crate::{Error, Result};

/// Side length of the map in world units.
pub const WORLD: f32 = CELL * A_DIM as f32;
pub type V3 = [f32; 3];
pub type Q = [f32; 4];

/// Position, rotation (quaternion x,y,z,w) and scale of one placed model.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tr {
    pub pos: V3,
    pub rot: Q,
    pub scale: V3,
}

impl Tr {
    pub fn of(p: &Placed) -> Tr {
        Tr { pos: p.pos, rot: p.rot, scale: p.scale }
    }
}

fn d3(v: V3) -> [f64; 3] {
    [v[0] as f64, v[1] as f64, v[2] as f64]
}
fn dq(q: Q) -> [f64; 4] {
    [q[0] as f64, q[1] as f64, q[2] as f64, q[3] as f64]
}
fn q32(q: [f64; 4]) -> Q {
    [q[0] as f32, q[1] as f32, q[2] as f32, q[3] as f32]
}
fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}
fn qnorm(q: [f64; 4]) -> [f64; 4] {
    let l = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if l < 1e-12 {
        [0.0, 0.0, 0.0, 1.0]
    } else {
        [q[0] / l, q[1] / l, q[2] / l, q[3] / l]
    }
}
/// q v q* (same mapping as the placement matrix).
fn qrot(q: [f64; 4], v: [f64; 3]) -> [f64; 3] {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
    [v[0] + w * t[0] + (y * t[2] - z * t[1]), v[1] + w * t[1] + (z * t[0] - x * t[2]), v[2] + w * t[2] + (x * t[1] - y * t[0])]
}
fn yaw_q(deg: f64) -> [f64; 4] {
    let h = deg.to_radians() / 2.0;
    [0.0, h.sin(), 0.0, h.cos()]
}

/// Rotates `v` by quaternion `q`.
pub fn rotate_vec(q: Q, v: V3) -> V3 {
    let r = qrot(qnorm(dq(q)), d3(v));
    [r[0] as f32, r[1] as f32, r[2] as f32]
}

/// Yaw about Y in degrees of a quaternion (pitch/roll ignored).
pub fn yaw_of(q: Q) -> f32 {
    let (x, y, z, w) = (q[0] as f64, q[1] as f64, q[2] as f64, q[3] as f64);
    (2.0 * (w * y + x * z)).atan2(1.0 - 2.0 * (y * y + x * x)).to_degrees() as f32
}

/// Unit normal of the visual surface at (x, z) from central differences over one cell.
pub fn terrain_normal(sf: &Surface, x: f32, z: f32) -> V3 {
    let (hx0, hx1) = (sf.height(x - CELL / 2.0, z), sf.height(x + CELL / 2.0, z));
    let (hz0, hz1) = (sf.height(x, z - CELL / 2.0), sf.height(x, z + CELL / 2.0));
    let n = [-(hx1 - hx0) as f64 / CELL as f64, 1.0, -(hz1 - hz0) as f64 / CELL as f64];
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    [(n[0] / l) as f32, (n[1] / l) as f32, (n[2] / l) as f32]
}

/// Mean of the (x, relative y, z) positions.
pub fn centroid(trs: &[Tr]) -> V3 {
    if trs.is_empty() {
        return [0.0; 3];
    }
    let mut s = [0.0f64; 3];
    for t in trs {
        for k in 0..3 {
            s[k] += t.pos[k] as f64;
        }
    }
    let n = trs.len() as f64;
    [(s[0] / n) as f32, (s[1] / n) as f32, (s[2] / n) as f32]
}

/// Rotates about the world Y axis through `pivot`. Positions move around the pivot and each rotation is composed with the
/// yaw (pitch and roll are kept); `individual` rotates each model in place instead.
pub fn rotate_group(trs: &[Tr], pivot: V3, yaw_deg: f32, individual: bool) -> Vec<Tr> {
    let q = yaw_q(yaw_deg as f64);
    trs.iter()
        .map(|t| {
            let pos = if individual {
                t.pos
            } else {
                let r = qrot(q, [t.pos[0] as f64 - pivot[0] as f64, 0.0, t.pos[2] as f64 - pivot[2] as f64]);
                [(pivot[0] as f64 + r[0]) as f32, t.pos[1], (pivot[2] as f64 + r[2]) as f32]
            };
            Tr { pos, rot: q32(qnorm(qmul(q, dq(t.rot)))), scale: t.scale }
        })
        .collect()
}

/// Uniform scale by `k` about `pivot` (positions and scales); `individual` scales each model about its own origin only.
pub fn scale_group(trs: &[Tr], pivot: V3, k: f32, individual: bool) -> Vec<Tr> {
    trs.iter()
        .map(|t| {
            let pos = if individual {
                t.pos
            } else {
                let mut p = [0.0f32; 3];
                for i in 0..3 {
                    p[i] = (pivot[i] as f64 + (t.pos[i] as f64 - pivot[i] as f64) * k as f64) as f32;
                }
                p
            };
            Tr { pos, rot: t.rot, scale: [t.scale[0] * k, t.scale[1] * k, t.scale[2] * k] }
        })
        .collect()
}

pub fn translate_group(trs: &[Tr], d: V3) -> Vec<Tr> {
    trs.iter().map(|t| Tr { pos: [t.pos[0] + d[0], t.pos[1] + d[1], t.pos[2] + d[2]], ..*t }).collect()
}

/// What "snap to ground" sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Snap {
    /// Relative Y = 0: the model origin sits on the terrain.
    Origin,
    /// The lowest point of the model's rotated, scaled bounds box sits on the terrain.
    Bottom,
}

/// Lowest Y (relative to the model origin) of the oriented bounds box.
pub fn bottom_offset(m: &Mcl, stuff: i32, rot: Q, scale: V3) -> f32 {
    let (lo, hi) = match usize::try_from(stuff).ok().and_then(|i| m.stuffs.get(i)) {
        Some(s) => (s.vmin, s.vmax),
        None => return 0.0,
    };
    let q = qnorm(dq(rot));
    let mut low = f64::MAX;
    for k in 0..8 {
        let v = [
            if k & 1 == 0 { lo[0] } else { hi[0] } as f64 * scale[0] as f64,
            if k & 2 == 0 { lo[1] } else { hi[1] } as f64 * scale[1] as f64,
            if k & 4 == 0 { lo[2] } else { hi[2] } as f64 * scale[2] as f64,
        ];
        low = low.min(qrot(q, v)[1]);
    }
    low as f32
}

/// Snaps one model to the visual ground. `align_slope` first replaces pitch/roll by the tilt of the terrain normal (yaw kept).
pub fn snap(m: &Mcl, stuff: i32, t: Tr, mode: Snap, align_slope: bool) -> Tr {
    snap_on(m, &Surface::of(m), stuff, t, mode, align_slope)
}

/// `snap` with a precomputed surface. Y is relative to the step layer; where a stepable raised it over the visual ground
/// there are two grounds (relative Y 0 and `-step`) and the one nearer to the current Y wins.
pub fn snap_on(m: &Mcl, sf: &Surface, stuff: i32, t: Tr, mode: Snap, align_slope: bool) -> Tr {
    let mut t = t;
    if align_slope {
        let n = d3(terrain_normal(sf, t.pos[0], t.pos[2]));
        let up = [0.0, 1.0, 0.0];
        let axis = [up[1] * n[2] - up[2] * n[1], up[2] * n[0] - up[0] * n[2], up[0] * n[1] - up[1] * n[0]];
        let s = (axis[0] * axis[0] + axis[1] * axis[1] + axis[2] * axis[2]).sqrt();
        let c = n[1].clamp(-1.0, 1.0);
        let tilt = if s < 1e-9 {
            [0.0, 0.0, 0.0, 1.0]
        } else {
            let h = s.atan2(c) / 2.0;
            [axis[0] / s * h.sin(), axis[1] / s * h.sin(), axis[2] / s * h.sin(), h.cos()]
        };
        t.rot = q32(qnorm(qmul(tilt, yaw_q(yaw_of(t.rot) as f64))));
    }
    let base = match mode {
        Snap::Origin => 0.0,
        Snap::Bottom => -bottom_offset(m, stuff, t.rot, t.scale),
    };
    // objects rest on the step layer (floors) or on the visual ground below it (houses): take the nearer one
    let on_visual = base - sf.step(m, t.pos[0], t.pos[2]);
    t.pos[1] = if (on_visual - t.pos[1]).abs() < (base - t.pos[1]).abs() { on_visual } else { base };
    t
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pivot {
    Centroid,
    /// Position (x, relative y, z) of this entity.
    Entity(usize),
    At(V3),
}

/// A combined group operation. Applied in the order scale, rotate, translate, snap.
#[derive(Clone, Debug)]
pub struct GroupSpec {
    pub pivot: Pivot,
    pub translate: V3,
    pub yaw_deg: f32,
    pub scale: f32,
    /// Rotate / scale every model in place instead of about the pivot.
    pub individual: bool,
    pub snap: Option<Snap>,
    pub align_slope: bool,
}

impl Default for GroupSpec {
    fn default() -> GroupSpec {
        GroupSpec { pivot: Pivot::Centroid, translate: [0.0; 3], yaw_deg: 0.0, scale: 1.0, individual: false, snap: None, align_slope: false }
    }
}

pub fn pivot_of(m: &Mcl, ids: &[usize], p: Pivot) -> Result<V3> {
    match p {
        Pivot::At(v) => Ok(v),
        Pivot::Entity(i) => m.entities.get(i).map(|e| e.pos).ok_or_else(|| Error::new(format!("pivot entity {} does not exist", i))),
        Pivot::Centroid => {
            let trs: Vec<Tr> = ids.iter().filter_map(|&i| m.entities.get(i).map(Tr::of)).collect();
            Ok(centroid(&trs))
        }
    }
}

/// New transforms for `ids` under `spec` (nothing is changed).
pub fn plan(m: &Mcl, ids: &[usize], spec: &GroupSpec) -> Result<Vec<(usize, Tr)>> {
    let mut trs = Vec::with_capacity(ids.len());
    for &i in ids {
        trs.push(Tr::of(m.entities.get(i).ok_or_else(|| Error::new(format!("entity {} does not exist", i)))?));
    }
    let pivot = pivot_of(m, ids, spec.pivot)?;
    if spec.scale != 1.0 {
        trs = scale_group(&trs, pivot, spec.scale, spec.individual);
    }
    if spec.yaw_deg != 0.0 {
        trs = rotate_group(&trs, pivot, spec.yaw_deg, spec.individual);
    }
    if spec.translate != [0.0; 3] {
        trs = translate_group(&trs, spec.translate);
    }
    if let Some(mode) = spec.snap {
        let sf = Surface::of(m);
        for (t, &i) in trs.iter_mut().zip(ids) {
            *t = snap_on(m, &sf, m.entities[i].stuff, *t, mode, spec.align_slope);
        }
    }
    Ok(ids.iter().copied().zip(trs).collect())
}

fn finite(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite() && x.abs() < 1.0e7)
}

fn in_map(p: &V3) -> bool {
    p[0] >= 0.0 && p[2] >= 0.0 && p[0] < WORLD && p[2] < WORLD
}

/// Validates what changes against `old`: existing odd data (mirrored negative scales, a position slightly off the map)
/// must not block an edit of the group it belongs to.
fn check_change(old: &Tr, t: &Tr) -> Result<()> {
    if !finite(&t.pos) || !finite(&t.rot) || !finite(&t.scale) {
        return Err(Error::new("transform must be finite numbers"));
    }
    if t.pos != old.pos && !in_map(&t.pos) && in_map(&old.pos) {
        return Err(Error::new(format!("position x={} z={} outside the map (0..{})", t.pos[0], t.pos[2], WORLD)));
    }
    if t.scale != old.scale && t.scale.iter().any(|s| s.abs() > 1000.0 || (*s == 0.0)) {
        return Err(Error::new("scale components must be non-zero and at most 1000 in size"));
    }
    Ok(())
}

impl Editor {
    /// Sets position / rotation / scale of many entities as ONE undo step; all-or-nothing, ids stay valid.
    /// Nothing is recorded when every transform equals the current one.
    pub fn transform_entities(&mut self, items: &[(usize, Tr)]) -> Result<Report> {
        for (id, t) in items {
            if *id >= self.mcl.entities.len() {
                return Err(Error::new(format!("entity {} does not exist ({} entities)", id, self.mcl.entities.len())));
            }
            check_change(&Tr::of(&self.mcl.entities[*id]), t)?;
        }
        let changed: Vec<&(usize, Tr)> = items.iter().filter(|(id, t)| Tr::of(&self.mcl.entities[*id]) != *t).collect();
        if changed.is_empty() {
            return Ok(Report { summary: "no entity changed".into(), changed: 0 });
        }
        self.begin_pub();
        for (id, t) in &changed {
            let e = &mut self.mcl.entities[*id];
            e.pos = t.pos;
            e.rot = t.rot;
            e.scale = t.scale;
        }
        Ok(Report { summary: format!("{} entities transformed", changed.len()), changed: changed.len() })
    }

    /// Plans `spec` for `ids` and applies it as one undo step.
    pub fn group_edit(&mut self, ids: &[usize], spec: &GroupSpec) -> Result<Report> {
        let items = plan(&self.mcl, ids, spec)?;
        self.transform_entities(&items)
    }

    /// Deletes many entities as ONE undo step. Ids are those before the call; the survivors shift down.
    pub fn remove_entities(&mut self, ids: &[usize]) -> Result<Report> {
        let n = self.mcl.entities.len();
        let mut kill = vec![false; n];
        for &i in ids {
            *kill.get_mut(i).ok_or_else(|| Error::new(format!("entity {} does not exist ({} entities)", i, n)))? = true;
        }
        let count = kill.iter().filter(|k| **k).count();
        if count == 0 {
            return Ok(Report { summary: "nothing to delete".into(), changed: 0 });
        }
        self.begin_pub();
        let mut it = kill.iter();
        self.mcl.entities.retain(|_| !*it.next().unwrap());
        Ok(Report { summary: format!("{} entities deleted; {} left (ids above a deleted one shifted down)", count, self.mcl.entities.len()), changed: count })
    }

    /// Duplicates entities (same model table entries), shifted by `offset`, as ONE undo step. Returns the new ids in order.
    pub fn clone_entities(&mut self, ids: &[usize], offset: V3) -> Result<(Report, Vec<usize>)> {
        let mut copies = Vec::with_capacity(ids.len());
        for &i in ids {
            let mut e = self.mcl.entities.get(i).ok_or_else(|| Error::new(format!("entity {} does not exist", i)))?.clone();
            for k in 0..3 {
                e.pos[k] += offset[k];
            }
            check_change(&Tr::of(&self.mcl.entities[i]), &Tr::of(&e))?;
            copies.push(e);
        }
        if copies.is_empty() {
            return Ok((Report { summary: "nothing to clone".into(), changed: 0 }, Vec::new()));
        }
        self.begin_pub();
        let first = self.mcl.entities.len();
        let n = copies.len();
        self.mcl.entities.extend(copies);
        Ok((Report { summary: format!("{} entities cloned as {}..{}", n, first, first + n - 1), changed: n }, (first..first + n).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::quat_from_euler_deg;
    use crate::testdata::tiny_mcl;

    fn near(a: V3, b: V3, tol: f32) -> bool {
        (0..3).all(|k| (a[k] - b[k]).abs() <= tol)
    }
    fn qnear(a: Q, b: Q, tol: f32) -> bool {
        // q and -q are the same rotation
        let s = if a.iter().zip(&b).map(|(x, y)| x * y).sum::<f32>() < 0.0 { -1.0 } else { 1.0 };
        (0..4).all(|k| (a[k] - s * b[k]).abs() <= tol)
    }
    fn sample() -> Vec<Tr> {
        (0..6)
            .map(|k| Tr {
                pos: [1000.0 + k as f32 * 700.0, 5.0 * k as f32, 3000.0 - k as f32 * 450.0],
                rot: quat_from_euler_deg(k as f32 * 31.0, 12.0 * k as f32, -7.0 * k as f32),
                scale: [1.0 + 0.1 * k as f32, 1.2, 0.9],
            })
            .collect()
    }

    #[test]
    fn rotate_matches_quaternion_rotation_and_round_trips() {
        let trs = sample();
        let pivot = centroid(&trs);
        let r = rotate_group(&trs, pivot, 37.0, false);
        // a position at +z of the pivot rotates toward +x for a positive yaw
        let one = rotate_group(&[Tr { pos: [pivot[0], 0.0, pivot[2] + 100.0], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] }], pivot, 90.0, false);
        assert!(near(one[0].pos, [pivot[0] + 100.0, 0.0, pivot[2]], 1e-2), "{:?}", one[0].pos);
        for (a, b) in trs.iter().zip(&r) {
            // distance to the pivot and the height are kept
            let (da, db) = ((a.pos[0] - pivot[0]).hypot(a.pos[2] - pivot[2]), (b.pos[0] - pivot[0]).hypot(b.pos[2] - pivot[2]));
            assert!((da - db).abs() < 0.01);
            assert_eq!(a.pos[1], b.pos[1]);
            assert_eq!(a.scale, b.scale);
        }
        let back = rotate_group(&r, pivot, -37.0, false);
        for (a, b) in trs.iter().zip(&back) {
            assert!(near(a.pos, b.pos, 0.02), "{:?} {:?}", a.pos, b.pos);
            assert!(qnear(a.rot, b.rot, 1e-5));
        }
    }

    #[test]
    fn rotate_preserves_pitch_and_roll_and_individual_keeps_positions() {
        let trs = sample();
        let r = rotate_group(&trs, [0.0; 3], 90.0, true);
        for (a, b) in trs.iter().zip(&r) {
            assert_eq!(a.pos, b.pos);
            // un-yawing gives the original rotation, so pitch/roll are untouched
            let undo = rotate_group(&[*b], [0.0; 3], -90.0, true);
            assert!(qnear(undo[0].rot, a.rot, 1e-5));
            // the entity's up vector (pitch/roll carrier) is only turned about Y: its Y component is unchanged
            let (ua, ub) = (rotate_vec(a.rot, [0.0, 1.0, 0.0]), rotate_vec(b.rot, [0.0, 1.0, 0.0]));
            assert!((ua[1] - ub[1]).abs() < 1e-5);
        }
    }

    #[test]
    fn many_small_rotations_equal_one_big_one() {
        let trs = sample();
        let pivot = centroid(&trs);
        let mut cur = trs.clone();
        for _ in 0..90 {
            cur = rotate_group(&cur, pivot, 4.0, false);
        }
        let one = rotate_group(&trs, pivot, 360.0, false);
        for (a, b) in cur.iter().zip(&trs) {
            assert!(near(a.pos, b.pos, 0.1));
        }
        for (a, b) in one.iter().zip(&trs) {
            assert!(near(a.pos, b.pos, 0.05));
        }
    }

    #[test]
    fn scale_about_pivot_and_individual() {
        let trs = sample();
        let pivot = centroid(&trs);
        let s = scale_group(&trs, pivot, 2.0, false);
        for (a, b) in trs.iter().zip(&s) {
            for k in 0..3 {
                assert!(((b.pos[k] - pivot[k]) - 2.0 * (a.pos[k] - pivot[k])).abs() < 0.02);
                assert!((b.scale[k] - 2.0 * a.scale[k]).abs() < 1e-6);
            }
        }
        let back = scale_group(&s, pivot, 0.5, false);
        for (a, b) in trs.iter().zip(&back) {
            assert!(near(a.pos, b.pos, 0.02));
            assert!(near(a.scale, b.scale, 1e-5));
        }
        let ind = scale_group(&trs, pivot, 3.0, true);
        assert!(ind.iter().zip(&trs).all(|(a, b)| a.pos == b.pos && (a.scale[0] - 3.0 * b.scale[0]).abs() < 1e-6));
    }

    #[test]
    fn snap_origin_bottom_and_slope() {
        let m = tiny_mcl();
        // box y 0..600 at scale 1: origin snap and bottom snap agree for an upright model
        let t = Tr { pos: [1500.0, 77.0, 1500.0], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };
        assert_eq!(snap(&m, 0, t, Snap::Origin, false).pos[1], 0.0);
        assert!(snap(&m, 0, t, Snap::Bottom, false).pos[1].abs() < 1e-3);
        // turned upside down the bounds bottom is the old top: the origin must rise by the height
        let flipped = Tr { rot: quat_from_euler_deg(0.0, 180.0, 0.0), ..t };
        let s = snap(&m, 0, flipped, Snap::Bottom, false);
        assert!((s.pos[1] - 600.0).abs() < 0.05, "{}", s.pos[1]);
        // scale applies to the bounds
        let big = Tr { scale: [1.0, 2.0, 1.0], rot: quat_from_euler_deg(0.0, 180.0, 0.0), ..t };
        assert!((snap(&m, 0, big, Snap::Bottom, false).pos[1] - 1200.0).abs() < 0.1);
        // the model with an unknown table index falls back to the origin
        assert_eq!(snap(&m, 99, t, Snap::Bottom, false).pos[1], 0.0);
        // the tiny map slopes (0.5 per vertex in x and in z): the aligned up vector follows the terrain normal
        let a = snap(&m, 0, Tr { rot: quat_from_euler_deg(40.0, 25.0, 10.0), ..t }, Snap::Origin, true);
        let up = rotate_vec(a.rot, [0.0, 1.0, 0.0]);
        let n = terrain_normal(&Surface::of(&m), 1500.0, 1500.0);
        assert!(near(up, n, 1e-4), "{:?} {:?}", up, n);
        assert!((yaw_of(a.rot) - yaw_of(quat_from_euler_deg(40.0, 0.0, 0.0))).abs() < 40.0);
        // flat ground: align is the identity tilt
        let mut fe = Editor::new(tiny_mcl());
        fe.flatten(crate::edit::Rect::new(0, 0, 255, 255), crate::edit::FlattenTarget::Value(10.0)).unwrap();
        let flat = fe.mcl;
        let f = snap(&flat, 0, Tr { rot: quat_from_euler_deg(40.0, 25.0, 10.0), ..t }, Snap::Origin, true);
        assert!(qnear(f.rot, quat_from_euler_deg(40.0, 0.0, 0.0), 1e-5));
    }

    #[test]
    fn batch_ops_are_single_undo_steps_and_ids_stay_stable() {
        let mut ed = Editor::new(tiny_mcl());
        let n0 = ed.mcl.entities.len();
        let before = ed.mcl.entities.clone();
        let ids: Vec<usize> = (0..n0).collect();
        let spec = GroupSpec { pivot: Pivot::At([5000.0, 0.0, 5000.0]), yaw_deg: 5.0, translate: [100.0, 0.0, 50.0], ..Default::default() };
        let r = ed.group_edit(&ids, &spec).unwrap();
        assert_eq!(r.changed, n0);
        assert_eq!(ed.undo_depth(), (1, 0));
        assert_eq!(ed.mcl.entities.len(), n0);
        ed.undo().unwrap();
        assert_eq!(ed.mcl.entities, before);
        ed.redo().unwrap();
        assert_ne!(ed.mcl.entities, before);
        ed.undo().unwrap();
        // no-op does not record a step
        let same: Vec<(usize, Tr)> = before.iter().enumerate().map(|(i, e)| (i, Tr::of(e))).collect();
        ed.transform_entities(&same).unwrap();
        assert_eq!(ed.undo_depth(), (0, 1));
        // invalid item rejects the whole batch
        let mut bad = same.clone();
        bad[3].1.pos[0] = -5.0;
        bad[0].1.pos[0] += 10.0;
        assert!(ed.transform_entities(&bad).is_err());
        assert_eq!(ed.mcl.entities, before);
        // batch delete in any order: survivors keep their relative order
        ed.remove_entities(&[7, 2, 2, 11]).unwrap();
        assert_eq!(ed.mcl.entities.len(), n0 - 3);
        let keep: Vec<_> = before.iter().enumerate().filter(|(i, _)| ![2, 7, 11].contains(i)).map(|(_, e)| e.clone()).collect();
        assert_eq!(ed.mcl.entities, keep);
        assert_eq!(ed.undo_depth().0, 1);
        ed.undo().unwrap();
        assert_eq!(ed.mcl.entities, before);
        assert!(ed.remove_entities(&[n0]).is_err());
        // clone: copies are appended, ids returned, one step
        let (_, new) = ed.clone_entities(&[1, 4], [100.0, 0.0, 0.0]).unwrap();
        assert_eq!(new, vec![n0, n0 + 1]);
        assert_eq!(ed.mcl.entities[n0].pos[0], before[1].pos[0] + 100.0);
        ed.undo().unwrap();
        assert_eq!(ed.mcl.entities, before);
        assert!(ed.clone_entities(&[1], [1.0e6, 0.0, 0.0]).is_err());
    }

    #[test]
    fn group_edit_inside_a_stroke_is_one_step() {
        let mut ed = Editor::new(tiny_mcl());
        let before = ed.mcl.entities.clone();
        let ids = [0usize, 1, 2];
        ed.begin_stroke();
        for k in 1..=20 {
            ed.group_edit(&ids, &GroupSpec { translate: [k as f32, 0.0, 0.0], ..Default::default() }).unwrap();
            // each frame is planned from the current state, so reset to the snapshot first (as the UI does)
            let items: Vec<(usize, Tr)> = ids.iter().map(|&i| (i, Tr::of(&before[i]))).collect();
            ed.transform_entities(&items).unwrap();
        }
        ed.group_edit(&ids, &GroupSpec { translate: [500.0, 0.0, 0.0], ..Default::default() }).unwrap();
        ed.end_stroke(true);
        assert_eq!(ed.undo_depth(), (1, 0));
        assert_eq!(ed.mcl.entities[0].pos[0], before[0].pos[0] + 500.0);
        ed.undo().unwrap();
        assert_eq!(ed.mcl.entities, before);
    }

    #[test]
    fn existing_odd_data_does_not_block_group_edits() {
        let mut ed = Editor::new(tiny_mcl());
        ed.mcl.entities[2].scale = [-1.0, 1.0, 1.0];
        ed.mcl.entities[3].pos[0] = -20.0;
        let ids: Vec<usize> = (0..ed.mcl.entities.len()).collect();
        ed.group_edit(&ids, &GroupSpec { translate: [0.0, 5.0, 0.0], ..Default::default() }).unwrap();
        assert_eq!(ed.mcl.entities[2].scale, [-1.0, 1.0, 1.0]);
        // scaling keeps the mirror
        ed.group_edit(&ids, &GroupSpec { scale: 2.0, pivot: Pivot::At([5000.0, 0.0, 5000.0]), ..Default::default() }).ok();
        ed.group_edit(&[2], &GroupSpec { scale: 2.0, individual: true, ..Default::default() }).unwrap();
        assert_eq!(ed.mcl.entities[2].scale, [-2.0, 2.0, 2.0]);
        // a new position outside the map is still refused
        assert!(ed.group_edit(&[0], &GroupSpec { translate: [-1.0e5, 0.0, 0.0], ..Default::default() }).is_err());
        assert!(ed.clone_entities(&[2, 3], [0.0, 0.0, 0.0]).is_ok());
    }

    #[test]
    fn batch_edit_of_tens_of_thousands_is_fast() {
        let mut ed = Editor::new(tiny_mcl());
        let base = ed.mcl.entities.clone();
        while ed.mcl.entities.len() < 60_000 {
            ed.mcl.entities.extend(base.iter().cloned());
        }
        let ids: Vec<usize> = (0..ed.mcl.entities.len()).collect();
        let t = std::time::Instant::now();
        ed.group_edit(&ids, &GroupSpec { pivot: Pivot::At([6000.0, 0.0, 6000.0]), yaw_deg: 1.0, snap: Some(Snap::Bottom), ..Default::default() }).unwrap();
        ed.remove_entities(&ids[..30_000]).unwrap();
        assert_eq!(ed.mcl.entities.len(), 30_000);
        assert!(t.elapsed().as_secs_f32() < 5.0, "{:?}", t.elapsed());
    }

    #[test]
    fn plan_order_scale_rotate_translate_snap() {
        let m = tiny_mcl();
        let ids = [0usize, 1];
        let spec = GroupSpec { pivot: Pivot::At([0.0, 0.0, 0.0]), scale: 2.0, translate: [10.0, 0.0, 0.0], snap: Some(Snap::Origin), ..Default::default() };
        let p = plan(&m, &ids, &spec).unwrap();
        assert!((p[0].1.pos[0] - (m.entities[0].pos[0] * 2.0 + 10.0)).abs() < 0.01);
        assert_eq!(p[0].1.pos[1], 0.0);
        assert!(plan(&m, &[99], &spec).is_err());
        assert!(pivot_of(&m, &ids, Pivot::Entity(99)).is_err());
    }
}
