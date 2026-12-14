//! MCP tool behaviour on the synthetic map: model paths, partial tmap sync, attribute masks, view rect tolerance.
use cabal_map::mcl::decode_cp949;
use cabal_map::Tmap;
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;
use std::path::PathBuf;

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

fn setup(tag: &str) -> (PathBuf, Sessions) {
    let tmp = std::env::temp_dir().join(format!("cabal_tools_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s)).unwrap();
    (tmp, s)
}

/// Minimal .EBM: bounds at offset 10 (vMin 3f, vMax 3f).
fn write_ebm(data: &std::path::Path, rel: &str, hi: f32) {
    let p = data.join("Object").join(rel.replace('\\', "/"));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut b = vec![0u8; 34];
    for (i, v) in [-10.0f32, 0.0, -10.0, 10.0, hi, 10.0].iter().enumerate() {
        b[10 + 4 * i..14 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    std::fs::write(p, b).unwrap();
}

fn stuff_names(s: &Sessions) -> Vec<String> {
    let id = s.last.clone().unwrap();
    s.sessions[&id].ed.mcl.stuffs.iter().map(|t| decode_cp949(&t.name)).collect()
}

#[test]
fn new_model_path_is_stored_relative_to_the_object_folder() {
    let (tmp, mut s) = setup("model");
    let data = tmp.join("Data");
    // table names are relative to Data\Object (file Data\Object\Object\boss\x.EBM)
    write_ebm(&data, "Object\\boss\\X.EBM", 500.0);
    write_ebm(&data, "Object\\boss\\y.EBM", 300.0);
    write_ebm(&data, "Object\\boss\\z.EBM", 200.0);
    let add = |s: &mut Sessions, m: &str| text(call_tool("map_add_entity", &json!({"model": m, "pos": [500.0, 0.0, 500.0]}), s)).unwrap();
    add(&mut s, "Object\\boss\\X.EBM");
    // forward slashes and other case: same entry, no duplicate
    add(&mut s, "object/boss/x.ebm");
    // not yet in the table, written in the form the caller gave
    let items = json!({"items": [{"model": "Object/boss/y.EBM", "pos": [600.0, 0.0, 600.0]}, {"model": "boss\\z.EBM", "pos": [700.0, 0.0, 700.0]}]});
    text(call_tool("map_add_entities", &items, &mut s)).unwrap();
    let names = stuff_names(&s);
    let tail = &names[names.len() - 3..];
    assert_eq!(tail, ["Object\\boss\\X.EBM", "Object\\boss\\y.EBM", "Object\\boss\\z.EBM"], "{names:?}");
    assert!(!names.iter().any(|n| n.to_lowercase().starts_with("object\\object")), "{names:?}");
    let _ = std::fs::remove_dir_all(&tmp);
}

fn blocked_cells(t: &Tmap) -> Vec<(usize, usize)> {
    (0..256).flat_map(|x| (0..256).map(move |z| (x, z))).filter(|&(x, z)| t.is_blocked(x, z)).collect()
}

#[test]
fn save_with_sync_rect_touches_only_that_area() {
    let (tmp, mut s) = setup("sync");
    let attr = cabal_map::testdata::tiny_mcl().attr;
    let base = tmp.join("base-tmap.bin");
    cabal_map::testdata::tiny_tmap(&attr).save(&base).unwrap();
    for r in [[10, 10, 12, 12], [100, 100, 101, 101]] {
        text(call_tool("map_set_blocked", &json!({"rect": r, "blocked": true}), &mut s)).unwrap();
    }
    let save = |s: &mut Sessions, name: &str, extra: serde_json::Value| {
        let mut a = json!({"out_path": format!("{name}.mcl"), "tmap_base": base.to_string_lossy(), "tmap_out": tmp.join(format!("{name}-tmap.bin")).to_string_lossy()});
        a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        text(call_tool("map_save", &a, s))
    };
    let t = save(&mut s, "full", json!({})).unwrap();
    assert!(t.contains("whole grid"), "{t}");
    assert_eq!(blocked_cells(&Tmap::load(tmp.join("full-tmap.bin")).unwrap()).len(), 9 + 4);
    let t = save(&mut s, "part", json!({"sync_rect": [8, 8, 20, 20]})).unwrap();
    assert!(t.contains("cells 8,8,20,20 only"), "{t}");
    let part = blocked_cells(&Tmap::load(tmp.join("part-tmap.bin")).unwrap());
    assert_eq!(part.len(), 9, "{part:?}");
    assert!(part.iter().all(|&(x, z)| (10..=12).contains(&x) && (10..=12).contains(&z)));
    assert!(save(&mut s, "bad", json!({"sync_rect": [0, 0, 300, 5]})).is_err());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn set_blocked_takes_masks_and_all_bits() {
    let (tmp, mut s) = setup("mask");
    let attr_at = |s: &Sessions, x: usize, z: usize| s.sessions[s.last.as_ref().unwrap()].ed.mcl.aget(x, z);
    text(call_tool("map_set_blocked", &json!({"rect": [5, 5, 6, 6], "bit": 3}), &mut s)).unwrap();
    assert_eq!(attr_at(&s, 5, 5) & 3, 3);
    text(call_tool("map_set_blocked", &json!({"rect": [5, 5, 5, 5], "bit": 1, "blocked": false}), &mut s)).unwrap();
    assert_eq!(attr_at(&s, 5, 5) & 3, 2);
    text(call_tool("map_set_blocked", &json!({"rect": [5, 5, 6, 6], "all_bits": true}), &mut s)).unwrap();
    assert_eq!(attr_at(&s, 6, 6) & 0x1F, 0x1F);
    text(call_tool("map_set_blocked", &json!({"rect": [5, 5, 6, 6], "all_bits": true, "blocked": false}), &mut s)).unwrap();
    assert_eq!(attr_at(&s, 6, 6) & 0x1F, 0);
    assert!(text(call_tool("map_set_blocked", &json!({"rect": [5, 5, 6, 6], "bit": 0}), &mut s)).is_err());
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn map_view_accepts_an_exclusive_end_of_256() {
    let (tmp, mut s) = setup("view");
    for r in [json!([0, 0, 256, 256]), json!([0, 0, 255, 255]), json!([128, 0, 256, 100])] {
        let out = call_tool("map_view", &json!({"rect": r, "size": 64}), &mut s).unwrap_or_else(|e| panic!("{r}: {e}"));
        assert!(out.iter().any(|o| matches!(o, Out::Image(_))));
    }
    assert!(call_tool("map_view", &json!({"rect": [0, 0, 257, 10], "size": 64}), &mut s).is_err());
    let out = text(call_tool("map_view", &json!({"rect": [0, 0, 255, 255], "size": 64, "ground": true}), &mut s)).unwrap();
    assert!(out.contains("ground: textured"), "{out}");
    let _ = std::fs::remove_dir_all(&tmp);
}
