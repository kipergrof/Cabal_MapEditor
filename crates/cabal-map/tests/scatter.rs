//! Model scatter on the synthetic map: determinism, spacing, masks, repeat painting, weights, undo, map limits, ground contact.
use cabal_map::edit::{Editor, Rect};
use cabal_map::group::{rotate_vec, terrain_normal, Snap};
use cabal_map::mcl::*;
use cabal_map::place::client_height;
use cabal_map::scatter::*;
use cabal_map::surface::Surface;
use cabal_map::testdata::tiny_mcl;

fn item(name: &str) -> PaletteItem {
    let mut it = PaletteItem::new(format!("Object\\scatter\\{name}.EBM"));
    it.bounds = Some(([-50.0, 0.0, -50.0], [50.0, 200.0, 50.0]));
    it
}

fn circle(x: f32, z: f32, r: f32) -> Region {
    Region::Stroke { points: vec![[x, z]], radius: r }
}

fn base(region: Region, density: f32) -> Scatter {
    Scatter::new(region, vec![item("tree")], density, 7)
}

fn xz(p: &Placement) -> [f32; 2] {
    [p.pos[0], p.pos[2]]
}

fn ramp_map() -> Mcl {
    // 40 units rise per cell along x: about 21.8 degrees
    let mut ed = Editor::new(tiny_mcl());
    let h: Vec<f32> = (0..257).flat_map(|x| (0..257).map(move |_| 100.0 + x as f32 * 40.0)).collect();
    ed.set_grid(Rect::new(0, 0, 255, 255), Some(&h), None).unwrap();
    ed.mcl
}

#[test]
fn deterministic_for_a_seed() {
    let m = tiny_mcl();
    let s = base(circle(12000.0, 12000.0, 1500.0), 3.0);
    let a = plan(&m, &s).unwrap();
    let b = plan(&m, &s).unwrap();
    assert!(a.placements.len() > 10);
    assert_eq!(a.placements, b.placements);
    let c = plan(&m, &Scatter { seed: 8, ..s.clone() }).unwrap();
    assert_ne!(a.placements, c.placements);
}

#[test]
fn count_follows_density_and_area() {
    let m = tiny_mcl();
    let s = base(circle(12000.0, 12000.0, 2000.0), 2.0);
    let p = plan(&m, &s).unwrap();
    let expect = 2.0 * std::f32::consts::PI * 2000.0 * 2000.0 / DENSITY_AREA;
    assert!((p.target - expect).abs() / expect < 0.03, "{} vs {}", p.target, expect);
    assert_eq!(p.placements.len(), p.wanted);
    assert!((p.wanted as f32 - expect).abs() <= 1.5, "{} vs {}", p.wanted, expect);
}

#[test]
fn spacing_holds_against_existing_and_new_objects() {
    let mut ed = Editor::new(tiny_mcl());
    let (cx, cz) = (12000.0, 12000.0);
    // an existing object right in the middle, of any model
    ed.add_entity("Object\\test\\house.EBM", [cx, 0.0, cz], [0.0, 0.0, 0.0, 1.0], [1.0; 3], None).unwrap();
    let mut it = item("tree");
    it.spacing = 400.0;
    let s = Scatter::new(circle(cx, cz, 1500.0), vec![it], 6.0, 3);
    let (p, _) = ed.scatter(&s).unwrap();
    assert!(p.placements.len() > 20);
    for (i, a) in p.placements.iter().enumerate() {
        assert!((a.pos[0] - cx).hypot(a.pos[2] - cz) >= 400.0, "too close to the existing object");
        for b in &p.placements[i + 1..] {
            assert!((a.pos[0] - b.pos[0]).hypot(a.pos[2] - b.pos[2]) >= 400.0, "two new objects too close");
        }
    }
    assert!(p.rejected.iter().any(|r| r.0 == Reject::Spacing && r.1 > 0), "{}", p.summary());
}

