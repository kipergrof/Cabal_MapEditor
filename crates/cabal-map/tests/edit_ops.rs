mod common;
use cabal_map::edit::*;
use cabal_map::mcl::*;
use cabal_map::validate::{validate, Severity};

fn ed() -> Option<Editor> {
    Some(common::editor())
}

fn no_errors(e: &Editor) {
    let errs: Vec<_> = validate(&e.mcl, None, None).into_iter().filter(|i| i.severity == Severity::Error).collect();
    assert!(errs.is_empty(), "{:?}", errs);
}

#[test]
fn blocked_roundtrip_through_file() {
    let Some(mut e) = ed() else { return };
    let r = Rect::new(10, 10, 14, 12);
    e.set_blocked(r, true).unwrap();
    assert!(e.get_attr(r).unwrap().iter().flatten().all(|a| a & 1 == 1));
    e.set_blocked(r, false).unwrap();
    assert!(e.get_attr(r).unwrap().iter().flatten().all(|a| a & 1 == 0));
    let out = common::tmp("blocked.mcl");
    e.mcl.save(&out).unwrap();
    let re = Mcl::load(&out).unwrap();
    assert_eq!(re.aget(12, 11) & 1, 0);
    assert!(e.set_blocked(Rect::new(0, 0, 300, 5), true).is_err());
}

#[test]
fn heights_keep_mesh_vertices_in_sync() {
    let Some(mut e) = ed() else { return };
    let r = Rect::new(40, 40, 45, 45);
    e.set_height(r, HeightOp::Set(123.5)).unwrap();
    assert_eq!(e.mcl.hget(40, 40), 123.5);
    assert_eq!(e.mcl.hget(46, 46), 123.5);
    assert_ne!(e.mcl.hget(47, 47), 123.5);
    // every mesh vertex on a changed grid point carries the new Y
    let mut seen = 0;
    for b in &e.mcl.blocks {
        for m in [&b.mesh1, &b.mesh2] {
            for i in 0..m.num_verts() {
                let p = m.vert_pos(i);
                if (p[0] - 4500.0).abs() < 0.01 && (p[2] - 4500.0).abs() < 0.01 {
                    assert_eq!(p[1], 123.5);
                    seen += 1;
                }
            }
        }
    }
    assert!(seen > 0, "no mesh vertex at the grid point");
    e.set_height(r, HeightOp::Delta(-3.5)).unwrap();
    assert_eq!(e.mcl.hget(43, 43), 120.0);
    e.flatten(r, FlattenTarget::Average).unwrap();
    e.smooth(r, 2).unwrap();
    no_errors(&e);
    e.undo().unwrap();
    e.undo().unwrap();
    assert_eq!(e.mcl.hget(43, 43), 120.0);
}

#[test]
fn entity_ops_keep_counts_consistent() {
    let Some(mut e) = ed() else { return };
    let n = e.mcl.entities.len();
    let p0 = e.mcl.entities[5].pos;
    e.move_entity(5, MoveOp::Delta([100.0, 0.0, -100.0])).unwrap();
    assert_eq!(e.mcl.entities[5].pos[0], p0[0] + 100.0);
    e.move_entity(5, MoveOp::To([1000.0, 5.0, 1000.0])).unwrap();
    assert!(e.move_entity(5, MoveOp::To([-1.0, 0.0, 0.0])).is_err());
    e.rotate_entity(5, 90.0, 0.0, 0.0, true).unwrap();
    let q = e.mcl.entities[5].rot;
    assert!((q[1] - 0.70710677).abs() < 1e-5 && (q[3] - 0.70710677).abs() < 1e-5);
    e.scale_entity(5, [2.0, 2.0, 2.0], false).unwrap();
    e.clone_entity(5, [200.0, 0.0, 0.0]).unwrap();
    assert_eq!(e.mcl.entities.len(), n + 1);
    e.delete_entity(n).unwrap();
    assert_eq!(e.mcl.entities.len(), n);
    let model = e.mcl.stuff_name(e.mcl.entities[0].stuff);
    let ns = e.mcl.stuffs.len();
    e.add_entity(&model, [500.0, 0.0, 500.0], [0.0, 0.0, 0.0, 1.0], [1.0; 3], None).unwrap();
    assert_eq!(e.mcl.stuffs.len(), ns, "existing model must reuse its stuff entry");
    assert!(e.add_entity("nope\\none.ebm", [500.0, 0.0, 500.0], [0.0, 0.0, 0.0, 1.0], [1.0; 3], None).is_err());
    e.add_entity("Object\\nope\\one.ebm", [500.0, 0.0, 500.0], [0.0, 0.0, 0.0, 1.0], [1.0; 3], Some(([-1.0; 3], [1.0; 3]))).unwrap();
    assert_eq!(e.mcl.stuffs.len(), ns + 1);
    assert_eq!(e.mcl.entities.last().unwrap().stuff as usize, ns);
    no_errors(&e);
    let out = common::tmp("ents.mcl");
    e.mcl.save(&out).unwrap();
    let re = Mcl::load(&out).unwrap();
    assert_eq!(re.entities.len(), n + 2);
    assert_eq!(re.entities[5].pos, [1000.0, 5.0, 1000.0]);
    let d = e.diff();
    assert_eq!(d.entities_after, n + 2);
    assert_eq!(d.stuffs_added, 1);
    let l = e.list_entities(&EntityFilter { name: Some("nope".into()), ..Default::default() }).unwrap();
    assert_eq!(l.total, 1);
}

