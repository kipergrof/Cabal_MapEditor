//! `map_new`: the tool creates a valid document the other tools work on, saves, exports to `.map`.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("cabal_newmap_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn map_new_edit_save_validate_export() {
    let t = tmp("tool");
    let mut s = Sessions::new(Config { workspace: t.join("ws"), ..Config::default() });
    let r = text(call_tool("map_new", &json!({"height": 40, "border": true, "version": "0x3EE"}), &mut s)).unwrap();
    assert!(r.contains("version 0x3ee") && r.contains("not loaded in the real client"), "{r}");
    assert!(text(call_tool("map_info", &json!({}), &mut s)).unwrap().contains("<new map>"));
    for (tool, args) in [
        ("map_set_height", json!({"rect": [30, 30, 50, 50], "delta": 25})),
        ("map_flatten", json!({"rect": [30, 30, 50, 50], "target": "average"})),
        ("map_smooth", json!({"rect": [28, 28, 52, 52], "radius": 2})),
        ("map_paint_colormap", json!({"rect": [60, 60, 70, 70], "color": "#aa3333", "opacity": 0.5})),
        ("map_set_face_texture", json!({"rect": [60, 60, 70, 70], "texture": 1, "layer": "base"})),
        ("map_add_entity", json!({"model": "Object\\x\\y.EBM", "pos": [3000, 5, 3000], "bounds_min": [-10, 0, -10], "bounds_max": [10, 20, 10]})),
        ("map_view", json!({"ground": true, "size": 128})),
    ] {
        text(call_tool(tool, &args, &mut s)).unwrap_or_else(|e| panic!("{tool}: {e}"));
    }
    let v = text(call_tool("map_validate", &json!({}), &mut s)).unwrap();
    assert!(v.ends_with("0 error(s)"), "{v}");
    let out = t.join("saved.mcl");
    let sv = text(call_tool("map_save", &json!({"out_path": out.to_string_lossy()}), &mut s)).unwrap();
    assert!(sv.contains("validation errors: 0"), "{sv}");
    let raw = std::fs::read(&out).unwrap();
    let m = cabal_map::Mcl::parse(&raw).unwrap();
    assert!(m.serialize() == raw && m.to_bytes("saved.mcl") == raw);
    assert_eq!(m.header.version, 0x3EE);
    // the generated map converts to the original editor's .map format and passes the open check
    let ex = t.join("map_out");
    let e = text(call_tool("map_export_map", &json!({"out_dir": ex.to_string_lossy(), "world": 98}), &mut s)).unwrap();
    assert!(e.contains("open check: 0 error(s)"), "{e}");
    assert!(ex.join("world_98.map").is_file());
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn map_new_rejects_bad_arguments_and_replaces_nothing() {
    let mut s = Sessions::new(Config::default());
    for bad in [json!({"version": "0x400"}), json!({"textures": ["no_such_file.png"]}), json!({"donor": "no_such.mcl"}), json!({"base_texture": 0}), json!({"textures": "x"})] {
        assert!(call_tool("map_new", &bad, &mut s).is_err(), "{bad}");
    }
    assert!(s.sessions.is_empty());
}