#[test]
fn larger_spacing_of_two_new_items_wins() {
    let m = tiny_mcl();
    let (mut a, mut b) = (item("a"), item("b"));
    a.spacing = 0.0;
    b.spacing = 500.0;
    let s = Scatter::new(circle(12000.0, 12000.0, 1200.0), vec![a, b], 8.0, 4);
    let p = plan(&m, &s).unwrap();
    for (i, x) in p.placements.iter().enumerate() {
        for y in &p.placements[i + 1..] {
            if x.item == 1 || y.item == 1 {
                assert!((x.pos[0] - y.pos[0]).hypot(x.pos[2] - y.pos[2]) >= 500.0);
            }
        }
    }
}

#[test]
fn painting_again_fills_up_to_the_density_and_stops() {
    let mut ed = Editor::new(tiny_mcl());
    let mut s = base(circle(12000.0, 12000.0, 1500.0), 3.0);
    let (first, _) = ed.scatter(&s).unwrap();
    let n1 = ed.mcl.entities.len();
    let cap = first.target.ceil() as usize + 12;
    for seed in 10..16 {
        s.seed = seed;
        ed.scatter(&s).unwrap();
    }
    let added = ed.mcl.entities.len() - 12;
    assert!(added <= first.target.ceil() as usize + 1, "{added} objects for a target of {}", first.target);
    assert!(ed.mcl.entities.len() <= cap, "{} > {cap} (first pass left {n1})", ed.mcl.entities.len());
    // a third pass over the same spot changes nothing
    let before = ed.mcl.entities.clone();
    let mut s2 = s.clone();
    s2.density = 0.5;
    ed.scatter(&s2).unwrap();
    assert_eq!(ed.mcl.entities, before);
}

#[test]
fn walkability_masks() {
    let mut m = tiny_mcl();
    // the western half of the circle is blocked
    for cx in 0..120 {
        for cz in 0..256 {
            m.attr[cx * A_DIM + cz] |= ATTR_BLOCKED;
        }
    }
    let region = circle(12000.0, 12000.0, 2000.0);
    let mut s = base(region, 4.0);
    s.masks.skip_blocked = true;
    let p = plan(&m, &s).unwrap();
    assert!(p.placements.len() > 10 && p.placements.iter().all(|q| q.pos[0] >= 12000.0), "{}", p.summary());
    assert!(p.rejected.iter().any(|r| r.0 == Reject::Blocked && r.1 > 0));
    s.masks.skip_blocked = false;
    s.masks.skip_walkable = true;
    let p = plan(&m, &s).unwrap();
    assert!(p.placements.len() > 5 && p.placements.iter().all(|q| q.pos[0] < 12000.0), "{}", p.summary());
    assert!(p.spots.iter().any(|r| r.reason == Reject::Walkable));
}

#[test]
fn slope_height_and_path_distance_masks() {
    let m = ramp_map();
    let region = Region::Rect { min: [5000.0, 5000.0], max: [15000.0, 9000.0] };
    let mut s = base(region.clone(), 1.0);
    s.masks.slope = Some([0.0, 10.0]);
    assert_eq!(plan(&m, &s).unwrap().placements.len(), 0, "the ramp is steeper than 10 degrees everywhere");
    s.masks.slope = Some([15.0, 30.0]);
    let p = plan(&m, &s).unwrap();
    assert!(p.placements.len() > 20);
    // height window: heights are 100 + 40 * (x / 100)
    s.masks.slope = None;
    s.masks.height = Some([100.0 + 40.0 * 70.0, 100.0 + 40.0 * 100.0]);
    let p = plan(&m, &s).unwrap();
    assert!(p.placements.len() > 5);
    assert!(p.placements.iter().all(|q| q.pos[0] >= 7000.0 - 5.0 && q.pos[0] <= 10000.0 + 5.0), "{:?}", p.placements.iter().map(|q| q.pos[0]).fold(0.0, f32::max));

    // path distance: a walkable island in a blocked map
    let mut m = tiny_mcl();
    m.attr.iter_mut().for_each(|a| *a |= ATTR_BLOCKED);
    for cx in 120..130 {
        for cz in 120..130 {
            m.attr[cx * A_DIM + cz] = 0;
        }
    }
    let mut s = base(Region::Rect { min: [8000.0, 8000.0], max: [17000.0, 17000.0] }, 2.0);
    s.masks.path_dist = Some([500.0, 1000.0]);
    let p = plan(&m, &s).unwrap();
    assert!(p.placements.len() > 10);
    for q in &p.placements {
        // distance to the island rectangle (cells 120..130 = 12000..13000)
        let d = (12000.0 - q.pos[0]).max(q.pos[0] - 13000.0).max(12000.0 - q.pos[2]).max(q.pos[2] - 13000.0).max(0.0);
        assert!(d > 300.0 && d < 1500.0, "{d} at {:?}", xz(q));
    }
}

