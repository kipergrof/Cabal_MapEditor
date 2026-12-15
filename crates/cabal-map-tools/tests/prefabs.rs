//! MCP prefab_save / prefab_list / prefab_place / prefab_delete tool tests.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn text(r: Vec<Out>) -> String {
    r.into_iter().filter_map(|o| if let Out::Text(t) = o { Some(t) } else { None }).collect::<Vec<_>>().join("\n")
}

fn setup(tag: &str) -> (Sessions, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_prefabs_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let cfg = Config { workspace: tmp.join("ws"), ..Config::default() };
    let mut s = Sessions::new(cfg);
    call_tool("map_open", &json!({"path": map.to_string_lossy()}), &mut s).unwrap();
    (s, tmp)
}

/// Write minimal .EBM so add_entity can resolve bounds for a new model.
fn write_ebm(data: &std::path::Path, rel: &str) {
    let p = data.join("Object").join(rel.replace('\\', "/"));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut b = vec![0u8; 34];
    for (i, v) in [-50.0f32, 0.0, -50.0, 50.0, 400.0, 50.0].iter().enumerate() {
        b[10 + 4 * i..14 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    std::fs::write(p, b).unwrap();
}

#[test]
fn save_and_list_prefab() {
    let (mut s, tmp) = setup("list");
    // rect contains no entities of interest but we can still save a valid prefab
    let r = call_tool("prefab_save", &json!({"name": "empty_house", "rect": [10, 10, 20, 20]}), &mut s).unwrap();
    let t = text(r);
    assert!(t.contains("saved prefab 'empty_house'"), "{t}");
    assert!(t.contains("0 entities"), "{t}");
    assert!(t.contains("pivot"), "{t}");

    let r2 = call_tool("prefab_list", &json!({}), &mut s).unwrap();
    let t2 = text(r2);
    assert!(t2.contains("empty_house"), "{t2}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn place_prefab_adds_entities() {
    let (mut s, tmp) = setup("place");
    let data = tmp.join("Data");
    write_ebm(&data, "Object\\test\\cabin.EBM");

    // add an entity inside the capture rect (cell 70,70 = world ~7050,7050)
    let pos = [7050.0_f32, 0.0, 7050.0_f32];
    call_tool("map_add_entity", &json!({"model": "Object\\test\\cabin.EBM", "pos": pos}), &mut s).unwrap();

    let count_before = s.sessions.values().next().unwrap().ed.mcl.entities.len();

    // save a prefab capturing cell (70,70)
    let r = call_tool("prefab_save", &json!({"name": "cabin", "rect": [70, 70, 70, 70]}), &mut s).unwrap();
    let t = text(r);
    assert!(t.contains("1 entities") || t.contains("1 entity"), "{t}");

    // place the prefab at a different cell (80,80)
    let r2 = call_tool("prefab_place", &json!({"name": "cabin", "at": [80, 80]}), &mut s).unwrap();
    let t2 = text(r2);
    assert!(t2.contains("entities added"), "{t2}");

    let count_after = s.sessions.values().next().unwrap().ed.mcl.entities.len();
    assert!(count_after > count_before, "entity count should increase after place: before={count_before}, after={count_after}");

    // one undo step was recorded
    let (u, _) = s.sessions.values().next().unwrap().ed.undo_depth();
    assert!(u >= 1, "expected at least 1 undo step, got {u}");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn delete_prefab_removes_file() {
    let (mut s, tmp) = setup("delete");

    // save then delete
    call_tool("prefab_save", &json!({"name": "to_delete", "rect": [0, 0, 5, 5]}), &mut s).unwrap();

    // list shows the prefab
    let t = text(call_tool("prefab_list", &json!({}), &mut s).unwrap());
    assert!(t.contains("to_delete"), "{t}");

    // delete it
    let r = call_tool("prefab_delete", &json!({"name": "to_delete"}), &mut s).unwrap();
    let t2 = text(r);
    assert!(t2.contains("deleted"), "{t2}");

    // list shows nothing now
    let t3 = text(call_tool("prefab_list", &json!({}), &mut s).unwrap());
    assert!(!t3.contains("to_delete"), "prefab still listed after delete: {t3}");

    // second delete should fail
    let err = call_tool("prefab_delete", &json!({"name": "to_delete"}), &mut s).err().expect("second delete must fail");
    assert!(err.contains("not found") || err.contains("to_delete"), "{err}");

    let _ = std::fs::remove_dir_all(&tmp);
}
