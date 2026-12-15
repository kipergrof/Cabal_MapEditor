//! `map_path` on the synthetic map: reachable route, blocked ends, sealed pocket, list cap.
use cabal_map_tools::{call_tool, result_json, Config, Sessions};
use serde_json::{json, Value};

fn open() -> (std::path::PathBuf, Sessions) {
    let tmp = std::env::temp_dir().join(format!("cabal_walkpath_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s).unwrap();
    (tmp, s)
}

fn path(s: &mut Sessions, args: Value) -> Value {
    let r = result_json(call_tool("map_path", &args, s));
    assert_eq!(r["isError"], false, "{r}");
    r["structured"].clone()
}

#[test]
fn route_blocked_ends_pocket_and_cap() {
    let (tmp, mut s) = open();
    let v = path(&mut s, json!({"from": [10, 10], "to": [40, 10]}));
    assert_eq!(v["reachable"], true);
    assert_eq!(v["steps"], 30);
    assert_eq!(v["length"].as_f64().unwrap().round(), 3000.0);
    assert_eq!(v["cells"].as_array().unwrap().len(), 31);
    assert_eq!(v["truncated"], false);
    // list cap
    let v = path(&mut s, json!({"from": [10, 10], "to": [40, 10], "max_cells": 5}));
    assert_eq!(v["cells"].as_array().unwrap().len(), 5);
    assert_eq!(v["truncated"], true);
    assert_eq!(v["steps"], 30);
    // a wall across the route forces a detour: still reachable, longer
    call_tool("map_set_blocked", &json!({"rect": [25, 0, 25, 100], "blocked": true}), &mut s).unwrap();
    let v = path(&mut s, json!({"from": [10, 10], "to": [40, 10], "max_cells": 0}));
    assert_eq!(v["reachable"], true);
    assert!(v["length"].as_f64().unwrap() > 3000.0 + 1000.0);
    assert!(v["cells"].as_array().unwrap().is_empty());
    // blocked target and start
    let v = path(&mut s, json!({"from": [10, 10], "to": [25, 10]}));
    assert_eq!((v["reachable"].clone(), v["kind"].clone()), (json!(false), json!("target_blocked")));
    let v = path(&mut s, json!({"from": [25, 10], "to": [10, 10]}));
    assert_eq!(v["kind"], "start_blocked");
    // sealed pocket: connectivity answer is no, with the pocket size
    call_tool("map_set_blocked", &json!({"rect": [100, 100, 104, 104], "blocked": true}), &mut s).unwrap();
    call_tool("map_set_blocked", &json!({"rect": [101, 101, 103, 103], "blocked": false}), &mut s).unwrap();
    let v = path(&mut s, json!({"from": [102, 102], "to": [10, 10]}));
    assert_eq!((v["reachable"].clone(), v["kind"].clone(), v["explored"].clone()), (json!(false), json!("no_route"), json!(9)));
    // outside the map and bad arguments
    let v = path(&mut s, json!({"from": [10, 10], "to": [256, 0]}));
    assert_eq!(v["kind"], "out_of_map");
    assert!(call_tool("map_path", &json!({"from": [1], "to": [2, 2]}), &mut s).is_err());
    assert!(call_tool("map_path", &json!({"from": [1, 1]}), &mut s).is_err());
    // read-only tool: not an edit
    assert!(!cabal_map_tools::is_edit_tool("map_path"));
    assert!(cabal_map_tools::tool_defs(false).iter().any(|t| t["name"] == "map_path"));
    let _ = std::fs::remove_dir_all(&tmp);
}
