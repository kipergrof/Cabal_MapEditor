//! Checker: every code fires exactly once on a synthetic map built for it; the clean map has no findings.
use cabal_map::check::*;
use cabal_map::edit::Editor;
use cabal_map::mcl::*;
use cabal_map::testdata;

fn run(m: &Mcl) -> Vec<Finding> {
    check(m, &CheckOptions::default())
}

fn n(f: &[Finding], code: &str) -> usize {
    f.iter().filter(|x| x.code == code).count()
}

fn block_cells(m: &mut Mcl, x0: usize, z0: usize, x1: usize, z1: usize) {
    for x in x0..=x1 {
        for z in z0..=z1 {
            m.attr[x * A_DIM + z] |= ATTR_BLOCKED;
        }
    }
}

#[test]
fn clean_map_has_no_findings() {
    let m = testdata::tiny_mcl();
    let bytes = m.to_bytes("world_01.mcl");
    assert_eq!(run(&m), vec![]);
    let t = testdata::tiny_tmap(&m.attr);
    let probe = |_: &str| ModelStatus::Ok;
    let opts = CheckOptions { tmap: Some(&t), original: Some(&bytes), probe: Some(&probe), extra: None };
    assert_eq!(check(&m, &opts), vec![]);
}

#[test]
fn every_code_fires_exactly_once() {
    type Case = (&'static str, Box<dyn Fn(&mut Mcl)>);
    let cases: Vec<Case> = vec![
        ("grid-size", Box::new(|m| {
            m.sound_map.pop();
        })),
        ("terrain-count", Box::new(|m| m.terrain_count = 2)),
        ("height-nonfinite", Box::new(|m| m.height[5] = f32::NAN)),
        ("mesh-inconsistent", Box::new(|m| {
            m.blocks[3].mesh2.indices.pop();
        })),
        ("mesh-index-range", Box::new(|m| m.blocks[3].mesh2.indices[0] = 60000)),
        ("texture-ref-missing", Box::new(|m| m.blocks[3].mesh2.face_attr[0] = 9)),
        ("texture-list-gap", Box::new(|m| m.blocks[3].mesh2.tex_index = vec![1])),
        ("stuff-ref-invalid", Box::new(|m| m.entities[0].stuff = 99)),
        ("position-nonfinite", Box::new(|m| m.entities[0].pos[0] = f32::NAN)),
        ("entity-outside-map", Box::new(|m| m.entities[0].pos[0] = -5.0)),
        ("entity-floating", Box::new(|m| m.entities[0].pos[1] = 9000.0)),
        ("entity-buried", Box::new(|m| m.entities[0].pos[1] = -9000.0)),
        ("entity-duplicate", Box::new(|m| {
            let e = m.entities[2].clone();
            m.entities.push(e);
        })),
        ("model-unused", Box::new(|m| {
            let s = m.stuffs[0].clone();
            m.stuffs.push(s);
        })),
        ("npc-outside-map", Box::new(|m| m.npcs[0].pos[0] = -1.0)),
        ("npc-on-blocked", Box::new(|m| block_cells(m, 23, 23, 27, 27))),
        ("warp-outside-map", Box::new(|m| m.warps[0].rect = [-10, 0, 5, 5])),
        ("warp-on-blocked", Box::new(|m| {
            m.warps[0].rect = [1000, 1000, 1200, 1200];
            block_cells(m, 10, 10, 12, 12);
        })),
        ("walk-island", Box::new(|m| {
            // a ring of blocked cells around 5x5 open cells
            block_cells(m, 100, 100, 106, 100);
            block_cells(m, 100, 106, 106, 106);
            block_cells(m, 100, 100, 100, 106);
            block_cells(m, 106, 100, 106, 106);
        })),
        ("walk-steep", Box::new(|m| m.height[100 * H_DIM + 100] += 1000.0)),
        ("colormap-size", Box::new(|m| m.color_maps[5].truncate(100))),
        ("colormap-decode", Box::new(|m| m.color_maps[6][0] = 0)),
        ("texture-decode", Box::new(|m| m.textures[1] = b"junk".to_vec())),
    ];
    let mut seen: Vec<&str> = Vec::new();
    for (code, mutate) in &cases {
        let mut m = testdata::tiny_mcl();
        mutate(&mut m);
        let f = run(&m);
        assert_eq!(n(&f, code), 1, "{}: {:?}", code, f);
        let sev = CODES.iter().find(|c| c.0 == *code).unwrap().1;
        assert_eq!(f.iter().find(|x| x.code == *code).unwrap().severity, sev, "{}", code);
        seen.push(code);
    }

    // codes that need extra inputs
    let m = testdata::tiny_mcl();
    let probe = |name: &str| if name.contains("house") { ModelStatus::Missing } else if name.contains("tree") { ModelStatus::Broken("bad".into()) } else { ModelStatus::Ok };
    let f = check(&m, &CheckOptions { probe: Some(&probe), ..Default::default() });
    assert_eq!((n(&f, "model-missing"), n(&f, "model-broken"), f.len()), (1, 1, 2), "{:?}", f);
    seen.extend(["model-missing", "model-broken"]);

    let mut m = testdata::tiny_mcl();
    let t = testdata::tiny_tmap(&m.attr);
    m.attr[70 * A_DIM + 70] |= ATTR_BLOCKED;
    let f = check(&m, &CheckOptions { tmap: Some(&t), ..Default::default() });
    assert_eq!((n(&f, "tmap-mismatch"), f.len()), (1, 1), "{:?}", f);
    assert_eq!(f[0].location, Some(Location::Cells(cabal_map::edit::Rect::new(70, 70, 70, 70))));
    seen.push("tmap-mismatch");

    let mut m = testdata::tiny_mcl();
    let bytes = m.to_bytes("world_01.mcl");
    m.header.light[60] = 1;
    let f = check(&m, &CheckOptions { original: Some(&bytes), ..Default::default() });
    assert_eq!((n(&f, "client-block-changed"), f.len()), (1, 1), "{:?}", f);
    seen.push("client-block-changed");

    // server data findings arrive through the `extra` hook
    let m = testdata::tiny_mcl();
    let fake = |_: &Mcl| -> Vec<Finding> { ["server-spawn-outside-map", "server-spawn-blocked"].map(|c| Finding { severity: Severity::Warning, code: c, message: "x".into(), location: None }).to_vec() };
    let f = check(&m, &CheckOptions { extra: Some(&fake), ..Default::default() });
    assert_eq!(f.len(), 2);
    seen.extend(["server-spawn-outside-map", "server-spawn-blocked"]);

    for (code, ..) in CODES {
        assert!(seen.contains(code), "no test for code {}", code);
    }
}

#[test]
fn island_lists_region_counts_and_ignores_tiny_ones() {
    let mut m = testdata::tiny_mcl();
    // 2x2 pocket: below the size threshold, no finding
    block_cells(&mut m, 50, 50, 53, 50);
    block_cells(&mut m, 50, 53, 53, 53);
    block_cells(&mut m, 50, 50, 50, 53);
    block_cells(&mut m, 53, 50, 53, 53);
    assert_eq!(n(&run(&m), "walk-island"), 0);
    // a big enclosed area is reported with the region count, the main area is not
    let mut m = testdata::tiny_mcl();
    for (x0, z0, x1, z1) in [(100, 100, 111, 100), (100, 111, 111, 111), (100, 100, 100, 111), (111, 100, 111, 111)] {
        block_cells(&mut m, x0, z0, x1, z1);
    }
    let f: Vec<_> = run(&m).into_iter().filter(|x| x.code == "walk-island").collect();
    assert_eq!(f.len(), 1);
    assert!(f[0].message.contains("100 cells") && f[0].message.contains("2 walkable regions"), "{}", f[0].message);
    assert_eq!(f[0].location, Some(Location::Cells(cabal_map::edit::Rect::new(101, 101, 110, 110))));
}

#[test]
fn locations_point_at_the_item() {
    let mut m = testdata::tiny_mcl();
    m.entities[4].pos[0] = -5.0;
    m.npcs[0].pos[0] = -1.0;
    m.warps[0].rect = [-10, 0, 5, 5];
    m.blocks[7].mesh2.indices[0] = 60000;
    m.stuffs.push(m.stuffs[0].clone());
    let f = run(&m);
    let loc = |code: &str| f.iter().find(|x| x.code == code).unwrap().location.clone();
    assert_eq!(loc("entity-outside-map"), Some(Location::Entity(4)));
    assert_eq!(loc("npc-outside-map"), Some(Location::Npc(0)));
    assert_eq!(loc("warp-outside-map"), Some(Location::Warp(0)));
    assert_eq!(loc("mesh-index-range"), Some(Location::Block(7)));
    assert_eq!(loc("model-unused"), Some(Location::Model(3)));
    for x in &f {
        if let Some(l) = &x.location {
            assert!(focus_rect(&m, l).is_some() || matches!(l, Location::Model(_)), "{:?}", x);
        }
    }
}

#[test]
fn text_output_collapses_long_runs() {
    let mut m = testdata::tiny_mcl();
    for e in m.entities.iter_mut().take(9) {
        e.pos[0] = -50.0;
    }
    let f = run(&m);
    assert_eq!(n(&f, "entity-outside-map"), 9);
    let t = text_lines(&f);
    assert_eq!(t.iter().filter(|l| l.contains("lies outside")).count(), 5);
    assert!(t.iter().any(|l| l.contains("and 4 more entity-outside-map")), "{:?}", t);
}

#[test]
fn quick_fixes_are_single_undo_steps() {
    let mut e = Editor::new(testdata::tiny_mcl());
    let n0 = e.mcl.entities.len();
    // delete entities outside the map
    e.mcl.entities[1].pos[0] = -5.0;
    e.mcl.entities[2].pos[2] = 99999.0;
    let f = run(&e.mcl);
    assert_eq!(n(&f, "entity-outside-map"), 2);
    let before = e.mcl.serialize();
    e.apply_fix(Fix::DeleteEntities, &f).unwrap();
    assert_eq!(e.mcl.entities.len(), n0 - 2);
    assert_eq!(n(&run(&e.mcl), "entity-outside-map"), 0);
    e.undo().unwrap();
    assert_eq!(e.mcl.serialize(), before);

    // snap floating and buried entities onto the ground
    let mut e = Editor::new(testdata::tiny_mcl());
    e.mcl.entities[0].pos[1] = 9000.0;
    e.mcl.entities[1].pos[1] = -9000.0;
    let f = run(&e.mcl);
    assert_eq!((n(&f, "entity-floating"), n(&f, "entity-buried")), (1, 1));
    e.apply_fix(Fix::SnapToGround, &f).unwrap();
    let f = run(&e.mcl);
    assert_eq!((n(&f, "entity-floating"), n(&f, "entity-buried")), (0, 0));
    let (lo, _) = rel_y_extent(&e.mcl, &e.mcl.entities[0]).unwrap();
    assert!(lo.abs() < 0.01, "{lo}");
    e.undo().unwrap();
    assert_eq!(e.mcl.entities[0].pos[1], 9000.0);

    // prune unused models and keep every reference pointing at the same model
    let mut e = Editor::new(testdata::tiny_mcl());
    e.mcl.stuffs.insert(0, e.mcl.stuffs[2].clone());
    for ent in e.mcl.entities.iter_mut() {
        ent.stuff += 1;
    }
    e.mcl.npcs[0].stuff += 1;
    let names_before: Vec<String> = e.mcl.entities.iter().map(|x| e.mcl.stuff_name(x.stuff)).collect();
    let f = run(&e.mcl);
    assert_eq!(n(&f, "model-unused"), 1);
    e.apply_fix(Fix::PruneModels, &f).unwrap();
    assert_eq!(e.mcl.stuffs.len(), 3);
    let names_after: Vec<String> = e.mcl.entities.iter().map(|x| e.mcl.stuff_name(x.stuff)).collect();
    assert_eq!(names_before, names_after);
    assert_eq!(run(&e.mcl), vec![]);
    e.undo().unwrap();
    assert_eq!(e.mcl.stuffs.len(), 4);
}

/// Original maps of any client must load and check without errors and with a modest number of warnings.
#[test]
fn real_maps_have_no_errors() {
    let Some(dir) = testdata::data_dir() else {
        testdata::skipped("checker on the original maps");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(dir.join("Map")).unwrap().flatten().map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "mcl")).collect();
    files.sort();
    assert!(!files.is_empty());
    for p in files {
        let raw = std::fs::read(&p).unwrap();
        let m = Mcl::parse(&raw).unwrap();
        let f = check(&m, &CheckOptions { original: Some(&raw), ..Default::default() });
        let errors: Vec<_> = f.iter().filter(|x| x.severity == Severity::Error).collect();
        let warnings = count(&f, Severity::Warning);
        assert!(errors.is_empty(), "{}: {:?}", p.display(), errors);
        assert!(warnings <= 200, "{}: {} warnings", p.display(), warnings);
    }
}
