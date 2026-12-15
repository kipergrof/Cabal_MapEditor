//! MCP tools for the server-side world data (spawns, NPCs, warps): `spawns_list`, `spawn_add`, `spawn_update`,
//! `spawn_delete`, `npcs_list`, `npc_move`, `warps_list`, `server_save`. The data lives in the map session
//! (`Session::server`); edits have their own undo stack inside `ServerWorld`.
use super::{check_write_target, is_under, tool, Out, Session, Sessions, ToolResult, A};
use cabal_map::mcl::ATTR_BLOCKED;
use cabal_map::render::Mark;
use cabal_server_data::{world_from_map_name, Item, NpcPatch, ServerWorld, Severity, SpawnPatch};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const OWNS: [&str; 8] = ["spawns_list", "spawn_add", "spawn_update", "spawn_delete", "npcs_list", "npc_move", "warps_list", "server_save"];
/// Tools that do not change the open map document (the "Allow AI edits" switch does not block them).
pub const READ_ONLY: [&str; 4] = ["spawns_list", "npcs_list", "warps_list", "server_save"];

/// World number of a session: explicit override, else from the map file name (`world_NN.mcl`).
pub fn world_of(s: &Session, world: Option<u32>) -> Result<u32, String> {
    world.or_else(|| s.source.file_name().and_then(|n| world_from_map_name(&n.to_string_lossy()))).ok_or_else(|| "cannot infer the world number from the map file name: pass 'world'".to_string())
}

/// Loads (or reloads) the server data of a session. A loaded world with unsaved edits is kept unless `force`.
pub fn load(s: &mut Sessions, session: &str, world: Option<u32>, dir: Option<&Path>, force: bool) -> Result<(), String> {
    let cfg_dir = s.cfg.server_data_dir.clone();
    let sess = s.sessions.get_mut(session).ok_or_else(|| format!("unknown map session '{}'", session))?;
    let w = world_of(sess, world)?;
    if let Some(cur) = &sess.server {
        let same_dir = dir.map_or(true, |d| cur.mmap.as_ref().or(cur.npc.as_ref()).and_then(|f| f.path.as_deref()).map_or(true, |p| p.starts_with(d)));
        if cur.world == w && same_dir && !force {
            return Ok(());
        }
        if cur.is_dirty() && !force {
            return Err(format!("the server data of world {} has unsaved edits: server_save first", cur.world));
        }
    }
    let dir = dir.map(Path::to_path_buf).or(cfg_dir).ok_or("no server data folder: set server_data_dir (config), CABAL_SERVER_DATA, --server-data, or pass 'server_data'")?;
    sess.server = Some(ServerWorld::load(&dir, w)?);
    Ok(())
}

fn sess_world<'a>(s: &'a mut Sessions, a: &A) -> Result<&'a mut Session, String> {
    let id = match a.str("map") {
        Some(m) => m.to_string(),
        None => s.last.clone().ok_or("no map open: call map_open first")?,
    };
    let dir = a.str("server_data").map(PathBuf::from);
    let world = a.u("world")?.map(|w| w as u32);
    load(s, &id, world, dir.as_deref(), false)?;
    Ok(s.sessions.get_mut(&id).unwrap())
}

fn blocked_fn(s: &Session) -> impl Fn(i64, i64) -> bool + '_ {
    move |x, y| (0..256).contains(&x) && (0..256).contains(&y) && s.ed.mcl.aget(x as usize, y as usize) & ATTR_BLOCKED != 0
}

fn issue_lines(s: &Session, only: Option<Item>) -> Vec<String> {
    let Some(w) = &s.server else { return Vec::new() };
    w.issues(&blocked_fn(s)).into_iter().filter(|i| only.map_or(true, |o| o == i.item)).map(|i| format!("{}: {}", match i.severity {
        Severity::Note => "note",
        Severity::Warning => "warning",
        Severity::Error => "ERROR",
    }, i.text)).collect()
}

fn mob_text(w: &ServerWorld, species: i64) -> String {
    w.mobs.info(species).map_or("-".into(), |m| format!("L{} hp {}{}", m.level, m.hp, if m.boss != 0 { " boss" } else { "" }))
}

fn within(r: Option<cabal_map::Rect>, x: i64, y: i64) -> bool {
    r.map_or(true, |r| r.contains(x as i32, y as i32))
}

