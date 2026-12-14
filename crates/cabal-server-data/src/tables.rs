//! Typed views over `.scp` sections. Every numeric column is parsed; unknown columns stay raw in the container and
//! are never rewritten. A row that fails to parse is skipped by the view (it is still preserved in the file).
use crate::scp::{decode, Scp, Section};
use std::collections::HashMap;

pub const NULL: &str = "<null>";

fn num(b: &[u8]) -> Option<i64> {
    std::str::from_utf8(b).ok()?.trim().parse().ok()
}

/// `<null>` or an empty cell is `None`; anything else must be an integer.
fn opt_num(b: &[u8]) -> Result<Option<i64>, ()> {
    if b == NULL.as_bytes() || b.is_empty() {
        return Ok(None);
    }
    num(b).map(Some).ok_or(())
}

struct Cols<'a> {
    scp: &'a Scp,
    sec: &'a Section,
    line: usize,
}

impl<'a> Cols<'a> {
    fn id(&self) -> Option<i64> {
        num(self.scp.cell(self.line, 0))
    }
    fn get(&self, name: &str) -> Option<i64> {
        num(self.scp.cell(self.line, self.sec.col(name)?))
    }
    fn opt(&self, name: &str) -> Option<Option<i64>> {
        opt_num(self.scp.cell(self.line, self.sec.col(name)?)).ok()
    }
}

/// Writes `new` into the named column unless the cell already holds that number (keeps the original spelling).
fn put(scp: &mut Scp, sec: &Section, line: usize, name: &str, new: i64) {
    if let Some(c) = sec.col(name) {
        if num(scp.cell(line, c)) != Some(new) {
            scp.set_cell(line, c, new.to_string().as_bytes());
        }
    }
}

fn put_opt(scp: &mut Scp, sec: &Section, line: usize, name: &str, new: Option<i64>) {
    if let Some(c) = sec.col(name) {
        let cur = opt_num(scp.cell(line, c)).ok();
        if cur != Some(new) {
            let t = new.map_or(NULL.to_string(), |v| v.to_string());
            scp.set_cell(line, c, t.as_bytes());
        }
    }
}

/// `worldN-mmap.scp` `[MMap]` row. Position and size are in cells; `x,y` is the rectangle's reference cell
/// (see `Spawn::cell_rect`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spawn {
    /// Line index in the file (internal).
    pub line: usize,
    pub id: i64,
    pub species: i64,
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    /// Respawn interval, milliseconds.
    pub interval: i64,
    pub spawn_default: i64,
    pub mission_gate: i64,
    pub perfect_drop: i64,
    pub kind: i64,
    pub min: i64,
    pub max: i64,
    pub authority: i64,
    pub server_mob: i64,
}

impl Spawn {
    /// Inclusive cell rectangle `(x0, y0, x1, y1)` the spawn covers: `x,y` is the centre (even sizes extend one cell
    /// further towards +x/+y). Unit: map cells (100 world units).
    pub fn cell_rect(&self) -> (i64, i64, i64, i64) {
        let (w, h) = (self.width.max(1), self.height.max(1));
        let (x0, y0) = (self.x - w / 2, self.y - h / 2);
        (x0, y0, x0 + w - 1, y0 + h - 1)
    }
}

pub fn read_spawns(scp: &Scp) -> Vec<Spawn> {
    let Some(sec) = scp.section("MMap") else { return Vec::new() };
    sec.rows
        .iter()
        .filter_map(|&line| {
            let c = Cols { scp, sec, line };
            Some(Spawn {
                line,
                id: c.id()?,
                species: c.get("SpeciesIdx")?,
                x: c.get("PosX")?,
                y: c.get("PosY")?,
                width: c.get("Width")?,
                height: c.get("Height")?,
                interval: c.get("SpwnInterval")?,
                spawn_default: c.get("SpawnDefault").unwrap_or(1),
                mission_gate: c.get("MissionGate").unwrap_or(0),
                perfect_drop: c.get("PerfectDrop").unwrap_or(0),
                kind: c.get("Type").unwrap_or(0),
                min: c.get("Min").unwrap_or(0),
                max: c.get("Max").unwrap_or(0),
                authority: c.get("Authority").unwrap_or(0),
                server_mob: c.get("Server_Mob").unwrap_or(0),
            })
        })
        .collect()
}

pub fn write_spawn(scp: &mut Scp, s: &Spawn) {
    let Some(sec) = scp.section("MMap").cloned() else { return };
    for (n, v) in [("SpeciesIdx", s.species), ("PosX", s.x), ("PosY", s.y), ("Width", s.width), ("Height", s.height), ("SpwnInterval", s.interval), ("SpawnDefault", s.spawn_default), ("MissionGate", s.mission_gate), ("PerfectDrop", s.perfect_drop), ("Type", s.kind), ("Min", s.min), ("Max", s.max), ("Authority", s.authority), ("Server_Mob", s.server_mob)] {
        put(scp, &sec, s.line, n, v);
    }
}

/// `worldN-npc.scp` `[NpcPos]` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NpcPos {
    pub line: usize,
    pub id: i64,
    pub flags: i64,
    /// NPC definition index (`NpcsIdx` of the list sections refers to this, not to the row id).
    pub index: i64,
    pub x: i64,
    pub y: i64,
    pub kind: i64,
    pub range_check: i64,
}

