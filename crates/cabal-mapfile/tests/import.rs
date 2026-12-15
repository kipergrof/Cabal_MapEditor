//! `.map` import: round trips on a synthetic map (always) and on real client maps (`CABAL_DATA`); malformed input never panics.
use cabal_map::dxt;
use cabal_map::mcl::*;
use cabal_map::terrain_mesh::{build_blocks, compare_blocks, extract_layers, TerrainLayers};
use cabal_mapfile::convert::{mcl_to_map, quat_from_rot_deg, sound_texture, Options};
use cabal_mapfile::import::*;
use cabal_mapfile::MapFile;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("cabal_import_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Colour maps and textures are DXT1 on both sides; the merge/encode steps may move a pixel by this much on average.
const COLOUR_TOLERANCE: f64 = 1.5;

/// Synthetic map with every feature the import has to restore: two tile layers with alpha, three textures with
/// different UV tiling, a gradient colour map, attributes, all object classes, mobs and ambience.
fn rich_mcl() -> Mcl {
    let mut m = cabal_map::testdata::tiny_mcl();
    m.textures = vec![Vec::new(), cabal_map::testdata::dds_dxt1(128, 128, [90, 140, 70]), cabal_map::testdata::dds_dxt1(64, 64, [150, 120, 80]), cabal_map::testdata::dds_dxt1(128, 128, [30, 60, 200])];
    let mut lay = TerrainLayers::uniform(1);
    lay.coord_size = vec![2, 2, 1, 2];
    for x in 0..A_DIM {
        for z in 0..A_DIM {
            let k = x * A_DIM + z;
            if x > 100 && x < 140 && z > 80 && z < 160 {
                lay.tile2[k] = 2;
            }
            if (x / 8 + z / 8) % 5 == 0 {
                lay.tile1[k] = 3; // detail layer with alpha < 245 on at least one corner
            }
        }
    }
    for x in 0..H_DIM {
        for z in 0..H_DIM {
            lay.alpha[x * H_DIM + z] = ((x * 7 + z * 3) % 200 + 20) as u8;
        }
    }
    m.blocks = build_blocks(&lay, &m.height, (0, 0));
    for (i, a) in m.attr.iter_mut().enumerate() {
        *a = [0, 1, 3, 0x10, 0][i % 5] as u32;
    }
    // sound map the way the editor derives it: per-texture value of the winning texture
    let sel = sound_texture(&lay.tile1, &lay.tile2, &lay.alpha);
    m.sound_map = sel.iter().map(|&t| t * 5).collect();
    for (b, cm) in m.color_maps.iter_mut().enumerate() {
        let mut img = dxt::Image::new(256, 256);
        for y in 0..256 {
            for x in 0..256 {
                img.set(x, y, [(x as u8).wrapping_add(b as u8), y as u8, ((x + y) / 2) as u8]);
            }
        }
        *cm = dxt::encode_dxt1(&img, &cabal_map::texture_src::dds_header(256, 256, 1));
    }
    let q = |r: [i32; 3]| quat_from_rot_deg(r);
    let ent = |x: f32, z: f32, st: i32, r: [i32; 3], s: f32| Placed { pos: [x, 40.0, z], rot: q(r), scale: [s; 3], stuff: st, flag: Some(0) };
    m.entities = vec![ent(500.0, 800.0, 0, [0, 30, 0], 1.0), ent(3500.0, 900.0, 1, [10, 200, 0], 1.5), ent(900.0, 4000.0, 2, [0, 0, 0], 0.5)];
    m.stepables = vec![ent(5000.0, 5000.0, 0, [0, 90, 0], 1.0)];
    m.npcs[0].rot = q([0, 45, 0]);
    m.npcs[0].pos = [2500.0, 30.0, 2500.0];
    m.npcs.push(Npc { name: b"smith".to_vec(), pos: [2600.0, 31.0, 2700.0], rot: q([0, 0, 0]), scale: [1.0; 3], stuff: 1, npc_type: 2, tag: 7, npc_id: 3 });
    m.warps = vec![Warp { rect: [10, 10, 12, 12], target: 0x0002_0001 }];
    m.mobs = vec![101, 205, 999];
    m.ambience_map = (0..A_DIM * A_DIM).map(|i| (i % 3) as u8).collect();
    m.ambience_sets = vec![vec![(b"amb\\a.ogg".to_vec(), 0.5)], vec![(b"amb\\b.ogg".to_vec(), 1.0), (b"amb\\c.ogg".to_vec(), 0.25)]];
    m.water = (4, 0x80_20_40_60, 0.04, 0.1);
    m.header.fog_start = 1234.0;
    m.header.reflect_level = -12.5;
    m.header.map_style = 2;
    Mcl::parse(&m.to_bytes("world_01.mcl")).unwrap()
}

/// mcl -> .map files in `dir` (map, companions, texture BMPs) and the import options pointing at them.
fn export_and_import(mcl: &Mcl, dir: &Path) -> (MapFile, Imported) {
    let conv = mcl_to_map(mcl, &Options::new(1)).unwrap();
    for t in &conv.new_textures {
        let p = dir.join("MapTexture").join(t.rel.replace('\\', "/"));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, &t.bmp).unwrap();
    }
    let map_path = dir.join("world_01.map");
    std::fs::write(&map_path, conv.map.to_bytes()).unwrap();
    std::fs::write(map_path.with_extension("m"), conv.m.to_bytes()).unwrap();
    std::fs::write(map_path.with_extension("ms"), conv.ms.to_bytes()).unwrap();
    std::fs::write(map_path.with_extension("msr"), conv.msr.to_text()).unwrap();
    let names: Vec<(Vec<u8>, ([f32; 3], [f32; 3]))> = mcl.stuffs.iter().map(|s| (s.name.clone(), (s.vmin, s.vmax))).collect();
    let bounds = move |n: &[u8]| names.iter().find(|(k, _)| k == n).map(|(_, b)| *b);
    let mut opts = ImportOptions { version: mcl.header.version, texture_dirs: vec![dir.join("MapTexture")], bounds: Some(&bounds), ..Default::default() };
    let imp = load_map_as_mcl(&map_path, &mut opts).unwrap();
    (MapFile::load(&map_path).unwrap(), imp)
}

