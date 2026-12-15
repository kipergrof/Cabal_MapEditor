//! Recognition on synthetic maps with known answers (no game data).
use cabal_patterns::areas;
use cabal_patterns::cache::RefGrid;
use cabal_patterns::copyguard::{tcell, Index};
use cabal_patterns::extract::{MapData, N};
use cabal_patterns::merged::{merge, MergeInput};
use cabal_patterns::profile::analyse;
use cabal_patterns::score::score_map;
use cabal_patterns::synth;
use cabal_patterns::terrain::{self, Landform};
use cabal_patterns::walknet;

#[test]
fn landforms_of_a_known_terrain() {
    let (d, spots) = synth::landform_map();
    let t = terrain::grids(&d);
    for (name, (x, z)) in spots {
        let lf = t.landform[x * N + z];
        // majority over a 3x3 patch, so single-cell edge effects do not decide
        let mut votes = std::collections::BTreeMap::new();
        for a in x - 1..=x + 1 {
            for b in z - 1..=z + 1 {
                *votes.entry(t.landform[a * N + b]).or_insert(0) += 1;
            }
        }
        let major = votes.into_iter().max_by_key(|e| e.1).unwrap().0;
        assert_eq!(major.name(), name, "at ({x},{z}) centre cell {:?}", lf);
    }
    let p = terrain::profile(&d, &t);
    assert_eq!(p.kind, "relief");
    assert!(p.landforms[&Landform::Rim].share > 0.1);
}

#[test]
fn path_graph_of_four_rooms() {
    let d = synth::path_graph_map();
    let t = terrain::grids(&d);
    let w = walknet::grids(&d, &t);
    let p = walknet::profile(&d, &w);
    assert_eq!(p.open_areas, 4, "{p:?}");
    assert_eq!(p.links, 4, "{p:?}");
    assert_eq!(p.loops, 1, "{p:?}");
    assert_eq!(p.dead_ends, 1, "{p:?}");
    assert_eq!(p.components, 1);
    assert_eq!(p.corridor_width[1], 3.0, "{p:?}");
    assert!(p.choke_width[1] <= 3.0, "{p:?}");
}

#[test]
fn kit_is_found_and_trees_are_not() {
    let d = synth::kit_map(42);
    let a = analyse(d, None);
    let o = &a.profile.objects;
    let kit = o.kits.iter().find(|k| k.pieces.iter().any(|p| p.0 == "kit/torch.ebm")).expect("kit found");
    assert_eq!(kit.instances, 6, "{:?}", o.kits);
    assert_eq!(kit.pieces, vec![("kit/torch.ebm".to_string(), 1), ("kit/wall.ebm".to_string(), 2)]);
    assert!(o.relations.iter().any(|r| r.a == "kit/wall.ebm" && r.b == "kit/wall.ebm" && (r.yaw - 90.0).abs() < 1.0 || (r.yaw - 270.0).abs() < 1.0));
    assert!(!o.kits.iter().any(|k| k.pieces.iter().all(|p| p.0 == "nature/tree.ebm")), "random trees form no kit: {:?}", o.kits);
    // 18 kit pieces among 418 models
    assert!((o.in_kits - 18.0 / 418.0).abs() < 0.02, "{}", o.in_kits);
}

fn grid_of(d: &MapData) -> RefGrid {
    let t = terrain::grids(d);
    RefGrid { walk: d.walk.clone(), hc: t.hc }
}

#[test]
fn copy_guard_finds_a_turned_copy_only() {
    let a = synth::noise_map(5);
    let b = synth::noise_map(6);
    let ga = grid_of(&a);
    // paste a 48x48 area of map a into map b, turned (transform 3 = swap + mirror x)
    let mut c = b.clone();
    let (sx, sz) = (100usize, 40usize);
    let k = 3u8;
    let mut pasted = Vec::new();
    for x in sx..sx + 48 {
        for z in sz..sz + 48 {
            let (tx, tz) = tcell(x, z, k);
            c.walk[tx * N + tz] = a.walk[x * N + z];
            pasted.push((tx, tz));
        }
    }
    let ix = Index::build(vec![("a".into(), ga), ("b".into(), grid_of(&b))]);
    let gc = grid_of(&c);
    let hits = ix.check(&gc.walk, &gc.hc, &["b"]);
    assert!(!hits.is_empty(), "copy not found");
    let h = &hits[0];
    assert_eq!(h.map, "a");
    let (x0, z0) = (pasted.iter().map(|p| p.0).min().unwrap(), pasted.iter().map(|p| p.1).min().unwrap());
    assert!((h.rect[0] as i32 - x0 as i32).abs() <= 8 && (h.rect[1] as i32 - z0 as i32).abs() <= 8, "{h:?} vs {x0},{z0}");
    assert!(h.walk_agree >= 0.95);
    // unrelated maps: nothing
    let e = grid_of(&synth::noise_map(9));
    assert!(ix.check(&e.walk, &e.hc, &[]).is_empty());
}

#[test]
fn score_tells_noise_maps_from_a_room_map() {
    let learn: Vec<_> = (0..6).map(|s| {
        let a = analyse(synth::noise_map(100 + s), None);
        cabal_patterns::cache::CacheEntry { schema: cabal_patterns::profile::SCHEMA.into(), profile: a.profile, windows: a.windows }
    }).collect();
    let m = merge(&MergeInput { entries: &learn, grids: vec![None; learn.len()], exclude: &[], templates: true });
    assert_eq!(m.maps.len(), 6);
    assert!(!m.groups.is_empty());
    let same = score_map(&analyse(synth::noise_map(200), None).profile, &m);
    let other = score_map(&analyse(synth::path_graph_map(), None).profile, &m);
    assert!(same.overall > other.overall + 20, "{} vs {}", same.overall, other.overall);
    assert!(other.findings.iter().any(|f| f.aspect == "terrain"), "{:?}", other.findings);
}

#[test]
fn area_features_ignore_rotation() {
    let d = synth::noise_map(3);
    let a = analyse(d.clone(), None);
    let mut r = d.clone();
    // turn the whole map by a half turn
    for x in 0..N {
        for z in 0..N {
            r.walk[(N - 1 - x) * N + (N - 1 - z)] = d.walk[x * N + z];
        }
    }
    for x in 0..=N {
        for z in 0..=N {
            r.h[(N - x) * (N + 1) + (N - z)] = d.h[x * (N + 1) + z];
        }
    }
    r.objs.clear();
    let mut d2 = d.clone();
    d2.objs.clear();
    let (a1, b1) = (analyse(d2, None), analyse(r, None));
    let f1 = cabal_patterns::api::area_features(&a1, [40, 40, 71, 71]);
    let f2 = cabal_patterns::api::area_features(&b1, [N - 72, N - 72, N - 41, N - 41]);
    for k in 0..areas::NF {
        assert!((f1[k] - f2[k]).abs() < 0.05 + 0.05 * f1[k].abs(), "{} {} vs {}", areas::FEATURES[k], f1[k], f2[k]);
    }
    let _ = a;
}
