//! Needs CABAL_DATA (client Data folder) and CABAL_SERVER_DATA: checks the spawn/NPC/warp cell convention against the
//! blocked-cell grid of the matching maps.
use cabal_map::mcl::Mcl;
use cabal_server_data::ServerWorld;
use std::path::PathBuf;

fn env_dir(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_dir())
}

#[test]
fn positions_match_the_walkable_grid() {
    let (Some(cd), Some(sd)) = (env_dir("CABAL_DATA"), env_dir("CABAL_SERVER_DATA")) else {
        eprintln!("skipped: set CABAL_DATA and CABAL_SERVER_DATA");
        return;
    };
    // (reference cell open, swapped x/y open, count) for spawns; same for npcs
    let (mut sp_ok, mut sp_swap, mut sp_n) = (0u32, 0u32, 0u32);
    let (mut np_ok, mut np_swap, mut np_n) = (0u32, 0u32, 0u32);
    let (mut rc_open, mut rc_cells) = (0u32, 0u32);
    let (mut cc_open, mut cc_cells) = (0u32, 0u32);
    for world in 0..100u32 {
        let Ok(mcl) = Mcl::load(cd.join("Map").join(format!("world_{:02}.mcl", world))) else { continue };
        let Ok(w) = ServerWorld::load(&sd, world) else { continue };
        let open = |x: i64, y: i64| (0..256).contains(&x) && (0..256).contains(&y) && mcl.aget(x as usize, y as usize) & 1 == 0;
        for s in &w.spawns {
            sp_n += 1;
            sp_ok += open(s.x, s.y) as u32;
            sp_swap += open(s.y, s.x) as u32;
            let (x0, y0, x1, y1) = s.cell_rect();
            for y in y0..=y1 {
                for x in x0..=x1 {
                    rc_cells += 1;
                    rc_open += open(x, y) as u32;
                }
            }
            // corner hypothesis: x,y is the top-left cell
            for y in s.y..s.y + s.height {
                for x in s.x..s.x + s.width {
                    cc_cells += 1;
                    cc_open += open(x, y) as u32;
                }
            }
        }
        for n in w.npcs.iter().filter(|n| (n.x, n.y) != (0, 0)) {
            np_n += 1;
            np_ok += open(n.x, n.y) as u32;
            np_swap += open(n.y, n.x) as u32;
        }
    }
    let pct = |a: u32, b: u32| a as f64 * 100.0 / b.max(1) as f64;
    eprintln!("spawn reference cell open: {:.1}% ({} spawns); swapped x/y: {:.1}%", pct(sp_ok, sp_n), sp_n, pct(sp_swap, sp_n));
    eprintln!("npc cell open: {:.1}% ({} npcs); swapped: {:.1}%", pct(np_ok, np_n), np_n, pct(np_swap, np_n));
    eprintln!("rect cells open, centred: {:.1}% ({} cells); top-left anchored: {:.1}%", pct(rc_open, rc_cells), rc_cells, pct(cc_open, cc_cells));
    assert!(sp_n > 100);
}

#[test]
fn npc_cells_vs_map_markers() {
    let (Some(cd), Some(sd)) = (env_dir("CABAL_DATA"), env_dir("CABAL_SERVER_DATA")) else { return };
    for world in [1u32, 2, 3] {
        let Ok(mcl) = Mcl::load(cd.join("Map").join(format!("world_{:02}.mcl", world))) else { continue };
        let w = ServerWorld::load(&sd, world).unwrap();
        for n in w.npcs.iter().take(12) {
            let m = mcl.npcs.iter().find(|m| m.npc_id as i64 == n.index);
            eprintln!("w{} server npc idx {} cell ({},{}) | map marker {:?}", world, n.index, n.x, n.y, m.map(|m| (m.pos[0] / 100.0, m.pos[2] / 100.0)));
        }
    }
}