fn near(a: &[f32], b: &[f32], eps: f32) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() <= eps)
}

fn quat_near(a: [f32; 4], b: [f32; 4]) -> bool {
    let d: f32 = (0..4).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max);
    let n: f32 = (0..4).map(|i| (a[i] + b[i]).abs()).fold(0.0, f32::max);
    d.min(n) < 1e-3
}

fn assert_placed(a: &[Placed], b: &[Placed], what: &str) {
    assert_eq!(a.len(), b.len(), "{what} count");
    for (x, y) in a.iter().zip(b) {
        assert!(near(&x.pos, &y.pos, 0.01), "{what} pos {:?} vs {:?}", x.pos, y.pos);
        assert!(quat_near(x.rot, y.rot), "{what} rot");
        assert!(near(&x.scale, &y.scale, 1e-4), "{what} scale");
        assert_eq!(x.stuff, y.stuff, "{what} stuff");
    }
}

fn colour_mae(a: &[u8], b: &[u8]) -> f64 {
    let (x, y) = (dxt::decode_dxt1(a).unwrap(), dxt::decode_dxt1(b).unwrap());
    assert_eq!((x.w, x.h), (y.w, y.h));
    x.rgb.iter().zip(&y.rgb).map(|(p, q)| (*p as i32 - *q as i32).unsigned_abs() as f64).sum::<f64>() / x.rgb.len() as f64
}

