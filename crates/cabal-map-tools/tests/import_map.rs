//! `map_open` on a `.map`: export a generated map, open the `.map`, edit and save as `.mcl`; damaged files are errors.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

fn tmp(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("cabal_importmap_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn open_map_edit_save_as_mcl() {
    let t = tmp("tool");
    let mut s = Sessions::new(Config { workspace: t.join("ws"), ..Config::default() });
    text(call_tool("map_new", &json!({"height": 40, "border": true}), &mut s)).unwrap();
    for (tool, args) in [
        ("map_set_height", json!({"rect": [30, 30, 50, 50], "delta": 25})),
        ("map_set_face_texture", json!({"rect": [60, 60, 70, 70], "texture": 1, "layer": "base"})),
        ("map_paint_colormap", json!({"rect": [60, 60, 70, 70], "color": "#aa3333", "opacity": 1.0})),
        ("map_set_blocked", json!({"rect": [100, 100, 110, 110], "block": 1})),
        ("map_add_entity", json!({"model": "Object\\x\\y.EBM", "pos": [3000, 5, 3000], "bounds_min": [-10, 0, -10], "bounds_max": [10, 20, 10]})),
    ] {
        text(call_tool(tool, &args, &mut s)).unwrap_or_else(|e| panic!("{tool}: {e}"));
    }
    let exp = text(call_tool("map_export_map", &json!({"world": 1, "out_dir": t.join("serpent").to_string_lossy()}), &mut s)).unwrap();
    assert!(exp.contains("exported world 1"), "{exp}");
    let map = t.join("serpent").join("world_01.map");
    assert!(map.is_file());
    let before = text(call_tool("map_info", &json!({}), &mut s)).unwrap();

    // open the .map in a fresh session
    let mut s2 = Sessions::new(Config { workspace: t.join("ws2"), ..Config::default() });
    let r = text(call_tool("map_open", &json!({"path": map.to_string_lossy()}), &mut s2)).unwrap();
    assert!(r.contains("imported .map") && r.contains("1 entities"), "{r}");
    let v = text(call_tool("map_validate", &json!({}), &mut s2)).unwrap();
    assert!(v.ends_with("0 error(s)"), "{v}");
    // same terrain and blocked cells as the exported document
    let cells = |s: &mut Sessions| text(call_tool("map_get_cells", &json!({"rect": [95, 95, 115, 115]}), s)).unwrap();
    assert_eq!(cells(&mut s), cells(&mut s2));
    let h = |s: &mut Sessions| text(call_tool("map_get_cells", &json!({"rect": [28, 28, 52, 52]}), s)).unwrap();
    assert_eq!(h(&mut s), h(&mut s2));
    assert!(before.contains("entities"));
    text(call_tool("map_view", &json!({"ground": true, "size": 128}), &mut s2)).unwrap();

    // edit, then save: a new .mcl, never the .map
    text(call_tool("map_set_height", &json!({"rect": [10, 10, 20, 20], "delta": 5}), &mut s2)).unwrap();
    let refused = text(call_tool("map_save", &json!({"out_path": map.to_string_lossy()}), &mut s2));
    assert!(refused.is_err(), "saving over the opened .map must be refused");
    let out = t.join("saved.mcl");
    let sv = text(call_tool("map_save", &json!({"out_path": out.to_string_lossy()}), &mut s2)).unwrap();
    assert!(sv.contains("validation errors: 0"), "{sv}");
    let m = cabal_map::Mcl::parse(&std::fs::read(&out).unwrap()).unwrap();
    assert_eq!(m.entities.len(), 1);
    assert_eq!(m.terrain_count, 1);
    // and the saved .mcl opens again
    text(call_tool("map_open", &json!({"path": out.to_string_lossy()}), &mut s2)).unwrap();
    // a .map can be exported again from the imported document (other folder)
    text(call_tool("map_export_map", &json!({"world": 1, "out_dir": t.join("again").to_string_lossy()}), &mut s2)).unwrap();
    assert!(t.join("again").join("world_01.map").is_file());
    let _ = std::fs::remove_dir_all(&t);
}

#[test]
fn damaged_map_is_an_error() {
    let t = tmp("bad");
    std::fs::create_dir_all(&t).unwrap();
    let mut s = Sessions::new(Config { workspace: t.join("ws"), ..Config::default() });
    text(call_tool("map_new", &json!({}), &mut s)).unwrap();
    text(call_tool("map_export_map", &json!({"world": 2, "out_dir": t.join("o").to_string_lossy()}), &mut s)).unwrap();
    let bytes = std::fs::read(t.join("o").join("world_02.map")).unwrap();
    for (i, cut) in [0usize, 3, 100, 600, 40_000, bytes.len() / 2].into_iter().enumerate() {
        let p = t.join(format!("cut{i}.map"));
        std::fs::write(&p, &bytes[..cut]).unwrap();
        let r = text(call_tool("map_open", &json!({"path": p.to_string_lossy()}), &mut s));
        assert!(r.is_err(), "truncated at {cut} must not open");
    }
    assert!(text(call_tool("map_open", &json!({"path": t.join("missing.map").to_string_lossy()}), &mut s)).is_err());
    let _ = std::fs::remove_dir_all(&t);
}