pub(crate) fn call(s: &mut Sessions, name: &str, a: &A) -> ToolResult {
    if name == "server_save" {
        return save(s, a);
    }
    let sess = sess_world(s, a)?;
    let text = match name {
        "spawns_list" => {
            let w = sess.server.as_ref().unwrap();
            let rect = a.rect_opt("rect")?;
            let species = a.u("species")?.map(|v| v as i64);
            let limit = a.u("limit")?.unwrap_or(60).min(500);
            let hits: Vec<usize> = (0..w.spawns.len()).filter(|&i| species.map_or(true, |sp| w.spawns[i].species == sp)).filter(|&i| {
                let (x0, y0, x1, y1) = w.spawns[i].cell_rect();
                rect.map_or(true, |r| (x0..=x1).any(|x| (y0..=y1).any(|y| within(Some(r), x, y))))
            }).collect();
            let mut t = format!("world {}: {} spawns matching of {} (showing {}); idx id species (level, hp) cell(x,z) rect x0..x1 z0..z1 size respawn_ms\n", w.world, hits.len(), w.spawns.len(), hits.len().min(limit));
            for &i in hits.iter().take(limit) {
                let p = &w.spawns[i];
                let (x0, y0, x1, y1) = p.cell_rect();
                t += &format!("{} id={} species={} ({}) cell({},{}) rect x{}..{} z{}..{} {}x{} respawn {}\n", i, p.id, p.species, mob_text(w, p.species), p.x, p.y, x0, x1, y0, y1, p.width, p.height, p.interval);
            }
            let iss = issue_lines(sess, None);
            t += &format!("{} issue(s){}", iss.len(), if iss.is_empty() { String::new() } else { format!(":\n{}", iss.join("\n")) });
            t
        }
        "spawn_add" => {
            let (x, y) = (a.req_u("x")? as i64, a.req_u("y")? as i64);
            let w = sess.server.as_mut().unwrap();
            let i = w.spawn_add(a.req_u("species")? as i64, x, y, a.u("width")?.unwrap_or(3) as i64, a.u("height")?.unwrap_or(3) as i64, a.u("interval")?.unwrap_or(12000) as i64)?;
            summary(sess, "added spawn", i)
        }
        "spawn_update" => {
            let i = a.req_u("index")?;
            let g = |k: &str| a.u(k).map(|v| v.map(|v| v as i64));
            let p = SpawnPatch { species: g("species")?, x: g("x")?, y: g("y")?, width: g("width")?, height: g("height")?, interval: g("interval")?, spawn_default: g("spawn_default")? };
            sess.server.as_mut().unwrap().spawn_update(i, &p)?;
            summary(sess, "updated spawn", i)
        }
        "spawn_delete" => {
            let i = a.req_u("index")?;
            let w = sess.server.as_mut().unwrap();
            let id = w.spawns.get(i).map(|s| s.id);
            w.spawn_delete(i)?;
            format!("deleted spawn index {} (id {:?}); {} spawns left, later ids shifted down by one", i, id, w.spawns.len())
        }
        "npcs_list" => {
            let w = sess.server.as_ref().unwrap();
            let rect = a.rect_opt("rect")?;
            let mut t = format!("world {}: {} server NPCs; idx row npc_index cell(x,z) type flags range_check -> destinations\n", w.world, w.npcs.len());
            for (i, n) in w.npcs.iter().enumerate().filter(|(_, n)| within(rect, n.x, n.y)) {
                let d: Vec<String> = w.npc_destinations(i).iter().map(|(nw, wi)| match wi.and_then(|k| w.warps.get(k)) {
                    Some(x) => format!("warp {} -> world {:?} cell({:?},{:?}) lv {}", nw.target, x.world, x.x, x.y, nw.level),
                    None => format!("warp {} (not in Warp.scp)", nw.target),
                }).collect();
                t += &format!("{} row={} npc={} cell({},{}) type={} flags={} range={}{}\n", i, n.id, n.index, n.x, n.y, n.kind, n.flags, n.range_check, if d.is_empty() { String::new() } else { format!(" -> {}", d.join("; ")) });
            }
            t
        }
        "npc_move" => {
            let i = a.req_u("index")?;
            sess.server.as_mut().unwrap().npc_update(i, &NpcPatch { x: Some(a.req_u("x")? as i64), y: Some(a.req_u("z").or_else(|_| a.req_u("y"))? as i64), ..Default::default() })?;
            summary(sess, "moved npc", i)
        }
        "warps_list" => {
            let w = sess.server.as_ref().unwrap();
            let all = a.bool("all", false);
            let mut t = format!("Warp.scp: {} rows; arrivals in world {} (destination cell in this map):\n", w.warps.len(), w.world);
            for &i in &w.arrivals() {
                let x = &w.warps[i];
                t += &format!("{} row={} -> cell({},{}) lv {:?} fee {:?}\n", i, x.id, x.x.unwrap(), x.y.unwrap(), x.level, x.fee);
            }
            t += "gate NPCs of this world (idx npc_index cell) -> destination warp rows:\n";
            for (i, n) in w.npcs.iter().enumerate() {
                let d = w.npc_destinations(i);
                if d.is_empty() {
                    continue;
                }
                let dest: Vec<String> = d.iter().map(|(nw, wi)| match wi.and_then(|k| w.warps.get(k)) {
                    Some(x) => format!("{}=>world {:?} cell({:?},{:?})", nw.target, x.world, x.x, x.y),
                    None => format!("{}=>?", nw.target),
                }).collect();
                t += &format!("{} npc={} cell({},{}) {}\n", i, n.index, n.x, n.y, dest.join(", "));
            }
            if all {
                t += "all Warp.scp rows: row world cell\n";
                for x in &w.warps {
                    t += &format!("{} {:?} ({:?},{:?})\n", x.id, x.world, x.x, x.y);
                }
            }
            t
        }
        _ => return Err(format!("unhandled tool {}", name)),
    };
    Ok(vec![Out::Text(text)])
}

