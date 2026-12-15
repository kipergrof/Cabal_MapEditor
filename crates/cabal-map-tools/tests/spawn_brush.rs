//! MCP spawn_brush: erase on empty world, brush adds spawns, preview does not modify.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;
use std::path::PathBuf;

// Minimal synthetic server files — same format as server_tools.rs.
const MMAP_EMPTY: &str = "\r\n[MMap]\tSpeciesIdx\tPosX\tPosY\tWidth\tHeight\tSpwnInterval\tSpawnDefault\tEvtProperty\tEvtMobs\tEvtInterval\tMissionGate\tPerfectDrop\tType\tMin\tMax\tAuthority\tServer_Mob\r\n\r\n[MissionMMAP]\tQDungeonIdx\tMMapidx\tCells\r\n";
const NPC_EMPTY: &str = "\r\n[NpcPos]\tFlags\tIndex\tPosX\tPosY\tType\tIsRangeCheck\r\n\r\n[WarpLst]\tNpcsIdx\tNSetIdx\tTargetIdx\tLV\tFee\tType\r\n";

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

fn has_image(r: &[Out]) -> bool {
    r.iter().any(|o| matches!(o, Out::Image(_)))
}

/// Set up a session with an empty-spawn world1 server data dir.
fn setup(tag: &str) -> (PathBuf, Sessions) {
    let tmp = std::env::temp_dir().join(format!("cabal_spawnbrush_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let sd = tmp.join("server");
    std::fs::create_dir_all(sd.join("Data_World")).unwrap();
    std::fs::write(sd.join("Data_World/world1-mmap.scp"), MMAP_EMPTY).unwrap();
    std::fs::write(sd.join("Data_World/world1-npc.scp"), NPC_EMPTY).unwrap();
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), server_data_dir: Some(sd), ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s)).unwrap();
    (tmp, s)
}

#[test]
fn erase_on_world_with_no_spawns_is_ok() {
    let (tmp, mut s) = setup("erase_empty");
    let t = text(call_tool(
        "spawn_brush",
        &json!({"rect": [10, 10, 50, 50], "erase": true}),
        &mut s,
    )).unwrap();
    assert!(t.contains("0 spawns removed"), "expected '0 spawns removed', got: {t}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn brush_adds_spawns_inside_rect() {
    let (tmp, mut s) = setup("brush_adds");
    // Use a generous rect so we have enough walkable cells; species=5, density=5.
    let r = call_tool(
        "spawn_brush",
        &json!({"rect": [5, 5, 100, 100], "species": 5, "density": 5.0, "size": 3}),
        &mut s,
    ).unwrap();
    let t = r.iter().filter_map(|o| if let Out::Text(t) = o { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n");
    // Result must mention at least 1 spawn added
    assert!(t.contains("spawns added"), "expected 'spawns added' in: {t}");
    // Extract the count from the first word
    let count: usize = t.split_whitespace().next().unwrap_or("0").parse().unwrap_or(0);
    assert!(count > 0, "expected >0 spawns added, got count={count} in: {t}");
    // Verify the server world actually has spawns
    let spawns_t = text(call_tool("spawns_list", &json!({}), &mut s)).unwrap();
    assert!(spawns_t.contains("species=5"), "species=5 not in spawns_list: {spawns_t}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn preview_does_not_modify() {
    let (tmp, mut s) = setup("preview");
    // Check spawn count before
    let before = text(call_tool("spawns_list", &json!({}), &mut s)).unwrap();
    // preview=true — must return an image and must NOT add spawns
    let r = call_tool(
        "spawn_brush",
        &json!({"rect": [5, 5, 100, 100], "species": 7, "density": 5.0, "preview": true}),
        &mut s,
    ).unwrap();
    assert!(has_image(&r), "preview must return an image");
    let t = r.iter().filter_map(|o| if let Out::Text(t) = o { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n");
    assert!(t.contains("preview"), "preview text missing in: {t}");
    // spawn count must be unchanged
    let after = text(call_tool("spawns_list", &json!({}), &mut s)).unwrap();
    // both should report same spawn count (0 in this case)
    assert_eq!(
        before.lines().next().unwrap_or(""),
        after.lines().next().unwrap_or(""),
        "preview must not change spawn count"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}
