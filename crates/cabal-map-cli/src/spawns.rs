//! `cabal-map spawns`: spawn table of a world from the server data, plus the server overlays of `render`.
use super::{settings_from, Args};
use cabal_map::edit::Rect;
use cabal_map::mcl::{Mcl, ATTR_BLOCKED};
use cabal_map::render::Mark;
use cabal_map_tools::server::{split_overlays_for, wants_server_overlay};
use cabal_server_data::{world_from_map_name, ServerWorld};
use std::path::Path;

fn load_world(a: &Args, mcl_path: Option<&str>) -> Result<ServerWorld, String> {
    let st = settings_from(a);
    let dir = st.server_data_dir.ok_or("no server data folder: --server-data, CABAL_SERVER_DATA or server_data_dir in the config")?;
    let world = match a.get(&["--world"]) {
        Some(w) => w.parse::<u32>().map_err(|_| "bad --world".to_string())?,
        None => mcl_path.and_then(|p| world_from_map_name(&Path::new(p).file_name()?.to_string_lossy())).ok_or("give --world N")?,
    };
    ServerWorld::load(&dir, world)
}

pub fn run(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &[]);
    let map = a.get(&["--map"]);
    let w = load_world(&a, map)?;
    let blocked_map = map.map(|p| Mcl::load(p).map_err(|e| e.to_string())).transpose()?;
    let blocked = |x: i64, y: i64| blocked_map.as_ref().map_or(false, |m| (0..256).contains(&x) && (0..256).contains(&y) && m.aget(x as usize, y as usize) & ATTR_BLOCKED != 0);
    let species: Option<i64> = a.get(&["--species"]).map(|s| s.parse().map_err(|_| "bad --species".to_string())).transpose()?;
    let rect = a.get(&["--rect"]).map(|r| Rect::parse(r).map_err(|e| e.to_string())).transpose()?;
    let limit: usize = a.get(&["--limit"]).map(|s| s.parse().map_err(|_| "bad --limit".to_string())).transpose()?.unwrap_or(usize::MAX);
    println!("world {}: {} spawns, {} server NPCs, {} warp rows ({} land in this world)", w.world, w.spawns.len(), w.npcs.len(), w.warps.len(), w.arrivals().len());
    println!("{:>4} {:>5} {:>7} {:>4} {:>6} {:>5} {:>5} {:>9} {:>11}  {}", "idx", "id", "species", "lvl", "hp", "x", "z", "size", "respawn_ms", "rect x0..x1 z0..z1");
    let mut shown = 0;
    for (i, s) in w.spawns.iter().enumerate() {
        let (x0, y0, x1, y1) = s.cell_rect();
        if species.map_or(false, |sp| s.species != sp) || rect.map_or(false, |r| !(x0..=x1).any(|x| (y0..=y1).any(|y| r.contains(x as i32, y as i32)))) {
            continue;
        }
        if shown >= limit {
            break;
        }
        shown += 1;
        let m = w.mobs.info(s.species);
        println!("{:>4} {:>5} {:>7} {:>4} {:>6} {:>5} {:>5} {:>4}x{:<4} {:>11}  x{}..{} z{}..{}", i, s.id, s.species, m.map_or("-".into(), |m| m.level.to_string()), m.map_or("-".into(), |m| m.hp.to_string()), s.x, s.y, s.width, s.height, s.interval, x0, x1, y0, y1);
    }
    if blocked_map.is_some() {
        for i in w.issues(&blocked) {
            println!("{:?}: {}", i.severity, i.text);
        }
    }
    Ok(true)
}

/// Splits the server overlays off an overlay list and builds their marks (loads the world only when asked for).
pub fn overlay_marks(a: &Args, mcl_path: &str, ov: &str) -> Result<(String, Vec<Mark>), String> {
    if !wants_server_overlay(ov) {
        return Ok((ov.to_string(), Vec::new()));
    }
    let w = load_world(a, Some(mcl_path))?;
    Ok(split_overlays_for(Some(&w), ov))
}
