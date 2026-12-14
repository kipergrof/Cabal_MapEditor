use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::{json, Value};

fn setup(tag: &str) -> (Sessions, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_bake_tools_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_13.mcl");
    cabal_ebm::testdata::write_tiny_objects(&tmp.join("Data"));
    let cfg = Config { workspace: tmp.join("ws"), ..Config::default() };
    let mut s = Sessions::new(cfg);
    call_tool("map_open", &json!({"path": map.to_string_lossy()}), &mut s).unwrap();
    (s, tmp)
}

fn text(r: Vec<Out>) -> String {
    match &r[0] {
        Out::Text(t) => t.clone(),
        _ => panic!("no text"),
    }
}

#[test]
fn bake_tool_relights_after_a_terrain_edit_in_one_undo_step() {
    let (mut s, tmp) = setup("terrain");
    let tool = |s: &mut Sessions, n: &str, a: Value| call_tool(n, &a, s);
    // a 4-cell high wall right next to open ground
    tool(&mut s, "map_set_height", json!({"rect": [100, 100, 104, 120], "delta": 600.0})).unwrap();
    let before = s.sessions.values().next().unwrap().ed.mcl.color_maps.clone();
    let dry = text(tool(&mut s, "map_bake_shadows", json!({"dry_run": true, "sun": [0.0, -0.6, 0.8]})).unwrap());
    assert!(dry.contains("dry run"), "{dry}");
    assert_eq!(s.sessions.values().next().unwrap().ed.mcl.color_maps, before, "dry run must not change the map");
    let r = tool(&mut s, "map_bake_shadows", json!({"sun": [0.0, -0.6, 0.8], "preview": true})).unwrap();
    assert!(matches!(r.last().unwrap(), Out::Image(_)), "preview image requested");
    let t = text(r);
    assert!(t.contains("relight bake"), "{t}");
    let sess = s.sessions.values().next().unwrap();
    assert_ne!(sess.ed.mcl.color_maps, before, "colour maps changed");
    assert_eq!(sess.ed.undo_depth().0, 2, "height edit + one bake step");
    call_tool("map_undo", &json!({}), &mut s).unwrap();
    assert_eq!(s.sessions.values().next().unwrap().ed.mcl.color_maps, before, "one undo restores the colour maps");
    // nothing changed afterwards: scope 'changes' on an unmodified map finds nothing
    let (mut s2, tmp2) = setup("none");
    let t = text(call_tool("map_bake_shadows", &json!({}), &mut s2).unwrap());
    assert!(t.contains("nothing to bake"), "{t}");
    let _ = std::fs::remove_dir_all(&tmp);
    let _ = std::fs::remove_dir_all(&tmp2);
}

#[test]
fn bad_arguments_are_rejected() {
    let (mut s, tmp) = setup("bad");
    for a in [json!({"mode": "nope"}), json!({"sun": [0, 1, 0]}), json!({"ambient": 2.0}), json!({"scope": "rect"}), json!({"mode": "full"})] {
        assert!(call_tool("map_bake_shadows", &a, &mut s).is_err(), "{a}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bake_tool_is_listed() {
    assert!(cabal_map_tools::tool_defs(false).iter().any(|t| t["name"] == "map_bake_shadows"));
}
