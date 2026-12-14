use cabal_map::mcl::{Mcl, Placed, H_DIM};
use cabal_map::testdata::tiny_mcl;
use cabal_map::{dxt, Editor};
use cabal_map_bake::apply::{prepare, BakeHistory, Job, Mode, RelightLimits, Scope};
use cabal_map_bake::*;

const HOUSE: &str = "Object\\test\\house.EBM";

fn models() -> StaticModels {
    let mut m = StaticModels::default();
    m.insert(HOUSE, box_caster(400.0, 600.0, 400.0));
    m
}

/// Flat map at y = 100 with one box at (x, z); the sun travels along +Z and down at 45 degrees.
fn flat_map(boxes: &[(f32, f32)]) -> Mcl {
    let mut m = tiny_mcl();
    m.height = vec![100.0; H_DIM * H_DIM];
    m.entities = boxes.iter().map(|&(x, z)| Placed { pos: [x, 0.0, z], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], stuff: 0, flag: Some(0) }).collect();
    m.npcs.clear();
    m.stepables.clear();
    m
}

fn params() -> BakeParams {
    BakeParams { sun: [0.0, -1.0, 1.0], ambient: 0.2, diffuse: 0.8, softness: 0.0, samples: 1, sun_radius_deg: 0.0, threads: 2, ..Default::default() }
}

fn bake_rect(m: &Mcl, p: &BakeParams, rect: TexelRect) -> LightLayer {
    let hf = HeightField::new(&m.height);
    let inst = apply::instances(m, &models());
    let scene = Scene::build(&hf, &inst, &rect, p);
    bake(&hf, &scene, p, rect, &Control::default()).unwrap()
}

fn texel_of(world: f32) -> usize {
    (world / TEXEL) as usize
}

const LIT: f32 = (0.2 + 0.8 * std::f32::consts::FRAC_1_SQRT_2) * 255.0;
const SHADOW: f32 = 0.2 * 255.0;

#[test]
fn shadow_falls_on_the_expected_side_with_the_expected_length() {
    let m = flat_map(&[(12800.0, 12800.0)]);
    let rect = TexelRect::from_world([11000.0, 11000.0], [15000.0, 15000.0]);
    let l = bake_rect(&m, &params(), rect);
    let at = |x: f32, z: f32| l.get(texel_of(x), texel_of(z));
    // box spans z 12600..13000 and is 600 high: at 45 degrees the shadow reaches z = 13600
    assert!((at(12800.0, 13300.0) - SHADOW).abs() < 1.0, "inside the shadow {}", at(12800.0, 13300.0));
    assert!((at(12800.0, 13520.0) - SHADOW).abs() < 1.0, "just inside the tip {}", at(12800.0, 13520.0));
    assert!((at(12800.0, 13700.0) - LIT).abs() < 1.0, "past the tip {}", at(12800.0, 13700.0));
    assert!((at(12800.0, 12300.0) - LIT).abs() < 1.0, "sun side stays lit {}", at(12800.0, 12300.0));
    assert!((at(13400.0, 13300.0) - LIT).abs() < 1.0, "beside the shadow {}", at(13400.0, 13300.0));
    assert!((at(11500.0, 11500.0) - LIT).abs() < 1.0);
}

#[test]
fn slope_shading_follows_n_dot_l() {
    let mut m = flat_map(&[]);
    for x in 0..H_DIM {
        for z in 0..H_DIM {
            m.height[x * H_DIM + z] = x as f32 * 100.0; // 45 degree ramp rising along +X
        }
    }
    let mut p = params();
    p.sun = [-1.0, -1.0, 0.0]; // light travels towards -X: the ramp faces away from it -> N.L = 0
    p.terrain_shadows = false;
    let l = bake_rect(&m, &p, TexelRect::from_world([5000.0, 5000.0], [5400.0, 5400.0]));
    assert!((l.v[0] - 0.2 * 255.0).abs() < 1.0, "{}", l.v[0]);
    p.sun = [1.0, -1.0, 0.0]; // towards +X: lit head on, N.L = 1
    let l = bake_rect(&m, &p, TexelRect::from_world([5000.0, 5000.0], [5400.0, 5400.0]));
    assert!((l.v[0] - 255.0).abs() < 1.0, "{}", l.v[0]);
}

