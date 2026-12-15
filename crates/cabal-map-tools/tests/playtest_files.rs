//! Playtest files: the current map, synced tmap and pending server edits are written without counting as a save.
use cabal_map_tools::playtest::{prepare_files, playtest_dir};
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

const MMAP: &str = "\r\n[MMap]\tSpeciesIdx\tPosX\tPosY\tWidth\tHeight\tSpwnInterval\tSpawnDefault\tEvtProperty\tEvtMobs\tEvtInterval\tMissionGate\tPerfectDrop\tType\tMin\tMax\tAuthority\tServer_Mob\r\n0\t3\t5\t5\t3\t3\t12000\t1\t<null>\t<null>\t<null>\t0\t0\t0\t0\t0\t0\t0\r\n\r\n[MissionMMAP]\tQDungeonIdx\tMMapidx\tCells\r\n";

#[test]
fn files_written_and_edits_stay_pending() {
    let tmp = std::env::temp_dir().join(format!("cabal_playtest_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let sd = tmp.join("server");
    std::fs::create_dir_all(sd.join("Data_World")).unwrap();
    std::fs::write(sd.join("Data_World/world1-mmap.scp"), MMAP).unwrap();
    cabal_map::testdata::tiny_tmap(&cabal_map::testdata::tiny_mcl().attr).save(sd.join("Data_World/world1-tmap.bin")).unwrap();
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), server_data_dir: Some(sd), ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s)).unwrap();
    text(call_tool("map_set_blocked", &json!({"rect": [10, 10, 12, 12], "blocked": true}), &mut s)).unwrap();
    text(call_tool("spawns_list", &json!({}), &mut s)).unwrap();
    text(call_tool("spawn_add", &json!({"species": 9, "x": 20, "y": 21}), &mut s)).unwrap();
    let id = s.last.clone().unwrap();
    let depth = s.sessions[&id].ed.undo_depth();
    let diff = s.sessions[&id].ed.diff();

    let f = prepare_files(&mut s).unwrap();
    assert_eq!(f.dir, playtest_dir(&tmp.join("ws")));
    assert_eq!(f.world, Some(1));
    assert!(f.map.ends_with("world_01.mcl") && f.map.is_file());
    let tm = cabal_map::Tmap::load(f.tmap.as_ref().unwrap()).unwrap();
    assert!(tm.is_blocked(11, 11), "the edited cell is blocked in the playtest tmap");
    assert_eq!(f.server_files, 1);
    assert!(f.server_dir.join("Data_World/world1-mmap.scp").is_file());
    // not a save: server edits are still pending, history and diff untouched, the source map is unchanged
    assert!(s.sessions[&id].server.as_ref().unwrap().is_dirty());
    assert_eq!(s.sessions[&id].ed.undo_depth(), depth);
    assert_eq!(s.sessions[&id].ed.diff().is_empty(), diff.is_empty());
    assert!(!s.sessions[&id].ed.diff().is_empty());
    assert_eq!(std::fs::read(&mcl).unwrap(), s.sessions[&id].orig_bytes);
    // a second run replaces the old server overlay
    text(call_tool("spawn_delete", &json!({"index": 1}), &mut s)).unwrap();
    std::fs::write(f.server_dir.join("stale.txt"), "x").unwrap();
    let f2 = prepare_files(&mut s).unwrap();
    assert!(!f2.server_dir.join("stale.txt").exists());
    assert_eq!(f2.server_files, 0);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn no_tool_can_set_the_command() {
    for attached in [false, true] {
        for t in cabal_map_tools::tool_defs(attached) {
            let name = t["name"].as_str().unwrap().to_string();
            let props = t["inputSchema"]["properties"].as_object().cloned().unwrap_or_default();
            assert!(!props.keys().any(|k| k.contains("command") || k.contains("program") || k == "args"), "{name} takes a command-like argument");
            assert!(!name.contains("setting") && !name.contains("config"), "{name}");
        }
    }
    let t = cabal_map_tools::tool_defs(true).into_iter().find(|t| t["name"] == "map_playtest").unwrap();
    let mut k: Vec<_> = t["inputSchema"]["properties"].as_object().unwrap().keys().cloned().collect();
    k.sort();
    assert_eq!(k, ["action", "map"]);
    // headless there is nothing to run
    assert!(call_tool("map_playtest", &json!({}), &mut Sessions::new(Config::default())).is_err());
}
