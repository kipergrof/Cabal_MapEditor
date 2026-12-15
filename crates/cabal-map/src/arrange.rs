//! Relation-based placement: an anchor model and items placed relative to it (or to an earlier item) by relations
//! (near, around, along, against, in front, behind, left, right). The editor computes the positions from the model
//! bounds, rests them on the visual ground and keeps them off each other and off the objects already there.
//! Studies on LLM scene layout (Holodeck, LayoutVLM) found coordinates typed by the model no better than random
//! placement and relations solved by code far better: this is that solver.
//!
//! Frame: a model's front is its local +Z; yaw (deg) turns +Z toward (sin yaw, cos yaw) in world X/Z. Units: cells for
//! the caller (1 cell = 100 world units), world units inside.
use crate::edit::{Editor, NewEntity, Report};
use crate::group::rotate_vec;
use crate::mcl::*;
use crate::place::client_height;
use crate::surface::Surface;
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rel {
    /// At a free spot next to the target (random side), touching distance plus `gap`.
    Near,
    /// `count` items evenly on a ring around the target.
    Around,
    /// A row continuing the target along its local X (right side first, then left): wall and fence runs.
    Along,
    /// Flush against the target's back, same yaw.
    Against,
    Front,
    Behind,
    Left,
    Right,
}

