//! Footprint proposals on synthetic maps and models (no game files), plus data tests gated on `CABAL_DATA`.
use cabal_ebm::testdata::{box_geometry, mesh_ebm};
use cabal_map::edit::{Editor, Rect};
use cabal_map::mcl::{encode_cp949, Mcl, Placed, Stuff, A_DIM};
use cabal_map::place::place_point;
use cabal_map_tools::autofill::*;
use serde_json::json;
use std::path::PathBuf;

/// Defaults with a coverage that ignores the one-bin sliver a face on a cell border leaves in the neighbour.
fn tp() -> Params {
    Params { min_cover: 0.25, ..Params::default() }
}

fn cell(x: usize, z: usize) -> u32 {
    (x * A_DIM + z) as u32
}

fn merge(parts: &[(Vec<[f32; 3]>, Vec<[u16; 3]>)]) -> (Vec<[f32; 3]>, Vec<[u16; 3]>) {
    let (mut v, mut t) = (Vec::new(), Vec::new());
    for (pv, pt) in parts {
        let base = v.len() as u16;
        v.extend_from_slice(pv);
        t.extend(pt.iter().map(|q| [q[0] + base, q[1] + base, q[2] + base]));
    }
    (v, t)
}

struct Fixture {
    dir: PathBuf,
    mcl: Mcl,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Models: 0 box 300x200x300, 1 arch (two pillars + lintel at 500..550), 2 flat decal at y=5, 3 blended box, 4 thin wall,
/// 5 hollow ring of walls (5x5 cells), 6 billboard.
fn fixture(tag: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("cabal_autofill_{}_{}", tag, std::process::id()));
    let obj = dir.join("Object").join("Object").join("test");
    std::fs::create_dir_all(&obj).unwrap();
    std::fs::create_dir_all(dir.join("Map")).unwrap();
    let w = |name: &str, styles: u32, g: (Vec<[f32; 3]>, Vec<[u16; 3]>)| std::fs::write(obj.join(name), mesh_ebm(0x3F1, styles, &g.0, &g.1)).unwrap();
    w("box.EBM", 0, box_geometry([0.0; 3], [300.0, 200.0, 300.0]));
    w("arch.EBM", 0, merge(&[box_geometry([20.0, 0.0, 20.0], [80.0, 500.0, 80.0]), box_geometry([420.0, 0.0, 20.0], [480.0, 500.0, 80.0]), box_geometry([0.0, 500.0, 0.0], [500.0, 550.0, 100.0])]));
    w("decal.EBM", 0, box_geometry([0.0, 5.0, 0.0], [300.0, 5.0, 300.0]));
    w("glass.EBM", 1 << 1, box_geometry([0.0; 3], [300.0, 200.0, 300.0]));
    w("wall.EBM", 0, box_geometry([0.0; 3], [400.0, 200.0, 20.0]));
    w("ring.EBM", 0, merge(&[box_geometry([0.0; 3], [500.0, 200.0, 100.0]), box_geometry([0.0, 0.0, 400.0], [500.0, 200.0, 500.0]), box_geometry([0.0; 3], [100.0, 200.0, 500.0]), box_geometry([400.0, 0.0, 0.0], [500.0, 200.0, 500.0])]));
    let mut mcl = cabal_map::testdata::tiny_mcl();
    mcl.stuffs = ["box", "arch", "decal", "glass", "wall", "ring"]
        .iter()
        .map(|n| Stuff { name: encode_cp949(&format!("Object\\test\\{n}.EBM")), vmin: [0.0; 3], vmax: [1.0; 3] })
        .chain([Stuff { name: encode_cp949("Billboard\\grass.ebs"), vmin: [0.0; 3], vmax: [1.0; 3] }])
        .collect();
    mcl.entities.clear();
    Fixture { dir, mcl }
}

fn put(f: &mut Fixture, stuff: i32, x: f32, z: f32, rot: [f32; 4], scale: [f32; 3]) -> usize {
    f.mcl.entities.push(Placed { pos: [x, 0.0, z], rot, scale, stuff, flag: Some(0) });
    f.mcl.entities.len() - 1
}

const ID: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const ONE: [f32; 3] = [1.0; 3];

fn run(f: &Fixture, p: &Params, scope: &Scope, mode: Mode) -> Preview {
    let mut st = ModelStore::new(Some(f.dir.clone()));
    preview(&f.mcl, &mut st, p, scope, mode).unwrap()
}

fn cells_of(p: &Preview) -> Vec<(usize, usize)> {
    let mut v: Vec<_> = p.would_block.iter().map(|&c| (c as usize / A_DIM, c as usize % A_DIM)).collect();
    v.sort();
    v
}

