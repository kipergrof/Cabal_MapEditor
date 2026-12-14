use cabal_ebm::tex::{decode, Bc};
use cabal_ebm::{Ebm, Error, StuffKind};
use cabal_map::mcl::{decode_cp949, Mcl};
use std::path::PathBuf;

fn data() -> Option<PathBuf> {
    cabal_map::testdata::data_dir().filter(|d| d.join("Object").is_dir())
}

macro_rules! need_data {
    () => {
        match data() {
            Some(d) => d,
            None => {
                cabal_map::testdata::skipped("needs the client Data folder");
                return;
            }
        }
    };
}

/// One model per on-disk version.
const MODELS: &[(u32, &str)] = &[
    (0x3ed, "Object/Object/boss/boss_jungle(1_2)/f_jmiro12si.EBM"),
    (0x3ed, "Object/Object/boss/boss_indun/2stair/flower.EBM"), // skinned + animated + header scale 140%
    (0x3ee, "Object/Object/boss/boss_losetemple2f/2F_boss_tree.EBM"),
    (0x3ef, "Object/Object/lake_tower/LAKE_TOWER_bone_A.EBM"), // header scale 10%
    (0x3f0, "Object/Object/boss/boss_room/npc_dungeon/Camp_haunted/Camp_spiderweb01.EBM"),
    (0x3f1, "Object/Object/alpha/alpha.ebm"),
];

