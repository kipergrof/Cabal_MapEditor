//! MCP server-data tools on a synthetic map and synthetic `.scp` text.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;
use std::path::PathBuf;

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

const MMAP: &str = "\r\n[MMap]\tSpeciesIdx\tPosX\tPosY\tWidth\tHeight\tSpwnInterval\tSpawnDefault\tEvtProperty\tEvtMobs\tEvtInterval\tMissionGate\tPerfectDrop\tType\tMin\tMax\tAuthority\tServer_Mob\r\n0\t3\t5\t5\t3\t3\t12000\t1\t<null>\t<null>\t<null>\t0\t0\t0\t0\t0\t0\t0\r\n\r\n[MissionMMAP]\tQDungeonIdx\tMMapidx\tCells\r\n";
const NPC: &str = "\r\n[NpcPos]\tFlags\tIndex\tPosX\tPosY\tType\tIsRangeCheck\r\n0\t0\t7\t9\t9\t1\t1\r\n\r\n[WarpLst]\tNpcsIdx\tNSetIdx\tTargetIdx\tLV\tFee\tType\r\n0\t7\t0\t1\t0\t0\t1\r\n";
const WARP: &str = "\r\n[Warp]\tWorldIdx\tProcessIdx\tPosXPnt\tPosYPnt\tNation1PosXPnt\tNation1PosYPnt\tNation2PosXPnt\tNation2PosYPnt\tLV\tFee\r\n0\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\t<null>\r\n1\t1\t0\t12\t12\t12\t12\t12\t12\t1\t0\r\n";

fn setup(tag: &str) -> (PathBuf, Sessions, PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_srv_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let sd = tmp.join("server");
    std::fs::create_dir_all(sd.join("Data_World")).unwrap();
    std::fs::write(sd.join("Data_World/world1-mmap.scp"), MMAP).unwrap();
    std::fs::write(sd.join("Data_World/world1-npc.scp"), NPC).unwrap();
    std::fs::write(sd.join("Warp.scp"), WARP).unwrap();
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), server_data_dir: Some(sd), ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s)).unwrap();
    (tmp, s, mcl)
}

#[test]
fn list_edit_save_cycle() {
    let (tmp, mut s, _) = setup("cycle");
    let t = text(call_tool("spawns_list", &json!({}), &mut s)).unwrap();
    assert!(t.contains("world 1: 1 spawns"), "{t}");
    let t = text(call_tool("spawn_add", &json!({"species": 9, "x": 20, "y": 21, "width": 3, "height": 3, "interval": 5000}), &mut s)).unwrap();
    assert!(t.contains("added spawn 1"), "{t}");
    let t = text(call_tool("spawn_update", &json!({"index": 1, "x": 30}), &mut s)).unwrap();
    assert!(t.contains("cell(30,21)"), "{t}");
    text(call_tool("npc_move", &json!({"index": 0, "x": 10, "z": 11}), &mut s)).unwrap();
    let t = text(call_tool("npcs_list", &json!({}), &mut s)).unwrap();
    assert!(t.contains("cell(10,11)") && t.contains("world Some(1)"), "{t}");
    let t = text(call_tool("warps_list", &json!({}), &mut s)).unwrap();
    assert!(t.contains("row=1 -> cell(12,12)"), "{t}");
    let t = text(call_tool("server_save", &json!({}), &mut s)).unwrap();
    assert!(t.contains("saved 2 file(s)"), "{t}");
    let ws = tmp.join("ws/server_data");
    assert!(ws.join("Data_World/world1-mmap.scp").is_file() && ws.join("Data_World/world1-npc.scp").is_file() && !ws.join("Warp.scp").exists());
    // the source folder is untouched
    assert_eq!(std::fs::read_to_string(tmp.join("server/Data_World/world1-mmap.scp")).unwrap(), MMAP);
    // saved text reloads to the same spawn list
    let mut s2 = Sessions::new(Config { workspace: tmp.join("ws2"), server_data_dir: Some(ws), ..Config::default() });
    text(call_tool("map_open", &json!({"path": tmp.join("Data/Map/world_01.mcl").to_string_lossy()}), &mut s2)).unwrap();
    let t = text(call_tool("spawns_list", &json!({}), &mut s2)).unwrap();
    assert!(t.contains("world 1: 2 spawns") && t.contains("species=9"), "{t}");
    // writing into the server folder is refused
    text(call_tool("spawn_update", &json!({"index": 1, "x": 31}), &mut s)).unwrap();
    let e = text(call_tool("server_save", &json!({"out_dir": tmp.join("server").to_string_lossy()}), &mut s)).unwrap_err();
    assert!(e.contains("refusing"), "{e}");
}

#[test]
fn overlays_and_missing_config() {
    let (tmp, mut s, _) = setup("ovl");
    let r = call_tool("map_view", &json!({"overlays": "blocked,spawns,server_npcs,server_warps", "size": 256}), &mut s).unwrap();
    assert!(r.iter().any(|o| matches!(o, Out::Image(_))));
    let mut bare = Sessions::new(Config { workspace: tmp.join("ws3"), ..Config::default() });
    text(call_tool("map_open", &json!({"path": tmp.join("Data/Map/world_01.mcl").to_string_lossy()}), &mut bare)).unwrap();
    let e = text(call_tool("spawns_list", &json!({}), &mut bare)).unwrap_err();
    assert!(e.contains("no server data folder"), "{e}");
    assert!(!cabal_map_tools::is_edit_tool("spawns_list") && cabal_map_tools::is_edit_tool("spawn_add"));
}