pub fn read_npcs(scp: &Scp) -> Vec<NpcPos> {
    let Some(sec) = scp.section("NpcPos") else { return Vec::new() };
    sec.rows
        .iter()
        .filter_map(|&line| {
            let c = Cols { scp, sec, line };
            Some(NpcPos { line, id: c.id()?, flags: c.get("Flags")?, index: c.get("Index")?, x: c.get("PosX")?, y: c.get("PosY")?, kind: c.get("Type")?, range_check: c.get("IsRangeCheck")? })
        })
        .collect()
}

pub fn write_npc(scp: &mut Scp, n: &NpcPos) {
    let Some(sec) = scp.section("NpcPos").cloned() else { return };
    for (k, v) in [("Flags", n.flags), ("Index", n.index), ("PosX", n.x), ("PosY", n.y), ("Type", n.kind), ("IsRangeCheck", n.range_check)] {
        put(scp, &sec, n.line, k, v);
    }
}

/// `[WarpLst]` row: a gate NPC (`npc_index` = `NpcPos::index`) offering a destination (`target` = `Warp.scp` row id).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NpcWarp {
    pub line: usize,
    pub id: i64,
    pub npc_index: i64,
    pub nset: i64,
    pub target: i64,
    pub level: i64,
    pub fee: i64,
    pub kind: i64,
}

pub fn read_npc_warps(scp: &Scp) -> Vec<NpcWarp> {
    let Some(sec) = scp.section("WarpLst") else { return Vec::new() };
    sec.rows
        .iter()
        .filter_map(|&line| {
            let c = Cols { scp, sec, line };
            Some(NpcWarp { line, id: c.id()?, npc_index: c.get("NpcsIdx")?, nset: c.get("NSetIdx")?, target: c.get("TargetIdx")?, level: c.get("LV").unwrap_or(0), fee: c.get("Fee").unwrap_or(0), kind: c.get("Type").unwrap_or(0) })
        })
        .collect()
}

/// `Warp.scp` row: a destination (world, cell). Row 0 is a placeholder with `<null>` columns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Warp {
    pub line: usize,
    pub id: i64,
    pub world: Option<i64>,
    pub process: Option<i64>,
    pub x: Option<i64>,
    pub y: Option<i64>,
    pub nation1: Option<(i64, i64)>,
    pub nation2: Option<(i64, i64)>,
    pub level: Option<i64>,
    pub fee: Option<i64>,
}

pub fn read_warps(scp: &Scp) -> Vec<Warp> {
    let Some(sec) = scp.section("Warp") else { return Vec::new() };
    sec.rows
        .iter()
        .filter_map(|&line| {
            let c = Cols { scp, sec, line };
            let pair = |a: &str, b: &str| Some(c.opt(a)?.zip(c.opt(b)?));
            Some(Warp { line, id: c.id()?, world: c.opt("WorldIdx")?, process: c.opt("ProcessIdx")?, x: c.opt("PosXPnt")?, y: c.opt("PosYPnt")?, nation1: pair("Nation1PosXPnt", "Nation1PosYPnt")?, nation2: pair("Nation2PosXPnt", "Nation2PosYPnt")?, level: c.opt("LV")?, fee: c.opt("Fee")? })
        })
        .collect()
}

pub fn write_warp(scp: &mut Scp, w: &Warp) {
    let Some(sec) = scp.section("Warp").cloned() else { return };
    put_opt(scp, &sec, w.line, "WorldIdx", w.world);
    put_opt(scp, &sec, w.line, "ProcessIdx", w.process);
    put_opt(scp, &sec, w.line, "PosXPnt", w.x);
    put_opt(scp, &sec, w.line, "PosYPnt", w.y);
    put_opt(scp, &sec, w.line, "Nation1PosXPnt", w.nation1.map(|p| p.0));
    put_opt(scp, &sec, w.line, "Nation1PosYPnt", w.nation1.map(|p| p.1));
    put_opt(scp, &sec, w.line, "Nation2PosXPnt", w.nation2.map(|p| p.0));
    put_opt(scp, &sec, w.line, "Nation2PosYPnt", w.nation2.map(|p| p.1));
    put_opt(scp, &sec, w.line, "LV", w.level);
    put_opt(scp, &sec, w.line, "Fee", w.fee);
}

/// Species facts from `Mobs.scp` (the row id is the species index). The file carries no names.
#[derive(Clone, Debug, PartialEq)]
pub struct MobInfo {
    pub species: i64,
    pub level: i64,
    pub hp: i64,
    pub exp: i64,
    pub boss: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Mobs {
    by_species: HashMap<i64, MobInfo>,
}

impl Mobs {
    pub fn from_scp(scp: &Scp) -> Mobs {
        let mut by_species = HashMap::new();
        if let Some(sec) = scp.section("Mobs") {
            for &line in &sec.rows {
                let c = Cols { scp, sec, line };
                if let (Some(species), Some(level), Some(hp)) = (c.id(), c.get("LEV"), c.get("HP")) {
                    by_species.insert(species, MobInfo { species, level, hp, exp: c.get("EXP").unwrap_or(0), boss: c.get("Boss").unwrap_or(0) });
                }
            }
        }
        Mobs { by_species }
    }

    pub fn info(&self, species: i64) -> Option<&MobInfo> {
        self.by_species.get(&species)
    }

    pub fn len(&self) -> usize {
        self.by_species.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_species.is_empty()
    }
}

/// Text of a cell for display (CP949).
pub fn cell_text(scp: &Scp, line: usize, col: usize) -> String {
    decode(scp.cell(line, col))
}
