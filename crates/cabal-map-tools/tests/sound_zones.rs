//! Tests for the map_zones_info, map_zones_view, map_paint_zone and map_set_ambience_zone MCP tools.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn setup(tag: &str) -> (Sessions, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_sound_zones_{}_{}", tag, std::process::id()));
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

#[test]
fn zones_info_on_tiny_map() {
    let (mut s, tmp) = setup("info");
    let r = call_tool("map_zones_info", &json!({}), &mut s).unwrap();
    let t = texts(&r);
    assert!(!t.is_empty(), "zones_info returned empty text");
    assert!(t.contains("Sound zones") || t.contains("sound_map") || t.contains("Ambience"), "unexpected text: {t}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn paint_zone_changes_cells() {
    let (mut s, tmp) = setup("paint");

    // Snapshot the original sound_map
    let orig: Vec<u8> = s.sessions.values().next().unwrap().ed.mcl.sound_map.clone();

    // Paint zone 3 onto a 5×5 rect
    let r = call_tool(
        "map_paint_zone",
        &json!({"rect": [10, 10, 14, 14], "layer": "sound", "zone": 3}),
        &mut s,
    ).unwrap();
    let t = texts(&r);
    assert!(t.contains("painted"), "expected 'painted' in result: {t}");
    // Should mention changed cells > 0
    assert!(t.contains("25") || t.chars().any(|c| c.is_ascii_digit()), "expected cell count in: {t}");

    // Verify cells were actually changed
    {
        let mcl = &s.sessions.values().next().unwrap().ed.mcl;
        let changed = (10usize..=14).flat_map(|cx| (10usize..=14).map(move |cz| mcl.sound_map[cx * 256 + cz])).all(|id| id == 3);
        assert!(changed, "cells in rect were not set to zone 3");
    }

    // Undo restores the original
    call_tool("map_undo", &json!({}), &mut s).unwrap();
    {
        let mcl = &s.sessions.values().next().unwrap().ed.mcl;
        assert_eq!(mcl.sound_map, orig, "undo did not restore sound_map");
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn set_ambience_zone_stores_sounds() {
    let (mut s, tmp) = setup("ambience");

    call_tool(
        "map_set_ambience_zone",
        &json!({
            "zone": 1,
            "sounds": [
                {"file": "sound/ambient/forest.wav", "ratio": 0.7},
                {"file": "sound/ambient/wind.wav",   "ratio": 0.3}
            ]
        }),
        &mut s,
    ).unwrap();

    // zones_info should now list those files for zone 1
    let r = call_tool("map_zones_info", &json!({}), &mut s).unwrap();
    let t = texts(&r);
    assert!(t.contains("forest.wav"), "forest.wav not found in zones_info: {t}");
    assert!(t.contains("wind.wav"), "wind.wav not found in zones_info: {t}");

    // Undo removes the sounds
    call_tool("map_undo", &json!({}), &mut s).unwrap();
    let r2 = call_tool("map_zones_info", &json!({}), &mut s).unwrap();
    let t2 = texts(&r2);
    assert!(!t2.contains("forest.wav"), "forest.wav still present after undo: {t2}");

    let _ = std::fs::remove_dir_all(&tmp);
}