#[test]
fn water_and_texture_masks() {
    let mut ed = Editor::new(tiny_mcl());
    // sea tile 1600 x 1600 centred at (12000, 12000) at reflect level 1000: the ground there is about 20 + 240 * 0.5 = 140
    ed.mcl.header.reflect_level = 1000.0;
    ed.add_entity("Object\\sea\\tile.ewt", [12000.0, 0.0, 12000.0], [0.0, 0.0, 0.0, 1.0], [1.0; 3], Some(([-800.0, 0.0, -800.0], [800.0, 0.0, 800.0]))).unwrap();
    let region = Region::Rect { min: [10000.0, 10000.0], max: [14000.0, 14000.0] };
    let mut s = base(region.clone(), 3.0);
    s.masks.water = WaterMask::SkipUnder;
    let p = plan(&ed.mcl, &s).unwrap();
    assert!(p.placements.len() > 10);
    assert!(p.placements.iter().all(|q| (q.pos[0] - 12000.0).abs() > 800.0 || (q.pos[2] - 12000.0).abs() > 800.0));
    s.masks.water = WaterMask::OnlyUnder;
    let p = plan(&ed.mcl, &s).unwrap();
    assert!(p.placements.len() > 3);
    assert!(p.placements.iter().all(|q| (q.pos[0] - 12000.0).abs() <= 800.0 && (q.pos[2] - 12000.0).abs() <= 800.0));

    // ground texture: tiny map cells with cx % 32 < 16 carry texture 1, the others texture 2
    let region = Region::Rect { min: [1000.0, 1000.0], max: [24000.0, 4000.0] };
    let mut s = base(region, 1.5);
    s.masks.texture = Some(TextureMask { textures: vec![2], only: true });
    let p = plan(&ed.mcl, &s).unwrap();
    assert!(p.placements.len() > 20);
    assert!(p.placements.iter().all(|q| (q.pos[0] / CELL) as usize % 32 >= 16), "only on texture 2");
    s.masks.texture = Some(TextureMask { textures: vec![2], only: false });
    let p = plan(&ed.mcl, &s).unwrap();
    assert!(p.placements.iter().all(|q| ((q.pos[0] / CELL) as usize % 32) < 16), "never on texture 2");
}

#[test]
fn npc_and_warp_clearance() {
    let m = tiny_mcl();
    // npc at (2500, 2500); warp rect (10, 10)-(12, 12)
    let mut s = base(Region::Rect { min: [0.0, 0.0], max: [5000.0, 5000.0] }, 4.0);
    s.masks.npc_clearance = 1200.0;
    s.masks.warp_clearance = 700.0;
    let p = plan(&m, &s).unwrap();
    assert!(p.placements.len() > 30);
    for q in &p.placements {
        assert!((q.pos[0] - 2500.0).hypot(q.pos[2] - 2500.0) >= 1200.0);
        assert!((q.pos[0] - 11.0).hypot(q.pos[2] - 11.0) >= 690.0);
    }
    assert!(p.rejected.iter().any(|r| r.0 == Reject::Npc && r.1 > 0) && p.rejected.iter().any(|r| r.0 == Reject::Warp && r.1 > 0));
}

#[test]
fn objects_stand_on_the_visual_ground_also_under_a_raised_step_layer() {
    let mut m = ramp_map();
    // a raised floor: step layer +300 over vertices 100..110 x 100..110
    for x in 100..110 {
        for z in 100..110 {
            m.height[x * H_DIM + z] += 300.0;
        }
    }
    let region = Region::Rect { min: [10200.0, 10200.0], max: [10800.0, 10800.0] };
    let mut s = base(region, 30.0);
    let p = plan(&m, &s).unwrap();
    assert_eq!(p.placements.len(), 0, "{}", p.summary());
    s.masks.skip_stepable = false;
    let p = plan(&m, &s).unwrap();
    assert!(p.placements.len() > 3);
    let sf = Surface::of(&m);
    for q in &p.placements {
        let world_y = q.pos[1] + client_height(&m, q.pos[0], q.pos[2]);
        assert!((world_y - sf.height(q.pos[0], q.pos[2])).abs() < 0.05, "{world_y}");
    }
}

