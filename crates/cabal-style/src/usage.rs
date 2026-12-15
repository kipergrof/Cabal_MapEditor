//! How the maps of a Data folder use the models: instances per map with their cell position, the input of the
//! theme grouping, the "used in maps" role hints and the colour schemes.
use cabal_map::mcl::{decode_cp949, Mcl};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Side of one area in cells: the 32x32-cell terrain block (64 per map).
pub const AREA_CELLS: f32 = 32.0;
const CELL: f32 = 100.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Inst {
    /// Index into `MapUse::models`.
    pub model: u32,
    /// Cell coordinates (world / 100).
    pub x: f32,
    pub z: f32,
    pub scale: f32,
    /// Stepable (walkable) instance rather than a plain entity.
    pub step: bool,
    /// Index in the map's entity (or stepable) list.
    pub id: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MapUse {
    /// File stem, e.g. `world_03`.
    pub name: String,
    pub size: u64,
    pub mtime: u64,
    /// Lower-case model paths relative to `Data\Object` (the map's model table).
    pub models: Vec<String>,
    pub inst: Vec<Inst>,
}

impl MapUse {
    pub fn of(name: &str, m: &Mcl) -> MapUse {
        let models: Vec<String> = m.stuffs.iter().map(|s| decode_cp949(&s.name).replace('/', "\\").to_lowercase()).collect();
        let mut inst = Vec::new();
        for (list, step) in [(&m.entities, false), (&m.stepables, true)] {
            for (id, p) in list.iter().enumerate() {
                if p.stuff < 0 || p.stuff as usize >= models.len() || !p.pos.iter().all(|v| v.is_finite()) {
                    continue;
                }
                let s = (p.scale[0].abs() + p.scale[1].abs() + p.scale[2].abs()) / 3.0;
                inst.push(Inst { model: p.stuff as u32, x: p.pos[0] / CELL, z: p.pos[2] / CELL, scale: if s.is_finite() && s > 0.0 { s } else { 1.0 }, step, id: id as u32 });
            }
        }
        MapUse { name: name.to_string(), size: 0, mtime: 0, models, inst }
    }

    /// Area index (bx * 8 + bz) of an instance, `None` outside the 256x256-cell map.
    pub fn area_of(i: &Inst) -> Option<usize> {
        let (bx, bz) = ((i.x / AREA_CELLS).floor(), (i.z / AREA_CELLS).floor());
        ((0.0..8.0).contains(&bx) && (0.0..8.0).contains(&bz)).then(|| bx as usize * 8 + bz as usize)
    }
}

pub fn file_identity(p: &Path) -> (u64, u64) {
    let md = std::fs::metadata(p).ok();
    let mtime = md.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
    (md.map_or(0, |m| m.len()), mtime)
}

/// `.mcl` files of `<Data>\Map`, sorted by name.
pub fn map_files(data_dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(data_dir.join("Map"))
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mcl"))).collect())
        .unwrap_or_default();
    v.sort();
    v
}

pub fn stem(p: &Path) -> String {
    p.file_stem().map_or(String::new(), |s| s.to_string_lossy().to_string())
}
