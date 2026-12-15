//! Reverse conversion tests; every test skips cleanly when the sample data is not present.
use cabal_mapfile::convert::*;
use cabal_mapfile::forward::*;
use cabal_mapfile::texture::*;
use cabal_mapfile::validate::*;
use cabal_mapfile::*;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn data() -> Option<PathBuf> {
    cabal_map::testdata::data_dir()
}

struct Ctx {
    data: PathBuf,
    lib: Option<TextureLibrary>,
    samples: Option<SampleLookup>,
}

fn ctx() -> Option<&'static Ctx> {
    static C: OnceLock<Option<Ctx>> = OnceLock::new();
    C.get_or_init(|| {
        let data = data()?;
        Some(Ctx {
            lib: cabal_map::testdata::textures_dir().map(|d| TextureLibrary::scan(&d)),
            samples: cabal_map::testdata::samples_dir().map(|d| SampleLookup::scan(&d)),
            data,
        })
    })
    .as_ref()
}

fn convert_mcl(mcl: &cabal_map::Mcl, n: u32, c: Option<&Ctx>) -> Conversion {
    let mut o = Options::new(n);
    o.textures = c.and_then(|c| c.lib.as_ref());
    o.samples = c.and_then(|c| c.samples.as_ref());
    mcl_to_map(mcl, &o).unwrap()
}

fn convert(c: &Ctx, n: u32) -> (cabal_map::Mcl, Conversion) {
    let mcl = cabal_map::Mcl::load(c.data.join(format!("Map/world_{n:02}.mcl"))).unwrap();
    let conv = convert_mcl(&mcl, n, Some(c));
    (mcl, conv)
}

fn sample_map(n: u32) -> Option<PathBuf> {
    cabal_map::testdata::samples_dir().map(|d| d.join(format!("world_{n:02}.map"))).filter(|p| p.is_file())
}

const PAIRS: [u32; 6] = [13, 14, 19, 25, 28, 30];

fn pct(c: &Comparison, name: &str) -> f64 {
    let m = c.get(name).unwrap_or_else(|| panic!("metric {name}"));
    if m.total == 0 { 100.0 } else { m.ok as f64 * 100.0 / m.total as f64 }
}

#[test]
fn true_pairs_match_real_map() {
    let Some(c) = ctx().filter(|c| c.lib.is_some() && c.samples.is_some()) else { return eprintln!("skipped: set CABAL_DATA, CABAL_MAP_SAMPLES and CABAL_MAP_TEXTURES") };
    let mut tested = 0;
    for n in PAIRS {
        let Some(real_path) = sample_map(n).filter(|_| c.data.join(format!("Map/world_{n:02}.mcl")).is_file()) else { continue };
        tested += 1;
        let (_, conv) = convert(c, n);
        let real = MapFile::load(real_path).unwrap();
        let cmp = compare_with_map(&conv.map, &real);
        eprintln!("--- world {n}\n{}", cmp.to_text());
        assert!(pct(&cmp, "heights (vs real Heightmap1)") > 99.9, "w{n} heights");
        assert!(pct(&cmp, "attributes") > 99.5, "w{n} attr");
        assert_eq!(pct(&cmp, "tile1 after optimise"), 100.0, "w{n}");
        assert_eq!(pct(&cmp, "tile2 after optimise"), 100.0, "w{n}");
        assert_eq!(pct(&cmp, "alpha at Mesh1 vertices"), 100.0, "w{n}");
        assert!(pct(&cmp, "texture file names") >= 60.0);
        assert!(pct(&cmp, "texture CoordSize") == 100.0);
        assert!(pct(&cmp, "objects paired (name+x/z)") > 99.9);
        assert_eq!(pct(&cmp, "object rotation (same quaternion)"), 100.0);
        assert_eq!(pct(&cmp, "object scale"), 100.0);
        assert_eq!(pct(&cmp, "object type/npc id"), 100.0);
        assert!(pct(&cmp, "object y within 1") > 99.9);
        assert_eq!(pct(&cmp, "colour map vs real colour*light MAE"), 100.0);
    }
    eprintln!("{tested} map pairs compared");
}

