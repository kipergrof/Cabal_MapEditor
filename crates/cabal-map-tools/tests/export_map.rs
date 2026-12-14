//! Headless `map_export_map`: converts maps into a temp folder, runs the open check, checks the safety rules.
//! Runs on the synthetic map; with `CABAL_DATA` set it also converts real worlds 13 and 23.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;
use std::path::{Path, PathBuf};

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

fn export_clean(s: &mut Sessions, mcl: &Path, n: u32, tmp: &Path) {
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), s)).unwrap();
    let out = tmp.join(format!("w{n}"));
    let t = text(call_tool("map_export_map", &json!({"out_dir": out.to_string_lossy()}), s)).unwrap();
    eprintln!("{t}");
    assert!(t.contains("open check: 0 error(s)"), "{t}");
    for ext in ["map", "m", "ms", "msr"] {
        assert!(out.join(format!("world_{n:02}.{ext}")).is_file(), "{ext}");
    }
    assert!(out.join("conversion-report.txt").is_file());
    // the written map loads and round-trips byte-exact
    let bytes = std::fs::read(out.join(format!("world_{n:02}.map"))).unwrap();
    let m = cabal_mapfile::MapFile::from_bytes(&bytes).unwrap();
    assert_eq!(m.to_bytes(), bytes);
    // identical re-export is a no-op even without overwrite
    let t2 = text(call_tool("map_export_map", &json!({"out_dir": out.to_string_lossy()}), s)).unwrap();
    assert!(t2.contains("0 file(s) written"), "{t2}");
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cabal_export_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn export_synthetic_open_clean_and_safety() {
    let tmp = tmpdir("syn");
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    export_clean(&mut s, &mcl, 1, &tmp);
    // unsaved edits are exported; a differing file is refused unless overwrite=true
    let out = tmp.join("w1");
    text(call_tool("map_set_blocked", &json!({"rect": [10, 10, 12, 12], "blocked": true}), &mut s)).unwrap();
    let e = text(call_tool("map_export_map", &json!({"out_dir": out.to_string_lossy()}), &mut s)).unwrap_err();
    assert!(e.contains("overwrite=true"), "{e}");
    let t = text(call_tool("map_export_map", &json!({"out_dir": out.to_string_lossy(), "overwrite": true}), &mut s)).unwrap();
    assert!(t.contains("open check: 0 error(s)"), "{t}");
    // the detected client Data folder is protected
    let never = tmp.join("Data").join("never_written");
    let e = text(call_tool("map_export_map", &json!({"out_dir": never.to_string_lossy()}), &mut s)).unwrap_err();
    assert!(e.contains("protected folder"), "{e}");
    assert!(!never.exists());
    // so are explicitly configured folders
    let guarded = tmp.join("guarded");
    let mut s2 = Sessions::new(Config { workspace: tmp.join("ws"), protected_dirs: vec![guarded.clone()], ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s2)).unwrap();
    let e = text(call_tool("map_export_map", &json!({"out_dir": guarded.join("x").to_string_lossy()}), &mut s2)).unwrap_err();
    assert!(e.contains("protected folder"), "{e}");
    // default output folder is inside the workspace
    let t = text(call_tool("map_export_map", &json!({}), &mut s2)).unwrap();
    assert!(tmp.join("ws").join("map_export").join("world_01.map").is_file(), "{t}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn export_real_worlds_open_clean() {
    let Some(data) = cabal_map::testdata::data_dir() else { return cabal_map::testdata::skipped("real world 13 / 23 export") };
    let tmp = tmpdir("real");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    let mut n_done = 0;
    for n in [13u32, 23] {
        let mcl = data.join(format!("Map/world_{n:02}.mcl"));
        if mcl.is_file() {
            export_clean(&mut s, &mcl, n, &tmp);
            n_done += 1;
        }
    }
    if n_done == 0 {
        eprintln!("worlds 13/23 not in this client");
    }
    let _ = std::fs::remove_dir_all(&tmp);
}
