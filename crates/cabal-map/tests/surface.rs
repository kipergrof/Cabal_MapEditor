//! Visual surface vs step layer: the step raise survives edits, and the visual layer is what the meshes carry.
mod common;
use cabal_map::edit::{Editor, HeightOp, Rect};
use cabal_map::group::{snap, Snap, Tr};
use cabal_map::mcl::*;
use cabal_map::surface::Surface;
use cabal_map::testdata::tiny_mcl;

const RAISE: f32 = 300.0;

/// Synthetic map whose step layer is raised by `RAISE` on grid points x 8..=12, z 8..=12 (a house footprint).
fn raised() -> Mcl {
    let mut m = tiny_mcl();
    for x in 8..=12 {
        for z in 8..=12 {
            m.height[x * H_DIM + z] += RAISE;
        }
    }
    m
}

#[test]
fn height_brush_keeps_the_step_raise_and_edits_the_visual_layer() {
    let m = raised();
    let before = Surface::of(&m);
    let mut ed = Editor::new(m);
    ed.set_height(Rect::new(6, 6, 10, 10), HeightOp::Delta(50.0)).unwrap();
    let after = Surface::of(&ed.mcl);
    for x in 6..=11 {
        for z in 6..=11 {
            assert!((after.at(x, z) - before.at(x, z) - 50.0).abs() < 1e-3, "visual ({x},{z})");
        }
    }
    // raise is the same after the edit, inside and outside the edited rect
    for (x, z) in [(8, 8), (10, 10), (11, 11), (12, 12)] {
        let step = ed.mcl.hget(x, z) - after.at(x, z);
        assert!((step - RAISE).abs() < 1e-3, "step at ({x},{z}) = {step}");
    }
    // meshes agree with the visual layer, untouched points are unchanged
    assert_eq!(Surface::of(&ed.mcl).at(2, 2), before.at(2, 2));
    assert_eq!(ed.mcl.hget(2, 2), before.at(2, 2));
}

#[test]
fn flatten_and_smooth_read_the_visual_layer() {
    let m = raised();
    let mut ed = Editor::new(m);
    ed.flatten(Rect::new(7, 7, 12, 12), cabal_map::edit::FlattenTarget::Value(500.0)).unwrap();
    let s = Surface::of(&ed.mcl);
    for x in 7..=13 {
        for z in 7..=13 {
            assert_eq!(s.at(x, z), 500.0);
        }
    }
    assert!((ed.mcl.hget(10, 10) - (500.0 + RAISE)).abs() < 1e-3);
    // smooth of a flat visual patch must not mix in the step raise
    ed.smooth(Rect::new(9, 9, 10, 10), 1).unwrap();
    assert_eq!(Surface::of(&ed.mcl).at(9, 9), 500.0);
}

#[test]
fn snap_picks_the_nearer_ground() {
    let m = raised();
    // grid vertex (10,10) = world (1000, 1000)
    let at = |y: f32| Tr { pos: [1000.0, y, 1000.0], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3] };
    // a house standing on the visual ground sinks back to it, furniture on the floor stays on the step layer
    assert!((snap(&m, 0, at(-290.0), Snap::Origin, false).pos[1] + RAISE).abs() < 1e-3);
    assert!((snap(&m, 0, at(-290.0), Snap::Bottom, false).pos[1] + RAISE).abs() < 1e-3);
    assert_eq!(snap(&m, 0, at(7.0), Snap::Origin, false).pos[1], 0.0);
    // away from stepables there is one ground
    let far = Tr { pos: [5000.0, 7.0, 5000.0], ..at(0.0) };
    assert_eq!(snap(&m, 0, far, Snap::Origin, false).pos[1], 0.0);
}

#[test]
fn buried_check_uses_the_visual_ground() {
    use cabal_map::check::{check, CheckOptions};
    let mut m = raised();
    let mut e = m.entities[0].clone();
    e.pos = [1000.0, -RAISE, 1000.0];
    m.entities = vec![e];
    let n = |m: &Mcl| check(m, &CheckOptions::default()).iter().filter(|f| f.code == "entity-buried" || f.code == "entity-floating").count();
    assert_eq!(n(&m), 0, "a model on the visual ground under a raised step layer is neither buried nor floating");
}

#[test]
fn real_maps_mesh_is_the_visual_layer() {
    let Some(dir) = common::map_dir() else { return cabal_map::testdata::skipped("surface layers") };
    let (mut maps, mut raised_points, mut below) = (0, 0usize, 0usize);
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().map_or(true, |x| x != "mcl") {
            continue;
        }
        let Ok(m) = Mcl::parse(&std::fs::read(&p).unwrap()) else { continue };
        let s = Surface::of(&m);
        let mut seen = vec![false; H_DIM * H_DIM];
        for b in &m.blocks {
            for me in [&b.mesh1, &b.mesh2] {
                for i in 0..me.num_verts().min(if me.exists() { usize::MAX } else { 0 }) {
                    let v = me.vert_pos(i);
                    let (x, z) = ((v[0] / CELL).round() as usize, (v[2] / CELL).round() as usize);
                    assert_eq!(s.at(x, z), v[1], "{}: ({x},{z})", p.display());
                    seen[x * H_DIM + z] = true;
                }
            }
        }
        // the step layer only ever lies above the visual surface
        for k in 0..H_DIM * H_DIM {
            if seen[k] && m.height[k] - s.h[k] > 0.01 {
                raised_points += 1;
            }
            below += (seen[k] && m.height[k] - s.h[k] < -0.01) as usize;
        }
        maps += 1;
    }
    assert!(maps > 0);
    assert!(below <= 3, "the step layer lies below the visual ground at {below} points");
    assert!(raised_points > 0, "real maps carry a step raise");
}
