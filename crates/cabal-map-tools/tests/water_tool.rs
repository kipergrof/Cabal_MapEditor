//! `map_set_water`, the water line of `map_info` and the `water` overlay of `map_view` on the synthetic map.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

#[test]
fn set_water_info_view_and_undo() {
    let tmp = std::env::temp_dir().join(format!("cabal_water_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s)).unwrap();
    assert!(text(call_tool("map_info", &json!({}), &mut s)).unwrap().contains("water: none"));
    let r = text(call_tool("map_set_water", &json!({"level": 80.0, "color": "#80102030", "speed": 1.5}), &mut s)).unwrap();
    assert!(r.contains("level 80") && r.contains("0x80102030"), "{r}");
    assert!(text(call_tool("map_set_water", &json!({"color": "zz"}), &mut s)).is_err());
    assert!(call_tool("map_view", &json!({"overlays": "water", "size": 64}), &mut s).is_ok());
    text(call_tool("map_undo", &json!({}), &mut s)).unwrap();
    let _ = std::fs::remove_dir_all(&tmp);
}