fn rect_cells(x0: usize, z0: usize, x1: usize, z1: usize) -> Vec<(usize, usize)> {
    (x0..=x1).flat_map(|x| (z0..=z1).map(move |z| (x, z))).collect()
}

#[test]
fn box_footprint_is_its_cells() {
    let mut f = fixture("box");
    put(&mut f, 0, 1000.0, 2000.0, ID, ONE);
    let p = run(&f, &tp(), &Scope::Map, Mode::AddOnly);
    assert_eq!(cells_of(&p), rect_cells(10, 20, 12, 22));
    assert_eq!((p.entities_used, p.would_unblock.len(), p.already_blocked), (1, 0, 0));
}

#[test]
fn scale_and_rotation_follow_the_viewport_transform() {
    let mut f = fixture("xf");
    put(&mut f, 4, 1000.0, 1000.0, ID, ONE); // 400 x 20 wall along x
    put(&mut f, 4, 3000.0, 1000.0, ID, [2.0, 1.0, 1.0]);
    let q = std::f32::consts::FRAC_1_SQRT_2;
    put(&mut f, 4, 5000.0, 1000.0, [0.0, q, 0.0, q], ONE); // yaw 90: runs along z
    // thicker so the thin wall reaches the cover threshold
    let p = Params { min_cover: 0.1, ..Params::default() };
    let got = cells_of(&run(&f, &p, &Scope::Map, Mode::AddOnly));
    let span = |x0: usize, x1: usize| got.iter().filter(move |c| c.0 >= x0 && c.0 <= x1);
    let ext = |it: Vec<&(usize, usize)>| (it.iter().map(|c| c.0).max().unwrap() - it.iter().map(|c| c.0).min().unwrap() + 1, it.iter().map(|c| c.1).max().unwrap() - it.iter().map(|c| c.1).min().unwrap() + 1);
    assert_eq!(ext(span(8, 15).collect()), (4, 1), "unscaled wall: 4 cells along x");
    assert_eq!(ext(span(28, 40).collect()), (8, 1), "scale x2 doubles the length");
    let rot = ext(span(45, 60).collect());
    assert!(rot.0 <= 2 && rot.1 >= 4, "yaw 90 turns the wall to run along z: {rot:?}");
    // the rotated corner agrees with the shared placement math
    let corner = place_point([5000.0, 0.0, 1000.0], [0.0, q, 0.0, q], ONE, 0.0, [400.0, 0.0, 0.0]);
    assert!((corner[0] - 5000.0).abs() < 1.0 && (corner[2] - 1000.0).abs() > 300.0, "{corner:?}");
}

#[test]
fn band_ignores_overhead_and_flat_decals() {
    let mut f = fixture("band");
    put(&mut f, 1, 1000.0, 1000.0, ID, ONE); // arch: pillars cells 10 and 14, lintel at 500+ over 10..14
    put(&mut f, 2, 3000.0, 1000.0, ID, ONE); // decal 3x3 cells at y=5
    let got = cells_of(&run(&f, &tp(), &Scope::Map, Mode::AddOnly));
    for x in 11..=13 {
        assert!(!got.contains(&(x, 10)), "cell under the lintel must stay open: {got:?}");
    }
    assert!(got.contains(&(10, 10)) && got.contains(&(14, 10)), "pillars block: {got:?}");
    assert!(got.iter().all(|c| c.0 < 20), "the decal below the band blocks nothing: {got:?}");
    // a band reaching the lintel blocks the passage too (configurable)
    let wide = Params { band_hi: 600.0, ..tp() };
    assert!(cells_of(&run(&f, &wide, &Scope::Map, Mode::AddOnly)).contains(&(12, 10)));
    // a band entirely above the model sees nothing
    let high = Params { band_lo: 560.0, band_hi: 900.0, ..tp() };
    assert!(cells_of(&run(&f, &high, &Scope::Map, Mode::AddOnly)).is_empty());
}

#[test]
fn skips_non_solid_blended_and_filtered_models() {
    let mut f = fixture("skip");
    put(&mut f, 3, 1000.0, 1000.0, ID, ONE); // blended box
    put(&mut f, 6, 2000.0, 1000.0, ID, ONE); // billboard
    put(&mut f, 0, 3000.0, 1000.0, ID, ONE);
    let p = run(&f, &Params { skip_blend: true, ..tp() }, &Scope::Map, Mode::AddOnly);
    assert_eq!(cells_of(&p), rect_cells(30, 10, 32, 12));
    assert!(p.skipped.iter().any(|s| s.0.contains("blended")) && p.skipped.iter().any(|s| s.0.contains("billboard")), "{:?}", p.skipped);
    let keep = run(&f, &tp(), &Scope::Map, Mode::AddOnly);
    assert_eq!(keep.would_block.len(), 18);
    let only = run(&f, &Params { include: vec!["glass".into()], ..tp() }, &Scope::Map, Mode::AddOnly);
    assert_eq!(cells_of(&only), rect_cells(10, 10, 12, 12));
    let ex = run(&f, &Params { exclude: vec!["*\\glass.ebm".into()], ..tp() }, &Scope::Map, Mode::AddOnly);
    assert_eq!(cells_of(&ex), rect_cells(30, 10, 32, 12));
}

