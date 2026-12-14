//! `map_export_minimap`: names, returned image, safety rules, on the synthetic map (no game files).
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;
use std::path::PathBuf;

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cabal_minimap_tool_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn exports_dds_preview_and_returns_an_image() {
    let tmp = tmpdir("ok");
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_07.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s).unwrap();
    let out = call_tool("map_export_minimap", &json!({"out_dir": "mm", "objects": false}), &mut s).unwrap();
    assert!(out.iter().any(|o| matches!(o, Out::Image(b) if b.starts_with(&[0x89, b'P', b'N', b'G']))));
    let dds = tmp.join("ws/mm/UI/Map/7_Max.dds");
    assert_eq!(std::fs::metadata(&dds).unwrap().len(), 349_680);
    assert!(tmp.join("ws/mm/UI/Map/7_Max.preview.png").is_file());
    // identical re-export is fine, a different one needs overwrite
    call_tool("map_export_minimap", &json!({"out_dir": "mm", "objects": false}), &mut s).unwrap();
    let e = call_tool("map_export_minimap", &json!({"out_dir": "mm", "objects": false, "preset": "plain"}), &mut s).err().unwrap();
    assert!(e.contains("overwrite"), "{e}");
    call_tool("map_export_minimap", &json!({"out_dir": "mm", "objects": false, "preset": "plain", "overwrite": true}), &mut s).unwrap();
    // an explicit world and another format
    call_tool("map_export_minimap", &json!({"out_dir": "mm", "objects": false, "world": 22, "format": "argb", "mips": false}), &mut s).unwrap();
    assert_eq!(std::fs::metadata(tmp.join("ws/mm/UI/Map/22_Max.dds")).unwrap().len(), 1_048_704);
    let _ = std::fs::remove_dir_all(tmp);
}

#[test]
fn refuses_the_data_folder_and_bad_arguments() {
    let tmp = tmpdir("safe");
    let data = tmp.join("Data");
    let mcl = cabal_map::testdata::write_tiny_data_dir(&data, "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), data_dir: Some(data.clone()), ..Config::default() });
    call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s).unwrap();
    let e = call_tool("map_export_minimap", &json!({"out_dir": data.to_string_lossy(), "objects": false}), &mut s).err().unwrap();
    assert!(e.contains("protected"), "{e}");
    let e = call_tool("map_export_minimap", &json!({"size": 500}), &mut s).err().unwrap();
    assert!(e.contains("power of two"), "{e}");
    let e = call_tool("map_export_minimap", &json!({"preset": "fancy"}), &mut s).err().unwrap();
    assert!(e.contains("preset"), "{e}");
    assert!(!data.join("UI").exists());
    let _ = std::fs::remove_dir_all(tmp);
}
