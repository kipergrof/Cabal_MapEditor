//! `patterns_style`, `patterns_similar`, `patterns_score` on synthetic room maps (no game files).
use cabal_map::mcl::A_DIM;
use cabal_map_tools::{call_tool, is_edit_tool, Config, Out, Sessions};
use serde_json::json;
use std::path::PathBuf;

fn text(o: &[Out]) -> String {
    o.iter().filter_map(|x| if let Out::Text(t) = x { Some(t.clone()) } else { None }).collect::<Vec<_>>().join("\n")
}

// blocked map with `rooms` open squares joined by 3-wide corridors along z = 128
fn room_map(dir: &std::path::Path, name: &str, rooms: usize, size: usize) -> PathBuf {
    let mut m = cabal_map::testdata::tiny_mcl();
    let mut attr = vec![1u32; A_DIM * A_DIM];
    let open = |attr: &mut Vec<u32>, x0: usize, z0: usize, x1: usize, z1: usize| {
        for x in x0..=x1 {
            for z in z0..=z1 {
                attr[x * A_DIM + z] = 0;
            }
        }
    };
    let step = 200 / rooms;
    for r in 0..rooms {
        let cx = 30 + r * step;
        open(&mut attr, cx - size, 128 - size, cx + size, 128 + size);
        if r + 1 < rooms {
            open(&mut attr, cx, 127, cx + step, 129);
        }
    }
    m.attr = attr;
    let p = dir.join("Map").join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    m.save(&p).unwrap();
    p
}

#[test]
fn style_similar_and_score_on_synthetic_maps() {
    let tmp = std::env::temp_dir().join(format!("cabal_patterns_tool_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::env::set_var("CABAL_PATTERNS_CACHE", tmp.join("cache"));
    std::env::set_var("APPDATA", tmp.join("roam"));
    let data = tmp.join("Data");
    for (i, (rooms, size)) in [(3, 10), (4, 9), (3, 12), (5, 8), (4, 11)].iter().enumerate() {
        room_map(&data, &format!("world_0{}.mcl", i + 1), *rooms, *size);
    }
    let probe = room_map(&tmp.join("probe"), "world_09.mcl", 4, 10);
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), data_dir: Some(data.clone()), ..Config::default() });
    for n in ["patterns_style", "patterns_similar", "patterns_score"] {
        assert!(!is_edit_tool(n), "{n} must be read-only");
    }
    let st = text(&call_tool("patterns_style", &json!({}), &mut s).unwrap());
    assert!(st.contains("learned from 5 maps"), "{st}");
    call_tool("map_open", &json!({"path": probe.to_string_lossy()}), &mut s).unwrap();
    let sc = call_tool("patterns_score", &json!({}), &mut s).unwrap();
    let t = text(&sc);
    assert!(t.contains("score") && t.contains("walkable structure"), "{t}");
    assert!(sc.iter().any(|o| matches!(o, Out::Structured(v) if v["score"]["overall"].is_number())));
    let sim = text(&call_tool("patterns_similar", &json!({"rect": [20, 100, 90, 160], "top": 3}), &mut s).unwrap());
    assert!(sim.contains("world_0"), "{sim}");
    assert!(call_tool("patterns_similar", &json!({}), &mut s).is_err());
    let _ = std::fs::remove_dir_all(&tmp);
}
