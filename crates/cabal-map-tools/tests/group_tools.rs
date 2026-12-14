//! Batch entity tools on the synthetic map.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

fn setup(tag: &str) -> (std::path::PathBuf, Sessions) {
    let tmp = std::env::temp_dir().join(format!("cabal_group_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s)).unwrap();
    (tmp, s)
}

fn ents(s: &Sessions) -> Vec<cabal_map::mcl::Placed> {
    s.sessions[s.last.as_ref().unwrap()].ed.mcl.entities.clone()
}
fn depth(s: &Sessions) -> (usize, usize) {
    s.sessions[s.last.as_ref().unwrap()].ed.undo_depth()
}

#[test]
fn transform_is_one_undo_step_and_round_trips() {
    let (tmp, mut s) = setup("xf");
    let before = ents(&s);
    let args = json!({"ids": [5, 6, 9, 10], "translate": [100.0, 0.0, 0.0], "yaw": 15.0, "scale": 1.5, "pivot": [5000.0, 0.0, 6800.0]});
    let r = text(call_tool("map_transform_entities", &args, &mut s)).unwrap();
    assert!(r.contains("4 of 4"), "{r}");
    assert_eq!(depth(&s), (1, 0));
    let after = ents(&s);
    assert_eq!(after.len(), before.len());
    assert!((after[5].scale[0] - 1.5).abs() < 1e-6);
    assert_eq!(after[1], before[1]);
    text(call_tool("map_undo", &json!({}), &mut s)).unwrap();
    assert_eq!(ents(&s), before);
    // +a then -a about the same pivot restores the positions
    for yaw in [40.0, -40.0] {
        text(call_tool("map_transform_entities", &json!({"ids": [5, 6, 9, 10], "yaw": yaw, "pivot": [5000.0, 0.0, 6800.0]}), &mut s)).unwrap();
    }
    for (a, b) in ents(&s).iter().zip(&before) {
        assert!((0..3).all(|k| (a.pos[k] - b.pos[k]).abs() < 0.05), "{:?} {:?}", a.pos, b.pos);
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn filters_snap_clone_and_delete() {
    let (tmp, mut s) = setup("sel");
    let before = ents(&s);
    // refuses an empty selector
    assert!(text(call_tool("map_delete_entities", &json!({}), &mut s)).is_err());
    assert!(text(call_tool("map_transform_entities", &json!({"ids": [99], "yaw": 1.0}), &mut s)).is_err());
    assert!(text(call_tool("map_transform_entities", &json!({"ids": [0], "snap_ground": "sideways"}), &mut s)).is_err());
    // name filter: model 0 is the house (every third entity)
    let r = text(call_tool("map_transform_entities", &json!({"name": "house", "snap_ground": "origin"}), &mut s)).unwrap();
    assert!(r.contains("4 of 4"), "{r}");
    let after = ents(&s);
    for (i, e) in after.iter().enumerate() {
        assert_eq!(e.pos[1] == 0.0, before[i].stuff == 0, "entity {i}");
    }
    // snapping again changes nothing and records nothing
    let d = depth(&s);
    let r = text(call_tool("map_transform_entities", &json!({"name": "house", "snap_ground": "bottom"}), &mut s)).unwrap();
    assert!(r.contains("nothing changed"), "{r}");
    assert_eq!(depth(&s), d);
    // clone by rect, one step, new ids appended
    let n = after.len();
    let r = text(call_tool("map_clone_entities", &json!({"ids": [1, 2, 3], "offset": [0.0, 0.0, 200.0]}), &mut s)).unwrap();
    assert!(r.contains(&format!("[{}, {}, {}]", n, n + 1, n + 2)), "{r}");
    assert_eq!(ents(&s).len(), n + 3);
    // batch delete: survivors keep their order
    text(call_tool("map_delete_entities", &json!({"ids": [0, 5, n]}), &mut s)).unwrap();
    let left = ents(&s);
    assert_eq!(left.len(), n + 3 - 3);
    assert_eq!(left[0], after[1]);
    assert_eq!(left[4], after[6]);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn tool_list_has_the_batch_tools() {
    for attached in [false, true] {
        let names: Vec<String> = cabal_map_tools::tool_defs(attached).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        for n in ["map_transform_entities", "map_clone_entities", "map_delete_entities"] {
            assert!(names.iter().any(|x| x == n), "{n}");
        }
        assert_eq!(names.iter().any(|x| x == "map_select"), attached);
    }
    assert!(cabal_map_tools::is_edit_tool("map_transform_entities"));
    assert!(!cabal_map_tools::is_edit_tool("map_select"));
}