fn summary(sess: &Session, what: &str, i: usize) -> String {
    let w = sess.server.as_ref().unwrap();
    let item = if what.contains("npc") { Item::Npc(i) } else { Item::Spawn(i) };
    let mut t = match item {
        Item::Npc(i) => {
            let n = &w.npcs[i];
            format!("{} {} -> cell({},{})", what, i, n.x, n.y)
        }
        _ => {
            let p = &w.spawns[i];
            let (x0, y0, x1, y1) = p.cell_rect();
            format!("{} {} (id {}): species {} cell({},{}) rect x{}..{} z{}..{} respawn {}", what, i, p.id, p.species, p.x, p.y, x0, x1, y0, y1, p.interval)
        }
    };
    for l in issue_lines(sess, Some(item)) {
        t += &format!("\n{}", l);
    }
    let (u, r) = w.undo_depth();
    t + &format!("\n(server undo steps: {}, redo: {}; call server_save to write the files)", u, r)
}

/// Writes the changed server files under `out_dir` (default `<workspace>/server_data`); never into the loaded folder.
fn save(s: &mut Sessions, a: &A) -> ToolResult {
    save_with(s, a, true)
}

/// `server_save` into `out`, but the edits stay pending (playtest copies are not a save).
pub fn save_pending(s: &mut Sessions, out: &Path) -> ToolResult {
    save_with(s, &A(&json!({"out_dir": out.to_string_lossy()})), false)
}

fn save_with(s: &mut Sessions, a: &A, commit: bool) -> ToolResult {
    let out = match a.str("out_dir") {
        Some(p) if Path::new(p).is_absolute() => PathBuf::from(p),
        Some(p) => s.cfg.workspace.join(p),
        None => s.cfg.workspace.join("server_data"),
    };
    let cfg = s.cfg.clone();
    let sess = sess_world(s, a)?;
    let w = sess.server.as_ref().unwrap();
    let targets = w.target_paths(&out);
    if targets.is_empty() {
        return Ok(vec![Out::Text("no server file changed: nothing written".into())]);
    }
    let sources: Vec<PathBuf> = [&w.mmap, &w.npc, &w.warp].into_iter().flatten().filter_map(|f| f.path.clone()).collect();
    let protect: Vec<&Path> = sources.iter().map(|p| p.as_path()).collect();
    for (t, _) in &targets {
        check_write_target(&cfg, t, &protect)?;
        if let Some(d) = &cfg.server_data_dir {
            if is_under(t, d) {
                return Err(format!("refusing to write under the server data folder '{}'", d.display()));
            }
        }
    }
    let w = sess.server.as_mut().unwrap();
    let written = if commit { w.save_changed(&out)? } else { w.write_changed(&out)? };
    let list: Vec<String> = written.iter().map(|p| p.display().to_string()).collect();
    Ok(vec![Out::Text(format!("saved {} file(s):\n{}\n(Warp.scp is shared by all worlds)", list.len(), list.join("\n")))])
}

/// Splits the server overlay names (`spawns`, `server_npcs`, `server_warps`) off an overlay list and builds their marks.
pub fn split_overlays(s: &Session, ov: &str) -> (String, Vec<Mark>) {
    split_overlays_for(s.server.as_ref(), ov)
}

pub fn wants_server_overlay(ov: &str) -> bool {
    ov.split(',').any(|o| matches!(o.trim(), "spawns" | "server_npcs" | "server_warps"))
}

