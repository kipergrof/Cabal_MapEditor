//! Editing operations. Every op validates before touching anything, records one undo step and returns a short summary.
//! Coordinates: cells (cx, cz) 0..=255 (1 cell = 100 world units); heights live on vertices 0..=256, a cell rect
//! (x0..=x1, z0..=z1) addresses vertices (x0..=x1+1, z0..=z1+1). Entity Y is relative to the terrain (client adds the height).
use crate::dxt::{self, Image};
use crate::mcl::*;
use crate::surface::Surface;
use crate::{Error, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const UNDO_CAP: usize = 16;
const WORLD: f32 = CELL * A_DIM as f32;

/// Inclusive cell rectangle.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x0: i32,
    pub z0: i32,
    pub x1: i32,
    pub z1: i32,
}

impl Rect {
    pub fn new(x0: i32, z0: i32, x1: i32, z1: i32) -> Rect {
        Rect { x0, z0, x1, z1 }
    }
    /// "x0,z0,x1,z1" (corners may come in any order).
    pub fn parse(s: &str) -> Result<Rect> {
        let v: std::result::Result<Vec<i32>, _> = s.split(',').map(|p| p.trim().parse::<i32>()).collect();
        match v {
            Ok(v) if v.len() == 4 => Ok(Rect::new(v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3]))),
            _ => Err(Error::new(format!("bad rect '{}', expected x0,z0,x1,z1", s))),
        }
    }
    /// 32x32-cell block `n` = bx*8+bz.
    pub fn block(n: usize) -> Result<Rect> {
        if n >= BLOCKS {
            return Err(Error::new(format!("block {} out of range 0..63", n)));
        }
        let (bx, bz) = ((n / 8 * BLOCK_CELLS) as i32, (n % 8 * BLOCK_CELLS) as i32);
        Ok(Rect::new(bx, bz, bx + 31, bz + 31))
    }
    pub fn width(&self) -> usize {
        (self.x1 - self.x0 + 1).max(0) as usize
    }
    pub fn height(&self) -> usize {
        (self.z1 - self.z0 + 1).max(0) as usize
    }
    pub fn check(&self) -> Result<()> {
        let ok = |v: i32| (0..A_DIM as i32).contains(&v);
        if !(ok(self.x0) && ok(self.x1) && ok(self.z0) && ok(self.z1) && self.x0 <= self.x1 && self.z0 <= self.z1) {
            return Err(Error::new(format!("rect {},{},{},{} outside cells 0..255 or inverted", self.x0, self.z0, self.x1, self.z1)));
        }
        Ok(())
    }
    pub fn contains(&self, cx: i32, cz: i32) -> bool {
        cx >= self.x0 && cx <= self.x1 && cz >= self.z0 && cz <= self.z1
    }
}

#[derive(Clone, Debug)]
pub struct Report {
    pub summary: String,
    pub changed: usize,
}

fn report(changed: usize, summary: String) -> Result<Report> {
    Ok(Report { summary, changed })
}

