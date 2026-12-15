//! Texture brush: layers, blend alpha, round trip, undo, texture table. Runs on the synthetic map, and on real maps with `CABAL_DATA`.
mod common;
use cabal_map::edit::Rect;
use cabal_map::mcl::Mcl;
use cabal_map::paint_tex::{add_texture, paint_texture, Shape, TexMode, TexPaint};
use cabal_map::terrain_mesh::extract_layers;
use cabal_map::testdata::dds_dxt1;

fn usable_textures(m: &Mcl) -> Vec<u32> {
    (1..m.textures.len().min(256)).filter(|&i| !m.textures[i].is_empty()).map(|i| i as u32).collect()
}

fn brush(mode: TexMode, tex: u32, cx: f32, cz: f32, radius: f32, strength: f32, falloff: f32) -> TexPaint {
    TexPaint { mode, tex, alpha: 255, strength, falloff, shape: Shape::Brush { cx, cz, radius, round: true } }
}

fn same(a: &Mcl, b: &Mcl) -> bool {
    // the md5 header field depends on the file name: compare the content only
    let flat = |m: &Mcl| {
        let mut c = m.clone();
        c.header.md5 = 0;
        c.serialize()
    };
    flat(a) == flat(b)
}

fn reload(m: &Mcl) -> Mcl {
    Mcl::parse(&m.to_bytes("world_01.mcl")).unwrap()
}

/// Removes all detail around the cell so tests start from a known state (real maps carry detail).
fn clean_around(m: &mut Mcl, cx: i32, cz: i32) {
    paint_texture(m, &TexPaint { mode: TexMode::EraseLayer1, tex: 0, alpha: 0, strength: 1.0, falloff: 0.0, shape: Shape::Rect(Rect::new(cx - 40, cz - 40, cx + 40, cz + 40)) }).unwrap();
}

/// Cell (cx, cz) of a map that has a plain grid in its block, away from the map edge.
fn pick_cell(m: &Mcl) -> (i32, i32) {
    let ex = extract_layers(m);
    for bx in 1..7usize {
        for bz in 1..7usize {
            if !ex.bad_blocks.contains(&(bx * 8 + bz)) && !m.blocks[bx * 8 + bz].mesh2.face_attr.is_empty() {
                return ((bx * 32 + 16) as i32, (bz * 32 + 16) as i32);
            }
        }
    }
    panic!("no plain block");
}

#[test]
fn layer1_paints_detail_with_soft_edge_and_roundtrips() {
    let mut m = common::sample().2;
    let tex = usable_textures(&m);
    let t = tex[0];
    let (cx, cz) = pick_cell(&m);
    clean_around(&mut m, cx, cz);
    let before = extract_layers(&m);
    let r = paint_texture(&mut m, &brush(TexMode::Layer1, t, cx as f32 + 0.5, cz as f32 + 0.5, 4.0, 1.0, 1.0)).unwrap();
    assert!(r.cells > 20 && r.corners > 20 && r.blocks >= 1, "{r:?}");
    let ex = extract_layers(&m);
    assert!(ex.problems.is_empty(), "{:?}", ex.problems);
    let at = |lay: &cabal_map::terrain_mesh::TerrainLayers, x: i32, z: i32| lay.tile1[x as usize * 256 + z as usize];
    assert_eq!(at(&ex.layers, cx, cz), t as u8);
    assert_eq!(at(&ex.layers, cx + 20, cz), at(&before.layers, cx + 20, cz), "far cells stay");
    // tile1 weight (255 - alpha) is highest at the centre and falls toward the rim
    let alpha = |x: i32, z: i32| ex.layers.alpha[x as usize * 257 + z as usize];
    assert!(alpha(cx, cz) < 60, "centre shows tile1: {}", alpha(cx, cz));
    assert!(alpha(cx + 3, cz) > alpha(cx + 1, cz) && alpha(cx + 4, cz) > 150, "{} {} {}", alpha(cx + 1, cz), alpha(cx + 3, cz), alpha(cx + 4, cz));
    // reopening gives the same model; base layer untouched
    let again = reload(&m);
    assert!(same(&again, &m));
    assert_eq!(extract_layers(&again).layers.tile2, before.layers.tile2);
}

