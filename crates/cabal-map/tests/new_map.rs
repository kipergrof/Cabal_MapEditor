mod common;
use cabal_map::edit::*;
use cabal_map::mcl::*;
use cabal_map::new_map::{Donor, NewMapOptions};
use cabal_map::render::{render_view, ViewOptions};
use cabal_map::terrain_mesh::{paint_detail, build_blocks, compare_blocks, extract_layers};
use cabal_map::texture_src::TextureSource;
use cabal_map::validate::{validate, Severity};
use cabal_map::{testdata, Tmap};

fn errors(m: &Mcl) -> Vec<String> {
    validate(m, None, None).into_iter().filter(|i| i.severity == Severity::Error).map(|i| i.message).collect()
}

fn two_texture_map() -> Mcl {
    Mcl::new_empty(&NewMapOptions {
        height: 100.0,
        textures: vec![TextureSource::Dds(testdata::dds_dxt1(128, 128, [60, 120, 60])), TextureSource::Dds(testdata::dds_dxt1(128, 128, [160, 140, 90]))],
        ..Default::default()
    })
    .unwrap()
}

#[test]
fn edit_tools_work_on_a_new_map_and_it_saves_byte_exact() {
    let mut e = Editor::new(two_texture_map());
    assert!(errors(&e.mcl).is_empty());
    e.set_height(Rect::new(20, 20, 40, 40), HeightOp::Delta(50.0)).unwrap();
    e.flatten(Rect::new(10, 10, 12, 12), FlattenTarget::Value(130.0)).unwrap();
    e.smooth(Rect::new(18, 18, 42, 42), 2).unwrap();
    e.set_blocked(Rect::new(0, 0, 3, 3), true).unwrap();
    e.paint_colormap(Rect::new(50, 50, 60, 60), [200, 50, 50], 0.5).unwrap();
    e.set_face_texture(Rect::new(100, 100, 140, 120), 2, Layer::Base).unwrap();
    // the editor's brush only retextures existing faces: a new map has no detail faces until paint_detail adds them
    assert_eq!(e.set_face_texture(Rect::new(110, 105, 120, 110), 1, Layer::Detail).unwrap().changed, 0);
    let n = paint_detail(&mut e.mcl, Rect::new(110, 105, 120, 110), 1, 128);
    assert_eq!(n, 11 * 6);
    assert!(e.mcl.blocks[3 * 8 + 3].mesh1.exists() && e.mcl.blocks[3 * 8 + 3].mesh1.pct);
    assert_eq!(e.set_face_texture(Rect::new(110, 105, 120, 110), 2, Layer::Detail).unwrap().changed, 11 * 6 * 2);
    let stuffs_before = e.mcl.stuffs.len();
    e.add_entity("Object\\test\\a.EBM", [5000.0, 10.0, 5000.0], [0.0, 0.0, 0.0, 1.0], [1.0; 3], Some(([-50.0, 0.0, -50.0], [50.0, 100.0, 50.0]))).unwrap();
    assert_eq!((e.mcl.stuffs.len(), e.mcl.entities.len()), (stuffs_before + 1, 1));
    assert!(errors(&e.mcl).is_empty(), "{:?}", errors(&e.mcl));
    let tex = e.list_textures();
    assert!(tex[2].base_faces > 0 && tex[1].base_faces > tex[2].base_faces);

    let out = common::tmp("new_map_edited.mcl");
    e.mcl.save(&out).unwrap();
    let raw = std::fs::read(&out).unwrap();
    let re = Mcl::parse(&raw).unwrap();
    assert!(re.serialize() == raw && re.to_bytes("new_map_edited.mcl") == raw);
    assert_eq!(re.entities.len(), 1);
    assert!(errors(&re).is_empty());
    // the Y of mesh vertices follows the height grid
    let (bx, bz, lx, lz) = (0usize, 0usize, 20usize, 20usize);
    let m = &re.blocks[bx * 8 + bz].mesh2;
    let y = (0..m.num_verts()).map(|i| m.vert_pos(i)).find(|p| p[0] == lx as f32 * CELL && p[2] == lz as f32 * CELL).unwrap()[1];
    assert_eq!(y, re.hget(lx, lz));
}

#[test]
fn render_and_validate_with_tmap() {
    let m = two_texture_map();
    let v = render_view(&m, Rect::new(0, 0, 255, 255), &ViewOptions::default()).unwrap();
    assert!(v.width > 0);
    let t = Tmap::new_empty(&m.attr);
    assert!(validate(&m, Some(&t), None).iter().all(|i| i.severity != Severity::Error));
    assert!(t.diff_blocked(&m.attr).is_empty());
}