pub fn split_overlays_for(server: Option<&ServerWorld>, ov: &str) -> (String, Vec<Mark>) {
    let mut keep = Vec::new();
    let (mut sp, mut np, mut wp) = (false, false, false);
    for o in ov.split(',').map(str::trim) {
        match o {
            "spawns" => sp = true,
            "server_npcs" => np = true,
            "server_warps" => wp = true,
            _ => keep.push(o),
        }
    }
    let mut marks = Vec::new();
    if let Some(w) = server {
        if sp {
            for p in &w.spawns {
                let (x0, y0, x1, y1) = p.cell_rect();
                marks.push(Mark { x0: x0 as f32, z0: y0 as f32, x1: (x1 + 1) as f32, z1: (y1 + 1) as f32, colour: [60, 230, 90], label: p.species.to_string(), dot: false });
            }
        }
        if np {
            for n in w.npcs.iter().filter(|n| (n.x, n.y) != (0, 0)) {
                marks.push(Mark { x0: n.x as f32 + 0.5, z0: n.y as f32 + 0.5, x1: n.x as f32 + 0.5, z1: n.y as f32 + 0.5, colour: [255, 90, 240], label: n.index.to_string(), dot: true });
            }
        }
        if wp {
            for &i in &w.arrivals() {
                let x = &w.warps[i];
                marks.push(Mark { x0: x.x.unwrap() as f32 + 0.5, z0: x.y.unwrap() as f32 + 0.5, x1: x.x.unwrap() as f32 + 0.5, z1: x.y.unwrap() as f32 + 0.5, colour: [40, 230, 255], label: x.id.to_string(), dot: true });
            }
        }
    }
    (keep.join(","), marks)
}

/// Makes sure the server data is loaded when `map_view` asks for a server overlay (errors are ignored: no marks then).
pub(crate) fn preload_overlays(s: &mut Sessions, a: &A) {
    let wants = wants_server_overlay;
    let asks = match a.0.get("overlays") {
        Some(Value::String(t)) => wants(t),
        Some(Value::Array(v)) => v.iter().filter_map(|x| x.as_str()).any(|t| wants(t)),
        _ => false,
    };
    if asks {
        let _ = sess_world(s, a);
    }
}

pub fn tool_defs() -> Vec<Value> {
    let rect = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "cell rect [x0,z0,x1,z1], inclusive"});
    let common = |mut p: Value| {
        p["world"] = json!({"type": "integer", "description": "world number (default: from the map file name world_NN.mcl)"});
        p["server_data"] = json!({"type": "string", "description": "server Data folder (default: the configured server_data_dir); read only"});
        p
    };
    let idx = json!({"type": "integer", "minimum": 0, "description": "index in the matching *_list output (deleting a spawn shifts later indices)"});
    let cell = |d: &str| json!({"type": "integer", "minimum": 0, "maximum": 255, "description": d});
    vec![
        tool("spawns_list", "List the server's monster spawn rectangles of the map's world (species with level/HP from Mobs.scp, centre cell, rectangle, respawn ms) plus the blocked-cell/outside-map issues. Needs the server data folder (setting server_data_dir).", common(json!({"rect": rect, "species": {"type": "integer"}, "limit": {"type": "integer", "description": "default 60, max 500"}})), &[], true),
        tool("spawn_add", "Add a spawn rectangle (cells; x,z is its centre cell, width/height in cells). In-memory until server_save.", common(json!({"species": {"type": "integer", "description": "species index (Mobs.scp row)"}, "x": cell("centre cell X"), "y": cell("centre cell Z"), "width": {"type": "integer", "description": "cells, default 3"}, "height": {"type": "integer", "description": "cells, default 3"}, "interval": {"type": "integer", "description": "respawn interval ms, default 12000"}})), &["species", "x", "y"], true),
        tool("spawn_update", "Change fields of a spawn (index from spawns_list): species, x, y (centre cell), width, height, interval, spawn_default.", common(json!({"index": idx, "species": {"type": "integer"}, "x": cell("centre cell X"), "y": cell("centre cell Z"), "width": {"type": "integer"}, "height": {"type": "integer"}, "interval": {"type": "integer"}, "spawn_default": {"type": "integer"}})), &["index"], true),
        tool("spawn_delete", "Delete a spawn. Later spawn ids shift down by one; refused when a [MissionMMAP] row refers to it.", common(json!({"index": idx})), &["index"], true),
        tool("npcs_list", "List the server-side NPC rows of the world (npc index, cell, type, flags) with the warp destinations of gate NPCs. Different from map_list_npcs (the .mcl markers).", common(json!({"rect": rect})), &[], true),
        tool("npc_move", "Move a server NPC to a cell (index from npcs_list).", common(json!({"index": idx, "x": cell("cell X"), "z": cell("cell Z (alias y)")})), &["index", "x"], true),
        tool("warps_list", "Warp destinations that land in this world (Warp.scp rows) and the gate NPCs that offer warps, with their target world and cell. all=true also lists every Warp.scp row.", common(json!({"all": {"type": "boolean"}})), &[], true),
        tool("server_save", "Write the changed server files (worldN-mmap.scp, worldN-npc.scp, Warp.scp) under out_dir (default <workspace>/server_data, same layout as the server Data folder). Never writes into the loaded server data folder; unchanged files are skipped; formatting of untouched lines is preserved byte for byte.", common(json!({"out_dir": {"type": "string"}})), &[], true),
    ]
}
