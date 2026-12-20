//! Synthetic fixtures (no game data) and the test-data locator used by the whole workspace.
//! Real data is located only through env vars: `CABAL_DATA` (client `Data` folder), `CABAL_MAP_SAMPLES` (folder with
//! original `.map` files), `CABAL_MAP_TEXTURES` (original texture library).
use crate::mcl::*;
use crate::Tmap;
use std::path::PathBuf;

fn env_dir(k: &str) -> Option<PathBuf> {
    std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_dir())
}

/// Client `Data` folder from `CABAL_DATA` (must contain `Map`).
pub fn data_dir() -> Option<PathBuf> {
    env_dir("CABAL_DATA").filter(|d| d.join("Map").is_dir())
}

pub fn samples_dir() -> Option<PathBuf> {
    env_dir("CABAL_MAP_SAMPLES")
}

pub fn textures_dir() -> Option<PathBuf> {
    env_dir("CABAL_MAP_TEXTURES")
}

/// `<CABAL_DATA>/Map/world_NN.mcl` when it exists.
pub fn real_map(n: u32) -> Option<PathBuf> {
    data_dir().map(|d| d.join("Map").join(format!("world_{n:02}.mcl"))).filter(|p| p.is_file())
}

/// Prints the skip notice for data-dependent tests.
pub fn skipped(what: &str) {
    eprintln!("skipped: set CABAL_DATA ({what})");
}

/// Minimal DDS file: DXT1, solid colour.
pub fn dds_dxt1(w: usize, h: usize, rgb: [u8; 3]) -> Vec<u8> {
    let mut d = vec![0u8; 128];
    d[0..4].copy_from_slice(b"DDS ");
    d[4..8].copy_from_slice(&124u32.to_le_bytes());
    d[12..16].copy_from_slice(&(h as u32).to_le_bytes());
    d[16..20].copy_from_slice(&(w as u32).to_le_bytes());
    d[76..80].copy_from_slice(&32u32.to_le_bytes());
    d[80..84].copy_from_slice(&4u32.to_le_bytes());
    d[84..88].copy_from_slice(b"DXT1");
    let c = (((rgb[0] as u16) >> 3) << 11) | (((rgb[1] as u16) >> 2) << 5) | ((rgb[2] as u16) >> 3);
    // c0 > c1 so the 4-colour palette is used; index 0 everywhere
    let c1 = c.saturating_sub(1);
    let (c0, c1) = if c > c1 { (c, c1) } else { (c + 1, c) };
    for _ in 0..(w / 4) * (h / 4) {
        d.extend_from_slice(&c0.to_le_bytes());
        d.extend_from_slice(&c1.to_le_bytes());
        d.extend_from_slice(&[0, 0, 0, 0]);
    }
    d
}

fn mesh2(bx: usize, bz: usize, height: &[f32]) -> Mesh {
    let mut verts = Vec::with_capacity(33 * 33 * VERT_PT);
    for i in 0..=32usize {
        for j in 0..=32usize {
            let (gx, gz) = (bx * 32 + i, bz * 32 + j);
            for f in [gx as f32 * CELL, height[gx * H_DIM + gz], gz as f32 * CELL, i as f32 / 32.0, j as f32 / 32.0] {
                verts.extend_from_slice(&f.to_le_bytes());
            }
        }
    }
    let (mut indices, mut face_attr) = (Vec::new(), Vec::new());
    for i in 0..32usize {
        for j in 0..32usize {
            let a = (i * 33 + j) as u16;
            let (b, c, d) = (a + 33, a + 1, a + 34);
            indices.extend_from_slice(&[a, b, c, b, d, c]);
            let tex = if i < 16 { 1 } else { 2 };
            face_attr.extend_from_slice(&[tex, tex]);
        }
    }
    Mesh { exists_raw: 1, pct: false, verts, indices, face_attr, tex_index: vec![1, 2] }
}

fn placed(x: f32, z: f32, stuff: i32) -> Placed {
    Placed { pos: [x, (20.0 + (x + z) * 0.005).round(), z], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], stuff, flag: Some(0) }
}

