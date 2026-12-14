#![allow(dead_code)]
use cabal_map::mcl::Mcl;
use cabal_map::testdata;
use cabal_map::Editor;
use std::path::PathBuf;

pub fn map_dir() -> Option<PathBuf> {
    testdata::data_dir().map(|d| d.join("Map"))
}

/// Real `world_NN.mcl` from `CABAL_DATA`, if present.
pub fn map_file(n: u32) -> Option<PathBuf> {
    testdata::real_map(n)
}

/// (file name, bytes, parsed map): the real world 13 when `CABAL_DATA` has it, else the synthetic map.
pub fn sample() -> (String, Vec<u8>, Mcl) {
    match map_file(13) {
        Some(p) => {
            let raw = std::fs::read(&p).unwrap();
            let m = Mcl::parse(&raw).unwrap();
            ("world_13.mcl".into(), raw, m)
        }
        None => {
            let raw = testdata::tiny_mcl_bytes();
            let m = Mcl::parse(&raw).unwrap();
            ("world_01.mcl".into(), raw, m)
        }
    }
}

pub fn editor() -> Editor {
    Editor::new(sample().2)
}

pub fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("cabal_map_tests");
    std::fs::create_dir_all(&d).unwrap();
    d.join(name)
}
