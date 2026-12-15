//! Synthetic-map tests (no game files) and data tests that skip without `CABAL_DATA`.
use cabal_map::mcl::{Mcl, BLOCKS};
use cabal_map::testdata::{dds_dxt1, tiny_mcl};
use cabal_minimap::dds::{self, Format};
use cabal_minimap::layout::Layout;
use cabal_minimap::raster::{self, RenderOptions};
use cabal_minimap::{calibrate, export, ExportOptions, Preset};

fn tmp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("cabal_minimap_{}_{}", name, std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Marks block (bx, bz) with a strong red colour map so it stands out after the add-signed combine.
fn marked(bx: usize, bz: usize) -> Mcl {
    let mut m = tiny_mcl();
    m.color_maps[bx * 8 + bz] = dds_dxt1(256, 256, [255, 0, 0]);
    m
}

fn is_red(p: [u8; 4]) -> bool {
    p[0] > 180 && p[1] < 100 && p[2] < 100
}

fn plain(world: u32) -> ExportOptions {
    let mut o = ExportOptions::new(world);
    o.preset = Preset::Plain;
    o.objects = false;
    o
}

#[test]
fn export_writes_client_named_dxt3_file_with_mips() {
    let dir = tmp("name");
    let r = export::export(&tiny_mcl(), &ExportOptions { objects: false, ..ExportOptions::new(22) }, &dir).unwrap();
    let p = dir.join("UI").join("Map").join("22_Max.dds");
    assert_eq!(r.dds_path.as_deref(), Some(p.as_path()));
    let bytes = std::fs::read(&p).unwrap();
    let i = dds::info(&bytes).unwrap();
    assert_eq!((i.w, i.h, i.mips, i.format.as_str()), (512, 512, 10, "DXT3"));
    // 512x512 DXT3 with 10 mips is exactly 349680 bytes in the client's own files
    assert_eq!(bytes.len(), 349_680);
    assert!(dir.join("UI/Map/22_Max.preview.png").is_file());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn headers_match_the_client_files() {
    let img = cabal_minimap::Canvas::new(512, 512);
    let u = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    // the client's own 512x512 DXT3 minimaps: flags 0xa1007, linear size 0x40000, 10 mips, caps 0x401008
    let d = dds::encode(&img, Format::Dxt3, true);
    assert_eq!(&d[0..4], b"DDS ");
    assert_eq!((u(&d, 4), u(&d, 8), u(&d, 12), u(&d, 16), u(&d, 20), u(&d, 28)), (124, 0xa1007, 512, 512, 0x40000, 10));
    assert_eq!((u(&d, 76), u(&d, 80), &d[84..88], u(&d, 108)), (32, 4, &b"DXT3"[..], 0x401008));
    assert_eq!(d.len(), 349_680);
    // plain ARGB: flags 0x81007, masks A8R8G8B8, caps TEXTURE, no mips
    let a = dds::encode(&img, Format::Argb8888, false);
    assert_eq!((u(&a, 8), u(&a, 20), u(&a, 28), u(&a, 80), u(&a, 88)), (0x81007, 0x100000, 0, 0x41, 32));
    assert_eq!((u(&a, 92), u(&a, 96), u(&a, 100), u(&a, 104), u(&a, 108)), (0xff0000, 0xff00, 0xff, 0xff00_0000, 0x1000));
    assert_eq!(a.len(), 1_048_704);
    assert_eq!(dds::encode(&img, Format::Dxt1, true).len(), 174_904);
}

#[test]
fn dds_round_trips_through_the_decoder() {
    let mut o = plain(3);
    o.mips = true;
    let (img, _) = export::render_image(&marked(7, 7), &o);
    for f in [Format::Dxt3, Format::Argb8888] {
        let back = dds::decode(&dds::encode(&img, f, true)).unwrap();
        assert_eq!((back.w, back.h), (img.w, img.h));
        let (mut err, mut n) = (0u64, 0u64);
        for (a, b) in img.rgba.chunks_exact(4).zip(back.rgba.chunks_exact(4)) {
            if a[3] > 0 {
                err += (0..3).map(|k| (a[k] as i32 - b[k] as i32).unsigned_abs() as u64).sum::<u64>();
                n += 3;
            }
        }
        assert!((err as f64 / n as f64) < if f == Format::Argb8888 { 0.01 } else { 12.0 }, "{f:?}");
        // alpha survives (4-bit alpha for DXT3)
        let (a0, b0) = (img.get(0, 0)[3], back.get(0, 0)[3]);
        assert_eq!(a0, b0);
    }
}

/// +X is right, +Z is up: the red corner block must land in the matching corner of the drawn map.
#[test]
fn orientation_north_up_east_right() {
    let l = Layout::client(512);
    let s = l.px_to_cell(0.0, 0.0);
    assert!(s[0] < 0.0 && s[1] > 256.0, "top-left of the canvas is outside the map");
    for (bx, bz, right, top) in [(7, 7, true, true), (7, 0, true, false), (0, 7, false, true), (0, 0, false, false)] {
        let (img, _) = export::render_image(&marked(bx, bz), &plain(1));
        let (x0, x1) = (l.origin[0], l.origin[0] + l.map_px);
        let (y0, y1) = (l.origin[1], l.origin[1] + l.map_px);
        let (px, py) = (if right { x1 - 8.0 } else { x0 + 8.0 }, if top { y0 + 8.0 } else { y1 - 8.0 });
        assert!(is_red(img.get(px as usize, py as usize)), "block ({bx},{bz}) expected at right={right} top={top}");
        // the opposite corner is not red
        let (qx, qy) = (if right { x0 + 8.0 } else { x1 - 8.0 }, if top { y1 - 8.0 } else { y0 + 8.0 });
        assert!(!is_red(img.get(qx as usize, qy as usize)));
    }
}

#[test]
fn margin_is_transparent_and_map_is_opaque() {
    let (img, _) = export::render_image(&tiny_mcl(), &plain(1));
    assert_eq!(img.get(2, 2)[3], 0);
    assert_eq!(img.get(511, 511)[3], 0);
    assert_eq!(img.get(256, 256)[3], 255);
}

#[test]
fn sizes_scale_the_layout() {
    let mut o = plain(1);
    o.size = 1024;
    let (img, _) = export::render_image(&tiny_mcl(), &o);
    assert_eq!((img.w, img.h), (1024, 1024));
    assert_eq!(img.get(10, 10)[3], 0);
    assert_eq!(img.get(512, 512)[3], 255);
}

#[test]
fn objects_are_drawn_from_the_data_folder() {
    let dir = tmp("obj");
    let obj = dir.join("Object").join("Object").join("test");
    std::fs::create_dir_all(&obj).unwrap();
    std::fs::write(obj.join("house.EBM"), cabal_ebm::testdata::tiny_ebm(0x3F0)).unwrap();
    let mut m = tiny_mcl();
    // the test quad stands in the XY plane: lay it flat (90 degrees about X) so the top-down view sees it
    let h = std::f32::consts::FRAC_1_SQRT_2;
    m.entities[0].rot = [h, 0.0, 0.0, h];
    let names: Vec<String> = m.stuffs.iter().map(|s| cabal_map::mcl::decode_cp949(&s.name)).collect();
    let models = cabal_minimap::models::DirModels::load(&dir, &names, 2);
    assert_eq!(models.loaded(), 1, "only house.EBM exists");
    let r = raster::render(&m, Some(&models), &RenderOptions { ppc: 4, ..Default::default() });
    assert!(r.objects_drawn > 0);
    let plain_r = raster::render(&m, None, &RenderOptions { ppc: 4, ..Default::default() });
    // entity 0 sits at (500, 800) world units = cell (5, 8): the flat 100x100 quad covers 4x4 px there
    let (x, y) = (5 * 4 + 2, 8 * 4 + 2);
    let (a, b) = (r.image.get(x, y), plain_r.image.get(x, y));
    assert_ne!(a, b, "the object pixel differs from the bare ground");
    assert!(a[0] > a[1] && a[0] > a[2], "tiny_ebm's quad is red: {a:?}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn footprint_covers_every_cell_of_the_synthetic_map() {
    let r = raster::render(&tiny_mcl(), None, &RenderOptions { ppc: 1, ..Default::default() });
    assert_eq!(r.footprint.len(), 256 * 256);
    assert_eq!(r.footprint.iter().filter(|b| **b).count(), 256 * 256);
    let _ = BLOCKS;
}

// ---- data tests (skipped without CABAL_DATA) --------------------------------------------------------------------------

fn data_dir() -> Option<std::path::PathBuf> {
    let d = cabal_map::testdata::data_dir();
    if d.is_none() {
        cabal_map::testdata::skipped("minimap vs original");
    }
    d
}

/// World -> original minimap path, for the worlds that have both files.
fn originals(dir: &std::path::Path) -> Vec<(u32, std::path::PathBuf, std::path::PathBuf)> {
    let ui = dir.join("UI").join("Map");
    let mut v = Vec::new();
    for e in std::fs::read_dir(&ui).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_lowercase();
        if let Some(w) = n.strip_suffix("_max.dds").and_then(|p| p.parse::<u32>().ok()) {
            let mcl = dir.join("Map").join(format!("world_{w:02}.mcl"));
            if mcl.is_file() {
                v.push((w, e.path(), mcl));
            }
        }
    }
    v.sort();
    v
}

/// Worlds whose original is a painted schematic (parchment dungeon maps) rather than a render of the terrain.
const PAINTED: [u32; 4] = [15, 91, 108, 110];

#[test]
fn regenerated_minimaps_correlate_with_the_originals() {
    let Some(dir) = data_dir() else { return };
    let checked = std::sync::atomic::AtomicUsize::new(0);
    cabal_map::testdata::par_each(&originals(&dir), |(w, ..)| format!("world {w}"), |(w, orig_path, mcl_path)| {
        let w = *w;
        if PAINTED.contains(&w) || w == 10 || w == 12 {
            return;
        }
        let orig = dds::decode(&std::fs::read(orig_path).unwrap()).unwrap();
        if orig.w != 512 {
            return;
        }
        let mcl = Mcl::load(mcl_path).unwrap();
        let mut o = ExportOptions::new(w);
        o.data_dir = Some(dir.clone());
        let (gen, _) = export::render_image(&mcl, &o);
        let c = calibrate::correlate(&orig, &gen);
        // the same image mirrored top-to-bottom must correlate clearly worse: pins the orientation
        let mut flipped = gen.clone();
        for y in 0..gen.h {
            for x in 0..gen.w {
                flipped.set(x, y, gen.get(x, gen.h - 1 - y));
            }
        }
        let cf = calibrate::correlate(&orig, &flipped);
        eprintln!("world {w}: correlation {c:.3}, mirrored {cf:.3}");
        assert!(c > 0.25, "world {w}: correlation {c}");
        assert!(c > cf + 0.15, "world {w}: not better than the mirrored image ({c} vs {cf})");
        checked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    let checked = checked.into_inner();
    assert!(checked > 0, "no world with both a map and an original minimap");
}

#[test]
fn originals_use_the_documented_formats() {
    let Some(dir) = data_dir() else { return };
    for (w, p, _) in originals(&dir) {
        let i = dds::info(&std::fs::read(&p).unwrap()).unwrap();
        assert!(matches!(i.format.as_str(), "DXT1" | "DXT3" | "rgb32"), "world {w}: {}", i.format);
        assert!(i.w == i.h && (i.w == 512 || i.w == 1024), "world {w}: {}x{}", i.w, i.h);
    }
}
