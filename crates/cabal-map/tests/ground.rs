mod common;
use cabal_map::edit::{Layer, Rect};
use cabal_map::ground::*;
use cabal_map::mcl::*;
use cabal_map::render::{self, ViewOptions};
use cabal_map::testdata;

fn near(c: [f32; 3], rgb: [u8; 3], tol: f32) -> bool {
    (0..3).all(|k| (c[k] * 255.0 - rgb[k] as f32).abs() <= tol)
}

/// One-cell Mesh1 at cell (0,0) of block 0 with the same alpha at all corners.
fn mesh1_cell(m: &Mcl, tex: u32, alpha: u8) -> Mesh {
    let mut verts = Vec::new();
    for k in 0..4usize {
        let (dx, dz) = (k / 2, k % 2);
        let y = m.hget(dx, dz);
        for f in [dx as f32 * CELL, y] {
            verts.extend_from_slice(&f.to_le_bytes());
        }
        verts.extend_from_slice(&(dz as f32 * CELL).to_le_bytes());
        verts.extend_from_slice(&[alpha; 4]);
        for f in [dx as f32 * 0.5, dz as f32 * 0.5] {
            verts.extend_from_slice(&f.to_le_bytes());
        }
    }
    Mesh { exists_raw: 1, pct: true, verts, indices: vec![0, 2, 3, 0, 3, 1], face_attr: vec![tex, tex], tex_index: vec![tex as i32] }
}

#[test]
fn synthetic_block_cells_follow_face_textures() {
    let m = testdata::tiny_mcl();
    let b = block_ground(&m, 0);
    assert_eq!(b.state, BlockState::Textured);
    assert_eq!(b.bad_cells, 0);
    assert_eq!((b.cells[0].t2, b.cells[0].t1), (1, NO_TEX));
    assert_eq!(b.cells[17 * 32].t2, 2);
    // uv of the synthetic mesh = vertex index / 32
    assert!((b.cells[33].uv2[3][0] - 2.0 / 32.0).abs() < 1e-6 && (b.cells[33].uv2[3][1] - 2.0 / 32.0).abs() < 1e-6);
    let all = all_blocks(&m);
    assert_eq!(GroundDiag::of(&all), GroundDiag { textured: 64, empty: 0, fallback: 0, bad_cells: 0 });
}

#[test]
fn alpha_is_the_weight_of_tile2() {
    let mut m = testdata::tiny_mcl();
    // cell (0,0): tile2 = texture 1 (90,140,70), tile1 = texture 2 (150,120,80)
    for (alpha, expect) in [(0u8, [150u8, 120, 80]), (255, [90, 140, 70])] {
        m.blocks[0].mesh1 = mesh1_cell(&m, 2, alpha);
        let g = Ground::build(&m);
        let c = g.colour_at(0.5, 0.5, 100.0).unwrap();
        assert!(near(c, expect, 12.0), "alpha {alpha}: {c:?}");
    }
    m.blocks[0].mesh1 = mesh1_cell(&m, 2, 128);
    let c = Ground::build(&m).colour_at(0.5, 0.5, 100.0).unwrap();
    assert!(near(c, [120, 130, 75], 12.0), "{c:?}");
}

#[test]
fn face_texture_edit_changes_the_cell_table() {
    let mut ed = common::editor();
    let before = block_ground(&ed.mcl, 9);
    let tex = if before.cells[0].t2 == 1 { 2 } else { 1 };
    if ed.mcl.textures.len() <= tex as usize || ed.mcl.textures[tex as usize].is_empty() {
        return;
    }
    ed.set_face_texture(Rect::new(32, 32, 35, 35), tex, Layer::Base).unwrap();
    let after = block_ground(&ed.mcl, 9);
    assert_eq!(after.cells[0].t2 as u32, tex);
    assert_eq!(after.cells[4 * 32 + 4].t2, before.cells[4 * 32 + 4].t2);
}