impl Rel {
    pub fn parse(s: &str) -> Result<Rel> {
        Ok(match s {
            "near" => Rel::Near,
            "around" => Rel::Around,
            "along" => Rel::Along,
            "against" => Rel::Against,
            "front" | "in_front" => Rel::Front,
            "behind" => Rel::Behind,
            "left" => Rel::Left,
            "right" => Rel::Right,
            _ => return Err(Error::new(format!("unknown relation '{s}' (near, around, along, against, front, behind, left, right)"))),
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Face {
    /// Front toward the target.
    Target,
    /// Front away from the target.
    Away,
    /// Same yaw as the target (rows, walls).
    Same,
    /// Random yaw (natural clutter).
    Random,
    /// Fixed world yaw (deg).
    Yaw(f32),
}

impl Face {
    pub fn parse(s: &str) -> Result<Face> {
        Ok(match s {
            "target" | "anchor" => Face::Target,
            "away" => Face::Away,
            "same" => Face::Same,
            "random" => Face::Random,
            _ => match s.parse::<f32>() {
                Ok(d) => Face::Yaw(d),
                Err(_) => return Err(Error::new(format!("unknown face '{s}' (target, away, same, random or degrees)"))),
            },
        })
    }
}

#[derive(Clone, Debug)]
pub struct Anchor {
    pub model: String,
    /// Cell position of the anchor's footprint centre.
    pub at: [f32; 2],
    pub yaw: f32,
    pub scale: f32,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub model: String,
    pub rel: Rel,
    /// None = the anchor; Some(i) = the first object of item i (an earlier item).
    pub target: Option<usize>,
    pub count: usize,
    /// Extra distance (cells) beyond touching.
    pub gap: f32,
    /// None = the relation's natural facing (along/against: same, around/front/behind/left/right: target, near: random).
    pub face: Option<Face>,
    pub scale: [f32; 2],
}

#[derive(Clone, Debug)]
pub struct Group {
    pub anchor: Anchor,
    pub items: Vec<Item>,
    /// Round the anchor yaw (and every `same` yaw) to a multiple of 90 deg: built pieces sit on the grid.
    pub grid: bool,
    /// Move items off objects (new and existing) they would overlap.
    pub avoid: bool,
    /// Remove the existing objects under the group's footprints (same undo step) instead of avoiding them.
    pub clear: bool,
    pub seed: u64,
}

#[derive(Clone, Debug)]
pub struct Placed1 {
    pub model: String,
    /// Which item (None = anchor).
    pub item: Option<usize>,
    pub pos: [f32; 3],
    pub yaw: f32,
    pub scale: f32,
    /// What the solver had to change (moved off an overlap, off the map...).
    pub note: Option<String>,
}

#[derive(Clone, Debug)]
pub struct GroupResult {
    pub placed: Vec<Placed1>,
    /// Existing objects removed (clear) as (entity id before the edit, model).
    pub removed: Vec<(usize, String)>,
    pub report: Option<Report>,
}

/// Footprint of a model in its own frame: bounds centre offset and half extents (X, Z), scaled.
#[derive(Clone, Copy, Debug)]
struct Foot {
    c: [f32; 2],
    h: [f32; 2],
}

/// Model bounds (min, max) in model space.
type Bounds = ([f32; 3], [f32; 3]);

impl Foot {
    fn radius(&self) -> f32 {
        self.h[0].hypot(self.h[1])
    }
}

fn yaw_q(deg: f32) -> [f32; 4] {
    let h = deg.to_radians() / 2.0;
    [0.0, h.sin(), 0.0, h.cos()]
}

/// Local (x, z) turned to world by `yaw`.
fn turn(yaw: f32, v: [f32; 2]) -> [f32; 2] {
    let r = rotate_vec(yaw_q(yaw), [v[0], 0.0, v[1]]);
    [r[0], r[2]]
}

fn face_yaw(from: [f32; 2], to: [f32; 2]) -> f32 {
    (to[0] - from[0]).atan2(to[1] - from[1]).to_degrees().rem_euclid(360.0)
}

fn snap90(y: f32) -> f32 {
    ((y / 90.0).round() * 90.0).rem_euclid(360.0)
}

struct Rng(u64);
impl Rng {
    fn f(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// A placed object as the solver sees it: footprint centre in world X/Z, yaw, footprint.
#[derive(Clone, Copy)]
struct Body {
    centre: [f32; 2],
    yaw: f32,
    foot: Foot,
}

impl Body {
    /// Origin (the entity position) that puts the footprint centre at `centre`.
    fn origin(&self) -> [f32; 2] {
        let o = turn(self.yaw, self.foot.c);
        [self.centre[0] - o[0], self.centre[1] - o[1]]
    }

    /// Footprint rectangles overlap (separating axis test); 10 % slack so pieces set flush do not count.
    fn overlaps(&self, o: &Body) -> bool {
        let axes = |b: &Body| [turn(b.yaw, [1.0, 0.0]), turn(b.yaw, [0.0, 1.0])];
        let (aa, ab) = (axes(self), axes(o));
        let d = [o.centre[0] - self.centre[0], o.centre[1] - self.centre[1]];
        let dot = |u: [f32; 2], v: [f32; 2]| u[0] * v[0] + u[1] * v[1];
        let reach = |b: &Body, ax: &[[f32; 2]; 2], n: [f32; 2]| (b.foot.h[0] * dot(ax[0], n).abs() + b.foot.h[1] * dot(ax[1], n).abs()) * 0.9;
        for n in aa.iter().chain(ab.iter()) {
            if dot(d, *n).abs() >= reach(self, &aa, *n) + reach(o, &ab, *n) {
                return false;
            }
        }
        true
    }
}

impl Editor {
    /// Footprint, plus the model bounds when the model is new to the table (the new entity needs them).
    fn foot_of(&self, model: &str, scale: f32) -> Result<(Foot, Option<Bounds>)> {
        let b = match self.find_stuff(model) {
            Some(i) => {
                let s = &self.mcl.stuffs[i as usize];
                (s.vmin, s.vmax)
            }
            None => self.ebm_bounds(model).map(|(_, a, b)| (a, b)).ok_or_else(|| Error::new(format!("model '{model}' is not in the map's table and its .EBM was not found (set the data dir)")))?,
        };
        let foot = Foot { c: [(b.0[0] + b.1[0]) * 0.5 * scale, (b.0[2] + b.1[2]) * 0.5 * scale], h: [((b.1[0] - b.0[0]) * 0.5 * scale).abs().max(10.0), ((b.1[2] - b.0[2]) * 0.5 * scale).abs().max(10.0)] };
        Ok((foot, self.find_stuff(model).is_none().then_some(b)))
    }

    /// Solves the group and (unless `dry`) adds it as one undo step.
    pub fn place_group(&mut self, g: &Group, dry: bool) -> Result<GroupResult> {
        let mut rng = Rng(g.seed ^ 0x2545_F491_4F6C_DD1D);
        let world = CELL * A_DIM as f32;
        // existing objects near the group, as turned footprint rectangles
        let a_at = [g.anchor.at[0] * CELL, g.anchor.at[1] * CELL];
        let mut obstacles: Vec<Body> = Vec::new();
        let mut obstacle_ids: Vec<usize> = Vec::new();
        if g.avoid || g.clear {
            for (id, e) in self.mcl.entities.iter().enumerate() {
                if (e.pos[0] - a_at[0]).hypot(e.pos[2] - a_at[1]) > 4000.0 {
                    continue;
                }
                if let Some(s) = usize::try_from(e.stuff).ok().and_then(|i| self.mcl.stuffs.get(i)) {
                    let sc = e.scale[0].abs().max(e.scale[2].abs());
                    let foot = Foot { c: [(s.vmin[0] + s.vmax[0]) * 0.5 * sc, (s.vmin[2] + s.vmax[2]) * 0.5 * sc], h: [((s.vmax[0] - s.vmin[0]) * 0.5 * sc).abs(), ((s.vmax[2] - s.vmin[2]) * 0.5 * sc).abs()] };
                    // small clutter (grass, pebbles) does not push buildings around
                    if foot.radius() >= 60.0 {
                        let yaw = crate::group::yaw_of(e.rot);
                        let o = turn(yaw, foot.c);
                        obstacles.push(Body { centre: [e.pos[0] + o[0], e.pos[2] + o[1]], yaw, foot });
                        obstacle_ids.push(id);
                    }
                }
            }
        }
        let a_yaw = if g.grid { snap90(g.anchor.yaw) } else { g.anchor.yaw.rem_euclid(360.0) };
        let (a_foot, a_bounds) = self.foot_of(&g.anchor.model, g.anchor.scale)?;
        let anchor = Body { centre: a_at, yaw: a_yaw, foot: a_foot };
        let mut placed = vec![Placed1 { model: g.anchor.model.clone(), item: None, pos: [0.0; 3], yaw: a_yaw, scale: g.anchor.scale, note: None }];
        let mut bodies = vec![anchor];
        let mut new_bounds = vec![a_bounds];
        let mut first_of: Vec<usize> = Vec::new();
        let none: Vec<Body> = Vec::new();
        let solid: &[Body] = if g.clear { &none } else { &obstacles };
        let overlaps = |c: &Body, bodies: &[Body], obstacles: &[Body]| -> bool { bodies.iter().chain(obstacles).any(|b| b.overlaps(c)) };
        let short = |id: usize| { let e = &self.mcl.entities[id]; usize::try_from(e.stuff).ok().and_then(|i| self.mcl.stuffs.get(i)).map(|s| decode_cp949(&s.name)).unwrap_or_default().rsplit(['\\', '/']).next().unwrap_or_default().to_string() };
        for (ii, it) in g.items.iter().enumerate() {
            let ti = match it.target {
                None => 0,
                Some(t) if t < ii => *first_of.get(t).ok_or_else(|| Error::new(format!("item {ii}: target item {t} placed nothing")))?,
                Some(t) => return Err(Error::new(format!("item {ii}: target must be an earlier item (got {t})"))),
            };
            let t = bodies[ti];
            let start = bodies.len();
            let n = it.count.max(1);
            for k in 0..n {
                let sc = if it.scale[1] > it.scale[0] { it.scale[0] + (it.scale[1] - it.scale[0]) * rng.f() } else { it.scale[0] };
                let (foot, b) = self.foot_of(&it.model, sc)?;
                let gap = it.gap * CELL;
                let default_face = match it.rel {
                    Rel::Along | Rel::Against => Face::Same,
                    Rel::Near => Face::Random,
                    _ => Face::Target,
                };
                let face = it.face.unwrap_or(default_face);
                let random_yaw = rng.f() * 360.0;
                let yaw_for = |centre: [f32; 2]| -> f32 {
                    let y = match face {
                        Face::Target => face_yaw(centre, t.centre),
                        Face::Away => face_yaw(t.centre, centre),
                        Face::Same => t.yaw,
                        Face::Random => random_yaw,
                        Face::Yaw(d) => d,
                    };
                    if g.grid && face == Face::Same { snap90(y) } else { y.rem_euclid(360.0) }
                };
                // centre of the new item in the target's frame
                let local_side = |dir: [f32; 2], own_half: f32, t_half: f32| -> [f32; 2] {
                    let d = t_half + own_half + gap;
                    let w = turn(t.yaw, [dir[0] * d, dir[1] * d]);
                    [t.centre[0] + w[0], t.centre[1] + w[1]]
                };
                let mut note = None;
                let mut centre = match it.rel {
                    Rel::Front => local_side([0.0, 1.0], foot.h[1], t.foot.h[1]),
                    Rel::Behind | Rel::Against => local_side([0.0, -1.0], foot.h[1], t.foot.h[1]),
                    Rel::Right => local_side([1.0, 0.0], foot.h[0], t.foot.h[0]),
                    Rel::Left => local_side([-1.0, 0.0], foot.h[0], t.foot.h[0]),
                    Rel::Along => {
                        // k-th piece: right side 1, 2, ... then left side; pieces touch (same width as the target if same model)
                        let step = foot.h[0] * 2.0 + gap;
                        let (side, i) = if k % 2 == 0 { (1.0, k / 2 + 1) } else { (-1.0, k / 2 + 1) };
                        let off = side * (t.foot.h[0] + foot.h[0] + gap + step * (i - 1) as f32);
                        let w = turn(t.yaw, [off, 0.0]);
                        [t.centre[0] + w[0], t.centre[1] + w[1]]
                    }
                    Rel::Around => {
                        let a0 = (k as f32 / n as f32) * std::f32::consts::TAU;
                        let r = t.foot.radius() + foot.radius() + gap;
                        [t.centre[0] + r * a0.sin(), t.centre[1] + r * a0.cos()]
                    }
                    Rel::Near => {
                        let r = t.foot.radius() + foot.radius() + gap;
                        let a0 = rng.f() * std::f32::consts::TAU;
                        [t.centre[0] + r * a0.sin(), t.centre[1] + r * a0.cos()]
                    }
                };
                let own_r = foot.radius();
                let body_at = |c: [f32; 2]| Body { centre: c, yaw: yaw_for(c), foot };
                if g.avoid && overlaps(&body_at(centre), &bodies, solid) {
                    // try other angles around the target, then further out
                    let mut found = None;
                    'search: for ring in 0..4 {
                        let r = t.foot.radius() + own_r + gap + ring as f32 * own_r;
                        let base = face_yaw(t.centre, centre).to_radians();
                        for s in 0..24 {
                            let a = base + (if s % 2 == 0 { 1.0 } else { -1.0 }) * ((s + 1) / 2) as f32 * std::f32::consts::TAU / 24.0;
                            let c = [t.centre[0] + r * a.sin(), t.centre[1] + r * a.cos()];
                            if !overlaps(&body_at(c), &bodies, solid) {
                                found = Some(c);
                                break 'search;
                            }
                        }
                    }
                    match found {
                        Some(c) if matches!(it.rel, Rel::Near | Rel::Around) => {
                            note = Some("moved off an overlap".to_string());
                            centre = c;
                        }
                        // flush relations keep their spot (a wall run must stay a run); the overlap is reported
                        _ => {
                            let cand = body_at(centre);
                            let hit = obstacles.iter().zip(&obstacle_ids).find(|(b, _)| b.overlaps(&cand)).map(|(_, &id)| format!("{} (entity {id})", short(id)));
                            note = Some(format!("overlaps {}; left in place (clear=true removes it)", hit.unwrap_or_else(|| "another item of the group".into())));
                        }
                    }
                }
                let yaw = yaw_for(centre);
                let body = Body { centre, yaw, foot };
                let o = body.origin();
                if !(0.0..world).contains(&o[0]) || !(0.0..world).contains(&o[1]) {
                    note = Some("off the map; skipped".to_string());
                    placed.push(Placed1 { model: it.model.clone(), item: Some(ii), pos: [o[0], 0.0, o[1]], yaw, scale: sc, note });
                    continue;
                }
                bodies.push(body);
                new_bounds.push(b);
                placed.push(Placed1 { model: it.model.clone(), item: Some(ii), pos: [0.0; 3], yaw, scale: sc, note });
            }
            if bodies.len() == start {
                return Err(Error::new(format!("item {ii} ({}): nothing could be placed", it.model)));
            }
            first_of.push(start);
        }
        // rest on the visual ground (entity Y is relative to the step layer the client adds)
        let sf = Surface::of(&self.mcl);
        let mut news = Vec::new();
        let mut bi = 0;
        for p in placed.iter_mut() {
            if p.note.as_deref() == Some("off the map; skipped") {
                continue;
            }
            let b = bodies[bi];
            let o = b.origin();
            let ground = sf.height(o[0], o[1]);
            let y = -(client_height(&self.mcl, o[0], o[1]) - ground);
            p.pos = [o[0], y, o[1]];
            news.push(NewEntity { model: p.model.clone(), pos: p.pos, rot: yaw_q(b.yaw), scale: [p.scale; 3], bounds: new_bounds[bi] });
            bi += 1;
        }
        // clear: the existing objects any new footprint overlaps
        let mut removed: Vec<(usize, String)> = Vec::new();
        if g.clear {
            for (b, &id) in obstacles.iter().zip(&obstacle_ids) {
                if bodies.iter().any(|n| n.overlaps(b)) {
                    let e = &self.mcl.entities[id];
                    let name = usize::try_from(e.stuff).ok().and_then(|i| self.mcl.stuffs.get(i)).map(|s| decode_cp949(&s.name)).unwrap_or_default();
                    removed.push((id, name));
                }
            }
        }
        if dry {
            return Ok(GroupResult { placed, removed, report: None });
        }
        // one undo step for the removal and the new objects; all or nothing
        let backup = self.mcl.clone();
        self.begin_stroke();
        let ids: Vec<usize> = removed.iter().map(|r| r.0).collect();
        let r = if ids.is_empty() { Ok(()) } else { self.delete_entities(&ids).map(|_| ()) }.and_then(|_| self.add_entities(&news));
        if r.is_err() {
            self.mcl = backup;
        }
        self.end_stroke(r.is_ok());
        let mut report = r?;
        if !removed.is_empty() {
            report.summary = format!("{} existing objects under the group removed; {}", removed.len(), report.summary);
        }
        Ok(GroupResult { placed, removed, report: Some(report) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor() -> Editor {
        let mut m = crate::testdata::tiny_mcl();
        // a 200 x 100 wall piece (X long), a 100 x 100 well, a 50 x 50 bush
        for (n, lo, hi) in [("wall.ebm", [-100.0, 0.0, -50.0], [100.0, 200.0, 50.0]), ("well.ebm", [-50.0, 0.0, -50.0], [50.0, 80.0, 50.0]), ("bush.ebm", [-25.0, 0.0, -25.0], [25.0, 40.0, 25.0])] {
            m.stuffs.push(Stuff { name: n.as_bytes().to_vec(), vmin: lo, vmax: hi });
        }
        m.entities.clear();
        Editor::new(m)
    }

    fn item(model: &str, rel: Rel, count: usize) -> Item {
        Item { model: model.into(), rel, target: None, count, gap: 0.0, face: None, scale: [1.0, 1.0] }
    }

    fn group(anchor: &str, yaw: f32, items: Vec<Item>) -> Group {
        Group { anchor: Anchor { model: anchor.into(), at: [100.0, 100.0], yaw, scale: 1.0 }, items, grid: true, avoid: true, clear: false, seed: 3 }
    }

    #[test]
    fn walls_along_form_a_closed_run_on_the_grid() {
        let mut ed = editor();
        let r = ed.place_group(&group("wall.ebm", 93.0, vec![item("wall.ebm", Rel::Along, 4)]), false).unwrap();
        assert_eq!(r.placed.len(), 5);
        // yaw snapped to 90; every piece same yaw; neighbours exactly one piece length (200) apart along X turned by 90 -> Z
        for p in &r.placed {
            assert_eq!(p.yaw, 90.0, "{p:?}");
        }
        assert!(r.placed.iter().all(|p| (p.pos[0] - 10000.0).abs() < 0.5), "the run stays on one line");
        let mut zs: Vec<f32> = r.placed.iter().map(|p| p.pos[2]).collect();
        zs.sort_by(|a, b| a.partial_cmp(b).unwrap());
        for w in zs.windows(2) {
            assert!(((w[1] - w[0]) - 200.0).abs() < 0.5, "gap between pieces: {zs:?}");
        }
        assert_eq!(ed.mcl.entities.len(), 5);
        assert_eq!(ed.undo_depth().0, 1);
    }

    #[test]
    fn front_is_flush_and_faces_the_target() {
        let mut ed = editor();
        let r = ed.place_group(&group("well.ebm", 0.0, vec![item("wall.ebm", Rel::Front, 1)]), true).unwrap();
        let w = &r.placed[1];
        // well half depth 50 + wall half depth 50, in front = +Z of the anchor
        assert!((w.pos[2] - 10000.0 - 100.0).abs() < 0.5 && (w.pos[0] - 10000.0).abs() < 0.5, "{w:?}");
        assert!((w.yaw - 180.0).abs() < 0.5, "faces the well: {w:?}");
        assert!(r.report.is_none() && ed.mcl.entities.is_empty(), "dry run changes nothing");
    }

    #[test]
    fn around_and_near_avoid_overlaps() {
        let mut ed = editor();
        let mut near = item("bush.ebm", Rel::Near, 12);
        near.gap = 0.2;
        let r = ed.place_group(&group("well.ebm", 0.0, vec![item("bush.ebm", Rel::Around, 6), near]), false).unwrap();
        let ps: Vec<[f32; 2]> = r.placed.iter().map(|p| [p.pos[0], p.pos[2]]).collect();
        for i in 0..ps.len() {
            for j in i + 1..ps.len() {
                assert!((ps[i][0] - ps[j][0]).hypot(ps[i][1] - ps[j][1]) > 20.0, "objects {i} and {j} on top of each other: {ps:?}");
            }
        }
    }

    #[test]
    fn errors_are_clear() {
        let mut ed = editor();
        let e = ed.place_group(&group("nope.ebm", 0.0, vec![]), true).unwrap_err();
        assert!(e.0.contains("not in the map's table"), "{}", e.0);
        let mut it = item("bush.ebm", Rel::Near, 1);
        it.target = Some(3);
        let e = ed.place_group(&group("well.ebm", 0.0, vec![it]), true).unwrap_err();
        assert!(e.0.contains("earlier item"), "{}", e.0);
    }

    #[test]
    fn clear_removes_what_stands_under_the_group_in_one_undo_step() {
        let mut ed = editor();
        // an old wall exactly where the anchor goes, and a far one that must stay
        let w = ed.find_stuff("wall.ebm").unwrap();
        for x in [10000.0, 15000.0] {
            ed.mcl.entities.push(Placed { pos: [x, 0.0, 10000.0], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], stuff: w, flag: Some(0) });
        }
        let r = ed.place_group(&group("well.ebm", 0.0, vec![]), false).unwrap();
        assert!(r.placed[0].note.is_none());
        let mut g = group("well.ebm", 0.0, vec![]);
        g.clear = true;
        let before = ed.mcl.entities.len();
        let r = ed.place_group(&g, false).unwrap();
        assert_eq!(r.removed.len(), 2, "the old wall and the first well: {:?}", r.removed);
        assert_eq!(ed.mcl.entities.len(), before - 2 + 1);
        assert!(ed.mcl.entities.iter().any(|e| e.pos[0] == 15000.0), "the far wall stays");
        ed.undo().unwrap();
        assert_eq!(ed.mcl.entities.len(), before, "one undo restores both the removal and the new well");
    }
}