fn compare(orig: &Mcl, imp: &Mcl) {
    assert_eq!(imp.header.version, orig.header.version);
    assert_eq!((imp.header.map_style, imp.header.fog_start, imp.header.fog_end, imp.header.fog_color, imp.header.reflect_level), (orig.header.map_style, orig.header.fog_start, orig.header.fog_end, orig.header.fog_color, orig.header.reflect_level));
    assert_eq!(imp.header.light, orig.header.light);
    assert_eq!(imp.env_objects, orig.env_objects);
    assert_eq!(imp.water, orig.water);
    assert_eq!((imp.index_x, imp.index_z, imp.terrain_count), (orig.index_x, orig.index_z, 1));
    assert_eq!(imp.height, orig.height, "heights");
    assert_eq!(imp.attr, orig.attr, "walk attributes");
    assert_eq!(imp.sound_map, orig.sound_map, "sound map");
    assert_eq!(imp.mobs, orig.mobs);
    assert_eq!(imp.ambience_map, orig.ambience_map);
    assert_eq!(imp.ambience_sets, orig.ambience_sets);
    assert_eq!(imp.warps, orig.warps);
    assert_eq!(imp.stuffs, orig.stuffs, "model table incl. bounds");
    assert_placed(&imp.entities, &orig.entities, "entity");
    assert_placed(&imp.stepables, &orig.stepables, "stepable");
    let (a, b): (Vec<_>, Vec<_>) = (imp.npcs.iter().collect(), orig.npcs.iter().collect());
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!((&x.name, x.npc_type, x.tag, x.npc_id, x.stuff), (&y.name, y.npc_type, y.tag, y.npc_id, y.stuff));
        assert!(near(&x.pos, &y.pos, 0.01) && quat_near(x.rot, y.rot) && near(&x.scale, &y.scale, 1e-4));
    }
    // terrain: same faces/vertices per block (order is generator-specific), same tile layers
    for (i, (x, y)) in imp.blocks.iter().zip(&orig.blocks).enumerate() {
        assert!(compare_blocks(x, y).semantic(), "terrain block {i}");
    }
    let (li, lo) = (extract_layers(imp).layers, extract_layers(orig).layers);
    assert_eq!((li.tile1, li.tile2, li.alpha), (lo.tile1, lo.tile2, lo.alpha), "tile layers");
    // colour: DXT1 re-encode tolerance
    assert_eq!(imp.textures.len(), orig.textures.len());
    for (i, (x, y)) in imp.textures.iter().zip(&orig.textures).enumerate() {
        assert_eq!(x.is_empty(), y.is_empty(), "texture {i}");
        if !y.is_empty() {
            assert!(colour_mae(x, y) <= COLOUR_TOLERANCE, "texture {i}");
        }
    }
    for (i, (x, y)) in imp.color_maps.iter().zip(&orig.color_maps).enumerate() {
        assert!(colour_mae(x, y) <= COLOUR_TOLERANCE, "colour map {i}");
    }
}

