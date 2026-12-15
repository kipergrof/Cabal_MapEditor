//! MCP map_place_path: model placement along a polyline.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn setup(tag: &str) -> (Sessions, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_path_tool_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let cfg = Config { workspace: tmp.join("ws"), ..Config::default() };
    let mut s = Sessions::new(cfg);
    call_tool("map_open", &json!({"path": map.to_string_lossy()}), &mut s).unwrap();
    (s, tmp)
}

fn text_of(outs: &[Out]) -> String {
    outs.iter().filter_map(|o| if let Out::Text(t) = o { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n")
}

fn has_image(outs: &[Out]) -> bool {
    outs.iter().any(|o| matches!(o, Out::Image(_)))
}

/// Two-point path with spacing=2: at least one model must be placed.
#[test]
fn place_path_two_points_adds_models() {
    let (mut s, tmp) = setup("two");
    let before = s.sessions.values().next().unwrap().ed.mcl.entities.len();
    let r = call_tool(
        "map_place_path",
        &json!({
            "points": [[10, 10], [20, 10]],
            "model": "Object\\fence\\fence_a.EBM",
            "spacing": 2.0,
            "bounds_min": [-50.0, 0.0, -50.0],
            "bounds_max": [50.0, 100.0, 50.0]
        }),
        &mut s,
    ).unwrap();
    let after = s.sessions.values().next().unwrap().ed.mcl.entities.len();
    let t = text_of(&r);
    assert!(after > before, "no entities added; text: {t}");
    assert!(t.contains("placed"), "{t}");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// preview=true must return an image but NOT change the map.
#[test]
fn place_path_preview_no_change() {
    let (mut s, tmp) = setup("preview");
    let before = s.sessions.values().next().unwrap().ed.mcl.entities.len();
    let r = call_tool(
        "map_place_path",
        &json!({
            "points": [[10, 10], [20, 10]],
            "model": "Object\\fence\\fence_a.EBM",
            "spacing": 2.0,
            "preview": true
        }),
        &mut s,
    ).unwrap();
    let after = s.sessions.values().next().unwrap().ed.mcl.entities.len();
    assert_eq!(before, after, "preview should not add entities");
    assert!(has_image(&r), "preview must return an image");
    let t = text_of(&r);
    assert!(t.contains("preview"), "{t}");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// 10-cell segment with spacing=2 → ~5 models placed (0,2,4,6,8,10 → 6 samples at t=0 included; with accum=0 start: t=0,2,4,6,8,10 = 6).
/// We accept 4..=7 to allow off-by-one at endpoints.
#[test]
fn place_path_single_segment_correct_count() {
    let (mut s, tmp) = setup("count");
    let before = s.sessions.values().next().unwrap().ed.mcl.entities.len();
    let r = call_tool(
        "map_place_path",
        &json!({
            "points": [[0, 0], [10, 0]],
            "model": "Object\\fence\\fence_a.EBM",
            "spacing": 2.0,
            "bounds_min": [-50.0, 0.0, -50.0],
            "bounds_max": [50.0, 100.0, 50.0]
        }),
        &mut s,
    ).unwrap();
    let after = s.sessions.values().next().unwrap().ed.mcl.entities.len();
    let placed = after - before;
    let t = text_of(&r);
    assert!(
        placed >= 4 && placed <= 7,
        "expected ~5 models on a 10-cell segment with spacing=2, got {} (text: {})",
        placed,
        t
    );
    // exactly one undo step
    assert_eq!(s.sessions.values().next().unwrap().ed.undo_depth().0, 1, "must be one undo step");
    let _ = std::fs::remove_dir_all(&tmp);
}
