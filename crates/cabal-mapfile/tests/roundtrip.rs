use cabal_mapfile::*;
use std::path::PathBuf;

/// Original `.map` samples from `CABAL_MAP_SAMPLES`; None when unset (tests then skip).
fn sample_dir() -> Option<PathBuf> {
    cabal_map::testdata::samples_dir()
}

fn maps() -> Vec<PathBuf> {
    let Some(dir) = sample_dir() else {
        eprintln!("skipped: set CABAL_MAP_SAMPLES");
        return vec![];
    };
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "map")).collect();
    v.sort();
    v
}

#[test]
fn map_roundtrip_byte_exact() {
    for p in maps() {
        let orig = std::fs::read(&p).unwrap();
        let m = MapFile::from_bytes(&orig).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        assert!(m.to_bytes() == orig, "{} not byte-exact", p.display());
        assert!(m.trailing.is_empty(), "{} has trailing bytes", p.display());
        assert_eq!(m.cells.len(), 1);
    }
}

#[test]
fn companions_roundtrip() {
    for p in maps() {
        let m = MapFile::load(&p).unwrap();
        let mf = p.with_extension("m");
        if mf.exists() {
            let d = std::fs::read(&mf).unwrap();
            assert!(MFile::parse(&d).unwrap().to_bytes() == d, "{}", mf.display());
        }
        let msf = p.with_extension("ms");
        if msf.exists() {
            let d = std::fs::read(&msf).unwrap();
            assert!(MsFile::parse(&d, m.cells.len()).unwrap().to_bytes() == d, "{}", msf.display());
        }
        let msr = p.with_extension("msr");
        if msr.exists() {
            let d = std::fs::read(&msr).unwrap();
            assert!(MsrFile::parse(&d).unwrap().to_text().as_bytes() == d, "{}", msr.display());
        }
    }
}

#[test]
fn msr_npcs_match_map_objects() {
    for p in maps() {
        let msr = p.with_extension("msr");
        if !msr.exists() {
            continue;
        }
        let m = MapFile::load(&p).unwrap();
        let f = MsrFile::parse(&std::fs::read(&msr).unwrap()).unwrap();
        let (npcs, warps) = MsrFile::npcs_warps_from_map(&m);
        assert_eq!(f.npcs, npcs, "{}", p.display());
        assert_eq!(f.warps, warps, "{}", p.display());
    }
}

fn synthetic(version: u32) -> MapFile {
    let cell = TerrainCell {
        index_x: 0,
        index_z: 0,
        height: vec![1.5; HEIGHT_N],
        tile1: vec![0; CELLS_SIZE],
        tile2: vec![1; CELLS_SIZE],
        alpha: vec![255; HEIGHT_N],
        attribute: vec![0; CELLS_SIZE],
        colormap_small: vec![0x00646464; BLOCK_N],
        lightmap_small: vec![0xffffffff; BLOCK_N],
        colormap: vec![0x00646464; 64 * BLOCK_N],
        lightmap: vec![0xffffffff; 64 * BLOCK_N],
    };
    let m = std::fs::read(sample_dir().map(|d| d.join("world_19.map")).unwrap_or_default()).ok().and_then(|b| MapFile::from_bytes(&b).ok());
    let mut base = m.unwrap_or_else(|| {
        // no samples: build the smallest valid file from scratch
        MapFile {
            version,
            eye: [0.0; 3],
            lookat: [0.0; 3],
            eye_presets: [[0.0; 3]; 10],
            lookat_presets: [[0.0; 3]; 10],
            light: Light { kind: 3, diffuse: [1.0; 4], specular: [0.0; 4], ambient: [1.0; 4], position: [0.0; 3], direction: [0.0, -1.0, 0.0], range: 0.0, falloff: 0.0, attenuation: [0.0; 3], theta: 0.0, phi: 0.0 },
            material: Material { diffuse: [1.0; 4], ambient: [1.0; 4], specular: [0.0; 4], emissive: [0.0; 4], power: 0.0 },
            water_color: 0,
            water_operation: 0,
            water_speed: 0.0,
            water_bump: 0.01,
            map_style: 0,
            view_range: 32,
            reflect_level: 0.0,
            fog_start: 0.0,
            fog_end: 0.0,
            fog_color: 0,
            textures: vec![],
            area_infos: vec![],
            join_infos: vec![],
            cells: vec![],
            stuffs: vec![],
            objects: vec![],
            type_entries: Some(vec![]),
            env_objects: Some(vec![]),
            trailing: vec![],
        }
    });
    base.version = version;
    base.cells = vec![cell];
    base.textures = vec![TerrainTexture { index: 0, filename: b"NULL".to_vec(), reserved: [0; 8], coord_size: 1, sound_type: 24, area_texture: 0 }];
    base.area_infos.clear();
    base.join_infos.clear();
    base.stuffs = vec![b"a.ebm".to_vec()];
    base.objects = vec![GameObject { name: b"obj".to_vec(), pos: [1, 2, 3], rot: [0, 90, 0], scale: [100; 3], visible: 1, stuff_index: 0 }];
    base.type_entries = Some(vec![TypeEntry { object_index: 0, types: GT_NPC | GT_STEPABLE, npc_type: 6, id: 0x20001 }]);
    base.env_objects = Some(vec![]);
    base.trailing.clear();
    base
}

#[test]
fn synthetic_v2_v3_roundtrip() {
    for v in [2u32, 3] {
        let m = synthetic(v);
        let b = m.to_bytes();
        let back = MapFile::from_bytes(&b).unwrap();
        assert!(back == m, "v{v} model differs");
        assert!(back.to_bytes() == b, "v{v} bytes differ");
    }
}

#[test]
fn optional_tail_sections() {
    // files may end right after the object list (no type entries / env objects)
    let mut m = synthetic(3);
    m.type_entries = None;
    m.env_objects = None;
    let b = m.to_bytes();
    assert!(MapFile::from_bytes(&b).unwrap().to_bytes() == b);
}

#[test]
fn msr_text_forms() {
    let t = "1\r\n5\r\n2\r\n*10,20,3,4\r\n1,1,1,1\r\n\r\nNPC\r\n1\r\n7,8,6,65537\r\n\r\nWARP\r\n1\r\n9,9,1,131073\r\n";
    let f = MsrFile::parse(t.as_bytes()).unwrap();
    assert!(f.mobs[0].ranges[0].blocked);
    assert_eq!(f.to_text(), t);
}

#[test]
fn bad_version_rejected() {
    let mut b = vec![0u8; 64];
    b[0] = 9;
    assert!(matches!(MapFile::from_bytes(&b), Err(Error::BadVersion(9))));
}