#[test]
fn hard_brush_gives_uniform_tile1() {
    let mut m = common::sample().2;
    let t = usable_textures(&m)[0];
    let (cx, cz) = pick_cell(&m);
    clean_around(&mut m, cx, cz);
    paint_texture(&mut m, &brush(TexMode::Layer1, t, cx as f32, cz as f32, 3.0, 1.0, 0.0)).unwrap();
    let ex = extract_layers(&m);
    for (x, z) in [(cx, cz), (cx - 1, cz - 1), (cx + 1, cz)] {
        assert_eq!(ex.layers.alpha[x as usize * 257 + z as usize], 0);
    }
}

#[test]
fn layer2_retextures_base_and_pushes_detail_back() {
    let mut m = common::sample().2;
    let tex = usable_textures(&m);
    let (t1, t2) = (tex[0], *tex.last().unwrap());
    let (cx, cz) = pick_cell(&m);
    clean_around(&mut m, cx, cz);
    paint_texture(&mut m, &brush(TexMode::Layer1, t1, cx as f32, cz as f32, 5.0, 1.0, 0.0)).unwrap();
    let r = paint_texture(&mut m, &brush(TexMode::Layer2, t2, cx as f32, cz as f32, 2.0, 1.0, 0.0)).unwrap();
    assert!(r.cells > 0 || t1 == t2 || extract_layers(&m).layers.tile2[cx as usize * 256 + cz as usize] == t2 as u8, "{r:?}");
    let ex = extract_layers(&m);
    assert_eq!(ex.layers.tile2[cx as usize * 256 + cz as usize], t2 as u8);
    // detail under the base brush is hidden (alpha = weight of tile2)
    assert_eq!(ex.layers.alpha[cx as usize * 257 + cz as usize], 255);
    // detail further out is kept
    assert_eq!(ex.layers.tile1[(cx + 4) as usize * 256 + cz as usize], t1 as u8);
    assert!(same(&reload(&m), &m));
}

#[test]
fn alpha_mode_blends_only_detail_cells_and_erase_removes_them() {
    let mut m = common::sample().2;
    let t = usable_textures(&m)[0];
    let (cx, cz) = pick_cell(&m);
    clean_around(&mut m, cx, cz);
    // no detail anywhere near: alpha mode must not change anything
    let before = m.clone();
    let r = paint_texture(&mut m, &TexPaint { mode: TexMode::Alpha, tex: 0, alpha: 128, strength: 1.0, falloff: 0.0, shape: Shape::Rect(Rect::new(cx, cz, cx + 3, cz + 3)) }).unwrap();
    assert_eq!((r.cells, r.corners, r.blocks), (0, 0, 0));
    assert!(same(&m, &before));
    paint_texture(&mut m, &TexPaint { mode: TexMode::Layer1, tex: t, alpha: 0, strength: 1.0, falloff: 0.0, shape: Shape::Rect(Rect::new(cx, cz, cx + 5, cz + 5)) }).unwrap();
    let r = paint_texture(&mut m, &TexPaint { mode: TexMode::Alpha, tex: 0, alpha: 128, strength: 0.5, falloff: 0.0, shape: Shape::Rect(Rect::new(cx, cz, cx + 1, cz + 1)) }).unwrap();
    assert!(r.corners > 0 && r.cells == 0, "{r:?}");
    let ex = extract_layers(&m);
    assert_eq!(ex.layers.alpha[cx as usize * 257 + cz as usize], 64);
    assert_eq!(ex.layers.alpha[(cx + 5) as usize * 257 + cz as usize], 0, "outside the rect");
    paint_texture(&mut m, &TexPaint { mode: TexMode::EraseLayer1, tex: 0, alpha: 0, strength: 1.0, falloff: 0.0, shape: Shape::Rect(Rect::new(cx - 2, cz - 2, cx + 9, cz + 9)) }).unwrap();
    let t1 = extract_layers(&m).layers.tile1;
    assert!((cx - 2..=cx + 9).all(|x| (cz - 2..=cz + 9).all(|z| t1[x as usize * 256 + z as usize] == 0)));
}