#[test]
fn closed_loop_sections_identical() {
    let Some(c) = ctx() else { return eprintln!("skipped: set CABAL_DATA") };
    let mut worlds: Vec<u32> = PAIRS.into_iter().chain([23]).filter(|n| c.data.join(format!("Map/world_{n:02}.mcl")).is_file()).collect();
    if worlds.is_empty() {
        worlds = world_numbers(&c.data).into_iter().take(4).collect();
    }
    for n in worlds {
        let (mcl, conv) = convert(c, n);
        closed_loop(n, &mcl, &conv);
        // the generated terrain meshes equal the shipped ones up to vertex/face order
        let fwd = map_to_mcl_sections(&conv.map, &ForwardAux { heights2: Some(&mcl.height), ms: Some(&conv.ms), msr: Some(&conv.msr), m: Some(&conv.m) }).unwrap();
        let gen = cabal_mapfile::forward::terrain_blocks(&fwd, (mcl.index_x, mcl.index_z));
        let same = mcl.blocks.iter().zip(&gen).filter(|(a, b)| cabal_map::terrain_mesh::compare_blocks(a, b).semantic()).count();
        eprintln!("world {n}: {same}/64 generated blocks equal the shipped meshes");
        assert_eq!(same, 64, "w{n}");
    }
}

#[test]
fn synthetic_closed_loop() {
    let mcl = cabal_map::testdata::tiny_mcl();
    let conv = convert_mcl(&mcl, 1, None);
    closed_loop(1, &mcl, &conv);
}

fn world_numbers(data: &Path) -> Vec<u32> {
    let mut names: Vec<u32> = std::fs::read_dir(data.join("Map")).unwrap().filter_map(|e| e.ok()).filter_map(|e| e.file_name().to_string_lossy().to_lowercase().strip_prefix("world_").and_then(|s| s.strip_suffix(".mcl")).and_then(|s| s.parse().ok())).collect();
    names.sort();
    names
}

fn closed_loop(n: u32, mcl: &cabal_map::Mcl, conv: &Conversion) {
    {
        let fwd = map_to_mcl_sections(&conv.map, &ForwardAux { heights2: Some(&mcl.height), ms: Some(&conv.ms), msr: Some(&conv.msr), m: Some(&conv.m) }).unwrap();
        let cmp = compare_with_mcl(&fwd, mcl);
        eprintln!("--- world {n}\n{}", cmp.to_text());
        for name in ["attributes", "sound map", "Mesh1 cell textures", "Mesh2 cell textures", "Mesh1 vertex alpha", "mesh vertex set", "mesh vertex Y == Heightmap1", "Heightmap2 >= Heightmap1", "texture CoordSize vs UV", "NPC rotation (+-q)", "NPC scale", "stepable records paired", "stepable rotation (+-q)", "entity records paired", "entity rotation (+-q)", "entity scale", "NPC type/id/tag/name", "mob codes", "ambience map", "ambience sets", "colour merge MAE (0-255)"] {
            assert_eq!(pct(&cmp, name), 100.0, "w{n}: {name}");
        }
        // the only NPC the converter removes is the runtime-only special shop
        assert!(mcl.npcs.len() - conv.map.type_entries.as_ref().unwrap().iter().filter(|t| t.types & GT_NPC != 0).count() <= 1);
        assert!(pct(&cmp, "entity y") > 99.9, "w{n}");
        assert!(pct(&cmp, "NPC y") == 100.0 && pct(&cmp, "stepable y") == 100.0);
    }
}

/// Folder of an original-editor workspace (`MapTexture`, `Map`, ...) derived from the samples folder.
fn sample_workspace() -> Option<(PathBuf, PathBuf)> {
    let maps = cabal_map::testdata::samples_dir()?;
    let ws = maps.parent()?.to_path_buf();
    Some((maps, ws))
}

#[test]
fn open_check_real_samples_has_no_errors() {
    let Some((dir, data)) = sample_workspace() else { return eprintln!("skipped: set CABAL_MAP_SAMPLES") };
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()) {
        let p = e.path();
        if p.extension().map_or(false, |x| x == "map") {
            let issues = check_files(&p, &data, None).unwrap();
            let (errs, _, _) = counts(&issues);
            assert_eq!(errs, 0, "{}: {}", p.display(), issues_text(&issues));
            n += 1;
        }
    }
    assert!(n >= 1, "{n} samples");
}

#[test]
fn open_check_detects_broken_maps() {
    let mut m = convert_mcl(&cabal_map::testdata::tiny_mcl(), 1, None).map;
    let data = std::env::temp_dir();
    m.objects[0].stuff_index = 999;
    m.textures[1].coord_size = 3;
    m.type_entries.as_mut().unwrap().push(TypeEntry { object_index: 9999, types: GT_NPC, npc_type: 1, id: 1 });
    m.textures[1].filename = b"nowhere\\x.bmp".to_vec();
    let issues = open_check(&m, &data);
    let errs: Vec<_> = issues.iter().filter(|i| i.severity == Severity::Error).collect();
    assert!(errs.iter().any(|i| i.area == "objects"), "{}", issues_text(&issues));
    assert!(errs.iter().any(|i| i.area == "textures"));
    assert!(errs.iter().any(|i| i.area == "types"));
    assert!(issues.iter().any(|i| i.severity == Severity::Warning && i.message.contains("nowhere")));
}