#[test]
fn terrain_casts_shadows() {
    let mut m = flat_map(&[]);
    for x in 120..140 {
        for z in 0..H_DIM {
            m.height[x * H_DIM + z] = 600.0; // wall 500 high, 2000 wide in x
        }
    }
    let rect = TexelRect::from_world([11000.0, 11000.0], [15000.0, 15000.0]);
    let mut p = params();
    p.sun = [1.0, -1.0, 0.0]; // shadow falls towards +X, behind the wall (x >= 14000)
    let l = bake_rect(&m, &p, rect);
    assert!((l.get(texel_of(14300.0), texel_of(12000.0)) - SHADOW).abs() < 1.0);
    p.terrain_shadows = false;
    let l = bake_rect(&m, &p, rect);
    assert!((l.get(texel_of(14300.0), texel_of(12000.0)) - LIT).abs() < 1.0);
}

#[test]
fn bake_is_deterministic_and_thread_count_independent() {
    let m = flat_map(&[(12800.0, 12800.0), (13500.0, 12500.0)]);
    let rect = TexelRect::from_world([11500.0, 11500.0], [15000.0, 15000.0]);
    let mut p = params();
    p.softness = 1.5;
    p.samples = 6;
    p.sun_radius_deg = 1.0;
    p.threads = 1;
    let a = bake_rect(&m, &p, rect);
    p.threads = 7;
    let b = bake_rect(&m, &p, rect);
    assert_eq!(a.v, b.v);
    assert!(a.v.iter().any(|v| *v < LIT - 5.0));
}

#[test]
fn soft_shadow_has_a_penumbra() {
    let m = flat_map(&[(12800.0, 12800.0)]);
    let rect = TexelRect::from_world([12000.0, 12800.0], [13600.0, 14400.0]);
    let mut p = params();
    p.softness = 2.0;
    let l = bake_rect(&m, &p, rect);
    let col: Vec<f32> = (texel_of(13400.0)..texel_of(13800.0)).map(|z| l.get(texel_of(12800.0), z)).collect();
    assert!(col.iter().any(|v| *v > SHADOW + 5.0 && *v < LIT - 5.0), "no intermediate values at the edge");
}

fn pixel_changed(a: &Mcl, b: &Mcl, tx: usize, tz: usize) -> bool {
    let j = tx / 256 * 8 + tz / 256;
    let (ia, ib) = (dxt::decode_dxt1(&a.color_maps[j]).unwrap(), dxt::decode_dxt1(&b.color_maps[j]).unwrap());
    ia.get(tx % 256, tz % 256) != ib.get(tx % 256, tz % 256)
}

fn lum(m: &Mcl, tx: usize, tz: usize) -> f32 {
    let j = tx / 256 * 8 + tz / 256;
    let p = dxt::decode_dxt1(&m.color_maps[j]).unwrap().get(tx % 256, tz % 256);
    p[1] as f32
}

#[test]
fn relight_moves_the_shadow_and_leaves_the_rest_alone() {
    let m0 = flat_map(&[(12800.0, 12800.0)]);
    let mut ed = Editor::new(m0.clone());
    // the load-time colour map is neutral grey 100,130,90; it is "lit" by the original (terrain-only) light
    ed.mcl.entities[0].pos[0] = 14800.0; // move the house 2000 units in +X
    let before_blocks = ed.mcl.color_maps.clone();
    let models = models();
    let mut p = params();
    p.softness = 0.0;
    let mut hist = BakeHistory::default();
    let job = Job { mode: Mode::Relight, scope: Scope::Changes, params: p, before: ed.original(), before_objects: false, history: &hist.records, unlit: None, limits: RelightLimits::default() };
    let after = ed.mcl.clone();
    let prep = prepare(&job, &after, &models, &Control::default()).unwrap().expect("changes in scope");
    let (rep, st) = prep.commit(&mut ed, &mut hist).unwrap();
    assert!(rep.changed > 0 && st.darker > 0, "{rep:?}");
    assert_eq!(ed.undo_depth().0, 1, "one undo step");
    // new shadow: 14800 +- 200, z 13000..13600 -> darker; the old spot (12800) was never shadowed in the colour map -> unchanged
    let (nx, nz) = (texel_of(14800.0), texel_of(13300.0));
    assert!(lum(&ed.mcl, nx, nz) < lum(&m0, nx, nz) * 0.5, "{} vs {}", lum(&ed.mcl, nx, nz), lum(&m0, nx, nz));
    assert!(!pixel_changed(&m0, &ed.mcl, texel_of(12800.0), texel_of(13300.0)));
    assert!(!pixel_changed(&m0, &ed.mcl, texel_of(20000.0), texel_of(3000.0)));
    // blocks nobody touched are byte-identical
    let changed_blocks = (0..64).filter(|&j| before_blocks[j] != ed.mcl.color_maps[j]).count();
    assert!(changed_blocks >= 1 && changed_blocks <= 4, "{changed_blocks} blocks changed");
    // undo restores everything
    ed.undo().unwrap();
    assert_eq!(ed.mcl.color_maps, before_blocks);
}