/// A small but structurally complete 256x256-cell map (all 64 terrain blocks, colour maps, 3 models, 12 entities,
/// 1 NPC, 1 warp). Heights slope gently so edits are visible; cell (70,70) is open ground.
pub fn tiny_mcl() -> Mcl {
    let mut height = vec![0.0f32; H_DIM * H_DIM];
    for x in 0..H_DIM {
        for z in 0..H_DIM {
            height[x * H_DIM + z] = 20.0 + (x + z) as f32 * 0.5;
        }
    }
    let blocks = (0..BLOCKS)
        .map(|k| {
            let (bx, bz) = (k / 8, k % 8);
            let m = mesh2(bx, bz, &height);
            let ys: Vec<f32> = (0..m.num_verts()).map(|v| m.vert_pos(v)[1]).collect();
            let lo = ys.iter().cloned().fold(f32::MAX, f32::min);
            let hi = ys.iter().cloned().fold(f32::MIN, f32::max);
            let (x0, z0) = ((bx * 32) as f32 * CELL, (bz * 32) as f32 * CELL);
            TerrainBlock { vmin: [x0, lo, z0], vmax: [x0 + 32.0 * CELL, hi, z0 + 32.0 * CELL], mesh1: Mesh { pct: true, ..Default::default() }, mesh2: m }
        })
        .collect();
    let stuff = |n: &str, h: f32| Stuff { name: encode_cp949(n), vmin: [-100.0, 0.0, -100.0], vmax: [100.0, h, 100.0] };
    let entities = (0..12).map(|k| placed(500.0 + (k % 4) as f32 * 3000.0, 800.0 + (k / 4) as f32 * 4000.0, (k % 3) as i32)).collect();
    let mut mcl = Mcl {
        header: Header {
            version: V_ENTITY_EX,
            md5: 0,
            map_style: 0,
            env_flag: Some(0),
            reflect_level: 0.0,
            light: [0; LIGHT_SIZE],
            fog_start: 3000.0,
            fog_end: 9000.0,
            fog_color: 0xFF80A0C0,
        },
        env_objects: vec![EnvObject { name: b"env".to_vec(), min_time: 0.0, max_time: 24.0, frequency: 1, auto_intensity: 0 }],
        textures: vec![Vec::new(), dds_dxt1(128, 128, [90, 140, 70]), dds_dxt1(128, 128, [150, 120, 80])],
        terrain_count: 1,
        index_x: 0,
        index_z: 0,
        height,
        attr: vec![0; A_DIM * A_DIM],
        color_maps: (0..BLOCKS).map(|_| dds_dxt1(256, 256, [100, 130, 90])).collect(),
        blocks,
        stuffs: vec![stuff("Object\\test\\house.EBM", 600.0), stuff("Object\\test\\tree.EBM", 900.0), stuff("Billboard\\grass.ebs", 100.0)],
        npcs: vec![Npc { name: b"npc".to_vec(), pos: [2500.0, 30.0, 2500.0], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], stuff: 0, npc_type: 1, tag: 0, npc_id: 1 }],
        stepables: Vec::new(),
        warps: vec![Warp { rect: [10, 10, 12, 12], target: 1 }],
        entities,
        mobs: Vec::new(),
        sound_map: vec![0; A_DIM * A_DIM],
        ambience_map: vec![0; A_DIM * A_DIM],
        ambience_sets: Vec::new(),
        water: (0, 0, 0.0, 0.0),
        trailing: Vec::new(),
        sections: Vec::new(),
        loaded_digest: None,
    };
    // go through the writer and the reader so `sections` and the digest are filled like for a loaded file
    mcl = Mcl::parse(&mcl.to_bytes("world_01.mcl")).expect("synthetic map must parse");
    mcl
}

/// Bytes of `tiny_mcl()` as a file.
pub fn tiny_mcl_bytes() -> Vec<u8> {
    tiny_mcl().to_bytes("world_01.mcl")
}

/// Writes the synthetic map to `<dir>/Map/<name>` and a `<dir>/Object` folder next to it (so the folder counts as a client Data folder).
pub fn write_tiny_data_dir(dir: &std::path::Path, name: &str) -> PathBuf {
    let map_dir = dir.join("Map");
    std::fs::create_dir_all(&map_dir).unwrap();
    std::fs::create_dir_all(dir.join("Object")).unwrap();
    let p = map_dir.join(name);
    std::fs::write(&p, tiny_mcl_bytes()).unwrap();
    p
}

/// Synthetic server tile map whose blocked bits follow `attr` (`[cx*256+cz]`).
pub fn tiny_tmap(attr: &[u32]) -> Tmap {
    const CTX: usize = 24;
    const LST: usize = 5832;
    const REC: usize = CTX + LST + 1024;
    let mut d = vec![0u8; crate::tmap::SIZE];
    d[0..4].copy_from_slice(&1i32.to_le_bytes());
    d[4..8].copy_from_slice(&256i32.to_le_bytes());
    for i in 0..256usize {
        let base = 8 + i * REC;
        d[base + 8..base + 12].copy_from_slice(&((i / 16) as i32).to_le_bytes());
        d[base + 12..base + 16].copy_from_slice(&((i % 16) as i32).to_le_bytes());
    }
    let mut t = Tmap::from_bytes(d).expect("synthetic tmap");
    t.sync_from_attr(&vec![0u32; attr.len()]);
    t.sync_from_attr(attr);
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiny_map_roundtrips_and_validates() {
        let b = tiny_mcl_bytes();
        let m = Mcl::parse(&b).unwrap();
        assert_eq!(m.to_bytes("world_01.mcl"), b);
        let errs: Vec<_> = crate::validate::validate(&m, None, Some(&b)).into_iter().filter(|i| i.severity == crate::validate::Severity::Error).collect();
        assert!(errs.is_empty(), "{errs:?}");
    }
}

/// Runs `f` on every item on a bounded pool; panics of single items are collected so that one report names every failure.
pub fn par_each<T: Sync, F: Fn(&T) + Sync>(items: &[T], name: impl Fn(&T) -> String + Sync, f: F) {
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).min(8).min(items.len().max(1));
    let next = std::sync::atomic::AtomicUsize::new(0);
    let fails = std::sync::Mutex::new(Vec::<String>::new());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(it) = items.get(i) else { break };
                if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(it))) {
                    let msg = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                    fails.lock().unwrap().push(format!("{}: {msg}", name(it)));
                }
            });
        }
    });
    let mut fails = fails.into_inner().unwrap();
    fails.sort();
    assert!(fails.is_empty(), "{} failed:\n{}", fails.len(), fails.join("\n"));
}
