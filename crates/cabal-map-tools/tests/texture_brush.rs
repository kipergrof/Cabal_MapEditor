//! `map_paint_texture`, `map_add_texture`, `map_list_texture_files` on the synthetic map.
use cabal_map::testdata::dds_dxt1;
use cabal_map_tools::{call_tool, is_edit_tool, tool_defs, Config, Out, Sessions};
use serde_json::json;
use std::path::PathBuf;

fn text(r: Result<Vec<Out>, String>) -> Result<String, String> {
    r.map(|o| o.into_iter().filter_map(|x| if let Out::Text(t) = x { Some(t) } else { None }).collect::<Vec<_>>().join("\n"))
}

fn setup(tag: &str) -> (PathBuf, Sessions) {
    let tmp = std::env::temp_dir().join(format!("cabal_texbrush_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    text(call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s)).unwrap();
    (tmp, s)
}

fn layers(s: &Sessions) -> cabal_map::terrain_mesh::Extracted {
    let id = s.last.clone().unwrap();
    cabal_map::terrain_mesh::extract_layers(&s.sessions[&id].ed.mcl)
}

fn ntex(s: &Sessions) -> usize {
    let id = s.last.clone().unwrap();
    s.sessions[&id].ed.mcl.textures.len()
}

#[test]
fn paint_circle_rect_modes_and_undo() {
    let (tmp, mut s) = setup("paint");
    let r = text(call_tool("map_paint_texture", &json!({"mode": "layer1", "texture": 2, "center": [70.5, 70.5], "radius": 4, "falloff": 1.0}), &mut s)).unwrap();
    assert!(r.contains("cells") && r.contains("undo steps: 1"), "{r}");
    let ex = layers(&s);
    assert_eq!(ex.layers.tile1[70 * 256 + 70], 2);
    assert_eq!(ex.layers.tile1[70 * 256 + 90], 0);
    assert!(ex.layers.alpha[70 * 257 + 70] < ex.layers.alpha[74 * 257 + 70]);
    text(call_tool("map_paint_texture", &json!({"mode": "alpha", "rect": [68, 68, 71, 71], "alpha": 255, "strength": 1.0}), &mut s)).unwrap();
    assert_eq!(layers(&s).layers.alpha[70 * 257 + 70], 255);
    text(call_tool("map_paint_texture", &json!({"mode": "layer2", "texture": 1, "block": 9}), &mut s)).unwrap();
    assert_eq!(layers(&s).layers.tile2[40 * 256 + 40], 1);
    text(call_tool("map_paint_texture", &json!({"mode": "erase", "rect": [60, 60, 80, 80]}), &mut s)).unwrap();
    assert_eq!(layers(&s).layers.tile1[70 * 256 + 70], 0);
    // each call is one undo step, newest first
    for _ in 0..4 {
        text(call_tool("map_undo", &json!({}), &mut s)).unwrap();
    }
    assert!(layers(&s).layers.tile1.iter().all(|&t| t == 0));
    // saved file reopens with the same ground
    text(call_tool("map_paint_texture", &json!({"mode": "layer1", "texture": 1, "center": [100, 100], "radius": 3}), &mut s)).unwrap();
    let out = tmp.join("ws").join("out.mcl");
    text(call_tool("map_save", &json!({"out_path": out.to_string_lossy()}), &mut s)).unwrap();
    let back = cabal_map::mcl::Mcl::load(&out).unwrap();
    assert_eq!(cabal_map::terrain_mesh::extract_layers(&back).layers, layers(&s).layers);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn paint_arguments_are_validated() {
    let (tmp, mut s) = setup("args");
    let bad = |a: serde_json::Value, s: &mut Sessions| call_tool("map_paint_texture", &a, s).err().unwrap_or_default();
    assert!(bad(json!({"mode": "layer1", "center": [1, 1], "radius": 2}), &mut s).contains("texture"));
    assert!(bad(json!({"mode": "layer1", "texture": 0, "center": [1, 1], "radius": 2}), &mut s).contains("texture"));
    assert!(bad(json!({"mode": "layer1", "texture": 1}), &mut s).contains("rect"));
    assert!(bad(json!({"mode": "wobble", "texture": 1, "block": 0}), &mut s).contains("mode"));
    assert!(bad(json!({"mode": "layer1", "texture": 1, "block": 0, "strength": 3}), &mut s).contains("strength"));
    assert_eq!(s.sessions[&s.last.clone().unwrap()].ed.undo_depth().0, 0);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn add_texture_only_from_the_texture_folder() {
    let (tmp, mut s) = setup("add");
    let lib = tmp.join("Data").join("MapTexture");
    assert!(text(call_tool("map_add_texture", &json!({"file": "red.dds"}), &mut s)).unwrap_err().contains("no texture folder"));
    std::fs::create_dir_all(lib.join("sub")).unwrap();
    std::fs::write(lib.join("red.dds"), dds_dxt1(64, 64, [200, 20, 20])).unwrap();
    std::fs::write(lib.join("sub").join("blue.dds"), dds_dxt1(32, 32, [20, 20, 200])).unwrap();
    std::fs::write(tmp.join("outside.dds"), dds_dxt1(64, 64, [1, 2, 3])).unwrap();
    std::fs::write(lib.join("notes.txt"), "x").unwrap();
    let l = text(call_tool("map_list_texture_files", &json!({}), &mut s)).unwrap();
    assert!(l.contains("red.dds") && l.contains("sub/blue.dds") && !l.contains("notes.txt"), "{l}");
    let n = ntex(&s);
    let r = text(call_tool("map_add_texture", &json!({"file": "red.dds"}), &mut s)).unwrap();
    assert!(r.contains(&format!("texture {n} added")), "{r}");
    assert_eq!(ntex(&s), n + 1);
    let again = text(call_tool("map_add_texture", &json!({"file": "red.dds"}), &mut s)).unwrap();
    assert!(again.contains("already"), "{again}");
    assert_eq!(ntex(&s), n + 1);
    text(call_tool("map_add_texture", &json!({"file": "sub/blue.dds"}), &mut s)).unwrap();
    for f in ["../outside.dds", tmp.join("outside.dds").to_str().unwrap(), "notes.txt", "missing.png"] {
        assert!(call_tool("map_add_texture", &json!({"file": f}), &mut s).is_err(), "{f}");
    }
    assert_eq!(ntex(&s), n + 2);
    // the new texture paints
    text(call_tool("map_paint_texture", &json!({"mode": "layer2", "texture": n, "rect": [10, 10, 20, 20]}), &mut s)).unwrap();
    assert_eq!(layers(&s).layers.tile2[15 * 256 + 15], n as u8);
    // undo removes the paint, then the texture
    text(call_tool("map_undo", &json!({}), &mut s)).unwrap();
    text(call_tool("map_undo", &json!({}), &mut s)).unwrap();
    text(call_tool("map_undo", &json!({}), &mut s)).unwrap();
    assert_eq!(ntex(&s), n);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bmp_conversion_and_tool_listing() {
    let (tmp, mut s) = setup("bmp");
    let lib = tmp.join("Data").join("MapTexture");
    std::fs::create_dir_all(&lib).unwrap();
    // 8x8 24-bit BMP, one colour
    let (w, h) = (8usize, 8usize);
    let mut b = vec![0u8; 54];
    b[0..2].copy_from_slice(b"BM");
    b[10..14].copy_from_slice(&54u32.to_le_bytes());
    b[14..18].copy_from_slice(&40u32.to_le_bytes());
    b[18..22].copy_from_slice(&(w as u32).to_le_bytes());
    b[22..26].copy_from_slice(&(h as u32).to_le_bytes());
    b[26..28].copy_from_slice(&1u16.to_le_bytes());
    b[28..30].copy_from_slice(&24u16.to_le_bytes());
    for _ in 0..w * h {
        b.extend([30, 160, 60]);
    }
    std::fs::write(lib.join("grass.bmp"), b).unwrap();
    let r = text(call_tool("map_add_texture", &json!({"file": "grass.bmp", "size": 64}), &mut s)).unwrap();
    assert!(r.contains("added"), "{r}");
    let id = s.last.clone().unwrap();
    let t = s.sessions[&id].ed.mcl.textures.last().unwrap().clone();
    assert_eq!(cabal_map::dxt::dds_info(&t).map(|x| (x.0, x.1)), Some((64, 64)));
    let names: Vec<String> = tool_defs(false).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    for n in ["map_paint_texture", "map_add_texture", "map_list_texture_files"] {
        assert!(names.contains(&n.to_string()), "{n}");
    }
    assert!(is_edit_tool("map_paint_texture") && is_edit_tool("map_add_texture") && !is_edit_tool("map_list_texture_files"));
    let _ = std::fs::remove_dir_all(&tmp);
}
