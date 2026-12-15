//! `map_scatter` with `mark_blocked`: cells under solid models get blocked in the same undo step as the stroke.
use cabal_ebm::testdata::{box_geometry, mesh_ebm};
use cabal_map_tools::{call_tool, result_json, Config, Sessions};
use serde_json::{json, Value};

fn blocked(s: &Sessions) -> usize {
    let m = &s.sessions.values().next().unwrap().ed.mcl;
    m.attr.iter().filter(|a| *a & 1 != 0).count()
}

fn open(tag: &str) -> (std::path::PathBuf, Sessions) {
    let tmp = std::env::temp_dir().join(format!("cabal_scmark_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let data = tmp.join("Data");
    let mcl = cabal_map::testdata::write_tiny_data_dir(&data, "world_01.mcl");
    let obj = data.join("Object").join("Object").join("test");
    std::fs::create_dir_all(&obj).unwrap();
    let g = box_geometry([0.0; 3], [300.0, 200.0, 300.0]);
    std::fs::write(obj.join("box.EBM"), mesh_ebm(0x3F1, 0, &g.0, &g.1)).unwrap();
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), data_dir: Some(data), ..Config::default() });
    call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s).unwrap();
    (tmp, s)
}

fn args(mark: bool) -> Value {
    json!({
        "region": {"shape": "circle", "center": [12000, 12000], "radius": 1500},
        "palette": [{"model": "Object\\test\\box.EBM", "spacing": 500, "snap": "bottom"}],
        "density": 2, "seed": 3, "mark_blocked": mark
    })
}

#[test]
fn mark_blocked_blocks_cells_and_shares_the_undo_step() {
    let (tmp, mut s) = open("mark");
    let b0 = blocked(&s);
    let r = result_json(call_tool("map_scatter", &args(true), &mut s));
    assert_eq!(r["isError"], false, "{r}");
    let placed = r["structured"]["placed"].as_u64().unwrap();
    assert!(placed > 3, "{r}");
    let b1 = blocked(&s);
    assert!(b1 > b0, "cells under the boxes are blocked ({b0} -> {b1})");
    assert!(r["content"][0]["text"].as_str().unwrap().contains("undo steps: 1"), "{r}");
    // one undo removes the objects and the blocked cells together
    call_tool("map_undo", &json!({}), &mut s).unwrap();
    assert_eq!(blocked(&s), b0);
    assert_eq!(s.sessions.values().next().unwrap().ed.mcl.entities.len(), 0.max(s.sessions.values().next().unwrap().ed.original().entities.len()));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn without_mark_blocked_the_cells_stay_open() {
    let (tmp, mut s) = open("nomark");
    let b0 = blocked(&s);
    let r = result_json(call_tool("map_scatter", &args(false), &mut s));
    assert!(r["structured"]["placed"].as_u64().unwrap() > 3);
    assert_eq!(blocked(&s), b0);
    let _ = std::fs::remove_dir_all(&tmp);
}