#[test]
fn map_edge_and_bad_arguments() {
    let mut m = common::sample().2;
    let t = usable_textures(&m)[0];
    for (cx, cz) in [(0.0, 0.0), (256.0, 256.0), (-30.0, 40.0)] {
        paint_texture(&mut m, &brush(TexMode::Layer1, t, cx, cz, 5.0, 1.0, 0.5)).unwrap();
        assert!(extract_layers(&m).problems.is_empty());
    }
    assert!(same(&reload(&m), &m));
    assert!(paint_texture(&mut m, &brush(TexMode::Layer1, 0, 10.0, 10.0, 2.0, 1.0, 0.0)).is_err());
    assert!(paint_texture(&mut m, &brush(TexMode::Layer1, 9999, 10.0, 10.0, 2.0, 1.0, 0.0)).is_err());
    assert!(paint_texture(&mut m, &brush(TexMode::Layer1, t, 10.0, 10.0, 0.0, 1.0, 0.0)).is_err());
    assert!(paint_texture(&mut m, &brush(TexMode::Layer1, t, 10.0, 10.0, 2.0, 2.0, 0.0)).is_err());
}

#[test]
fn editor_stroke_is_one_undo_step_and_noop_records_nothing() {
    let mut ed = common::editor();
    let t = usable_textures(&ed.mcl)[0];
    let (cx, cz) = pick_cell(&ed.mcl);
    clean_around(&mut ed.mcl, cx, cz);
    let orig = ed.mcl.to_bytes("world_01.mcl");
    ed.begin_stroke();
    for k in 0..6 {
        ed.paint_texture(&brush(TexMode::Layer1, t, cx as f32 + k as f32, cz as f32, 3.0, 1.0, 0.5)).unwrap();
    }
    ed.end_stroke(true);
    assert_eq!(ed.undo_depth().0, 1);
    assert_ne!(ed.mcl.to_bytes("world_01.mcl"), orig);
    ed.undo().unwrap();
    assert_eq!(ed.mcl.to_bytes("world_01.mcl"), orig, "undo restores the exact bytes");
    ed.redo().unwrap();
    ed.undo().unwrap();
    // a dab that changes nothing leaves no undo step
    let r = ed.paint_texture(&TexPaint { mode: TexMode::Alpha, tex: 0, alpha: 0, strength: 1.0, falloff: 0.0, shape: Shape::Rect(Rect::new(cx, cz, cx + 1, cz + 1)) }).unwrap().1;
    assert_eq!(r.cells + r.corners, 0);
    assert_eq!(ed.undo_depth().0, 0);
    // an unchanged map still serialises byte-identical
    assert_eq!(ed.mcl.to_bytes("world_01.mcl"), orig);
}