fn convert_and_open_clean(label: &str, n: u32, mcl: &cabal_map::Mcl, conv: &Conversion, data: &Path) {
    let tmp = std::env::temp_dir().join(format!("cabal_mapfile_conv_tex_{}_{label}_{n}", std::process::id()));
    let mut paths = DataPaths::from_data(data);
    std::fs::create_dir_all(&tmp).unwrap();
    // new textures must be loadable files with the w<NN>_ prefix
    for t in &conv.new_textures {
        assert!(t.rel.starts_with(&format!("w{n:02}_")));
        std::fs::write(tmp.join(&t.rel), &t.bmp).unwrap();
    }
    paths.extra_texture = Some(tmp.clone());
    let issues = open_check_paths(&conv.map, &paths);
    let (errs, warns, _) = counts(&issues);
    eprintln!("{label} {n}: mcl {:#x}, {} warnings from conversion, open check {errs} errors {warns} warnings", mcl.header.version, conv.report.warnings.len());
    assert_eq!(errs, 0, "{label} {n}: {}", issues_text(&issues));
    // converted -> bytes -> parse round trip
    let bytes = conv.map.to_bytes();
    assert_eq!(MapFile::from_bytes(&bytes).unwrap().to_bytes(), bytes);
    let (npcs, warps) = MsrFile::npcs_warps_from_map(&conv.map);
    assert_eq!((npcs, warps), (conv.msr.npcs.clone(), conv.msr.warps.clone()));
    assert_eq!(MsrFile::parse(conv.msr.to_text().as_bytes()).unwrap(), conv.msr);
    assert_eq!(MFile::parse(&conv.m.to_bytes()).unwrap(), conv.m);
    assert_eq!(MsFile::parse(&conv.ms.to_bytes(), 1).unwrap(), conv.ms);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn synthetic_map_converts_and_opens_clean() {
    let mcl = cabal_map::testdata::tiny_mcl();
    let conv = convert_mcl(&mcl, 1, None);
    assert!(conv.new_textures.len() >= 2, "without a texture library every texture is written out");
    convert_and_open_clean("synthetic", 1, &mcl, &conv, &std::env::temp_dir());
}

#[test]
fn all_client_maps_convert_and_open_clean() {
    let Some(c) = ctx() else { return eprintln!("skipped: set CABAL_DATA") };
    cabal_map::testdata::par_each(&world_numbers(&c.data), |n| format!("world {n}"), |&n| {
        let (mcl, conv) = convert(c, n);
        convert_and_open_clean("world", n, &mcl, &conv, &c.data);
    });
}

#[test]
fn quaternion_inverse_and_optimise_rules() {
    for x in (-180..=180).step_by(37) {
        for y in (-360..=360).step_by(53) {
            for z in (-180..=180).step_by(41) {
                let q = quat_from_rot_deg([x, y, z]);
                let r = rot_deg_from_quat(q);
                let q2 = quat_from_rot_deg(r);
                let d = (0..4).map(|i| (q[i] - q2[i]).abs()).fold(0.0, f32::max);
                assert!(d < 2e-3, "{:?} -> {:?}: {d}", [x, y, z], r);
            }
        }
    }
    // optimise: t1==t2 -> t1=0; alpha<10 swaps; alpha>245 drops t1; t2==0 moves t1
    let n = CELLS_SIZE;
    let (mut t1, mut t2, mut al) = (vec![0u8; n], vec![0u8; n], vec![128u8; HEIGHT_N]);
    (t1[0], t2[0]) = (3, 3);
    (t1[1], t2[1]) = (4, 5);
    (t1[2], t2[2]) = (4, 0);
    (t1[3], t2[3]) = (6, 7);
    for v in [0usize, 1, 257, 258] {
        al[v] = 0;
    }
    for v in [257 * 1, 257 * 1 + 1, 257 * 2, 257 * 2 + 1] {
        al[v] = 255; // cell (1,0): vertices (1,0),(1,1),(2,0),(2,1)
    }
    let (c1, c2) = optimise_tiles(&t1, &t2, &al, 10);
    assert_eq!((c1[0], c2[0]), (0, 3));
    assert_eq!((c1[256], c2[256]), (0, 0));
    assert_eq!((c1[2], c2[2]), (0, 4));
    assert_eq!((c1[3], c2[3]), (6, 7));
}

#[test]
fn mob_combo_count_matches_loop_quirk() {
    assert_eq!(mob_combo_count(0), 1);
    assert_eq!(mob_combo_count(164 * 3), 4); // 3 full records + the empty entry added at EOF
}