#[test]
fn synthetic_roundtrip() {
    let dir = tmpdir("rich");
    let orig = rich_mcl();
    let (_, imp) = export_and_import(&orig, &dir);
    compare(&orig, &imp.mcl);
    assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);
    // opens clean through the existing check and survives a save/parse cycle
    let errs: Vec<_> = cabal_map::validate::validate(&imp.mcl, None, None).into_iter().filter(|i| i.severity == cabal_map::validate::Severity::Error).collect();
    assert!(errs.is_empty(), "{:?}", errs.iter().map(|e| &e.message).collect::<Vec<_>>());
    let bytes = imp.mcl.to_bytes("world_01.mcl");
    assert_eq!(Mcl::parse(&bytes).unwrap().to_bytes("world_01.mcl"), bytes);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tiny_map_roundtrip_and_versions() {
    let dir = tmpdir("tiny");
    let orig = cabal_map::testdata::tiny_mcl();
    let (_, imp) = export_and_import(&orig, &dir);
    assert_eq!(imp.mcl.entities.len(), orig.entities.len());
    assert_eq!(imp.mcl.entities[0].flag, Some(0));
    // the default version is the one the original editor writes; no entity flag then
    let conv = mcl_to_map(&orig, &Options::new(1)).unwrap();
    let d = import_default(&conv.map);
    assert_eq!(d.mcl.header.version, V_KOR);
    assert_eq!(d.mcl.header.env_flag, None);
    assert!(d.mcl.entities.iter().all(|e| e.flag.is_none()));
    let bad = ImportOptions { version: 0x3F0, ..Default::default() };
    assert!(map_to_mcl(&conv.map, &bad).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

fn import_default(map: &MapFile) -> Imported {
    map_to_mcl(map, &ImportOptions::default()).unwrap()
}

#[test]
fn missing_textures_and_defaults() {
    let orig = rich_mcl();
    let conv = mcl_to_map(&orig, &Options::new(1)).unwrap();
    let imp = import_default(&conv.map);
    // no texture folder: textures stay empty, tile layers and meshes are still built
    assert!(imp.mcl.textures.iter().all(|t| t.is_empty()));
    assert!(imp.warnings.iter().any(|w| w.contains("not found")));
    assert!(imp.warnings.iter().any(|w| w.contains("bounding box")));
    assert!(compare_blocks(&imp.mcl.blocks[9], &orig.blocks[9]).semantic());
    // no companions: no mobs, no ambience, attributes from the .map
    assert!(imp.mcl.mobs.is_empty() && imp.mcl.ambience_sets.is_empty());
    assert!(imp.mcl.ambience_map.iter().all(|&a| a == 0));
    assert_eq!(imp.mcl.attr, orig.attr);
}

#[test]
fn bad_maps_are_errors() {
    let orig = cabal_map::testdata::tiny_mcl();
    let good = mcl_to_map(&orig, &Options::new(1)).unwrap().map;
    let mut m = good.clone();
    m.cells.push(m.cells[0].clone());
    assert!(map_to_mcl(&m, &ImportOptions::default()).is_err());
    let mut m = good.clone();
    m.cells[0].height[5] = f32::NAN;
    assert!(map_to_mcl(&m, &ImportOptions::default()).is_err());
    let mut m = good.clone();
    m.objects[0].stuff_index = 999;
    assert!(map_to_mcl(&m, &ImportOptions::default()).is_err());
    let mut m = good.clone();
    m.cells[0].tile1.truncate(10);
    assert!(map_to_mcl(&m, &ImportOptions::default()).is_err());
    // an out-of-range type entry is ignored with a warning
    let mut m = good;
    m.type_entries.as_mut().unwrap().push(cabal_mapfile::TypeEntry { object_index: 5000, types: cabal_mapfile::GT_WARP, npc_type: 0, id: 1 });
    assert!(map_to_mcl(&m, &ImportOptions::default()).unwrap().warnings.iter().any(|w| w.contains("non-existing")));
}

#[test]
fn truncated_and_corrupt_files_never_panic() {
    let bytes = mcl_to_map(&cabal_map::testdata::tiny_mcl(), &Options::new(1)).unwrap().map.to_bytes();
    // cuts inside the fixed head, around the cell, and inside the object tables
    let n = bytes.len();
    let tail = 3000.min(n);
    let mut cuts: Vec<usize> = (0..600).collect();
    cuts.extend([700, 5000, 100_000, 1_000_000, 34_000_000, n / 2]);
    cuts.extend((n - tail..n).step_by(7));
    let mut errs = 0;
    for c in cuts.into_iter().filter(|&c| c < n) {
        match MapFile::from_bytes(&bytes[..c]) {
            Ok(m) => {
                let _ = map_to_mcl(&m, &ImportOptions::default());
            }
            Err(_) => errs += 1,
        }
    }
    assert!(errs > 100);
    assert!(MapFile::from_bytes(&bytes[..4]).is_err() && MapFile::from_bytes(&[]).is_err());
    // wrong version, huge counts: errors, no giant allocation
    let mut b = bytes.clone();
    b[0] = 9;
    assert!(MapFile::from_bytes(&b).is_err());
    for off in [480usize, bytes.len() - 40] {
        let mut b = bytes[..off.min(n)].to_vec();
        b.extend(0x7FFF_FFF0u32.to_le_bytes());
        let _ = MapFile::from_bytes(&b);
    }
    // random byte damage in the head / tables
    let mut seed = 0x1234_5678u32;
    for _ in 0..40 {
        let mut b = bytes[..2000].to_vec();
        for _ in 0..8 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let i = (seed >> 8) as usize % b.len();
            b[i] = (seed >> 24) as u8;
        }
        let _ = MapFile::from_bytes(&b);
    }
}

#[test]
fn companions_with_errors_are_skipped() {
    let dir = tmpdir("comp");
    let conv = mcl_to_map(&cabal_map::testdata::tiny_mcl(), &Options::new(1)).unwrap();
    let p = dir.join("world_01.map");
    std::fs::write(&p, conv.map.to_bytes()).unwrap();
    std::fs::write(p.with_extension("m"), b"junk").unwrap();
    std::fs::write(p.with_extension("ms"), [1u8, 2, 3]).unwrap();
    std::fs::write(p.with_extension("msr"), b"\xff\xfe not a list").unwrap();
    let imp = load_map_as_mcl(&p, &mut ImportOptions::default()).unwrap();
    assert!(imp.warnings.iter().filter(|w| w.contains("ignored")).count() >= 2, "{:?}", imp.warnings);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Real maps: mcl -> map -> import -> same data, and the imported map passes the check with 0 errors.
#[test]
fn real_maps_open_clean() {
    let Some(data) = cabal_map::testdata::data_dir() else { return cabal_map::testdata::skipped("real maps") };
    let mut files: Vec<PathBuf> = std::fs::read_dir(data.join("Map")).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "mcl")).collect();
    files.sort();
    let files: Vec<(usize, PathBuf)> = files.into_iter().enumerate().collect();
    let (tested, worst_colour) = (AtomicUsize::new(0), Mutex::new(0f64));
    // one worker per map, each in its own temp dir
    cabal_map::testdata::par_each(&files, |(_, p)| p.display().to_string(), |(idx, p)| {
        let orig = Mcl::load(p).unwrap();
        if orig.terrain_count != 1 {
            return;
        }
        let conv = mcl_to_map(&orig, &Options::new(1)).unwrap();
        // texture files as the export wrote them: decode back into the folder, as BMP
        let dir = tmpdir(&format!("real{idx}"));
        for t in &conv.new_textures {
            let q = dir.join(t.rel.replace('\\', "/"));
            std::fs::create_dir_all(q.parent().unwrap()).unwrap();
            std::fs::write(q, &t.bmp).unwrap();
        }
        let bytes = conv.map.to_bytes();
        let map = MapFile::from_bytes(&bytes).unwrap();
        let names: Vec<(Vec<u8>, ([f32; 3], [f32; 3]))> = orig.stuffs.iter().map(|s| (s.name.clone(), (s.vmin, s.vmax))).collect();
        let bounds = move |n: &[u8]| names.iter().find(|(k, _)| k == n).map(|(_, b)| *b);
        let opts = ImportOptions { version: orig.header.version, texture_dirs: vec![dir.clone()], bounds: Some(&bounds), companions: Companions { m: Some(conv.m.clone()), ms: Some(conv.ms.clone()), msr: Some(conv.msr.clone()), warnings: vec![] }, ..Default::default() };
        let imp = map_to_mcl(&map, &opts).unwrap_or_else(|e| panic!("{}: {e}", p.display())).mcl;
        let errs: Vec<_> = cabal_map::validate::validate(&imp, None, None).into_iter().filter(|i| i.severity == cabal_map::validate::Severity::Error).map(|i| i.message).collect();
        assert!(errs.is_empty(), "{}: {errs:?}", p.display());
        assert_eq!(imp.attr, orig.attr, "{}", p.display());
        assert_eq!(imp.entities.len(), orig.entities.len(), "{}", p.display());
        assert_eq!(imp.mobs, orig.mobs, "{}", p.display());
        assert_eq!(imp.ambience_map, orig.ambience_map);
        // blocks with heights below -200 (clamped by the .map loader) and a few shipped blocks the mesh generator does not reproduce (worlds 34, 60, 102, 103, 90 of an EP39 client) legitimately differ
        let odd: Vec<usize> = imp.blocks.iter().zip(&orig.blocks).enumerate().filter(|(_, (a, b))| b.vmin[1] >= -200.0 && !compare_blocks(a, b).semantic()).map(|(i, _)| i).collect();
        let flags: Vec<_> = odd.iter().map(|&i| compare_blocks(&imp.blocks[i], &orig.blocks[i])).collect();
        eprintln!("{}: blocks not equal: {odd:?} {flags:?}", p.display());
        assert!(odd.len() <= 4, "{}: terrain blocks differ: {odd:?}", p.display());
        let mae = imp.color_maps.iter().zip(&orig.color_maps).map(|(a, b)| colour_mae(a, b)).sum::<f64>() / 64.0;
        {
            let mut w = worst_colour.lock().unwrap();
            *w = w.max(mae);
        }
        assert!(mae < 3.0, "{}: colour MAE {mae}", p.display());
        let _ = std::fs::remove_dir_all(&dir);
        tested.fetch_add(1, Ordering::Relaxed);
    });
    let (tested, worst_colour) = (tested.into_inner(), worst_colour.into_inner().unwrap());
    eprintln!("{tested} real maps imported, worst mean colour error {worst_colour:.3}");
}
