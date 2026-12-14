//! `map_get_environment` / `map_set_environment` on the synthetic map.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::{json, Value};

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

#[test]
fn get_set_undo_environment() {
    let tmp = std::env::temp_dir().join(format!("cabal_env_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s)).unwrap();
    let get = |s: &mut Sessions| -> Value { serde_json::from_str(&text(call_tool("map_get_environment", &json!({}), s)).unwrap()).unwrap() };
    let g = get(&mut s);
    // the synthetic light is zeros: the effective look must say it was replaced
    assert_eq!(g["effective"]["light_defaulted"], true);
    assert_eq!(g["stored"]["fog"]["end"], 9000.0);
    let r = text(call_tool("map_set_environment", &json!({"fog_end": 12000, "fog_color": "#FF102030", "light_direction": [0, -1, 0.5], "light_type": 3, "env_objects": [{"name": "Object\\fx\\rain.efx", "frequency": 2}]}), &mut s)).unwrap();
    assert!(r.contains("undo steps: 1"), "{r}");
    let g = get(&mut s);
    assert_eq!(g["stored"]["fog"]["end"], 12000.0);
    assert_eq!(g["stored"]["fog"]["color"], "#FF102030");
    assert_eq!(g["effective"]["light_defaulted"], false);
    assert_eq!(g["stored"]["env_objects"][0]["name"], "Object\\fx\\rain.efx");
    assert!(call_tool("map_set_environment", &json!({"fog_color": "zz"}), &mut s).is_err());
    assert!(call_tool("map_set_environment", &json!({"light_direction": [0, 0, 0]}), &mut s).is_err());
    text(call_tool("map_undo", &json!({}), &mut s)).unwrap();
    assert_eq!(get(&mut s)["stored"]["fog"]["end"], 9000.0);
    let _ = std::fs::remove_dir_all(&tmp);
}