#[test]
fn slope_alignment_is_limited_by_the_maximum_tilt() {
    let m = ramp_map();
    let sf = Surface::of(&m);
    let region = Region::Rect { min: [5000.0, 5000.0], max: [9000.0, 9000.0] };
    for (max, full) in [(90.0, true), (8.0, false)] {
        let mut it = item("rock");
        it.max_tilt = max;
        let s = Scatter::new(region.clone(), vec![it], 2.0, 5);
        let p = plan(&m, &s).unwrap();
        assert!(p.placements.len() > 10);
        for q in &p.placements {
            let up = rotate_vec(q.rot, [0.0, 1.0, 0.0]);
            let n = terrain_normal(&sf, q.pos[0], q.pos[2]);
            let tilt = (up[1] as f64).clamp(-1.0, 1.0).acos().to_degrees();
            if full {
                let d = (up[0] * n[0] + up[1] * n[1] + up[2] * n[2]).clamp(-1.0, 1.0).acos().to_degrees();
                assert!(d < 0.5, "not aligned: {d}");
            } else {
                assert!((tilt - 8.0).abs() < 0.2, "tilt {tilt}");
            }
        }
    }
    // upright by default
    let p = plan(&m, &base(region, 1.0)).unwrap();
    assert!(p.placements.iter().all(|q| (rotate_vec(q.rot, [0.0, 1.0, 0.0])[1] - 1.0).abs() < 1e-4));
}

#[test]
fn bottom_snap_lowers_a_floating_model() {
    let m = tiny_mcl();
    let mut it = item("lamp");
    it.bounds = Some(([-50.0, 80.0, -50.0], [50.0, 300.0, 50.0]));
    it.snap = Snap::Bottom;
    it.scale = [2.0, 2.0];
    let p = plan(&m, &Scatter::new(circle(12000.0, 12000.0, 500.0), vec![it], 4.0, 1)).unwrap();
    assert!(p.placements.len() > 2);
    // lowest point is 80 * 2 above the origin, so the origin sits 160 below the ground
    assert!(p.placements.iter().all(|q| (q.pos[1] + 160.0).abs() < 0.01), "{:?}", p.placements[0].pos);
}

#[test]
fn weights_are_approximately_respected() {
    let m = tiny_mcl();
    let items: Vec<PaletteItem> = [("a", 1.0), ("b", 3.0), ("c", 6.0)].iter().map(|(n, w)| PaletteItem { weight: *w, spacing: 20.0, ..item(n) }).collect();
    let s = Scatter::new(Region::Rect { min: [2000.0, 2000.0], max: [22000.0, 22000.0] }, items, 6.0, 11);
    let p = plan(&m, &s).unwrap();
    let n = p.placements.len() as f32;
    assert!(n > 1500.0, "{n}");
    for (i, w) in [0.1f32, 0.3, 0.6].iter().enumerate() {
        let share = p.placements.iter().filter(|q| q.item == i).count() as f32 / n;
        assert!((share - w).abs() < 0.05, "item {i}: {share} vs {w}");
    }
}

