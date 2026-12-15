//! `cabal-map to-map` end to end on the synthetic map (and on real world 23 when `CABAL_DATA` is set).
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_to_map(mcl: &Path, out: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_cabal-map"))
        .arg("to-map")
        .arg(mcl)
        .arg("--out")
        .arg(out)
        .args(extra)
        .env("CABAL_MAP_CONFIG", out.with_extension("none.toml"))
        .output()
        .unwrap()
}

fn check(mcl: &Path, n: u32, tmp: &Path) {
    let out = tmp.join(format!("out{n}"));
    let r = run_to_map(mcl, &out, &[]);
    let so = String::from_utf8_lossy(&r.stdout);
    assert!(r.status.success(), "{so}\n{}", String::from_utf8_lossy(&r.stderr));
    assert!(so.contains("open check: 0 error(s)"), "{so}");
    assert!(out.join(format!("world_{n:02}.map")).is_file() && out.join(format!("world_{n:02}.msr")).is_file() && out.join("conversion-report.txt").is_file());
    // the client Data folder (detected from the path) is refused with a non-zero exit
    let never = mcl.parent().unwrap().parent().unwrap().join("never_written");
    let bad = run_to_map(mcl, &never, &[]);
    assert!(!bad.status.success());
    assert!(!never.exists());
}

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cabal_to_map_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn to_map_synthetic() {
    let tmp = tmpdir("syn");
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    check(&mcl, 1, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn to_map_real_world_23() {
    let Some(mcl) = cabal_map::testdata::real_map(23) else { return cabal_map::testdata::skipped("real world 23") };
    let tmp = tmpdir("real");
    check(&mcl, 23, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn from_map_roundtrip_and_damaged_input() {
    let tmp = tmpdir("from");
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let out = tmp.join("serpent");
    let r = run_to_map(&mcl, &out, &["--data", tmp.join("none").to_str().unwrap(), "--world", "1"]);
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
    let map = out.join("world_01.map");
    let back = tmp.join("back.mcl");
    let run = |args: &[&str]| Command::new(env!("CARGO_BIN_EXE_cabal-map")).arg("from-map").args(args).env("CABAL_MAP_CONFIG", tmp.join("none.toml")).output().unwrap();
    let r = run(&[map.to_str().unwrap(), "-o", back.to_str().unwrap()]);
    let so = String::from_utf8_lossy(&r.stdout);
    assert!(r.status.success() && so.contains("validation errors 0"), "{so}\n{}", String::from_utf8_lossy(&r.stderr));
    let m = cabal_map::Mcl::load(&back).unwrap();
    assert_eq!(m.entities.len(), cabal_map::Mcl::parse(&std::fs::read(&mcl).unwrap()).unwrap().entities.len());
    // existing output, writing over the source and a truncated input are refused with a non-zero exit
    assert!(!run(&[map.to_str().unwrap(), "-o", back.to_str().unwrap()]).status.success());
    assert!(!run(&[map.to_str().unwrap(), "-o", map.to_str().unwrap(), "--overwrite"]).status.success());
    let cut = tmp.join("cut.map");
    std::fs::write(&cut, &std::fs::read(&map).unwrap()[..5000]).unwrap();
    let r = run(&[cut.to_str().unwrap(), "-o", tmp.join("cut.mcl").to_str().unwrap()]);
    assert!(!r.status.success() && !tmp.join("cut.mcl").exists());
    let _ = std::fs::remove_dir_all(&tmp);
}