#[test]
fn parse_to_eof_each_version() {
    let d = need_data!();
    let mut tested = 0;
    for (ver, rel) in MODELS {
        if !d.join(rel).is_file() {
            eprintln!("not in this client: {rel}");
            continue;
        }
        tested += 1;
        let e = Ebm::load(d.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
        assert_eq!(e.header.version, *ver, "{rel}");
        assert_eq!(e.trailing, 0);
        assert!(e.triangle_count() > 0, "{rel}");
        for m in e.static_meshes() {
            assert!(m.indices.iter().all(|&i| (i as usize) < m.positions.len()));
            assert_eq!(m.positions.len(), m.uvs.len());
        }
        let mats = e.materials();
        let texs = e.textures();
        for m in &mats {
            assert!(m.texture.is_none_or(|t| t < texs.len()));
        }
        assert!(e.try_textures().iter().all(|t| t.is_ok()), "{rel}: texture decode");
    }
    assert!(tested > 0, "none of the reference models exist");
}

#[test]
fn bounds_match_computed_for_static_models() {
    let d = need_data!();
    for rel in [MODELS[0].1, MODELS[2].1, MODELS[3].1, MODELS[5].1] {
        if !d.join(rel).is_file() {
            continue;
        }
        let e = Ebm::load(d.join(rel)).unwrap();
        let (lo, hi) = e.computed_bounds().unwrap();
        for k in 0..3 {
            let tol = 0.01 * (e.header.vmax[k] - e.header.vmin[k]).abs().max(1.0);
            assert!((lo[k] - e.header.vmin[k]).abs() <= tol, "{rel} min[{k}]");
            assert!((hi[k] - e.header.vmax[k]).abs() <= tol, "{rel} max[{k}]");
        }
    }
}

#[test]
fn header_scale_is_applied() {
    let d = need_data!();
    if !d.join(MODELS[3].1).is_file() {
        return;
    }
    let e = Ebm::load(d.join(MODELS[3].1)).unwrap();
    assert_eq!(e.header.reserved, 10);
    assert!((e.scale() - 0.1).abs() < 1e-6);
}

/// The mcl stuff table caches the model bounds; non-animated models must agree with the EBM header.
#[test]
fn mcl_stuff_bounds_match_header() {
    let d = need_data!();
    let mcl = d.join("Map/world_01.mcl");
    if !mcl.exists() {
        return;
    }
    let m = Mcl::load(&mcl).unwrap();
    let (mut n, mut bad) = (0, 0);
    for s in &m.stuffs {
        let name = decode_cp949(&s.name).replace('\\', "/");
        if StuffKind::from_path(&name) != StuffKind::Mesh {
            continue;
        }
        let Ok(e) = Ebm::load(d.join("Object").join(&name)) else { continue };
        if !e.animations.is_empty() {
            continue;
        }
        n += 1;
        let ok = (0..3).all(|k| (s.vmin[k] - e.header.vmin[k]).abs() < 1.0 && (s.vmax[k] - e.header.vmax[k]).abs() < 1.0);
        bad += !ok as usize;
    }
    assert!(n > 0, "no models compared");
    assert!(bad * 50 <= n, "{bad}/{n} bounds differ");
}

#[test]
fn billboards_and_garbage_are_unsupported() {
    let b = cabal_ebm::testdata::tiny_ebs();
    assert_eq!(Ebm::parse(&b).unwrap_err(), Error::Unsupported(StuffKind::Billboard));
    assert!(matches!(Ebm::parse(&[0u8; 64]).unwrap_err(), Error::UnsupportedVersion(0)));
}

#[test]
fn truncated_and_trailing_are_reported() {
    let b = cabal_ebm::testdata::tiny_ebm(0x3ED);
    assert!(matches!(Ebm::parse(&b[..b.len() - 3]).unwrap_err(), Error::Truncated { .. }));
    let mut t = b.clone();
    t.extend_from_slice(&[1, 2, 3]);
    assert_eq!(Ebm::parse(&t).unwrap_err(), Error::Trailing { pos: b.len(), len: b.len() + 3 });
    assert_eq!(Ebm::parse_lenient(&t).unwrap().trailing, 3);
}

fn dds(fourcc: &[u8; 4], w: u32, h: u32, blocks: &[u8]) -> Vec<u8> {
    let mut d = vec![0u8; 128];
    d[0..4].copy_from_slice(b"DDS ");
    d[4..8].copy_from_slice(&124u32.to_le_bytes());
    d[12..16].copy_from_slice(&h.to_le_bytes());
    d[16..20].copy_from_slice(&w.to_le_bytes());
    d[76..80].copy_from_slice(&32u32.to_le_bytes());
    d[80..84].copy_from_slice(&4u32.to_le_bytes());
    d[84..88].copy_from_slice(fourcc);
    d.extend_from_slice(blocks);
    d
}

#[test]
fn dxt3_and_dxt5_decode() {
    // colour block: c0 = pure red (0xF800), c1 = pure blue (0x001F), all indices 0 -> red
    let col = [0x00, 0xF8, 0x1F, 0x00, 0, 0, 0, 0];
    // DXT3: explicit 4-bit alpha, pixel i gets nibble i; row 0 = 0,1,2,3 (low nibble first)
    let mut a3 = [0u8; 8];
    a3[0] = 0x10;
    a3[1] = 0x32;
    a3[7] = 0xF0; // pixel 15 = 15
    let t = decode(&dds(b"DXT3", 4, 4, &[a3.as_slice(), &col].concat())).unwrap();
    assert_eq!(t.px(0, 0), [255, 0, 0, 0]);
    assert_eq!(t.px(1, 0), [255, 0, 0, 17]);
    assert_eq!(t.px(3, 0), [255, 0, 0, 51]);
    assert_eq!(t.px(3, 3), [255, 0, 0, 255]);
    // DXT5: a0=255 > a1=0 -> 8-step ramp; index 0 = a0, 1 = a1, 2 = 6/7*a0
    let mut a5 = [0u8; 8];
    a5[0] = 255;
    a5[1] = 0;
    a5[2] = 0b0000_1000; // pixel0 idx 0, pixel1 idx 1, pixel2 idx 0 ... bits: 000 001 000
    let t = decode(&dds(b"DXT5", 4, 4, &[a5.as_slice(), &col].concat())).unwrap();
    assert_eq!(t.px(0, 0)[3], 255);
    assert_eq!(t.px(1, 0)[3], 0);
    // DXT5 a0 <= a1: 6-step ramp, index 6 = 0, 7 = 255
    let mut b5 = [0u8; 8];
    b5[0] = 0;
    b5[1] = 255;
    b5[2] = 0b0011_0110; // pixel0 idx 6, pixel1 idx 6, pixel2 idx 0 ... (bits 110 110 00)
    let t = decode(&dds(b"DXT5", 4, 4, &[b5.as_slice(), &col].concat())).unwrap();
    assert_eq!(t.px(0, 0)[3], 0);
    assert_eq!(t.px(1, 0)[3], 0);
    // DXT1 punch-through: c0 <= c1, index 3 -> transparent
    let c1 = [0x1F, 0x00, 0x00, 0xF8, 0xFF, 0xFF, 0xFF, 0xFF]; // blue, red, all idx 3
    let t = decode(&dds(b"DXT1", 4, 4, &c1)).unwrap();
    assert_eq!(t.px(2, 2), [0, 0, 0, 0]);
    let _ = Bc::Bc1;
}

#[test]
fn obj_export_smoke() {
    let e = Ebm::parse(&cabal_ebm::testdata::tiny_ebm(0x3F1)).unwrap();
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("smoke");
    std::fs::create_dir_all(&out).unwrap();
    let n = cabal_ebm::obj::export(&e, &out.join("m.obj")).unwrap();
    assert_eq!(n, e.triangle_count());
    let obj = std::fs::read_to_string(out.join("m.obj")).unwrap();
    assert!(obj.starts_with("mtllib m.mtl") && obj.matches("\nf ").count() == n);
    assert!(out.join("m.mtl").exists() && out.join("m_t0.png").exists());
}

#[test]
fn render_smoke() {
    let e = Ebm::parse(&cabal_ebm::testdata::tiny_ebm(0x3ED)).unwrap();
    let img = cabal_ebm::raster::render(&e, 128, 30.0, 25.0);
    // something other than the background gradient (constant per row) was drawn
    assert!((0..128 * 128).any(|i| img.rgba[i * 4..i * 4 + 4] != img.rgba[(i / 128 * 128) * 4..][..4]));
}

#[test]
fn billboards_parse() {
    let d = need_data!();
    let dir = d.join("Object/Billboard");
    let (mut n, mut cross, mut test) = (0, 0, 0);
    let mut stack = vec![dir];
    let mut files = Vec::new();
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            } else {
                files.push(e.path());
            }
        }
    }
    for p in files {
        if !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ebs")) {
            continue;
        }
        let b = cabal_ebm::Billboard::load(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        let m = b.mesh();
        assert_eq!(m.indices.len() % 6, 0);
        assert!(m.positions.iter().all(|v| v.iter().all(|c| c.is_finite())), "{}", p.display());
        n += 1;
        cross += (b.style == 1) as usize;
        test += (b.alpha_mode() == cabal_ebm::AlphaMode::AlphaTest) as usize;
    }
    assert!(n > 0, "{n} billboards");
    eprintln!("{n} billboards, {cross} cross, {test} alpha-test");
}