#[test]
fn clustering_makes_clumps() {
    let m = tiny_mcl();
    let region = Region::Rect { min: [2000.0, 2000.0], max: [22000.0, 22000.0] };
    let dispersion = |sc: &Scatter| {
        let p = plan(&m, sc).unwrap();
        let mut counts = std::collections::HashMap::<(i32, i32), f32>::new();
        for q in &p.placements {
            *counts.entry(((q.pos[0] / 500.0) as i32, (q.pos[2] / 500.0) as i32)).or_default() += 1.0;
        }
        let cells = (20000.0f32 / 500.0).powi(2);
        let mean = p.placements.len() as f32 / cells;
        let var = (0..cells as i32).map(|k| counts.get(&(4 + k % 40, 4 + k / 40)).copied().unwrap_or(0.0)).map(|c| (c - mean).powi(2)).sum::<f32>() / cells;
        (p.placements.len(), var / mean)
    };
    let mut s = Scatter::new(region, vec![PaletteItem { spacing: 60.0, ..item("rock") }], 2.0, 21);
    let (n0, d0) = dispersion(&s);
    s.cluster = Some(Cluster { spacing: 2500.0, radius: 350.0, seed: 99 });
    let (n1, d1) = dispersion(&s);
    assert!((n0 as f32 - n1 as f32).abs() < 0.03 * n0 as f32, "{n0} vs {n1}: same density");
    assert!(d1 > d0 * 2.5 && d0 < 1.6, "dispersion even {d0:.2} vs clumped {d1:.2}");
}

#[test]
fn nothing_is_placed_outside_the_map_or_the_region() {
    let m = tiny_mcl();
    // a circle over the south-west corner, and a rectangle sticking out of the map
    let mut s = base(circle(300.0, 300.0, 3000.0), 4.0);
    let p = plan(&m, &s).unwrap();
    assert!(p.placements.len() > 5);
    assert!(p.placements.iter().all(|q| q.pos[0] >= 0.0 && q.pos[2] >= 0.0 && (q.pos[0] - 300.0).hypot(q.pos[2] - 300.0) <= 3000.0));
    s.region = Region::Rect { min: [24000.0, 24000.0], max: [40000.0, 40000.0] };
    let p = plan(&m, &s).unwrap();
    assert!((p.area - 1600.0 * 1600.0).abs() < 0.02 * 1600.0 * 1600.0 && p.placements.iter().all(|q| q.pos[0] < WORLD && q.pos[2] < WORLD));
    s.region = Region::Rect { min: [-5000.0, -5000.0], max: [-100.0, -100.0] };
    assert_eq!(plan(&m, &s).unwrap().placements.len(), 0);
}

#[test]
fn polygon_cells_and_long_stroke_regions() {
    let m = tiny_mcl();
    let tri = Region::Polygon(vec![[5000.0, 5000.0], [15000.0, 5000.0], [5000.0, 15000.0]]);
    let p = plan(&m, &base(tri, 2.0)).unwrap();
    assert!((p.area - 5.0e7).abs() / 5.0e7 < 0.02, "{}", p.area);
    assert!(p.placements.iter().all(|q| q.pos[0] + q.pos[2] <= 20000.0 + 1.0 && q.pos[0] >= 5000.0 && q.pos[2] >= 5000.0));
    let cells = Region::Cells((100..110).flat_map(|x| (100..105).map(move |z| (x, z))).collect());
    let p = plan(&m, &base(cells, 20.0)).unwrap();
    assert!((p.area - 50.0 * CELL * CELL).abs() < 1.0);
    assert!(p.placements.iter().all(|q| (10000.0..11000.0).contains(&q.pos[0]) && (10000.0..10500.0).contains(&q.pos[2])));
    // a stroke of 60 points (raster path): area close to length * width
    let pts: Vec<[f32; 2]> = (0..60).map(|i| [3000.0 + i as f32 * 300.0, 12000.0]).collect();
    let len = 59.0 * 300.0;
    let p = plan(&m, &base(Region::Stroke { points: pts, radius: 400.0 }, 2.0)).unwrap();
    let expect = len * 800.0 + std::f32::consts::PI * 400.0 * 400.0;
    assert!((p.area - expect).abs() / expect < 0.04, "{} vs {}", p.area, expect);
    assert!(p.placements.iter().all(|q| (q.pos[2] - 12000.0).abs() <= 400.0 + 25.0));
}

