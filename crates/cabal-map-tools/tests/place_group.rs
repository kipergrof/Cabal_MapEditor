//! MCP map_place_group on the synthetic map: relations solved by the editor, one undo step, dry run, clear, errors.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn setup(tag: &str) -> (Sessions, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_place_group_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    call_tool("map_open", &json!({"path": map.to_string_lossy()}), &mut s).unwrap();
    (s, tmp)
}

fn text(r: &[Out]) -> String {
    r.iter().filter_map(|o| if let Out::Text(t) = o { Some(t.clone()) } else { None }).collect::<Vec<_>>().join("\n")
}

fn entities(s: &Sessions) -> usize {
    s.sessions.values().next().unwrap().ed.mcl.entities.len()
}

#[test]
fn relations_place_a_group_in_one_undo_step() {
    let (mut s, tmp) = setup("ok");
    let before = entities(&s);
    let args = json!({
        "anchor": {"model": "Object\\test\\house.EBM", "at": [120, 120], "yaw": 47},
        "items": [
            {"model": "Object\\test\\tree.EBM", "relation": "around", "count": 4, "gap": 1},
            {"model": "Object\\test\\house.EBM", "relation": "along", "count": 2},
            {"model": "Object\\test\\tree.EBM", "relation": "front", "target": 1}
        ],
        "preview": true
    });
    let r = call_tool("map_place_group", &args, &mut s).unwrap();
    let t = text(&r);
    assert!(t.contains("group of 8 objects"), "{t}");
    assert!(t.contains("yaw 90"), "anchor yaw snapped to the grid: {t}");
    assert!(r.iter().any(|o| matches!(o, Out::Image(_))), "preview image");
    assert_eq!(entities(&s), before + 8);
    call_tool("map_undo", &json!({}), &mut s).unwrap();
    assert_eq!(entities(&s), before, "one undo step");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn dry_run_and_clear() {
    let (mut s, tmp) = setup("clear");
    let before = entities(&s);
    let one = json!({"anchor": {"model": "Object\\test\\house.EBM", "at": [60, 60]}});
    call_tool("map_place_group", &one, &mut s).unwrap();
    let mut dry = one.clone();
    dry["dry_run"] = json!(true);
    dry["clear"] = json!(true);
    let t = text(&call_tool("map_place_group", &dry, &mut s).unwrap());
    assert!(t.contains("dry run") && t.contains("would be removed"), "{t}");
    assert_eq!(entities(&s), before + 1, "dry run changes nothing");
    let mut clear = one.clone();
    clear["clear"] = json!(true);
    let t = text(&call_tool("map_place_group", &clear, &mut s).unwrap());
    assert!(t.contains("removed"), "{t}");
    assert_eq!(entities(&s), before + 1, "the old house was replaced");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bad_arguments_are_rejected() {
    let (mut s, tmp) = setup("bad");
    for (args, want) in [
        (json!({}), "anchor"),
        (json!({"anchor": {"model": "Object\\test\\house.EBM", "at": [300, 1]}}), "inside the map"),
        (json!({"anchor": {"model": "Object\\test\\house.EBM", "at": [10, 10]}, "items": [{"model": "Object\\test\\tree.EBM", "relation": "on_top"}]}), "unknown relation"),
        (json!({"anchor": {"model": "nope.EBM", "at": [10, 10]}}), "not in the map's table"),
    ] {
        let e = call_tool("map_place_group", &args, &mut s).err().unwrap_or_default();
        assert!(e.contains(want), "{args}: {e}");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