#[test]
fn new_tmap_layout_and_blocked_bits() {
    let mut attr = vec![0u32; 65536];
    attr[100 * 256 + 7] = 1;
    attr[255 * 256 + 255] = 0x07;
    let t = Tmap::new_empty(&attr);
    assert_eq!(t.bytes().len(), cabal_map::tmap::SIZE);
    assert!(t.is_blocked(100, 7) && t.is_blocked(255, 255) && !t.is_blocked(0, 0));
    assert_eq!(t.dword(100, 7), 0x0100_0010);
    assert_eq!(t.dword(255, 255), 0x0700_0030);
    assert_eq!(t.dword(1, 1), 0);
    let r = |o: usize| i32::from_le_bytes(t.bytes()[o..o + 4].try_into().unwrap());
    const REC: usize = 24 + 5832 + 1024;
    // tile 17 = (tx 1, ty 1): full neighbourhood of 9 tiles, left column of 3, NW corner of 5
    let b = 8 + 17 * REC;
    assert_eq!((r(b + 8), r(b + 12)), (1, 1));
    let list = |k: usize| -> Vec<i32> {
        let o = b + 24 + k * 648;
        (0..r(o) as usize).map(|i| r(o + 4 + 4 * i)).collect()
    };
    assert_eq!(list(0), vec![0, 1, 2, 16, 17, 18, 32, 33, 34]);
    assert_eq!(list(1), vec![0, 16, 32]);
    assert_eq!(list(5), vec![0, 1, 2, 16, 32]);
    assert_eq!(r(b + 24 + 648 - 4), 9);
    // corner tile 0 has no west/north neighbours
    let b0 = 8;
    assert_eq!(r(b0 + 24), 4);
    assert_eq!(r(b0 + 24 + 648), 0);
    // reload through the parser, and it re-syncs cleanly
    let mut t2 = Tmap::from_bytes(t.bytes().to_vec()).unwrap();
    assert_eq!(t2.sync_from_attr(&attr), 0);
}

#[test]
fn real_tmap_layout_matches_when_a_sample_is_given() {
    // CABAL_TMAP_DIR: folder with worldN-tmap.bin files (server data); only tile headers and neighbour lists are compared
    let Some(dir) = std::env::var_os("CABAL_TMAP_DIR").map(std::path::PathBuf::from).filter(|d| d.is_dir()) else {
        eprintln!("skipped: set CABAL_TMAP_DIR (tmap layout)");
        return;
    };
    let ours = Tmap::new_empty(&vec![0u32; 65536]);
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if !p.file_name().unwrap().to_string_lossy().ends_with("-tmap.bin") {
            continue;
        }
        let real = std::fs::read(&p).unwrap();
        const REC: usize = 24 + 5832 + 1024;
        assert_eq!(real[..8], ours.bytes()[..8]);
        for i in 0..256 {
            let o = 8 + i * REC;
            assert!(real[o..o + 24 + 5832] == ours.bytes()[o..o + 24 + 5832], "{} tile {}", p.display(), i);
        }
        n += 1;
    }
    eprintln!("{n} real tmaps: headers and lists identical");
}

/// Regenerating the terrain meshes from their own tile layers reproduces every real map except for vertex/face order.
#[test]
fn mesh_regeneration_matches_real_maps() {
    let Some(dir) = common::map_dir() else { return testdata::skipped("terrain mesh regeneration") };
    let (mut maps, mut blocks, mut sem, mut bounds) = (0, 0, 0, 0);
    let mut files: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().map_or(false, |x| x == "mcl")).collect();
    files.sort();
    for p in files {
        let m = Mcl::load(&p).unwrap();
        let ex = extract_layers(&m);
        assert!(ex.problems.is_empty(), "{}: {:?}", p.display(), ex.problems);
        let gen = build_blocks(&ex.layers, &ex.heights, (m.index_x, m.index_z));
        let (mut s, mut b, mut x) = (0, 0, 0);
        for (o, g) in m.blocks.iter().zip(&gen) {
            let c = compare_blocks(o, g);
            s += c.semantic() as usize;
            b += c.bounds as usize;
            x += c.exact as usize;
        }
        eprintln!("{:<28} semantic {s}/64  bounds {b}/64  byte-identical {x}/64", p.file_name().unwrap().to_string_lossy());
        assert_eq!(s, 64, "{}", p.display());
        maps += 1;
        blocks += 64;
        sem += s;
        bounds += b;
    }
    eprintln!("{maps} maps: semantic {sem}/{blocks}, bounds {bounds}/{blocks}");
    assert!(bounds * 100 >= blocks * 99);
}

/// A new map that borrows the textures and environment of a real map.
#[test]
fn donor_textures_from_a_real_map() {
    let Some(p) = common::map_file(1).or_else(|| common::map_file(13)) else { return testdata::skipped("donor texture path") };
    let donor = Mcl::load(&p).unwrap();
    let ids: Vec<usize> = donor.textures.iter().enumerate().filter(|(_, t)| !t.is_empty()).map(|(i, _)| i).take(3).collect();
    let m = Mcl::new_empty(&NewMapOptions { donor: Some(Donor { map: &donor, textures: Some(ids.clone()), environment: true }), ..Default::default() }).unwrap();
    assert_eq!(m.textures.len(), 1 + ids.len());
    assert_eq!(m.textures[1], donor.textures[ids[0]]);
    assert_eq!(m.header.light, donor.header.light);
    assert!(errors(&m).is_empty());
    let raw = m.to_bytes("world_98.mcl");
    assert!(Mcl::parse(&raw).unwrap().serialize() == raw);
    // the whole-table form keeps the donor's texture ids
    let whole = Mcl::new_empty(&NewMapOptions { donor: Some(Donor { map: &donor, textures: None, environment: false }), base_texture: Some(ids[1]), ..Default::default() }).unwrap();
    assert_eq!(whole.textures, donor.textures);
    assert_eq!(whole.blocks[9].mesh2.tex_index, vec![ids[1] as i32]);
}