pub enum HeightOp {
    Set(f32),
    Delta(f32),
}
pub enum FlattenTarget {
    Value(f32),
    Average,
}
pub enum MoveOp {
    Delta([f32; 3]),
    To([f32; 3]),
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Layer {
    Base,
    Detail,
    Both,
}

#[derive(Default, Clone)]
pub struct EntityFilter {
    pub rect: Option<Rect>,
    pub block: Option<usize>,
    pub name: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct EntityInfo {
    pub id: usize,
    pub model: String,
    pub stuff: i32,
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 3],
    pub block: Option<usize>,
}

pub struct EntityList {
    pub items: Vec<EntityInfo>,
    pub total: usize,
}

#[derive(Clone, Debug)]
pub struct TextureInfo {
    pub id: usize,
    pub bytes: usize,
    pub width: usize,
    pub height: usize,
    pub format: String,
    pub base_faces: usize,
    pub detail_faces: usize,
}

#[derive(Clone, Debug)]
pub struct NpcInfo {
    pub id: usize,
    pub name: String,
    pub npc_id: i32,
    pub npc_type: u32,
    pub tag: i32,
    pub pos: [f32; 3],
    pub model: String,
}

#[derive(Clone, Debug)]
pub struct WarpInfo {
    pub id: usize,
    pub rect: [i32; 4],
    pub target_world: i32,
    pub warp_index: i32,
}

pub fn quat_mul(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

fn quat_norm(q: [f32; 4]) -> [f32; 4] {
    let l = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    [q[0] / l, q[1] / l, q[2] / l, q[3] / l]
}

/// Quaternion (x,y,z,w) for yaw about Y, pitch about X, roll about Z (degrees), applied roll, pitch, yaw.
pub fn quat_from_euler_deg(yaw: f32, pitch: f32, roll: f32) -> [f32; 4] {
    let ax = |deg: f32, i: usize| {
        let h = deg.to_radians() / 2.0;
        let mut q = [0.0, 0.0, 0.0, h.cos()];
        q[i] = h.sin();
        q
    };
    quat_norm(quat_mul(quat_mul(ax(yaw, 1), ax(pitch, 0)), ax(roll, 2)))
}

fn finite3(v: &[f32], what: &str) -> Result<()> {
    if v.iter().all(|x| x.is_finite() && x.abs() < 1.0e7) {
        Ok(())
    } else {
        Err(Error::new(format!("{} must be finite numbers", what)))
    }
}

/// One item of `Editor::add_entities`.
#[derive(Clone, Debug)]
pub struct NewEntity {
    pub model: String,
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 3],
    pub bounds: Option<([f32; 3], [f32; 3])>,
}

#[derive(Clone)]
pub struct Editor {
    pub mcl: Mcl,
    orig: Mcl,
    undo_stack: Vec<Mcl>,
    redo_stack: Vec<Mcl>,
    /// Directory that contains `Object\` (client `Data`), used to read model bounds for `add_entity`.
    pub data_dir: Option<PathBuf>,
    in_stroke: bool,
}

impl Editor {
    pub fn new(mcl: Mcl) -> Editor {
        Editor { orig: mcl.clone(), mcl, undo_stack: Vec::new(), redo_stack: Vec::new(), data_dir: None, in_stroke: false }
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Editor> {
        Ok(Editor::new(Mcl::load(path)?))
    }
    pub fn original(&self) -> &Mcl {
        &self.orig
    }
    pub fn undo_depth(&self) -> (usize, usize) {
        (self.undo_stack.len(), self.redo_stack.len())
    }

    /// True between `begin_stroke` and `end_stroke`.
    pub fn in_stroke(&self) -> bool {
        self.in_stroke
    }

    /// Groups all edits until `end_stroke` into one undo step (brush drags).
    pub fn begin_stroke(&mut self) {
        self.begin();
        self.in_stroke = true;
    }

    /// `keep == false` drops the step again (nothing was changed).
    pub fn end_stroke(&mut self, keep: bool) {
        self.in_stroke = false;
        if !keep {
            self.undo_stack.pop();
        }
    }

    pub(crate) fn begin_pub(&mut self) {
        self.begin();
    }

    pub(crate) fn begin(&mut self) {
        if self.in_stroke {
            return;
        }
        self.undo_stack.push(self.mcl.clone());
        if self.undo_stack.len() > UNDO_CAP {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> Result<Report> {
        let prev = self.undo_stack.pop().ok_or_else(|| Error::new("nothing to undo"))?;
        self.redo_stack.push(std::mem::replace(&mut self.mcl, prev));
        report(1, format!("undone ({} undo / {} redo steps left)", self.undo_stack.len(), self.redo_stack.len()))
    }

    pub fn redo(&mut self) -> Result<Report> {
        let next = self.redo_stack.pop().ok_or_else(|| Error::new("nothing to redo"))?;
        self.undo_stack.push(std::mem::replace(&mut self.mcl, next));
        report(1, format!("redone ({} undo / {} redo steps left)", self.undo_stack.len(), self.redo_stack.len()))
    }

    // ---- attributes -------------------------------------------------------------------------------------------

    pub fn get_attr(&self, rect: Rect) -> Result<Vec<Vec<u32>>> {
        rect.check()?;
        Ok((rect.z0..=rect.z1).map(|z| (rect.x0..=rect.x1).map(|x| self.mcl.aget(x as usize, z as usize)).collect()).collect())
    }

    pub fn set_blocked(&mut self, rect: Rect, blocked: bool) -> Result<Report> {
        self.set_attr_bit(rect, ATTR_BLOCKED, blocked)
    }

    /// Sets/clears every bit of `mask` (0x01 blocked, 0x02 no-battle, 0x04 town, 0x08 low attack, 0x10 high attack; a single
    /// bit or several at once, 0x01..0xFF) on every cell of `rect`.
    pub fn set_attr_bit(&mut self, rect: Rect, mask: u32, on: bool) -> Result<Report> {
        rect.check()?;
        if mask == 0 || mask > 0xFF {
            return Err(Error::new(format!("attribute mask 0x{:x} must be within 0x01..0xFF", mask)));
        }
        self.begin();
        let mut n = 0;
        for cx in rect.x0..=rect.x1 {
            for cz in rect.z0..=rect.z1 {
                let a = &mut self.mcl.attr[cx as usize * A_DIM + cz as usize];
                let nv = if on { *a | mask } else { *a & !mask };
                if nv != *a {
                    *a = nv;
                    n += 1;
                }
            }
        }
        report(n, format!("attr mask 0x{:02x} {} on {} of {} cells in {},{},{},{}", mask, if on { "set" } else { "cleared" }, n, rect.width() * rect.height(), rect.x0, rect.z0, rect.x1, rect.z1))
    }

    // ---- heights ----------------------------------------------------------------------------------------------

    fn vrect(rect: Rect) -> (usize, usize, usize, usize) {
        (rect.x0 as usize, rect.z0 as usize, rect.x1 as usize + 1, rect.z1 as usize + 1)
    }

    /// Writes the visual height `vis[v]` into every terrain-mesh vertex that sits on grid point v inside the vertex rect.
    fn sync_meshes(&mut self, vis: &[f32], (vx0, vz0, vx1, vz1): (usize, usize, usize, usize)) -> usize {
        let (bx0, bx1) = (vx0.saturating_sub(1) / BLOCK_CELLS, (vx1 / BLOCK_CELLS).min(7));
        let (bz0, bz1) = (vz0.saturating_sub(1) / BLOCK_CELLS, (vz1 / BLOCK_CELLS).min(7));
        let mut n = 0;
        for bx in bx0..=bx1 {
            for bz in bz0..=bz1 {
                let blk = &mut self.mcl.blocks[bx * 8 + bz];
                for m in [&mut blk.mesh1, &mut blk.mesh2] {
                    if !m.exists() {
                        continue;
                    }
                    for i in 0..m.num_verts() {
                        let p = m.vert_pos(i);
                        let (gx, gz) = ((p[0] / CELL).round(), (p[2] / CELL).round());
                        if (p[0] - gx * CELL).abs() > 0.01 || (p[2] - gz * CELL).abs() > 0.01 || gx < 0.0 || gz < 0.0 {
                            continue;
                        }
                        let (gx, gz) = (gx as usize, gz as usize);
                        if gx < vx0 || gx > vx1 || gz < vz0 || gz > vz1 || gx >= H_DIM || gz >= H_DIM {
                            continue;
                        }
                        let y = vis[gx * H_DIM + gz];
                        if p[1] != y {
                            m.set_vert_y(i, y);
                            n += 1;
                        }
                    }
                }
            }
        }
        n
    }

    /// Height edits act on the visual surface (what the user sees and measures). The step layer follows by the same
    /// amount, so a raise under a stepable object (see `surface`) survives the edit.
    fn apply_heights(&mut self, rect: Rect, f: impl Fn(usize, usize, f32) -> f32, what: String) -> Result<Report> {
        let v = Self::vrect(rect);
        self.begin();
        let mut vis = Surface::of(&self.mcl).h;
        let mut n = 0;
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        for x in v.0..=v.2 {
            for z in v.1..=v.3 {
                let k = x * H_DIM + z;
                let old = vis[k];
                let new = f(x, z, old);
                lo = lo.min(new);
                hi = hi.max(new);
                if new != old {
                    self.mcl.height[k] = new + (self.mcl.height[k] - old);
                    vis[k] = new;
                    n += 1;
                }
            }
        }
        let mv = self.sync_meshes(&vis, v);
        report(n, format!("{}: {} height vertices changed in x {}..{} z {}..{} (now {:.1}..{:.1}), {} mesh vertices synced", what, n, v.0, v.2, v.1, v.3, lo, hi, mv))
    }

    pub fn set_height(&mut self, rect: Rect, op: HeightOp) -> Result<Report> {
        rect.check()?;
        let (val, delta) = match op {
            HeightOp::Set(v) => (v, false),
            HeightOp::Delta(v) => (v, true),
        };
        finite3(&[val], "height value")?;
        self.apply_heights(rect, |_, _, old| if delta { old + val } else { val }, if delta { format!("height {:+}", val) } else { format!("height = {}", val) })
    }

    pub fn flatten(&mut self, rect: Rect, target: FlattenTarget) -> Result<Report> {
        rect.check()?;
        let v = Self::vrect(rect);
        let t = match target {
            FlattenTarget::Value(t) => {
                finite3(&[t], "flatten target")?;
                t
            }
            FlattenTarget::Average => {
                let vis = Surface::of(&self.mcl);
                let mut s = 0.0f64;
                for x in v.0..=v.2 {
                    for z in v.1..=v.3 {
                        s += vis.at(x, z) as f64;
                    }
                }
                (s / ((v.2 - v.0 + 1) * (v.3 - v.1 + 1)) as f64) as f32
            }
        };
        self.apply_heights(rect, |_, _, _| t, format!("flatten to {:.2}", t))
    }

    /// Box blur over the vertices of `rect`; vertices outside only act as source.
    pub fn smooth(&mut self, rect: Rect, radius: usize) -> Result<Report> {
        rect.check()?;
        if !(1..=16).contains(&radius) {
            return Err(Error::new("radius must be 1..16"));
        }
        let src = Surface::of(&self.mcl).h;
        let r = radius as i64;
        self.apply_heights(
            rect,
            |x, z, _| {
                let (mut s, mut c) = (0.0f64, 0u32);
                for dx in -r..=r {
                    for dz in -r..=r {
                        let (px, pz) = (x as i64 + dx, z as i64 + dz);
                        if (0..H_DIM as i64).contains(&px) && (0..H_DIM as i64).contains(&pz) {
                            s += src[px as usize * H_DIM + pz as usize] as f64;
                            c += 1;
                        }
                    }
                }
                (s / c as f64) as f32
            },
            format!("smooth r={}", radius),
        )
    }

    // ---- entities ---------------------------------------------------------------------------------------------

    fn check_id(&self, id: usize) -> Result<()> {
        if id >= self.mcl.entities.len() {
            return Err(Error::new(format!("entity id {} out of range (0..{})", id, self.mcl.entities.len())));
        }
        Ok(())
    }

    fn info(&self, id: usize) -> EntityInfo {
        let e = &self.mcl.entities[id];
        EntityInfo { id, model: self.mcl.stuff_name(e.stuff), stuff: e.stuff, pos: e.pos, rot: e.rot, scale: e.scale, block: Mcl::block_of_pos(e.pos[0], e.pos[2]) }
    }

    pub fn entity(&self, id: usize) -> Result<EntityInfo> {
        self.check_id(id)?;
        Ok(self.info(id))
    }

    pub fn list_entities(&self, f: &EntityFilter) -> Result<EntityList> {
        if let Some(r) = f.rect {
            r.check()?;
        }
        if let Some(b) = f.block {
            Rect::block(b)?;
        }
        let needle = f.name.as_ref().map(|s| s.to_lowercase());
        let mut items = Vec::new();
        let mut total = 0;
        for (id, e) in self.mcl.entities.iter().enumerate() {
            if let Some(r) = f.rect {
                if !r.contains((e.pos[0] / CELL).floor() as i32, (e.pos[2] / CELL).floor() as i32) {
                    continue;
                }
            }
            if let Some(b) = f.block {
                if Mcl::block_of_pos(e.pos[0], e.pos[2]) != Some(b) {
                    continue;
                }
            }
            if let Some(n) = &needle {
                if !self.mcl.stuff_name(e.stuff).to_lowercase().contains(n) {
                    continue;
                }
            }
            total += 1;
            if f.limit.map_or(true, |l| items.len() < l) {
                items.push(self.info(id));
            }
        }
        Ok(EntityList { items, total })
    }

    fn check_pos(p: [f32; 3]) -> Result<()> {
        finite3(&p, "position")?;
        if p[0] < 0.0 || p[2] < 0.0 || p[0] >= WORLD || p[2] >= WORLD {
            return Err(Error::new(format!("position x={} z={} outside the map (0..{})", p[0], p[2], WORLD)));
        }
        Ok(())
    }

    pub fn move_entity(&mut self, id: usize, op: MoveOp) -> Result<Report> {
        self.check_id(id)?;
        let old = self.mcl.entities[id].pos;
        let new = match op {
            MoveOp::Delta(d) => [old[0] + d[0], old[1] + d[1], old[2] + d[2]],
            MoveOp::To(p) => p,
        };
        Self::check_pos(new)?;
        self.begin();
        self.mcl.entities[id].pos = new;
        report(1, format!("entity {} ({}) moved ({:.1},{:.1},{:.1}) -> ({:.1},{:.1},{:.1})", id, self.mcl.stuff_name(self.mcl.entities[id].stuff), old[0], old[1], old[2], new[0], new[1], new[2]))
    }

    /// Euler degrees (yaw about Y, pitch about X, roll about Z). `absolute` replaces the rotation, otherwise it is applied on top.
    pub fn rotate_entity(&mut self, id: usize, yaw: f32, pitch: f32, roll: f32, absolute: bool) -> Result<Report> {
        self.check_id(id)?;
        finite3(&[yaw, pitch, roll], "angles")?;
        self.begin();
        let q = quat_from_euler_deg(yaw, pitch, roll);
        let e = &mut self.mcl.entities[id];
        e.rot = if absolute { q } else { quat_norm(quat_mul(q, e.rot)) };
        report(1, format!("entity {} rotation {} yaw {} pitch {} roll {} deg -> quat ({:.4},{:.4},{:.4},{:.4})", id, if absolute { "set to" } else { "+=" }, yaw, pitch, roll, e.rot[0], e.rot[1], e.rot[2], e.rot[3]))
    }

    /// `factor` multiplies the current scale, or replaces it when `absolute`.
    pub fn scale_entity(&mut self, id: usize, factor: [f32; 3], absolute: bool) -> Result<Report> {
        self.check_id(id)?;
        finite3(&factor, "scale")?;
        if factor.iter().any(|f| *f <= 0.0 || *f > 1000.0) {
            return Err(Error::new("scale components must be in (0, 1000]"));
        }
        self.begin();
        let e = &mut self.mcl.entities[id];
        for k in 0..3 {
            e.scale[k] = if absolute { factor[k] } else { e.scale[k] * factor[k] };
        }
        report(1, format!("entity {} scale -> ({:.3},{:.3},{:.3})", id, e.scale[0], e.scale[1], e.scale[2]))
    }

    pub fn clone_entity(&mut self, id: usize, offset: [f32; 3]) -> Result<Report> {
        self.check_id(id)?;
        let mut e = self.mcl.entities[id].clone();
        for k in 0..3 {
            e.pos[k] += offset[k];
        }
        Self::check_pos(e.pos)?;
        self.begin();
        self.mcl.entities.push(e);
        let nid = self.mcl.entities.len() - 1;
        report(1, format!("entity {} cloned as {} ({}) at ({:.1},{:.1},{:.1}); {} entities", id, nid, self.mcl.stuff_name(self.mcl.entities[nid].stuff), self.mcl.entities[nid].pos[0], self.mcl.entities[nid].pos[1], self.mcl.entities[nid].pos[2], self.mcl.entities.len()))
    }

    /// Removes the record; ids above `id` shift down by one.
    pub fn delete_entity(&mut self, id: usize) -> Result<Report> {
        self.check_id(id)?;
        self.begin();
        let e = self.mcl.entities.remove(id);
        report(1, format!("entity {} ({}) deleted; ids above {} shifted down; {} entities left", id, self.mcl.stuff_name(e.stuff), id, self.mcl.entities.len()))
    }

    pub(crate) fn find_stuff(&self, model: &str) -> Option<i32> {
        let want = norm_model(model);
        let with_prefix = format!("object\\{}", want);
        self.mcl.stuffs.iter().position(|s| {
            let n = norm_model(&decode_cp949(&s.name));
            n == want || n == with_prefix
        }).map(|i| i as i32)
    }

    /// Reads the model bounding box from the `.EBM` header (offset 10: vMin 3f, vMax 3f). Table names are relative to
    /// `<Data>\Object\` (e.g. `Object\boss\x.EBM` is `<Data>\Object\Object\boss\x.EBM`); the name is returned as it must be stored:
    /// as given, or with one `Object\` folder prefix when only that spelling exists on disk.
    pub(crate) fn ebm_bounds(&self, name: &str) -> Option<(String, [f32; 3], [f32; 3])> {
        let dir = self.data_dir.as_ref()?.join("Object");
        let given = name.replace('/', "\\");
        for cand in [given.clone(), format!("Object\\{}", given)] {
            if let Ok(b) = std::fs::read(dir.join(cand.replace('\\', "/"))) {
                if b.len() >= 34 {
                    let f = |i: usize| f32_at(&b, 10 + 4 * i);
                    return Some((cand, [f(0), f(1), f(2)], [f(3), f(4), f(5)]));
                }
            }
        }
        None
    }

    /// Adds a placed model; the stuff (model) table entry is created when the model is new (bounds from the `.EBM` or `bounds`).
    pub fn add_entity(&mut self, model: &str, pos: [f32; 3], rot: [f32; 4], scale: [f32; 3], bounds: Option<([f32; 3], [f32; 3])>) -> Result<Report> {
        self.check_new_entity(pos, &rot, &scale)?;
        let new_stuff = self.new_stuff_for(model, bounds)?;
        self.begin();
        let (stuff, is_new) = self.push_entity(model, new_stuff, pos, rot, scale);
        report(1, format!("entity {} added: {} (stuff {}{}) at ({:.1},{:.1},{:.1}); {} entities", self.mcl.entities.len() - 1, self.mcl.stuff_name(stuff), stuff, if is_new { ", new table entry" } else { "" }, pos[0], pos[1], pos[2], self.mcl.entities.len()))
    }

    fn check_new_entity(&self, pos: [f32; 3], rot: &[f32; 4], scale: &[f32; 3]) -> Result<()> {
        Self::check_pos(pos)?;
        finite3(rot, "rotation")?;
        finite3(scale, "scale")?;
        if scale.iter().any(|s| *s <= 0.0) {
            return Err(Error::new("scale components must be > 0"));
        }
        Ok(())
    }

    /// `Some(stuff)` when `model` is not in the table yet.
    pub(crate) fn new_stuff_for(&self, model: &str, bounds: Option<([f32; 3], [f32; 3])>) -> Result<Option<Stuff>> {
        if self.find_stuff(model).is_some() {
            return Ok(None);
        }
        let (name, vmin, vmax) = match (bounds, self.ebm_bounds(model)) {
            (Some((a, b)), Some((n, _, _))) => (n, a, b),
            (Some((a, b)), None) => (model.replace('/', "\\"), a, b),
            (None, Some(x)) => x,
            (None, None) => return Err(Error::new(format!("model '{}' is not in the stuff table and its .EBM was not found (set data dir or pass bounds)", model))),
        };
        Ok(Some(Stuff { name: encode_cp949(&name), vmin, vmax }))
    }

    /// Appends the record (after validation); returns (stuff index, table entry created).
    fn push_entity(&mut self, model: &str, new_stuff: Option<Stuff>, pos: [f32; 3], rot: [f32; 4], scale: [f32; 3]) -> (i32, bool) {
        let is_new = new_stuff.is_some();
        let stuff = match new_stuff {
            Some(s) => {
                self.mcl.stuffs.push(s);
                self.mcl.stuffs.len() as i32 - 1
            }
            None => self.find_stuff(model).unwrap(),
        };
        let flag = if self.mcl.header.version >= V_ENTITY_EX { Some(0) } else { None };
        self.mcl.entities.push(Placed { pos, rot, scale, stuff, flag });
        (stuff, is_new)
    }

    /// Adds many models as ONE undo step; all-or-nothing (nothing changes when any item is invalid).
    pub fn add_entities(&mut self, items: &[NewEntity]) -> Result<Report> {
        let backup = self.mcl.clone();
        let was_stroke = self.in_stroke;
        self.begin();
        let mut created = 0;
        for (i, it) in items.iter().enumerate() {
            let r = self.check_new_entity(it.pos, &it.rot, &it.scale).and_then(|_| self.new_stuff_for(&it.model, it.bounds));
            match r {
                Ok(ns) => created += self.push_entity(&it.model, ns, it.pos, it.rot, it.scale).1 as usize,
                Err(e) => {
                    self.mcl = backup;
                    if !was_stroke {
                        self.undo_stack.pop();
                    }
                    return Err(Error::new(format!("item {}: {}", i, e)));
                }
            }
        }
        report(items.len(), format!("{} entities added ({} new model table entries); {} entities", items.len(), created, self.mcl.entities.len()))
    }

    /// Empties object sections. `what`: entities, npcs, stepables, warps, mobs, sounds (sound map, ambience map and sets).
    pub fn clear(&mut self, what: &[&str]) -> Result<Report> {
        for w in what {
            if !["entities", "npcs", "stepables", "warps", "mobs", "sounds"].contains(w) {
                return Err(Error::new(format!("unknown section '{}' (entities|npcs|stepables|warps|mobs|sounds)", w)));
            }
        }
        self.begin();
        let mut n = 0;
        for w in what {
            n += match *w {
                "entities" => std::mem::take(&mut self.mcl.entities).len(),
                "npcs" => std::mem::take(&mut self.mcl.npcs).len(),
                "stepables" => std::mem::take(&mut self.mcl.stepables).len(),
                "warps" => std::mem::take(&mut self.mcl.warps).len(),
                "mobs" => std::mem::take(&mut self.mcl.mobs).len(),
                _ => {
                    let c = self.mcl.sound_map.iter().chain(self.mcl.ambience_map.iter()).filter(|b| **b != 0).count() + self.mcl.ambience_sets.len();
                    self.mcl.sound_map.iter_mut().for_each(|b| *b = 0);
                    self.mcl.ambience_map.iter_mut().for_each(|b| *b = 0);
                    self.mcl.ambience_sets.clear();
                    c
                }
            };
        }
        report(n, format!("cleared {}: {} records/cells removed", what.join(","), n))
    }

    /// Drops model table entries that no entity, NPC or stepable uses and renumbers the references.
    pub fn prune_models(&mut self) -> Result<Report> {
        let total = self.mcl.stuffs.len();
        let mut used = vec![false; total];
        for s in self.mcl.entities.iter().map(|e| e.stuff).chain(self.mcl.stepables.iter().map(|e| e.stuff)).chain(self.mcl.npcs.iter().map(|e| e.stuff)) {
            if s >= 0 && (s as usize) < total {
                used[s as usize] = true;
            }
        }
        let mut remap = vec![-1i32; total];
        let mut next = 0;
        for (i, u) in used.iter().enumerate() {
            if *u {
                remap[i] = next;
                next += 1;
            }
        }
        self.begin();
        let old = std::mem::take(&mut self.mcl.stuffs);
        self.mcl.stuffs = old.into_iter().zip(used.iter()).filter(|(_, u)| **u).map(|(s, _)| s).collect();
        let fix = |s: &mut i32| {
            if *s >= 0 && (*s as usize) < total {
                *s = remap[*s as usize];
            }
        };
        self.mcl.entities.iter_mut().for_each(|e| fix(&mut e.stuff));
        self.mcl.stepables.iter_mut().for_each(|e| fix(&mut e.stuff));
        self.mcl.npcs.iter_mut().for_each(|e| fix(&mut e.stuff));
        report(total - next as usize, format!("{} unused model table entries removed, {} left", total - next as usize, next))
    }

    /// Bulk terrain write. `heights`: vertices of the rect (x0..=x1+1, z0..=z1+1), x-major (index = (x - x0) * (z1 - z0 + 2) + (z - z0)).
    /// `attr`: full attribute dword of every cell of the rect, x-major (index = (x - x0) * height + (z - z0)). Either may be omitted.
    pub fn set_grid(&mut self, rect: Rect, heights: Option<&[f32]>, attr: Option<&[u32]>) -> Result<Report> {
        rect.check()?;
        let (w, h) = (rect.width(), rect.height());
        if let Some(hs) = heights {
            if hs.len() != (w + 1) * (h + 1) {
                return Err(Error::new(format!("heights needs {} values ((w+1)*(h+1)), got {}", (w + 1) * (h + 1), hs.len())));
            }
            finite3(hs, "heights")?;
        }
        if let Some(a) = attr {
            if a.len() != w * h {
                return Err(Error::new(format!("attr needs {} values (w*h), got {}", w * h, a.len())));
            }
        }
        self.begin();
        let mut msg = String::new();
        if let Some(hs) = heights {
            let (vx0, vz0) = (rect.x0 as usize, rect.z0 as usize);
            let stride = h + 1;
            let r = self.apply_heights(rect, |x, z, _| hs[(x - vx0) * stride + (z - vz0)], "grid heights".into())?;
            msg += &r.summary;
        }
        if let Some(a) = attr {
            let mut n = 0;
            for cx in 0..w {
                for cz in 0..h {
                    let i = (rect.x0 as usize + cx) * A_DIM + rect.z0 as usize + cz;
                    if self.mcl.attr[i] != a[cx * h + cz] {
                        self.mcl.attr[i] = a[cx * h + cz];
                        n += 1;
                    }
                }
            }
            if !msg.is_empty() {
                msg += "; ";
            }
            msg += &format!("grid attr: {} cells changed", n);
        }
        report(1, msg)
    }

    /// Blends an RGBA image (8 px per cell, row = Z, column = X, `(w*8) x (h*8)` pixels) into the colour map; `opacity` scales the alpha channel.
    pub fn paint_image(&mut self, rect: Rect, rgba: &[u8], opacity: f32) -> Result<Report> {
        rect.check()?;
        if !(0.0..=1.0).contains(&opacity) {
            return Err(Error::new("opacity must be 0..1"));
        }
        let (pw, ph) = (rect.width() * 8, rect.height() * 8);
        if rgba.len() != pw * ph * 4 {
            return Err(Error::new(format!("rgba needs {} bytes ({}x{} px x 4), got {}", pw * ph * 4, pw, ph, rgba.len())));
        }
        let mut img = self.read_colormap(rect)?;
        for (p, s) in img.rgb.chunks_exact_mut(3).zip(rgba.chunks_exact(4)) {
            let a = s[3] as f32 / 255.0 * opacity;
            for k in 0..3 {
                p[k] = (p[k] as f32 * (1.0 - a) + s[k] as f32 * a).round() as u8;
            }
        }
        self.begin();
        let blocks = self.write_colormap(rect, &img)?;
        report(blocks, format!("colour image painted over {} cells ({} blocks re-encoded locally)", rect.width() * rect.height(), blocks))
    }

    // ---- textures ---------------------------------------------------------------------------------------------

    pub fn list_textures(&self) -> Vec<TextureInfo> {
        let mut base = vec![0usize; self.mcl.textures.len()];
        let mut det = vec![0usize; self.mcl.textures.len()];
        for b in &self.mcl.blocks {
            for (m, c) in [(&b.mesh2, &mut base), (&b.mesh1, &mut det)] {
                for a in &m.face_attr {
                    if let Some(x) = c.get_mut(*a as usize) {
                        *x += 1;
                    }
                }
            }
        }
        self.mcl
            .textures
            .iter()
            .enumerate()
            .map(|(id, t)| {
                let (w, h, cc) = dxt::dds_info(t).unwrap_or((0, 0, [0; 4]));
                TextureInfo { id, bytes: t.len(), width: w, height: h, format: String::from_utf8_lossy(&cc).trim_matches('\0').to_string(), base_faces: base[id], detail_faces: det[id] }
            })
            .collect()
    }

    /// Sets the texture id of every face whose centroid cell lies in `rect`. Base = PT layer (covers all cells), Detail = PCT layer.
    pub fn set_face_texture(&mut self, rect: Rect, tex: u32, layer: Layer) -> Result<Report> {
        rect.check()?;
        if (tex as usize) >= self.mcl.textures.len() || self.mcl.textures[tex as usize].is_empty() {
            return Err(Error::new(format!("texture {} does not exist (0..{}) or is a NULL texture", tex, self.mcl.textures.len())));
        }
        self.begin();
        let (bx0, bx1) = (rect.x0 as usize / BLOCK_CELLS, rect.x1 as usize / BLOCK_CELLS);
        let (bz0, bz1) = (rect.z0 as usize / BLOCK_CELLS, rect.z1 as usize / BLOCK_CELLS);
        let mut n = 0;
        let mut blocks_touched = 0;
        for bx in bx0..=bx1 {
            for bz in bz0..=bz1 {
                let blk = &mut self.mcl.blocks[bx * 8 + bz];
                let mut any = false;
                for (which, m) in [(Layer::Base, &mut blk.mesh2), (Layer::Detail, &mut blk.mesh1)] {
                    if !m.exists() || (layer != Layer::Both && layer != which) {
                        continue;
                    }
                    let mut touched = 0;
                    for f in 0..m.num_faces() {
                        let (cx, cz) = m.face_cell(f);
                        if rect.contains(cx, cz) && m.face_attr[f] != tex {
                            m.face_attr[f] = tex;
                            touched += 1;
                        }
                    }
                    if touched > 0 {
                        // texIdx = distinct textures in use: keep old order, append new ones
                        let used: std::collections::BTreeSet<i32> = m.face_attr.iter().map(|a| *a as i32).collect();
                        let mut idx: Vec<i32> = m.tex_index.iter().copied().filter(|t| used.contains(t)).collect();
                        let fresh: Vec<i32> = used.iter().copied().filter(|t| !idx.contains(t)).collect();
                        idx.extend(fresh);
                        m.tex_index = idx;
                        n += touched;
                        any = true;
                    }
                }
                blocks_touched += any as usize;
            }
        }
        report(n, format!("texture {} set on {} faces in {} blocks (layer {:?})", tex, n, blocks_touched, layer))
    }

    // ---- colour maps ------------------------------------------------------------------------------------------

    fn block_image(&self, j: usize) -> Result<Image> {
        dxt::decode_dxt1(&self.mcl.color_maps[j]).map_err(|e| Error::new(format!("colour map of block {}: {}", j, e)))
    }

    /// RGB pixels of the cell rect (8 px per cell, row = Z, column = X).
    pub fn read_colormap(&self, rect: Rect) -> Result<Image> {
        rect.check()?;
        let mut out = Image::new(rect.width() * 8, rect.height() * 8);
        let mut cache: HashMap<usize, Image> = HashMap::new();
        for cz in rect.z0..=rect.z1 {
            for cx in rect.x0..=rect.x1 {
                let j = cx as usize / BLOCK_CELLS * 8 + cz as usize / BLOCK_CELLS;
                if !cache.contains_key(&j) {
                    cache.insert(j, self.block_image(j)?);
                }
                let img = &cache[&j];
                let (px, pz) = (cx as usize % BLOCK_CELLS * 8, cz as usize % BLOCK_CELLS * 8);
                for dz in 0..8 {
                    for dx in 0..8 {
                        out.set((cx - rect.x0) as usize * 8 + dx, (cz - rect.z0) as usize * 8 + dz, img.get(px + dx, pz + dz));
                    }
                }
            }
        }
        Ok(out)
    }

    /// Runs `f` on the map as one undo step (dropped again when `f` fails or reports 0 changes). Used by bulk
    /// operations that live outside this crate (shadow baking).
    pub fn modify(&mut self, what: &str, f: impl FnOnce(&mut Mcl) -> Result<usize>) -> Result<Report> {
        let nested = self.in_stroke;
        self.begin();
        match f(&mut self.mcl) {
            Ok(n) => {
                if n == 0 && !nested {
                    self.undo_stack.pop();
                }
                report(n, what.to_string())
            }
            Err(e) => {
                if !nested {
                    self.undo_stack.pop();
                }
                Err(e)
            }
        }
    }

    /// Writes pixels into the cell rect; only the touched 4x4 DXT blocks are re-encoded.
    fn write_colormap(&mut self, rect: Rect, pix: &Image) -> Result<usize> {
        let mut cache: HashMap<usize, (Image, [usize; 4])> = HashMap::new();
        for cz in rect.z0..=rect.z1 {
            for cx in rect.x0..=rect.x1 {
                let j = cx as usize / BLOCK_CELLS * 8 + cz as usize / BLOCK_CELLS;
                if !cache.contains_key(&j) {
                    cache.insert(j, (self.block_image(j)?, [usize::MAX, usize::MAX, 0, 0]));
                }
                let (img, bb) = cache.get_mut(&j).unwrap();
                let (px, pz) = (cx as usize % BLOCK_CELLS * 8, cz as usize % BLOCK_CELLS * 8);
                for dz in 0..8 {
                    for dx in 0..8 {
                        img.set(px + dx, pz + dz, pix.get((cx - rect.x0) as usize * 8 + dx, (cz - rect.z0) as usize * 8 + dz));
                    }
                }
                *bb = [bb[0].min(px), bb[1].min(pz), bb[2].max(px + 8), bb[3].max(pz + 8)];
            }
        }
        let n = cache.len();
        for (j, (img, bb)) in cache {
            dxt::encode_region(&mut self.mcl.color_maps[j], &img, bb[0], bb[1], bb[2], bb[3]);
        }
        Ok(n)
    }

    pub fn paint_colormap(&mut self, rect: Rect, rgb: [u8; 3], opacity: f32) -> Result<Report> {
        rect.check()?;
        if !(0.0..=1.0).contains(&opacity) {
            return Err(Error::new("opacity must be 0..1"));
        }
        let mut img = self.read_colormap(rect)?;
        for p in img.rgb.chunks_exact_mut(3) {
            for k in 0..3 {
                p[k] = (p[k] as f32 * (1.0 - opacity) + rgb[k] as f32 * opacity).round() as u8;
            }
        }
        self.begin();
        let blocks = self.write_colormap(rect, &img)?;
        report(blocks, format!("colour map painted rgb({},{},{}) opacity {} over {} cells ({} blocks re-encoded locally)", rgb[0], rgb[1], rgb[2], opacity, rect.width() * rect.height(), blocks))
    }

    /// Copies the colour of `src` onto the same-sized area whose top-left cell is (dst_x, dst_z); `opacity` blends with the existing colour.
    pub fn copy_colormap(&mut self, src: Rect, dst_x: i32, dst_z: i32, opacity: f32) -> Result<Report> {
        src.check()?;
        let dst = Rect::new(dst_x, dst_z, dst_x + src.width() as i32 - 1, dst_z + src.height() as i32 - 1);
        dst.check()?;
        if !(0.0..=1.0).contains(&opacity) {
            return Err(Error::new("opacity must be 0..1"));
        }
        let s = self.read_colormap(src)?;
        let mut d = self.read_colormap(dst)?;
        for (dp, sp) in d.rgb.iter_mut().zip(s.rgb.iter()) {
            *dp = (*dp as f32 * (1.0 - opacity) + *sp as f32 * opacity).round() as u8;
        }
        self.begin();
        let blocks = self.write_colormap(dst, &d)?;
        report(blocks, format!("colour map copied {},{},{},{} -> {},{} ({} cells, opacity {}, {} blocks touched)", src.x0, src.z0, src.x1, src.z1, dst_x, dst_z, src.width() * src.height(), opacity, blocks))
    }

    // ---- npc / warp listing -----------------------------------------------------------------------------------

    pub fn list_npcs(&self) -> Vec<NpcInfo> {
        self.mcl
            .npcs
            .iter()
            .enumerate()
            .map(|(id, n)| NpcInfo { id, name: decode_cp949(&n.name), npc_id: n.npc_id, npc_type: n.npc_type, tag: n.tag, pos: n.pos, model: self.mcl.stuff_name(n.stuff) })
            .collect()
    }

    pub fn list_warps(&self) -> Vec<WarpInfo> {
        self.mcl.warps.iter().enumerate().map(|(id, w)| WarpInfo { id, rect: w.rect, target_world: w.target & 0xFFFF, warp_index: ((w.target as u32) >> 16) as i32 }).collect()
    }

    // ---- diff -------------------------------------------------------------------------------------------------

    pub fn diff(&self) -> DiffSummary {
        diff(&self.orig, &self.mcl)
    }
}

fn norm_model(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}

#[derive(Clone, Debug, Default)]
pub struct DiffSummary {
    pub attr_changed: usize,
    pub blocked_set: usize,
    pub blocked_cleared: usize,
    pub height_changed: usize,
    pub height_max_delta: f32,
    pub faces_retextured: usize,
    pub colour_blocks: Vec<usize>,
    pub entities_before: usize,
    pub entities_after: usize,
    pub entities_modified: usize,
    pub entities_added: Vec<String>,
    pub entities_removed: Vec<String>,
    pub stuffs_added: usize,
    pub other_changed: Vec<&'static str>,
}

impl DiffSummary {
    pub fn is_empty(&self) -> bool {
        self.attr_changed == 0
            && self.height_changed == 0
            && self.faces_retextured == 0
            && self.colour_blocks.is_empty()
            && self.entities_modified == 0
            && self.entities_added.is_empty()
            && self.entities_removed.is_empty()
            && self.stuffs_added == 0
            && self.other_changed.is_empty()
    }

    pub fn text(&self) -> String {
        if self.is_empty() {
            return "no changes against the opened file".into();
        }
        let mut s = Vec::new();
        if self.attr_changed > 0 {
            s.push(format!("attr: {} cells changed ({} newly blocked, {} newly walkable)", self.attr_changed, self.blocked_set, self.blocked_cleared));
        }
        if self.height_changed > 0 {
            s.push(format!("heights: {} vertices changed, max |delta| {:.1}", self.height_changed, self.height_max_delta));
        }
        if self.faces_retextured > 0 {
            s.push(format!("terrain faces with a new texture: {}", self.faces_retextured));
        }
        if !self.colour_blocks.is_empty() {
            s.push(format!("colour maps changed in blocks {:?}", self.colour_blocks));
        }
        if self.entities_before != self.entities_after || self.entities_modified > 0 || !self.entities_added.is_empty() || !self.entities_removed.is_empty() {
            let list = |v: &Vec<String>| v.iter().take(8).cloned().collect::<Vec<_>>().join("; ");
            s.push(format!(
                "entities: {} -> {}; {} modified in place; {} added [{}]; {} removed [{}]",
                self.entities_before, self.entities_after, self.entities_modified, self.entities_added.len(), list(&self.entities_added), self.entities_removed.len(), list(&self.entities_removed)
            ));
        }
        if self.stuffs_added > 0 {
            s.push(format!("stuff table: {} entries added", self.stuffs_added));
        }
        if !self.other_changed.is_empty() {
            s.push(format!("other sections changed: {}", self.other_changed.join(", ")));
        }
        s.join("\n")
    }
}

pub fn diff(a: &Mcl, b: &Mcl) -> DiffSummary {
    let mut d = DiffSummary::default();
    for (x, y) in a.attr.iter().zip(b.attr.iter()) {
        if x != y {
            d.attr_changed += 1;
            if x & 1 == 0 && y & 1 != 0 {
                d.blocked_set += 1;
            }
            if x & 1 != 0 && y & 1 == 0 {
                d.blocked_cleared += 1;
            }
        }
    }
    for (x, y) in a.height.iter().zip(b.height.iter()) {
        if x.to_bits() != y.to_bits() {
            d.height_changed += 1;
            d.height_max_delta = d.height_max_delta.max((x - y).abs());
        }
    }
    for (x, y) in a.blocks.iter().zip(b.blocks.iter()) {
        for (m, n) in [(&x.mesh1, &y.mesh1), (&x.mesh2, &y.mesh2)] {
            if m.face_attr.len() == n.face_attr.len() {
                d.faces_retextured += m.face_attr.iter().zip(n.face_attr.iter()).filter(|(p, q)| p != q).count();
            }
        }
    }
    d.colour_blocks = (0..BLOCKS).filter(|&j| a.color_maps[j] != b.color_maps[j]).collect();
    d.entities_before = a.entities.len();
    d.entities_after = b.entities.len();
    let desc = |m: &Mcl, e: &Placed| format!("{} at ({:.0},{:.0},{:.0})", m.stuff_name(e.stuff), e.pos[0], e.pos[1], e.pos[2]);
    if a.entities.len() == b.entities.len() {
        d.entities_modified = a.entities.iter().zip(b.entities.iter()).filter(|(x, y)| x != y).count();
    } else {
        let key = |e: &Placed| format!("{:?}", e);
        let mut pool: HashMap<String, usize> = HashMap::new();
        for e in &a.entities {
            *pool.entry(key(e)).or_default() += 1;
        }
        for e in &b.entities {
            match pool.get_mut(&key(e)) {
                Some(c) if *c > 0 => *c -= 1,
                _ => d.entities_added.push(desc(b, e)),
            }
        }
        let mut pool2: HashMap<String, usize> = HashMap::new();
        for e in &b.entities {
            *pool2.entry(key(e)).or_default() += 1;
        }
        for e in &a.entities {
            match pool2.get_mut(&key(e)) {
                Some(c) if *c > 0 => *c -= 1,
                _ => d.entities_removed.push(desc(a, e)),
            }
        }
    }
    d.stuffs_added = b.stuffs.len().saturating_sub(a.stuffs.len());
    let mut o = Vec::new();
    if a.header != b.header {
        o.push("header");
    }
    if a.textures != b.textures {
        o.push("textures");
    }
    if a.npcs != b.npcs {
        o.push("npcs");
    }
    if a.stepables != b.stepables {
        o.push("stepables");
    }
    if a.warps != b.warps {
        o.push("warps");
    }
    if a.mobs != b.mobs {
        o.push("mobs");
    }
    if a.water != b.water {
        o.push("water");
    }
    d.other_changed = o;
    d
}
