//! MCP map_compare / map_restore: diff reporting, change detection, restore + undo.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;
use std::path::PathBuf;

fn setup(tag: &str) -> (Sessions, PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_compare_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let cfg = Config { workspace: tmp.join("ws"), ..Config::default() };
    let mut s = Sessions::new(cfg);
    call_tool("map_open", &json!({"path": map.to_string_lossy()}), &mut s).unwrap();
    (s, tmp)
}

fn texts(r: &[Out]) -> String {
    r.iter().filter_map(|o| if let Out::Text(t) = o { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n")
}

/// Compare an open map against itself — all diff counts must be zero.
#[test]
fn compare_map_with_itself_has_no_diff() {
    let (mut s, tmp) = setup("self");
    // The map file on disk is what we opened; compare against it.
    let map_path = tmp.join("Data").join("Map").join("world_01.mcl");
    let r = call_tool(
        "map_compare",
        &json!({"other": map_path.to_string_lossy()}),
        &mut s,
    )
    .unwrap();
    let t = texts(&r);
    assert!(t.contains("0 height") || t.contains("height vertices changed: 0"), "expected 0 height diffs, got:\n{t}");
    assert!(t.contains("0 attr") || t.contains("attr cells changed:      0"), "expected 0 attr diffs, got:\n{t}");
    // No undo step created
    assert_eq!(s.sessions.values().next().unwrap().ed.undo_depth().0, 0, "compare must not create undo step");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// After a height edit, compare detects the changed vertices.
#[test]
fn compare_after_height_edit_detects_change() {
    let (mut s, tmp) = setup("detect");
    let map_path = tmp.join("Data").join("Map").join("world_01.mcl");

    // Raise a small rect so heights differ from the file on disk.
    call_tool("map_set_height", &json!({"rect": [10, 10, 20, 20], "delta": 100.0}), &mut s).unwrap();

    let r = call_tool(
        "map_compare",
        &json!({"other": map_path.to_string_lossy(), "rect": [5, 5, 25, 25]}),
        &mut s,
    )
    .unwrap();
    let t = texts(&r);
    // Must report more than 0 height vertex changes
    assert!(
        !t.contains("height vertices changed: 0"),
        "expected >0 height vertex diffs after edit, got:\n{t}"
    );
    let _ = std::fs::remove_dir_all(&tmp);
}

/// Restore height from the original file reverts the edit; undo works.
#[test]
fn restore_height_reverts_edit() {
    let (mut s, tmp) = setup("restore");
    let map_path = tmp.join("Data").join("Map").join("world_01.mcl");

    // Snapshot before the edit.
    let heights_before = s.sessions.values().next().unwrap().ed.mcl.height.clone();

    // Raise a small rect.
    call_tool("map_set_height", &json!({"rect": [10, 10, 20, 20], "delta": 50.0}), &mut s).unwrap();
    let heights_after_edit = s.sessions.values().next().unwrap().ed.mcl.height.clone();
    assert_ne!(heights_before, heights_after_edit, "edit must change heights");

    // Restore height from the original file over the edited area.
    let r = call_tool(
        "map_restore",
        &json!({
            "other": map_path.to_string_lossy(),
            "rect": [0, 0, 255, 255],
            "what": ["height"]
        }),
        &mut s,
    )
    .unwrap();
    let t = texts(&r);
    assert!(t.contains("undo"), "restore must report undo steps: {t}");

    // Heights must now match the original.
    let heights_restored = s.sessions.values().next().unwrap().ed.mcl.height.clone();
    assert_eq!(heights_before, heights_restored, "restore must revert heights to original");

    // Undo the restore → heights back to post-edit state.
    call_tool("map_undo", &json!({}), &mut s).unwrap();
    let heights_after_undo = s.sessions.values().next().unwrap().ed.mcl.height.clone();
    assert_eq!(heights_after_edit, heights_after_undo, "undo of restore must return to post-edit heights");

    let _ = std::fs::remove_dir_all(&tmp);
}
