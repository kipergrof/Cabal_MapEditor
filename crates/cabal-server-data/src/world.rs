//! One world's server data: `worldN-mmap.scp`, `worldN-npc.scp`, the shared `Warp.scp` and `Mobs.scp`, with edit
//! operations, an undo/redo stack of its own (whole-file snapshots; the files are tens of KB) and a save that writes only
//! changed files into a separate output folder.
use crate::scp::Scp;
use crate::tables::*;
use std::path::{Path, PathBuf};

pub const MAP_CELLS: i64 = 256;
const UNDO_DEPTH: usize = 64;

/// A file of the data set: parsed container plus the bytes it was loaded from (to detect changes).
#[derive(Clone, Debug)]
pub struct ServerFile {
    pub name: String,
    pub path: Option<PathBuf>,
    pub scp: Scp,
    orig: Vec<u8>,
}

impl ServerFile {
    fn load(path: &Path) -> Result<ServerFile, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {}", path.display(), e))?;
        Ok(ServerFile { name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), path: Some(path.to_path_buf()), scp: Scp::parse(&bytes), orig: bytes })
    }

    /// An in-memory file (tests, synthetic data).
    pub fn from_bytes(name: &str, bytes: &[u8]) -> ServerFile {
        ServerFile { name: name.to_string(), path: None, scp: Scp::parse(bytes), orig: bytes.to_vec() }
    }

    pub fn dirty(&self) -> bool {
        self.scp.to_bytes() != self.orig
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    Spawn(usize),
    Npc(usize),
    /// Index into `ServerWorld::warps` (a `Warp.scp` row).
    Warp(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    /// Informational: original data triggers these routinely (NPCs often stand on blocked cells).
    Note,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub item: Item,
    pub severity: Severity,
    pub text: String,
}

/// Field changes for `spawn_update` (`None` = keep).
#[derive(Clone, Debug, Default)]
pub struct SpawnPatch {
    pub species: Option<i64>,
    pub x: Option<i64>,
    pub y: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub interval: Option<i64>,
    pub spawn_default: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct NpcPatch {
    pub x: Option<i64>,
    pub y: Option<i64>,
    pub flags: Option<i64>,
    pub kind: Option<i64>,
    pub range_check: Option<i64>,
}

/// `world: Some(None)` is not expressible on purpose: a warp row keeps its destination world once set.
#[derive(Clone, Debug, Default)]
pub struct WarpPatch {
    pub world: Option<i64>,
    pub x: Option<i64>,
    pub y: Option<i64>,
    pub level: Option<i64>,
    pub fee: Option<i64>,
}

#[derive(Clone)]
struct Snap {
    mmap: Scp,
    npc: Scp,
    warp: Option<Scp>,
}

pub struct ServerWorld {
    pub world: u32,
    pub mmap: Option<ServerFile>,
    pub npc: Option<ServerFile>,
    pub warp: Option<ServerFile>,
    pub mobs: Mobs,
    pub spawns: Vec<Spawn>,
    pub npcs: Vec<NpcPos>,
    pub npc_warps: Vec<NpcWarp>,
    pub warps: Vec<Warp>,
    /// Bumped on every change (edit, undo, redo); lets views cache derived data.
    pub version: u64,
    undo: Vec<Snap>,
    redo: Vec<Snap>,
}

/// Candidate folders that hold the server data: `dir` itself or `dir/Data_World` for world files, `dir` for the shared ones.
fn world_file(dir: &Path, name: &str) -> Option<PathBuf> {
    [dir.join("Data_World").join(name), dir.join(name)].into_iter().find(|p| p.is_file())
}

impl ServerWorld {
    /// Loads a world from a server `Data` folder (world files may be in `Data_World` or directly in the folder).
    /// Missing `Mobs.scp`/`Warp.scp` only disable species info / warps; at least one world file must exist.
    pub fn load(dir: &Path, world: u32) -> Result<ServerWorld, String> {
        let get = |name: String| -> Result<Option<ServerFile>, String> { world_file(dir, &name).map(|p| ServerFile::load(&p)).transpose() };
        let mmap = get(format!("world{}-mmap.scp", world))?;
        let npc = get(format!("world{}-npc.scp", world))?;
        if mmap.is_none() && npc.is_none() {
            return Err(format!("no world{0}-mmap.scp / world{0}-npc.scp under {1}", world, dir.display()));
        }
        let warp = get("Warp.scp".into())?;
        let mobs = get("Mobs.scp".into())?.map(|f| Mobs::from_scp(&f.scp)).unwrap_or_default();
        Ok(ServerWorld::assemble(world, mmap, npc, warp, mobs))
    }

    pub fn assemble(world: u32, mmap: Option<ServerFile>, npc: Option<ServerFile>, warp: Option<ServerFile>, mobs: Mobs) -> ServerWorld {
        let mut w = ServerWorld { world, mmap, npc, warp, mobs, spawns: Vec::new(), npcs: Vec::new(), npc_warps: Vec::new(), warps: Vec::new(), version: 0, undo: Vec::new(), redo: Vec::new() };
        w.refresh();
        w
    }

    fn refresh(&mut self) {
        self.spawns = self.mmap.as_ref().map(|f| read_spawns(&f.scp)).unwrap_or_default();
        self.npcs = self.npc.as_ref().map(|f| read_npcs(&f.scp)).unwrap_or_default();
        self.npc_warps = self.npc.as_ref().map(|f| read_npc_warps(&f.scp)).unwrap_or_default();
        self.warps = self.warp.as_ref().map(|f| read_warps(&f.scp)).unwrap_or_default();
        self.version += 1;
    }

    fn snap(&self) -> Snap {
        Snap { mmap: self.mmap.as_ref().map(|f| f.scp.clone()).unwrap_or_else(|| Scp::parse(b"")), npc: self.npc.as_ref().map(|f| f.scp.clone()).unwrap_or_else(|| Scp::parse(b"")), warp: self.warp.as_ref().map(|f| f.scp.clone()) }
    }

    fn restore(&mut self, s: Snap) {
        if let Some(f) = &mut self.mmap {
            f.scp = s.mmap;
        }
        if let Some(f) = &mut self.npc {
            f.scp = s.npc;
        }
        if let (Some(f), Some(w)) = (&mut self.warp, s.warp) {
            f.scp = w;
        }
        self.refresh();
    }

    fn begin(&mut self) {
        let s = self.snap();
        self.undo.push(s);
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    /// Drops the snapshot of an edit that failed after `begin`.
    fn abort(&mut self) {
        self.undo.pop();
    }

    pub fn undo_depth(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }

    /// Merges the undo entries added since `depth` into one (a drag that issued many small edits).
    pub fn squash_undo(&mut self, depth: usize) {
        if self.undo.len() > depth + 1 {
            self.undo.drain(depth + 1..);
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(s) = self.undo.pop() else { return false };
        let cur = self.snap();
        self.redo.push(cur);
        self.restore(s);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(s) = self.redo.pop() else { return false };
        let cur = self.snap();
        self.undo.push(cur);
        self.restore(s);
        true
    }

    /// Replaces the content of the loaded file `name` (recovered edits) as one undoable step; the loaded-from
    /// bytes stay as they were, so the file counts as changed.
    pub fn replace_file(&mut self, name: &str, bytes: &[u8]) -> Result<(), String> {
        if ![&self.mmap, &self.npc, &self.warp].into_iter().flatten().any(|f| f.name == name) {
            return Err(format!("{} is not loaded for world {}", name, self.world));
        }
        self.begin();
        for f in [&mut self.mmap, &mut self.npc, &mut self.warp].into_iter().flatten().filter(|f| f.name == name) {
            f.scp = Scp::parse(bytes);
        }
        self.refresh();
        Ok(())
    }

    pub fn dirty_files(&self) -> Vec<&ServerFile> {
        [&self.mmap, &self.npc, &self.warp].into_iter().flatten().filter(|f| f.dirty()).collect()
    }

    pub fn is_dirty(&self) -> bool {
        !self.dirty_files().is_empty()
    }

    // ---- spawns -----------------------------------------------------------------------------------------------

    fn mmap_mut(&mut self) -> Result<&mut ServerFile, String> {
        self.mmap.as_mut().ok_or_else(|| format!("world {} has no mmap file", self.world))
    }

    fn check_spawn(&self, s: &Spawn) -> Result<(), String> {
        if !(1..=64).contains(&s.width) || !(1..=64).contains(&s.height) {
            return Err("width/height must be 1..64 cells".into());
        }
        if !(0..MAP_CELLS).contains(&s.x) || !(0..MAP_CELLS).contains(&s.y) {
            return Err(format!("position must be inside 0..{} cells", MAP_CELLS - 1));
        }
        if s.species < 0 || s.interval < 0 {
            return Err("species and interval must not be negative".into());
        }
        Ok(())
    }

    /// Appends a spawn; unknown columns get the neutral values of a plain spawn row. Returns its index.
    pub fn spawn_add(&mut self, species: i64, x: i64, y: i64, width: i64, height: i64, interval: i64) -> Result<usize, String> {
        let next_id = self.spawns.iter().map(|s| s.id + 1).max().unwrap_or(0);
        let proto = Spawn { line: 0, id: next_id, species, x, y, width, height, interval, spawn_default: 1, mission_gate: 0, perfect_drop: 0, kind: 0, min: 0, max: 0, authority: 0, server_mob: 0 };
        self.check_spawn(&proto)?;
        let sec = self.mmap_mut()?.scp.section("MMap").cloned().ok_or("mmap file has no [MMap] section")?;
        let cells: Vec<Vec<u8>> = std::iter::once(next_id.to_string().into_bytes())
            .chain(sec.columns.iter().map(|c| match c.as_str() {
                "EvtProperty" | "EvtMobs" | "EvtInterval" => NULL.as_bytes().to_vec(),
                _ => b"0".to_vec(),
            }))
            .collect();
        self.begin();
        let f = self.mmap.as_mut().unwrap();
        let line = f.scp.insert_row("MMap", sec.rows.len(), &cells).map_err(|e| e.to_string())?;
        write_spawn(&mut f.scp, &Spawn { line, ..proto });
        self.refresh();
        Ok(self.spawns.len() - 1)
    }

    pub fn spawn_update(&mut self, idx: usize, p: &SpawnPatch) -> Result<(), String> {
        let mut s = self.spawns.get(idx).ok_or_else(|| format!("no spawn {}", idx))?.clone();
        s.species = p.species.unwrap_or(s.species);
        s.x = p.x.unwrap_or(s.x);
        s.y = p.y.unwrap_or(s.y);
        s.width = p.width.unwrap_or(s.width);
        s.height = p.height.unwrap_or(s.height);
        s.interval = p.interval.unwrap_or(s.interval);
        s.spawn_default = p.spawn_default.unwrap_or(s.spawn_default);
        self.check_spawn(&s)?;
        if s == self.spawns[idx] {
            return Ok(());
        }
        self.begin();
        write_spawn(&mut self.mmap_mut()?.scp, &s);
        self.refresh();
        Ok(())
    }

    /// Copies all columns of a spawn (including raw ones) to a new row at the end, shifted by `(dx, dy)` cells.
    pub fn spawn_duplicate(&mut self, idx: usize, dx: i64, dy: i64) -> Result<usize, String> {
        let src = self.spawns.get(idx).ok_or_else(|| format!("no spawn {}", idx))?.clone();
        let next_id = self.spawns.iter().map(|s| s.id + 1).max().unwrap_or(0);
        let moved = Spawn { x: (src.x + dx).clamp(0, MAP_CELLS - 1), y: (src.y + dy).clamp(0, MAP_CELLS - 1), ..src.clone() };
        let n = self.spawns.len();
        self.begin();
        let f = self.mmap.as_mut().unwrap();
        let mut cells: Vec<Vec<u8>> = f.scp.cells(src.line).iter().map(|c| c.to_vec()).collect();
        cells[0] = next_id.to_string().into_bytes();
        let line = f.scp.insert_row("MMap", n, &cells)?;
        write_spawn(&mut f.scp, &Spawn { line, id: next_id, ..moved });
        self.refresh();
        Ok(self.spawns.len() - 1)
    }

    /// Deletes a spawn. Later ids shift down by one (and the `[MissionMMAP]` references with them) when the ids were
    /// 0..n-1 in file order; a spawn that a `[MissionMMAP]` row refers to cannot be deleted.
    pub fn spawn_delete(&mut self, idx: usize) -> Result<(), String> {
        let s = self.spawns.get(idx).ok_or_else(|| format!("no spawn {}", idx))?.clone();
        let f = self.mmap_mut()?;
        let msec = f.scp.section("MissionMMAP").cloned();
        let mcol = msec.as_ref().and_then(|m| m.col("MMapidx"));
        if let (Some(m), Some(c)) = (&msec, mcol) {
            if let Some(r) = m.rows.iter().position(|&l| f.scp.cell(l, c) == s.id.to_string().as_bytes()) {
                return Err(format!("spawn {} is referenced by [MissionMMAP] row {}", s.id, r));
            }
        }
        let sequential = self.spawns.iter().enumerate().all(|(i, x)| x.id == i as i64);
        self.begin();
        let f = self.mmap.as_mut().unwrap();
        f.scp.remove_line(s.line);
        if sequential {
            let after = read_spawns(&f.scp);
            for (i, x) in after.iter().enumerate().skip(idx) {
                f.scp.set_cell(x.line, 0, i.to_string().as_bytes());
            }
            if let (Some(m), Some(c)) = (f.scp.section("MissionMMAP").cloned(), mcol) {
                for &l in &m.rows {
                    if let Some(v) = std::str::from_utf8(f.scp.cell(l, c)).ok().and_then(|t| t.parse::<i64>().ok()).filter(|v| *v > s.id) {
                        f.scp.set_cell(l, c, (v - 1).to_string().as_bytes());
                    }
                }
            }
        }
        self.refresh();
        Ok(())
    }

    // ---- npcs -------------------------------------------------------------------------------------------------

    pub fn npc_update(&mut self, idx: usize, p: &NpcPatch) -> Result<(), String> {
        let mut n = self.npcs.get(idx).ok_or_else(|| format!("no npc {}", idx))?.clone();
        n.x = p.x.unwrap_or(n.x);
        n.y = p.y.unwrap_or(n.y);
        n.flags = p.flags.unwrap_or(n.flags);
        n.kind = p.kind.unwrap_or(n.kind);
        n.range_check = p.range_check.unwrap_or(n.range_check);
        if !(0..MAP_CELLS).contains(&n.x) || !(0..MAP_CELLS).contains(&n.y) {
            return Err(format!("position must be inside 0..{} cells", MAP_CELLS - 1));
        }
        if n == self.npcs[idx] {
            return Ok(());
        }
        self.begin();
        match self.npc.as_mut() {
            Some(f) => write_npc(&mut f.scp, &n),
            None => {
                self.abort();
                return Err(format!("world {} has no npc file", self.world));
            }
        }
        self.refresh();
        Ok(())
    }

    pub fn npc_move(&mut self, idx: usize, x: i64, y: i64) -> Result<(), String> {
        self.npc_update(idx, &NpcPatch { x: Some(x), y: Some(y), ..Default::default() })
    }

    // ---- warps ------------------------------------------------------------------------------------------------

    /// Edits a `Warp.scp` row. Moving the destination keeps the per-nation cells in step when they were equal.
    pub fn warp_update(&mut self, idx: usize, p: &WarpPatch) -> Result<(), String> {
        let mut w = self.warps.get(idx).ok_or_else(|| format!("no warp {}", idx))?.clone();
        let old = w.clone();
        if let Some(v) = p.world {
            w.world = Some(v);
        }
        if let Some(v) = p.x {
            w.x = Some(v);
        }
        if let Some(v) = p.y {
            w.y = Some(v);
        }
        if let Some(v) = p.level {
            w.level = Some(v);
        }
        if let Some(v) = p.fee {
            w.fee = Some(v);
        }
        for (n_old, n_new) in [(old.nation1, &mut w.nation1), (old.nation2, &mut w.nation2)] {
            if let (Some(o), Some((ox, oy))) = (n_old, old.x.zip(old.y)) {
                if o == (ox, oy) {
                    *n_new = w.x.zip(w.y);
                }
            }
        }
        for v in [w.x, w.y].into_iter().flatten() {
            if !(0..MAP_CELLS).contains(&v) {
                return Err(format!("cell must be inside 0..{}", MAP_CELLS - 1));
            }
        }
        if w == old {
            return Ok(());
        }
        if self.warp.is_none() {
            return Err("Warp.scp is not loaded".into());
        }
        self.begin();
        write_warp(&mut self.warp.as_mut().unwrap().scp, &w);
        self.refresh();
        Ok(())
    }

    // ---- derived info -----------------------------------------------------------------------------------------

    /// Warps whose destination lies in this world (arrival points).
    pub fn arrivals(&self) -> Vec<usize> {
        self.warps.iter().enumerate().filter(|(_, w)| w.world == Some(self.world as i64) && w.x.is_some() && w.y.is_some()).map(|(i, _)| i).collect()
    }

    /// Destinations offered by the gate NPC at `npcs[idx]` (indices into `warps`).
    pub fn npc_destinations(&self, idx: usize) -> Vec<(&NpcWarp, Option<usize>)> {
        let Some(n) = self.npcs.get(idx) else { return Vec::new() };
        self.npc_warps.iter().filter(|w| w.npc_index == n.index).map(|w| (w, self.warps.iter().position(|x| x.id == w.target))).collect()
    }

    /// Checks against the map's attribute grid; `blocked(cx, cz)` says whether a cell is not walkable.
    pub fn issues(&self, blocked: &dyn Fn(i64, i64) -> bool) -> Vec<Issue> {
        let mut out = Vec::new();
        let inside = |x: i64, y: i64| (0..MAP_CELLS).contains(&x) && (0..MAP_CELLS).contains(&y);
        for (i, s) in self.spawns.iter().enumerate() {
            let (x0, y0, x1, y1) = s.cell_rect();
            if x0 < 0 || y0 < 0 || x1 >= MAP_CELLS || y1 >= MAP_CELLS {
                out.push(Issue { item: Item::Spawn(i), severity: Severity::Warning, text: format!("spawn {}: rectangle {},{}..{},{} reaches outside the map", s.id, x0, y0, x1, y1) });
            }
            let cells: Vec<(i64, i64)> = (y0.max(0)..=y1.min(MAP_CELLS - 1)).flat_map(|y| (x0.max(0)..=x1.min(MAP_CELLS - 1)).map(move |x| (x, y))).collect();
            let open = cells.iter().filter(|(x, y)| !blocked(*x, *y)).count();
            if !cells.is_empty() && open == 0 {
                out.push(Issue { item: Item::Spawn(i), severity: Severity::Error, text: format!("spawn {}: every cell of the rectangle is blocked", s.id) });
            } else if inside(s.x, s.y) && blocked(s.x, s.y) {
                out.push(Issue { item: Item::Spawn(i), severity: Severity::Warning, text: format!("spawn {}: reference cell {},{} is blocked", s.id, s.x, s.y) });
            }
            if !self.mobs.is_empty() && self.mobs.info(s.species).is_none() {
                out.push(Issue { item: Item::Spawn(i), severity: Severity::Warning, text: format!("spawn {}: species {} is not in Mobs.scp", s.id, s.species) });
            }
        }
        for (i, n) in self.npcs.iter().enumerate() {
            // (0,0) marks NPCs that are placed at runtime, not on the map
            if (n.x, n.y) != (0, 0) && inside(n.x, n.y) && blocked(n.x, n.y) {
                out.push(Issue { item: Item::Npc(i), severity: Severity::Note, text: format!("npc {}: cell {},{} is blocked", n.index, n.x, n.y) });
            }
        }
        for i in self.arrivals() {
            let w = &self.warps[i];
            let (x, y) = (w.x.unwrap(), w.y.unwrap());
            if inside(x, y) && blocked(x, y) {
                out.push(Issue { item: Item::Warp(i), severity: Severity::Warning, text: format!("warp {}: arrival cell {},{} is blocked", w.id, x, y) });
            }
        }
        out
    }

    // ---- save ---------------------------------------------------------------------------------------------------

    /// Output path of every changed file below `out_dir`: `Data_World/<name>` for world files, `<name>` for `Warp.scp`.
    pub fn target_paths(&self, out_dir: &Path) -> Vec<(PathBuf, &ServerFile)> {
        self.dirty_files().into_iter().map(|f| (if f.name.starts_with("world") { out_dir.join("Data_World").join(&f.name) } else { out_dir.join(&f.name) }, f)).collect()
    }

    /// Writes the changed files below `out_dir`, never over the file they were loaded from, and leaves them dirty.
    /// Unchanged files are skipped. Returns the written paths.
    pub fn write_changed(&self, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        let targets = self.target_paths(out_dir);
        for (t, f) in &targets {
            if let Some(src) = &f.path {
                if canon(t) == canon(src) {
                    return Err(format!("refusing to overwrite the loaded file {}", src.display()));
                }
            }
        }
        let mut written = Vec::new();
        for (t, f) in targets {
            if let Some(p) = t.parent() {
                std::fs::create_dir_all(p).map_err(|e| format!("{}: {}", p.display(), e))?;
            }
            std::fs::write(&t, f.scp.to_bytes()).map_err(|e| format!("{}: {}", t.display(), e))?;
            written.push(t);
        }
        Ok(written)
    }

    /// `write_changed`, then the written files count as clean until edited again.
    pub fn save_changed(&mut self, out_dir: &Path) -> Result<Vec<PathBuf>, String> {
        let written = self.write_changed(out_dir)?;
        let saved: Vec<String> = self.dirty_files().iter().map(|f| f.name.clone()).collect();
        for f in [&mut self.mmap, &mut self.npc, &mut self.warp].into_iter().flatten().filter(|f| saved.contains(&f.name)) {
            f.orig = f.scp.to_bytes();
        }
        Ok(written)
    }
}
