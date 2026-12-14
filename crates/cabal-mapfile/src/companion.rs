//! Companion files of a `.map`: `.m` (attribute map), `.ms` (ambience), `.msr` (mob ranges + NPC + warp text).
use crate::io::{Error, Reader, Result, Writer};
use crate::map::CELLS_SIZE;

/// `.m`: u32 cell count; per cell { i32 indexX, i32 indexZ, u32 attr[256*256] x-major }. 12 + 262144 B for one cell.
/// Written on every save together with the `.map`; `OpenMFile` OVERWRITES the .map's Attribute with it (so `.m` wins
/// when both exist and differ). Also the source of the server `worldN-tmap.bin` (see docs).
#[derive(Clone, Debug, PartialEq)]
pub struct MFile {
    pub cells: Vec<MCell>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct MCell {
    pub index_x: i32,
    pub index_z: i32,
    pub attribute: Vec<u32>,
}

impl MFile {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut r = Reader::new(data);
        let n = r.i32()?;
        if !(0..=1024).contains(&n) {
            return Err(Error::Invalid(format!("m: cell count {n}")));
        }
        let mut cells = Vec::new();
        for _ in 0..n {
            cells.push(MCell { index_x: r.i32()?, index_z: r.i32()?, attribute: r.vec_u32(CELLS_SIZE)? });
        }
        if r.remaining() != 0 {
            return Err(Error::Invalid(format!("m: {} trailing bytes", r.remaining())));
        }
        Ok(MFile { cells })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(4 + self.cells.len() * (8 + CELLS_SIZE * 4));
        w.i32(self.cells.len() as i32);
        for c in &self.cells {
            w.i32(c.index_x);
            w.i32(c.index_z);
            w.vec_u32(&c.attribute);
        }
        w.buf
    }
}

/// `.ms`: per terrain cell u8[256*256] ambience-set index (0 = none, n = set n-1), then the ambience set list.
/// The map file has no ambience data at all; absent `.ms` => all zero and no sets. The editor silently aborts
/// reading (keeps sets empty) if the first cell block is short.
#[derive(Clone, Debug, PartialEq)]
pub struct MsFile {
    pub amb_maps: Vec<Vec<u8>>,
    pub sets: Vec<AmbienceSet>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct AmbienceSet {
    pub caption: Vec<u8>, // CP949 display name, editor-only (not exported to .mcl)
    pub sounds: Vec<(Vec<u8>, f32)>, // (file, ratio)
}

impl MsFile {
    pub fn parse(data: &[u8], n_cells: usize) -> Result<Self> {
        let mut r = Reader::new(data);
        let mut amb_maps = Vec::new();
        for _ in 0..n_cells {
            amb_maps.push(r.vec_u8(CELLS_SIZE)?);
        }
        let n = r.i32()?;
        if !(0..=100_000).contains(&n) {
            return Err(Error::Invalid(format!("ms: set count {n}")));
        }
        let mut sets = Vec::new();
        for _ in 0..n {
            let caption = r.string()?;
            let m = r.i32()?;
            if !(0..=100_000).contains(&m) {
                return Err(Error::Invalid(format!("ms: sound count {m}")));
            }
            let mut sounds = Vec::new();
            for _ in 0..m {
                sounds.push((r.string()?, r.f32()?));
            }
            sets.push(AmbienceSet { caption, sounds });
        }
        if r.remaining() != 0 {
            return Err(Error::Invalid(format!("ms: {} trailing bytes", r.remaining())));
        }
        Ok(MsFile { amb_maps, sets })
    }
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::with_capacity(self.amb_maps.len() * CELLS_SIZE + 4096);
        for m in &self.amb_maps {
            w.bytes(m);
        }
        w.i32(self.sets.len() as i32);
        for s in &self.sets {
            w.string(&s.caption);
            w.i32(s.sounds.len() as i32);
            for (f, ratio) in &s.sounds {
                w.string(f);
                w.f32(*ratio);
            }
        }
        w.buf
    }
}