#[test]
fn texture_and_colour_ops() {
    let Some(mut e) = ed() else { return };
    let tex = e.list_textures();
    assert_eq!(tex.len(), e.mcl.textures.len());
    let r = Rect::new(64, 64, 70, 70);
    let used = e.mcl.blocks[2 * 8 + 2].mesh2.face_attr[0];
    let other = tex.iter().find(|t| t.id as u32 != used && t.bytes > 128).unwrap().id as u32;
    let rep = e.set_face_texture(r, other, Layer::Both).unwrap();
    assert!(rep.changed > 0);
    assert!(e.set_face_texture(r, 9999, Layer::Both).is_err());
    no_errors(&e);
    let before = e.mcl.color_maps.clone();
    e.paint_colormap(r, [255, 0, 0], 1.0).unwrap();
    let img = e.read_colormap(r).unwrap();
    let mean_r = img.rgb.chunks(3).map(|p| p[0] as u32).sum::<u32>() / (img.rgb.len() / 3) as u32;
    let mean_g = img.rgb.chunks(3).map(|p| p[1] as u32).sum::<u32>() / (img.rgb.len() / 3) as u32;
    assert!(mean_r > 200 && mean_g < 40, "{} {}", mean_r, mean_g);
    // only block 18 (cells 64..95) may differ, and only inside the painted 4x4 blocks
    let changed: Vec<usize> = (0..64).filter(|&j| before[j] != e.mcl.color_maps[j]).collect();
    assert_eq!(changed, vec![18]);
    e.copy_colormap(Rect::new(64, 64, 66, 66), 80, 80, 1.0).unwrap();
    let a = e.read_colormap(Rect::new(80, 80, 82, 82)).unwrap();
    let b = e.read_colormap(Rect::new(64, 64, 66, 66)).unwrap();
    let err: i64 = a.rgb.iter().zip(b.rgb.iter()).map(|(x, y)| (*x as i64 - *y as i64).abs()).sum::<i64>() / a.rgb.len() as i64;
    assert!(err <= 3, "copy error {}", err);
    let d = e.diff();
    assert!(d.faces_retextured > 0 && !d.colour_blocks.is_empty());
}

#[test]
fn undo_redo_restore_exact_bytes() {
    let Some(mut e) = ed() else { return };
    let raw = e.mcl.serialize();
    e.set_blocked(Rect::new(1, 1, 3, 3), true).unwrap();
    e.delete_entity(0).unwrap();
    assert!(e.diff().entities_removed.len() == 1);
    e.undo().unwrap();
    e.undo().unwrap();
    assert!(e.mcl.serialize() == raw);
    assert!(e.diff().is_empty());
    e.redo().unwrap();
    assert!(e.mcl.attr[1 * 256 + 1] & 1 == 1);
    assert!(e.undo().is_ok() && e.undo().is_err());
}

#[test]
fn render_outputs_are_pngs() {
    let Some(e) = ed() else { return };
    let o = cabal_map::render::ViewOptions { size: 256, ..Default::default() }.with_overlays("blocked,grid,entities,npcs,warps").unwrap();
    let v = cabal_map::render::render_view(&e.mcl, Rect::block(18).unwrap(), &o).unwrap();
    assert_eq!(&v.png[1..4], b"PNG");
    assert_eq!(v.width, 256);
    let (h, lo, hi) = cabal_map::render::render_heightmap(&e.mcl, Rect::new(0, 0, 255, 255), 128).unwrap();
    assert!(!h.is_empty() && hi >= lo);
    assert!(!cabal_map::render::render_attr(&e.mcl, Rect::new(0, 0, 255, 255), 128).unwrap().is_empty());
}

