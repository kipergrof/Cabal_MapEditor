//! `cabal-map validate`: text output unchanged in shape, `--json` structured, exit code follows the error count.
use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn run(mcl: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_cabal-map"))
        .arg("validate")
        .arg(mcl)
        .args(extra)
        .env("CABAL_MAP_CONFIG", mcl.with_extension("none.toml"))
        .env_remove("CABAL_DATA")
        .output()
        .unwrap()
}

#[test]
fn validate_text_and_json() {
    let tmp = std::env::temp_dir().join(format!("cabal_validate_cli_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");

    // the folder next to Map\ is a Data folder, so the (empty) Object tree is probed: every model is missing
    let r = run(&mcl, &[]);
    let t = String::from_utf8_lossy(&r.stdout);
    assert!(r.status.success(), "{t}");
    assert!(t.contains("0 error(s), 3 warning(s)") && t.contains("WARN: model 0 (Object\\test\\house.EBM) was not found"), "{t}");

    let r = run(&mcl, &["--json", "--no-models"]);
    assert!(r.status.success());
    let j: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!((j["errors"].as_u64(), j["warnings"].as_u64(), j["infos"].as_u64()), (Some(0), Some(0), Some(0)));
    assert_eq!(j["findings"].as_array().unwrap().len(), 0);

    let r = run(&mcl, &["--json"]);
    let j: Value = serde_json::from_slice(&r.stdout).unwrap();
    let f = &j["findings"][0];
    assert_eq!((f["code"].as_str(), f["severity"].as_str()), (Some("model-missing"), Some("warning")));
    assert_eq!(f["location"]["kind"], "model");

    // a damaged map: non-zero exit and the finding carries its location
    let mut m = cabal_map::Mcl::load(&mcl).unwrap();
    m.entities[5].stuff = 77;
    let bad = tmp.join("bad.mcl");
    m.save(&bad).unwrap();
    let r = run(&bad, &["--json", "--no-models"]);
    assert!(!r.status.success());
    let j: Value = serde_json::from_slice(&r.stdout).unwrap();
    assert_eq!(j["errors"], 1);
    assert_eq!(j["findings"][0]["code"], "stuff-ref-invalid");
    assert_eq!(j["findings"][0]["location"], serde_json::json!({"kind": "entity", "id": 5}));
    let _ = std::fs::remove_dir_all(&tmp);
}