/// `.msr` text (CRLF, CP949-safe ASCII): mob spawn rectangles, NPC list, warp list.
/// Mob code list order is the mob list order of the `.mcl` "mobs" section (codes only).
#[derive(Clone, Debug, PartialEq)]
pub struct MsrFile {
    pub mobs: Vec<MobGroup>,
    pub npcs: Vec<MsrNpc>,
    pub warps: Vec<MsrWarp>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct MobGroup {
    pub code: i32,
    pub ranges: Vec<MobRange>,
    /// Some(n) when the stored range count differs from the lines present (seen on the last group of worlds 1 and 14:
    /// the file was truncated by hand; the editor then swallows the following section header lines as ranges).
    pub declared_ranges: Option<i32>,
}
/// Rectangle in map cells: min x/z and size. `blocked` = leading `*` (every cell in it is blocked, set by the editor).
#[derive(Clone, Debug, PartialEq)]
pub struct MobRange {
    pub blocked: bool,
    pub x: i32,
    pub z: i32,
    pub w: i32,
    pub h: i32,
}
/// `x,z` in cells (object pos / 100)
#[derive(Clone, Debug, PartialEq)]
pub struct MsrNpc {
    pub x: i32,
    pub z: i32,
    pub npc_type: u32,
    /// full m_dwID (low16 npc id, high16 tag)
    pub id: u32,
}
#[derive(Clone, Debug, PartialEq)]
pub struct MsrWarp {
    pub x: i32,
    pub z: i32,
    pub source_id: i32,
    pub target: i32,
}

impl MsrFile {
    pub fn parse(data: &[u8]) -> Result<Self> {
        let text = String::from_utf8_lossy(data);
        let mut lines = text.split("\r\n");
        let bad = |s: &str| Error::Invalid(format!("msr: {s}"));
        let mut next = || lines.next().ok_or_else(|| bad("unexpected end"));
        let int = |s: &str| s.trim().parse::<i64>().map_err(|_| bad(&format!("bad int {s:?}")));
        let n = int(next()?)?;
        let mut pending_blank = false;
        let mut mobs = Vec::new();
        for _ in 0..n {
            let code = int(next()?)? as i32;
            let m = int(next()?)?;
            let mut ranges = Vec::new();
            let mut cut = false;
            for _ in 0..m {
                let l = next()?;
                if l.is_empty() {
                    // blank line = start of the NPC section; range list was shorter than declared
                    cut = true;
                    pending_blank = true;
                    break;
                }
                let (blocked, l) = match l.strip_prefix('*') {
                    Some(r) => (true, r),
                    None => (false, l),
                };
                let p: Vec<&str> = l.split(',').collect();
                if p.len() != 4 {
                    return Err(bad("range line"));
                }
                ranges.push(MobRange { blocked, x: int(p[0])? as i32, z: int(p[1])? as i32, w: int(p[2])? as i32, h: int(p[3])? as i32 });
            }
            let declared_ranges = if cut { Some(m as i32) } else { None };
            mobs.push(MobGroup { code, ranges, declared_ranges });
        }
        if !pending_blank && next()? != "" {
            return Err(bad("blank line before NPC"));
        }
        if next()? != "NPC" {
            return Err(bad("NPC header"));
        }
        let n = int(next()?)?;
        let mut npcs = Vec::new();
        for _ in 0..n {
            let l = next()?;
            let p: Vec<&str> = l.split(',').collect();
            if p.len() != 4 {
                return Err(bad("npc line"));
            }
            npcs.push(MsrNpc { x: int(p[0])? as i32, z: int(p[1])? as i32, npc_type: int(p[2])? as u32, id: int(p[3])? as u32 });
        }
        if next()? != "" || next()? != "WARP" {
            return Err(bad("WARP header"));
        }
        let n = int(next()?)?;
        let mut warps = Vec::new();
        for _ in 0..n {
            let l = next()?;
            let p: Vec<&str> = l.split(',').collect();
            if p.len() != 4 {
                return Err(bad("warp line"));
            }
            warps.push(MsrWarp { x: int(p[0])? as i32, z: int(p[1])? as i32, source_id: int(p[2])? as i32, target: int(p[3])? as i32 });
        }
        Ok(MsrFile { mobs, npcs, warps })
    }

    pub fn to_text(&self) -> String {
        let mut s = format!("{}\r\n", self.mobs.len());
        for g in &self.mobs {
            s += &format!("{}\r\n{}\r\n", g.code, g.declared_ranges.unwrap_or(g.ranges.len() as i32));
            for r in &g.ranges {
                s += &format!("{}{},{},{},{}\r\n", if r.blocked { "*" } else { "" }, r.x, r.z, r.w, r.h);
            }
        }
        s += &format!("\r\nNPC\r\n{}\r\n", self.npcs.len());
        for n in &self.npcs {
            s += &format!("{},{},{},{}\r\n", n.x, n.z, n.npc_type, n.id);
        }
        s += &format!("\r\nWARP\r\n{}\r\n", self.warps.len());
        for w in &self.warps {
            s += &format!("{},{},{},{}\r\n", w.x, w.z, w.source_id, w.target);
        }
        s
    }
}

impl MsrFile {
    /// NPC and warp lines the editor derives from the `.map` objects (`SaveMSRFile`): pos / 100 truncating, type/id from the type entry.
    pub fn npcs_warps_from_map(m: &crate::map::MapFile) -> (Vec<MsrNpc>, Vec<MsrWarp>) {
        use crate::map::{GT_NPC, GT_WARP};
        let (mut npcs, mut warps) = (Vec::new(), Vec::new());
        for t in m.type_entries.iter().flatten() {
            let Some(o) = m.objects.get(t.object_index as usize) else { continue };
            let (x, z) = (o.pos[0] / 100, o.pos[2] / 100);
            if t.types & GT_NPC != 0 {
                npcs.push(MsrNpc { x, z, npc_type: t.npc_type, id: t.id });
            }
            if t.types & GT_WARP != 0 {
                warps.push(MsrWarp { x, z, source_id: (t.id & 0xffff) as i32, target: (t.id >> 16) as i32 });
            }
        }
        (npcs, warps)
    }
}