#[test]
fn documented_defaults() {
    let d = Params::default();
    assert_eq!((d.band_lo, d.band_hi, d.min_cover, d.fill_max, d.skip_blend, d.skip_additive), (20.0, 400.0, 0.10, 30, false, false));
    assert_eq!(d.exclude, vec!["grass".to_string(), "n_pul".to_string()]);
}

#[test]
fn glob_matching() {
    assert!(glob("tree", "Object\\snow\\f_tree03.EBM"));
    assert!(glob("snow/f_*03.ebm", "Object\\snow\\f_tree03.EBM"));
    assert!(glob("*.ebm", "a\\b.EBM") && !glob("*.ebs", "a\\b.EBM"));
    assert!(!glob("tree*rock", "tree"));
}

#[test]
fn enclosed_pockets_are_filled_on_request() {
    let mut f = fixture("fill");
    put(&mut f, 5, 1000.0, 1000.0, ID, ONE); // ring walls 5x5 cells, 3x3 open inside
    let plain = cells_of(&run(&f, &Params { fill_max: 0, ..tp() }, &Scope::Map, Mode::AddOnly));
    assert!(!plain.contains(&(12, 12)));
    let filled = cells_of(&run(&f, &Params { fill_max: 20, ..tp() }, &Scope::Map, Mode::AddOnly));
    assert_eq!(filled, rect_cells(10, 10, 14, 14));
    let small = cells_of(&run(&f, &Params { fill_max: 4, ..tp() }, &Scope::Map, Mode::AddOnly));
    assert!(!small.contains(&(12, 12)), "pocket larger than the limit stays open");
}

#[test]
fn modes_and_scopes() {
    let mut f = fixture("modes");
    let a = put(&mut f, 0, 1000.0, 1000.0, ID, ONE);
    let _b = put(&mut f, 0, 4000.0, 1000.0, ID, ONE);
    f.mcl.attr[10 * A_DIM + 10] |= 1; // already blocked under box a
    f.mcl.attr[20 * A_DIM + 20] |= 1; // blocked, no geometry
    f.mcl.attr[11 * A_DIM + 10] |= 0x04; // other bits are never touched
    let add = run(&f, &tp(), &Scope::Map, Mode::AddOnly);
    assert_eq!((add.would_block.len(), add.already_blocked, add.would_unblock.len()), (17, 1, 0));
    let rep = run(&f, &tp(), &Scope::Map, Mode::Replace);
    assert_eq!(rep.would_unblock, vec![cell(20, 20)]);
    // rect scope: only cells inside it change
    let r = run(&f, &tp(), &Scope::Rect(Rect::new(10, 10, 11, 11)), Mode::AddOnly);
    assert_eq!(cells_of(&r), rect_cells(10, 10, 11, 11).into_iter().filter(|c| *c != (10, 10)).collect::<Vec<_>>());
    let r = run(&f, &tp(), &Scope::Rect(Rect::new(19, 19, 21, 21)), Mode::Replace);
    assert_eq!((r.would_block.len(), r.would_unblock.len()), (0, 1));
    // entity scope: the region is every cell the selection touches (a face on the far border touches the next cell too)
    let e = run(&f, &tp(), &Scope::Entities(vec![a]), Mode::Replace);
    assert_eq!((e.would_block.len(), e.would_unblock.len(), e.region_cells), (8, 0, 16));
    assert!(preview(&f.mcl, &mut ModelStore::new(Some(f.dir.clone())), &tp(), &Scope::Entities(vec![99]), Mode::AddOnly).is_err());
}

