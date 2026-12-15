//! MCP map_heatmap: walkable, height, walk_distance (no warps), spawn_density, empty_ground.
use cabal_map_tools::{call_tool, Config, Out, Sessions};
use serde_json::json;

fn setup(tag: &str) -> (Sessions, std::path::PathBuf) {
    let tmp = std::env::temp_dir().join(format!("cabal_heatmap_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let map = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let cfg = Config { workspace: tmp.join("ws"), ..Config::default() };
    let mut s = Sessions::new(cfg);
    call_tool("map_open", &json!({"path": map.to_string_lossy()}), &mut s).unwrap();
    (s, tmp)
}

fn has_image(r: &[Out]) -> bool {
    r.iter().any(|o| matches!(o, Out::Image(_)))
}

fn text_summary(r: &[Out]) -> String {
    r.iter().filter_map(|o| if let Out::Text(t) = o { Some(t.clone()) } else { None }).collect::<Vec<_>>().join("\n")
}

#[test]
fn heatmap_walkable_on_tiny_map() {
    let (mut s, tmp) = setup("walkable");
    let r = call_tool("map_heatmap", &json!({"kind": "walkable"}), &mut s).unwrap();
    assert!(has_image(&r), "expected an image in result");
    let t = text_summary(&r);
    assert!(t.contains("walkable"), "summary should mention walkable: {t}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn heatmap_height_on_tiny_map() {
    let (mut s, tmp) = setup("height");
    let r = call_tool("map_heatmap", &json!({"kind": "height"}), &mut s).unwrap();
    assert!(has_image(&r), "expected an image in result");
    let t = text_summary(&r);
    assert!(t.contains("height"), "summary should mention height: {t}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn heatmap_walk_distance_no_warps() {
    // The tiny map has 1 warp (rect [10,10,12,12]).  Open a fresh map with no warps by clearing them.
    let (mut s, tmp) = setup("walk_distance_no_warps");
    // Directly remove warps from the session to simulate a map with no warps.
    {
        let sess = s.sessions.values_mut().next().unwrap();
        sess.ed.mcl.warps.clear();
    }
    let r = call_tool("map_heatmap", &json!({"kind": "walk_distance"}), &mut s).unwrap();
    assert!(has_image(&r), "expected an image in result");
    let t = text_summary(&r);
    // With no warps all walkable cells are unreachable from warp sources.
    // The tiny map has all cells walkable (attr = all 0), so unreachable = 100%.
    assert!(t.contains("unreachable"), "summary should report unreachable cells: {t}");
    let _ = std::fs::remove_dir_all(&tmp);
}
