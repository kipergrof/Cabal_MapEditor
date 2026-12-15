//! MCP map_generate_terrain: dry-run preview, applied run, undo, bad args.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn setup(tag: &str) -> (Sessions, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_terraingen_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let cfg = Config { workspace: tmp.join("ws"), ..Config::default() };
    let mut s = Sessions::new(cfg);
    call_tool("map_open", &json!({"path": map.to_string_lossy()}), &mut s).unwrap();
    (s, tmp)
}

fn text(parts: Vec<String>) -> String {
    parts.join("\n")
}

fn has_structured(r: &[Out]) -> bool {
    r.iter().any(|o| matches!(o, Out::Structured(_)))
}

fn has_image(r: &[Out]) -> bool {
    r.iter().any(|o| matches!(o, Out::Image(_)))
}

fn structured_value(r: &[Out]) -> Option<&serde_json::Value> {
    r.iter().find_map(|o| if let Out::Structured(v) = o { Some(v) } else { None })
}

#[test]
fn dry_run_returns_report_and_preview_without_changing_the_map() {
    let (mut s, tmp) = setup("dry");
    let snap = s.sessions.values().next().unwrap().ed.mcl.height.clone();
    let r = call_tool("map_generate_terrain", &json!({"preset": "flat-arena-rim", "seed": 1, "dry_run": true}), &mut s).unwrap();
    let t = text(r.iter().filter_map(|o| if let Out::Text(x) = o { Some(x.clone()) } else { None }).collect());
    assert!(t.contains("dry run"), "{t}");
    assert!(t.contains("terrain generated"), "{t}");
    assert!(has_structured(&r), "structured report missing");
    assert!(has_image(&r), "preview image missing for dry_run");
    // map must be untouched
    assert_eq!(s.sessions.values().next().unwrap().ed.mcl.height, snap, "dry run must not modify heights");
    assert_eq!(s.sessions.values().next().unwrap().ed.undo_depth().0, 0, "no undo entry for dry run");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn apply_generates_terrain_in_one_undo_step() {
    let (mut s, tmp) = setup("apply");
    let snap = s.sessions.values().next().unwrap().ed.mcl.height.clone();
    let r = call_tool("map_generate_terrain", &json!({"preset": "flat-arena-rim", "seed": 2}), &mut s).unwrap();
    let t = text(r.iter().filter_map(|o| if let Out::Text(x) = o { Some(x.clone()) } else { None }).collect());
    assert!(t.contains("terrain generated"), "{t}");
    assert!(t.contains("undo"), "{t}");
    assert!(has_structured(&r), "structured report missing");
    // heights changed
    assert_ne!(s.sessions.values().next().unwrap().ed.mcl.height, snap, "heights unchanged after apply");
    assert_eq!(s.sessions.values().next().unwrap().ed.undo_depth().0, 1, "exactly one undo step");
    // undo restores the map
    call_tool("map_undo", &json!({}), &mut s).unwrap();
    assert_eq!(s.sessions.values().next().unwrap().ed.mcl.height, snap, "undo did not restore heights");
    assert_eq!(s.sessions.values().next().unwrap().ed.undo_depth().0, 0);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn rect_region_limits_the_changed_area() {
    let (mut s, tmp) = setup("rect");
    let r = call_tool(
        "map_generate_terrain",
        &json!({"preset": "flat-arena-rim", "seed": 3, "region": [100, 100, 150, 150], "dry_run": true}),
        &mut s,
    )
    .unwrap();
    let t = text(r.iter().filter_map(|o| if let Out::Text(x) = o { Some(x.clone()) } else { None }).collect());
    assert!(t.contains("terrain generated"), "{t}");
    // report's region_cells <= 51*51 = 2601
    if let Some(v) = structured_value(&r) {
        let cells = v["report"]["region_cells"].as_u64().unwrap_or(u64::MAX);
        assert!(cells <= 2601, "region_cells {cells} > 51*51 for a 51x51 rect");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bad_preset_is_rejected() {
    let (mut s, tmp) = setup("preset");
    let err = call_tool("map_generate_terrain", &json!({"preset": "no-such-preset"}), &mut s)
        .err()
        .expect("expected an error for unknown preset");
    assert!(err.contains("preset"), "{err}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bad_region_is_rejected() {
    let (mut s, tmp) = setup("region");
    let err = call_tool("map_generate_terrain", &json!({"region": [300, 0, 400, 100]}), &mut s)
        .err()
        .expect("expected an error for out-of-bounds region");
    assert!(!err.is_empty(), "{err}");
    let _ = std::fs::remove_dir_all(&tmp);
}