#[test]
fn add_texture_appends_dedups_and_validates() {
    let mut m = common::sample().2;
    let n = m.textures.len();
    let dds = dds_dxt1(64, 64, [200, 30, 40]);
    let (id, fresh) = add_texture(&mut m, dds.clone()).unwrap();
    assert_eq!((id, fresh, m.textures.len()), (n, true, n + 1));
    assert_eq!(add_texture(&mut m, dds).unwrap(), (n, false));
    assert!(add_texture(&mut m, vec![1, 2, 3]).is_err());
    let mut bad = dds_dxt1(64, 64, [1, 2, 3]);
    bad[84..88].copy_from_slice(b"DXT5");
    assert!(add_texture(&mut m, bad).is_err());
    // the new texture paints and the map reopens
    paint_texture(&mut m, &brush(TexMode::Layer2, id as u32, 100.0, 100.0, 3.0, 1.0, 0.0)).unwrap();
    assert!(same(&reload(&m), &m));
    // table limit: ids stay one byte
    let mut full = common::sample().2;
    for k in 0..300u32 {
        if add_texture(&mut full, dds_dxt1(16, 16, [(k % 250) as u8, (k / 250) as u8 + 1, 7])).is_err() {
            break;
        }
    }
    assert!(full.textures.len() <= 256);
}

#[test]
fn real_maps_paint_and_reopen() {
    let Some(dir) = common::map_dir() else { return cabal_map::testdata::skipped("texture brush on real maps") };
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|x| x == "mcl")).collect();
    files.sort();
    let (n, skipped_total) = (std::sync::atomic::AtomicUsize::new(0), std::sync::atomic::AtomicUsize::new(0));
    cabal_map::testdata::par_each(&files, |p| p.display().to_string(), |p| {
        let raw = std::fs::read(p).unwrap();
        let mut m = Mcl::parse(&raw).unwrap();
        let tex = usable_textures(&m);
        if tex.len() < 2 {
            return;
        }
        let name = p.file_name().unwrap().to_str().unwrap().to_string();
        let (cx, cz) = (96.0, 96.0);
        let before = extract_layers(&m);
        for (mode, t) in [(TexMode::Layer1, tex[0]), (TexMode::Layer2, tex[1]), (TexMode::Alpha, 0)] {
            let r = paint_texture(&mut m, &brush(mode, t, cx, cz, 6.0, 0.7, 0.6)).unwrap_or_else(|e| panic!("{name}: {e}"));
            skipped_total.fetch_add(r.skipped_blocks.len(), std::sync::atomic::Ordering::Relaxed);
        }
        // blocks that were skipped must be byte-identical to the original; the others reopen
        let again = Mcl::parse(&m.to_bytes(&name)).unwrap();
        if !same(&again, &m) {
            let (a, b) = (again.to_bytes(&name), m.to_bytes(&name));
            let at = a.iter().zip(&b).position(|(x, y)| x != y);
            panic!("{name}: reopen differs, len {} vs {}, first diff {:?}", a.len(), b.len(), at);
        }
        let orig = Mcl::parse(&raw).unwrap();
        for j in extract_layers(&orig).bad_blocks {
            assert!(cabal_map::terrain_mesh::compare_blocks(&m.blocks[j], &orig.blocks[j]).exact, "{name}: skipped block {j} changed");
        }
        assert_eq!(extract_layers(&m).layers.coord_size.len(), before.layers.coord_size.len());
        n.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    let (n, skipped_total) = (n.into_inner(), skipped_total.into_inner());
    eprintln!("{n} real maps painted and reopened, {skipped_total} blocks skipped as not-plain");
    assert!(n >= 1);
}

#[test]
fn only_adding_a_texture_touches_the_client_checked_block() {
    let m = common::sample().2;
    let a = cabal_map::mcl::client_block_md5(&m.to_bytes("world_01.mcl"));
    let mut m2 = m.clone();
    add_texture(&mut m2, dds_dxt1(64, 64, [9, 9, 9])).unwrap();
    let b = cabal_map::mcl::client_block_md5(&m2.to_bytes("world_01.mcl"));
    let mut m3 = m.clone();
    paint_texture(&mut m3, &brush(TexMode::Layer2, 1, 100.0, 100.0, 3.0, 1.0, 0.0)).unwrap();
    let c = cabal_map::mcl::client_block_md5(&m3.to_bytes("world_01.mcl"));
    // the table size lives in the checksummed block [40,552): the editor warns after an added texture, never after painting
    assert!(a != b && a == c);
}