#[test]
fn synthetic_models_parse_in_every_version() {
    for ver in 0x3EDu32..=0x3F1 {
        let b = cabal_ebm::testdata::tiny_ebm(ver);
        let e = Ebm::parse(&b).unwrap_or_else(|e| panic!("v{ver:x}: {e}"));
        assert_eq!((e.header.version, e.triangle_count(), e.trailing), (ver, 2, 0));
        assert_eq!(e.textures().len(), 1);
        let (lo, hi) = e.computed_bounds().unwrap();
        assert_eq!((lo, hi), ([0.0, 0.0, 0.0], [100.0, 100.0, 0.0]));
    }
}

#[test]
fn synthetic_billboard_parses() {
    let b = cabal_ebm::Billboard::parse(&cabal_ebm::testdata::tiny_ebs()).unwrap();
    assert_eq!(b.style, 1);
    assert!(b.texture.is_some());
    assert_eq!(b.mesh().indices.len() % 6, 0);
}

/// Known defects of the shipped data: files that are truncated on disk (lower-case file names).
const KNOWN_BAD: &[&str] = &["ple_rock03.ebm"];

/// Every `.ebm` that a map references parses (missing files are counted, known-truncated ones tolerated).
#[test]
fn map_referenced_models_parse() {
    let d = need_data!();
    let mut seen = std::collections::BTreeSet::new();
    for e in std::fs::read_dir(d.join("Map")).unwrap().flatten() {
        if e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("mcl")) {
            let m = Mcl::load(e.path()).unwrap();
            seen.extend(m.stuffs.iter().map(|s| decode_cp949(&s.name).replace('\\', "/")).filter(|n| StuffKind::from_path(n) == StuffKind::Mesh));
        }
    }
    let (mut ok, mut missing, mut bad) = (0, Vec::new(), Vec::new());
    for n in &seen {
        let p = d.join("Object").join(n);
        if !p.is_file() {
            missing.push(n.clone());
            continue;
        }
        match Ebm::load(&p) {
            Ok(_) => ok += 1,
            Err(e) => {
                if !KNOWN_BAD.iter().any(|k| n.to_lowercase().ends_with(k)) {
                    bad.push(format!("{n}: {e}"));
                }
            }
        }
    }
    eprintln!("{} referenced models: {ok} parsed, {} missing on disk, {} unexpected failures", seen.len(), missing.len(), bad.len());
    assert!(bad.is_empty(), "{bad:#?}");
    assert!(missing.len() * 20 <= seen.len(), "{} of {} referenced models are missing: {missing:?}", missing.len(), seen.len());
}