#[test]
fn validate_flags_changes_in_client_block() {
    let Some(mut e) = ed() else { return };
    let orig = e.mcl.serialize();
    assert!(!validate(&e.mcl, None, Some(&orig)).iter().any(|i| i.message.contains("regenerate")));
    e.mcl.env_objects.push(EnvObject { name: b"x".to_vec(), min_time: 0.0, max_time: 1.0, frequency: 1, auto_intensity: 0 });
    assert!(validate(&e.mcl, None, Some(&orig)).iter().any(|i| i.severity == Severity::Warning && i.message.contains("regenerate")));
}

#[test]
fn bulk_ops_clear_prune_grid_image() {
    let Some(mut e) = ed() else { return };
    // grid: heights + attr in one call, mesh vertices follow
    let r = Rect::new(40, 40, 43, 42);
    let (w, h) = (r.width(), r.height());
    let hs: Vec<f32> = (0..(w + 1) * (h + 1)).map(|i| 10.0 + i as f32).collect();
    let at: Vec<u32> = (0..w * h).map(|i| if i % 2 == 0 { 1 } else { 0 }).collect();
    e.set_grid(r, Some(&hs), Some(&at)).unwrap();
    assert_eq!(e.mcl.hget(40, 40), 10.0);
    assert_eq!(e.mcl.hget(41, 40), 10.0 + (h + 1) as f32);
    assert_eq!(e.mcl.aget(40, 40), 1);
    assert_eq!(e.mcl.aget(40, 41), 0);
    assert!(e.set_grid(r, Some(&hs[1..]), None).is_err());
    assert!(e.set_grid(r, None, Some(&at[1..])).is_err());
    no_errors(&e);

    // colour image
    let (pw, ph) = (w * 8, h * 8);
    let px: Vec<u8> = (0..pw * ph).flat_map(|_| [200u8, 20, 20, 255]).collect();
    e.paint_image(r, &px, 1.0).unwrap();
    let c = e.read_colormap(r).unwrap();
    assert!(c.get(4, 4)[0] > 150 && c.get(4, 4)[1] < 80);
    assert!(e.paint_image(r, &px[4..], 1.0).is_err());

    // batch add is all-or-nothing and one undo step
    let model = e.mcl.stuff_name(e.mcl.entities[0].stuff);
    let n = e.mcl.entities.len();
    let item = |m: &str, x: f32| NewEntity { model: m.to_string(), pos: [x, 0.0, 500.0], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], bounds: Some(([-1.0; 3], [1.0; 3])) };
    let depth = e.undo_depth().0;
    e.add_entities(&[item(&model, 500.0), item("Object\\nope\\two.ebm", 600.0), item("Object\\nope\\two.ebm", 700.0)]).unwrap();
    assert_eq!(e.mcl.entities.len(), n + 3);
    assert_eq!(e.undo_depth().0, depth + 1);
    assert_eq!(e.mcl.stuffs.iter().filter(|s| decode_cp949(&s.name).to_lowercase().contains("two.ebm")).count(), 1);
    let before = e.mcl.entities.len();
    assert!(e.add_entities(&[item(&model, 500.0), item("x", f32::NAN)]).is_err());
    assert_eq!(e.mcl.entities.len(), before);
    assert_eq!(e.undo_depth().0, depth + 1);

    // clear + prune
    assert!(e.clear(&["bogus"]).is_err());
    e.clear(&["entities", "npcs", "stepables", "warps", "mobs", "sounds"]).unwrap();
    assert!(e.mcl.entities.is_empty() && e.mcl.npcs.is_empty() && e.mcl.stepables.is_empty() && e.mcl.warps.is_empty() && e.mcl.mobs.is_empty());
    assert!(e.mcl.sound_map.iter().all(|b| *b == 0) && e.mcl.ambience_sets.is_empty());
    e.add_entities(&[item("Object\\nope\\two.ebm", 700.0)]).unwrap();
    let kept = e.mcl.entities[0].stuff;
    e.prune_models().unwrap();
    assert_eq!(e.mcl.stuffs.len(), 1);
    assert_eq!(e.mcl.entities[0].stuff, 0);
    assert!(kept >= 0);
    no_errors(&e);
    let out = common::tmp("bulk.mcl");
    e.mcl.save(&out).unwrap();
    let re = Mcl::load(&out).unwrap();
    assert_eq!(re.entities.len(), 1);
}