#[test]
fn apply_is_one_undo_step_and_keeps_other_bits() {
    let mut f = fixture("undo");
    put(&mut f, 0, 1000.0, 1000.0, ID, ONE);
    f.mcl.attr[11 * A_DIM + 10] |= 0x04;
    let before = f.mcl.attr.clone();
    let p = run(&f, &tp(), &Scope::Map, Mode::AddOnly);
    let mut ed = Editor::new(f.mcl.clone());
    let r = apply(&mut ed, &p).unwrap();
    assert_eq!(r.changed, 9);
    assert_eq!(ed.mcl.attr[11 * A_DIM + 10], 0x05);
    assert_eq!(ed.mcl.attr.iter().filter(|a| **a & 1 != 0).count(), 9);
    assert_eq!(ed.undo_depth().0, 1);
    ed.undo().unwrap();
    assert_eq!(ed.mcl.attr, before);
    let again = run(&f, &tp(), &Scope::Rect(Rect::new(100, 100, 110, 110)), Mode::AddOnly);
    let mut ed2 = Editor::new(f.mcl.clone());
    assert_eq!(apply(&mut ed2, &again).unwrap().changed, 0);
    assert_eq!(ed2.undo_depth().0, 0, "nothing to change records no undo step");
}

#[test]
fn invalid_parameters_are_rejected() {
    let f = fixture("bad");
    let mut st = ModelStore::new(Some(f.dir.clone()));
    for p in [Params { band_lo: 300.0, band_hi: 100.0, ..tp() }, Params { min_cover: 0.0, ..tp() }, Params { min_cover: 1.5, ..tp() }] {
        assert!(preview(&f.mcl, &mut st, &p, &Scope::Map, Mode::AddOnly).is_err());
    }
}

#[test]
fn mcp_tool_dry_run_apply_and_undo() {
    use cabal_map_tools::{call_tool, Config, Out, Sessions};
    let mut f = fixture("mcp");
    put(&mut f, 0, 1000.0, 1000.0, ID, ONE);
    let path = f.dir.join("Map").join("world_01.mcl");
    std::fs::write(&path, f.mcl.to_bytes("world_01.mcl")).unwrap();
    let mut s = Sessions::new(Config { workspace: f.dir.join("ws"), ..Config::default() });
    let text = |r: Result<Vec<Out>, String>| match r.unwrap().remove(0) {
        Out::Text(t) => t,
        _ => panic!("text expected"),
    };
    text(call_tool("map_open", &json!({"path": path.to_string_lossy()}), &mut s));
    let blocked = |s: &Sessions| s.sessions["m1"].ed.mcl.attr.iter().filter(|a| **a & 1 != 0).count();
    let t = text(call_tool("map_autofill_blocked", &json!({"dry_run": true, "min_cover": 0.25}), &mut s));
    assert!(t.contains("dry run") && t.contains("would block 9"), "{t}");
    assert_eq!(blocked(&s), 0);
    let t = text(call_tool("map_autofill_blocked", &json!({"band": [20, 250], "min_cover": 0.25, "mode": "add", "rect": [0, 0, 20, 20]}), &mut s));
    assert!(t.contains("blocked 9 cells"), "{t}");
    assert_eq!(blocked(&s), 9);
    text(call_tool("map_undo", &json!({}), &mut s));
    assert_eq!(blocked(&s), 0);
    assert!(call_tool("map_autofill_blocked", &json!({"mode": "bogus"}), &mut s).is_err());
    assert!(call_tool("map_autofill_blocked", &json!({"band": [5, 1]}), &mut s).is_err());
    assert!(cabal_map_tools::tool_defs(false).iter().any(|t| t["name"] == "map_autofill_blocked"));
}

// ---- data tests (CABAL_DATA) --------------------------------------------------------------------------------------

#[test]
fn real_maps_agree_with_the_designers_cells() {
    let Some(data) = cabal_map::testdata::data_dir() else {
        cabal_map::testdata::skipped("autofill agreement on real maps");
        return;
    };
    let mut checked = 0;
    for n in 1..=12 {
        let Some(path) = cabal_map::testdata::real_map(n) else { continue };
        let mcl = Mcl::load(&path).unwrap();
        if mcl.entities.len() < 200 {
            continue;
        }
        let mut st = ModelStore::new(Some(data.clone()));
        let p = tp();
        let ras = raster(&mcl, &mut st, &p, None, None);
        assert!(ras.entities_used > 50, "world {n}: models failed to load");
        let region = cabal_map_tools::autofill_eval::region_for(&mcl, &mut st, &p, cabal_map_tools::autofill_eval::RegionKind::Flat, 2);
        let s = cabal_map_tools::autofill_eval::score(&mcl, &ras, &region, &p);
        eprintln!("world {n}: precision {:.3} recall {:.3} ({} cells)", s.precision(), s.recall(), s.tp + s.fp + s.fn_ + s.tn);
        assert!(s.precision() > 0.6, "world {n}: precision {:.3}", s.precision());
        assert!(s.recall() > 0.4, "world {n}: recall {:.3}", s.recall());
        checked += 1;
        if checked == 3 {
            break;
        }
    }
    assert!(checked > 0, "no map with enough entities found");
}