#[test]
fn a_stroke_is_one_undo_step_and_undo_restores_the_map() {
    let mut ed = Editor::new(tiny_mcl());
    let before = ed.mcl.clone();
    let depth = ed.undo_depth().0;
    ed.begin_stroke();
    let mut s = base(circle(12000.0, 12000.0, 1200.0), 3.0);
    for k in 0..5 {
        s.region = circle(12000.0 + k as f32 * 400.0, 12000.0, 1200.0);
        s.seed = k;
        ed.scatter(&s).unwrap();
    }
    ed.end_stroke(true);
    assert_eq!(ed.undo_depth().0, depth + 1);
    assert!(ed.mcl.entities.len() > before.entities.len() + 10);
    assert_eq!(ed.mcl.stuffs.len(), before.stuffs.len() + 1, "the model enters the table once");
    ed.undo().unwrap();
    assert_eq!(ed.mcl.to_bytes("w.mcl"), before.to_bytes("w.mcl"));
}

#[test]
fn erase_removes_only_palette_models_unless_all() {
    let mut ed = Editor::new(tiny_mcl());
    let s = Scatter::new(circle(12000.0, 12000.0, 1500.0), vec![item("tree"), item("rock")], 4.0, 2);
    ed.scatter(&s).unwrap();
    // one foreign object inside the region
    ed.add_entity("Object\\test\\house.EBM", [12000.0, 0.0, 12000.0], [0.0, 0.0, 0.0, 1.0], [1.0; 3], None).unwrap();
    let total = ed.mcl.entities.len();
    let region = circle(12000.0, 12000.0, 1600.0);
    let depth = ed.undo_depth().0;
    let r = ed.scatter_erase(&region, Some(&["Object\\scatter\\tree.EBM".to_string()])).unwrap();
    assert!(r.changed > 3 && ed.mcl.entities.len() == total - r.changed);
    assert_eq!(ed.undo_depth().0, depth + 1);
    let tree = find_model(&ed.mcl, "object/scatter/tree.ebm").unwrap();
    assert!(ed.mcl.entities.iter().all(|e| e.stuff != tree));
    assert!(ed.mcl.entities.len() > 12 + 3, "the rocks and the house stay");
    ed.scatter_erase(&region, None).unwrap();
    assert_eq!(ed.mcl.entities.len(), 12, "all objects under the brush are gone, the rest stays");
    // a dry listing does not change anything
    assert!(erase_ids(&ed.mcl, &Region::Rect { min: [0.0, 0.0], max: [WORLD, WORLD] }, None).unwrap().len() == 12);
}

#[test]
fn bad_input_is_refused_with_a_reason() {
    let m = tiny_mcl();
    let mut s = base(circle(1000.0, 1000.0, 500.0), 1.0);
    s.palette.clear();
    assert!(plan(&m, &s).unwrap_err().0.contains("palette"));
    let mut it = PaletteItem::new("Object\\nowhere\\x.EBM");
    assert!(plan(&m, &Scatter::new(circle(1000.0, 1000.0, 500.0), vec![it.clone()], 1.0, 1)).unwrap_err().0.contains("not in the map"));
    it.bounds = Some(([0.0; 3], [1.0; 3]));
    it.scale = [0.0, 1.0];
    assert!(plan(&m, &Scatter::new(circle(1000.0, 1000.0, 500.0), vec![it], 1.0, 1)).is_err());
    assert!(plan(&m, &base(Region::Stroke { points: vec![[f32::NAN, 0.0]], radius: 100.0 }, 1.0)).is_err());
    assert!(plan(&m, &base(circle(1000.0, 1000.0, 500.0), -1.0)).is_err());
}

#[test]
fn bottom_snap_rests_the_lowest_point_on_a_slope_in_the_editor() {
    let mut ed = Editor::new(ramp_map());
    let mut it = item("lamp");
    it.bounds = Some(([-50.0, 80.0, -50.0], [50.0, 300.0, 50.0]));
    it.snap = Snap::Bottom;
    let mut s = Scatter::new(circle(12000.0, 12000.0, 600.0), vec![it], 3.0, 2);
    s.palette[0].scale = [1.0, 1.0];
    let (p, _) = ed.scatter(&s).unwrap();
    assert!(p.placements.len() > 2);
    let sf = Surface::of(&ed.mcl);
    for q in &p.placements {
        let world_y = q.pos[1] + client_height(&ed.mcl, q.pos[0], q.pos[2]);
        let g = sf.height(q.pos[0], q.pos[2]);
        assert!((world_y - (g - 80.0)).abs() < 0.5, "origin {world_y} vs ground {g} - 80");
    }
}