#[test]
fn relight_removes_an_old_shadow_after_a_bake_and_a_move_back() {
    let mut ed = Editor::new(flat_map(&[(12800.0, 12800.0)]));
    let models = models();
    let mut p = params();
    p.softness = 0.0;
    let mut hist = BakeHistory::default();
    // 1. bake the shadow of the house where it stands
    {
        let job = Job { mode: Mode::Relight, scope: Scope::Whole, params: p.clone(), before: &ed.original().clone(), before_objects: false, history: &[], unlit: None, limits: RelightLimits::default() };
        let after = ed.mcl.clone();
        let prep = prepare(&job, &after, &models, &Control::default()).unwrap().unwrap();
        prep.commit(&mut ed, &mut hist).unwrap();
    }
    let (sx, sz) = (texel_of(12800.0), texel_of(13300.0));
    let shadowed = lum(&ed.mcl, sx, sz);
    let open = lum(&ed.mcl, texel_of(12800.0), texel_of(12000.0));
    assert!(shadowed < open * 0.5, "{shadowed} vs {open}");
    // 2. move the house away; the history tells the baker that the colour map carries the old shadow
    ed.mcl.entities[0].pos[0] = 16800.0;
    {
        let orig = ed.original().clone();
        let job = Job { mode: Mode::Relight, scope: Scope::Changes, params: p.clone(), before: &orig, before_objects: false, history: &hist.records, unlit: None, limits: RelightLimits::default() };
        let after = ed.mcl.clone();
        // `Changes` compares against `before` (= original): the original already differs from the current map by the move
        let prep = prepare(&job, &after, &models, &Control::default()).unwrap().unwrap();
        prep.commit(&mut ed, &mut hist).unwrap();
    }
    let restored = lum(&ed.mcl, sx, sz);
    assert!(restored > shadowed * 1.8, "old shadow not removed: {shadowed} -> {restored} (open {open})");
    assert!((restored - open).abs() < open * 0.12, "{restored} vs open {open}");
    let (nx, nz) = (texel_of(16800.0), texel_of(13300.0));
    assert!(lum(&ed.mcl, nx, nz) < open * 0.5, "new shadow missing");
}

#[test]
fn full_bake_multiplies_the_unlit_colour() {
    let m = flat_map(&[(12800.0, 12800.0)]);
    let mut ed = Editor::new(m.clone());
    let unlit = apply::UnlitMap::new(vec![200; TEXELS * TEXELS * 3]).unwrap();
    let mut p = params();
    p.softness = 0.0;
    let hist_records = Vec::new();
    let job = Job { mode: Mode::Full, scope: Scope::Cells(cabal_map::Rect::new(120, 120, 140, 140)), params: p, before: ed.original(), before_objects: false, history: &hist_records, unlit: Some(&unlit), limits: RelightLimits::default() };
    let after = m.clone();
    let prep = prepare(&job, &after, &models(), &Control::default()).unwrap().unwrap();
    let mut hist = BakeHistory::default();
    prep.commit(&mut ed, &mut hist).unwrap();
    let shadow = lum(&ed.mcl, texel_of(12800.0), texel_of(13300.0));
    let lit = lum(&ed.mcl, texel_of(12800.0), texel_of(12000.0));
    assert!((shadow - 200.0 * 0.2).abs() < 5.0, "{shadow}");
    assert!((lit - 200.0 * LIT / 255.0).abs() < 5.0, "{lit}");
}

#[test]
fn no_changes_means_nothing_to_do() {
    let ed = Editor::new(flat_map(&[(12800.0, 12800.0)]));
    let hist = BakeHistory::default();
    let job = Job { mode: Mode::Relight, scope: Scope::Changes, params: params(), before: ed.original(), before_objects: false, history: &hist.records, unlit: None, limits: RelightLimits::default() };
    assert!(prepare(&job, &ed.mcl, &models(), &Control::default()).unwrap().is_none());
}