#[test]
fn unusable_mesh_data_falls_back_without_panic() {
    let mut m = testdata::tiny_mcl();
    // NULL texture id on every face of block 3, garbage indices in block 4, empty block 5
    m.blocks[3].mesh2.face_attr.iter_mut().for_each(|a| *a = 0);
    m.blocks[4].mesh2.indices.iter_mut().for_each(|i| *i = 60000);
    m.blocks[5].mesh2 = Mesh { pct: false, ..Default::default() };
    let d = GroundDiag::of(&all_blocks(&m));
    assert_eq!((d.empty, d.fallback), (1, 2), "{d:?}");
    // the CPU preview still renders with the fallback blocks
    let o = ViewOptions { size: 64, ground: true, ..Default::default() };
    render::render_view(&m, Rect::new(0, 0, 255, 255), &o).unwrap();
}

#[test]
fn combine_modes() {
    let t = [0.6, 0.5, 0.4];
    let c = combine(Combine::AddSigned, t, [0.5; 3]);
    assert!((0..3).all(|k| (c[k] - t[k]).abs() < 1e-6), "neutral map keeps the tile");
    assert_eq!(combine(Combine::AddSigned, [0.9; 3], [0.9; 3]), [1.0; 3]);
    assert_eq!(combine(Combine::AddSigned, [0.1; 3], [0.1; 3]), [0.0; 3]);
    assert!((combine(Combine::Modulate, [0.5; 3], [0.5; 3])[0] - 0.25).abs() < 1e-6);
    let c2 = combine(Combine::Modulate2x, t, [128.0 / 255.0; 3]);
    assert!((0..3).all(|k| (c2[k] - t[k]).abs() < 0.01), "neutral map keeps the tile");
    assert_eq!(combine(Combine::Modulate2x, [0.9; 3], [0.9; 3]), [1.0; 3]);
}

#[test]
fn ground_view_differs_from_colour_map_view() {
    let m = testdata::tiny_mcl();
    let r = Rect::new(0, 0, 63, 63);
    let a = render::render_view(&m, r, &ViewOptions { size: 128, ..Default::default() }).unwrap();
    let b = render::render_view(&m, r, &ViewOptions { size: 128, ground: true, ..Default::default() }).unwrap();
    assert_ne!(a.png, b.png);
}

#[test]
fn real_maps_never_panic_and_report_fallbacks() {
    let Some(dir) = common::map_dir() else { return testdata::skipped("ground blocks of all maps") };
    let (mut maps, mut tex, mut empty, mut fb, mut bad) = (0, 0, 0, 0, 0);
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().map_or(true, |x| x != "mcl") {
            continue;
        }
        let m = Mcl::load(&p).unwrap();
        let g = Ground::build(&m);
        let d = g.diag();
        assert_eq!(d.textured + d.empty + d.fallback, 64, "{}", p.display());
        if d.fallback > 0 {
            eprintln!("{}: {}", p.display(), d.text());
        }
        // sample a coarse grid: must not panic
        for cx in (0..256).step_by(7) {
            for cz in (0..256).step_by(11) {
                let _ = g.colour_at(cx as f32 + 0.3, cz as f32 + 0.6, 2.0);
            }
        }
        maps += 1;
        (tex, empty, fb, bad) = (tex + d.textured, empty + d.empty, fb + d.fallback, bad + d.bad_cells);
    }
    eprintln!("{maps} maps: {tex} textured blocks, {empty} empty, {fb} fallback blocks ({bad} cells)");
    assert!(maps >= 1 && tex > 0);
}

#[test]
fn real_map_ground_view_renders() {
    let Some(p) = common::map_file(13) else { return testdata::skipped("ground view of world 13") };
    let m = Mcl::load(&p).unwrap();
    let o = ViewOptions { size: 256, ground: true, ..Default::default() };
    let v = render::render_view(&m, Rect::new(0, 0, 255, 255), &o).unwrap();
    assert!(v.png.len() > 1000);
}
