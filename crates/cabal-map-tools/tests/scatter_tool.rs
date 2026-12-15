//! `map_scatter` and `map_scatter_erase` on the synthetic map: seed determinism, dry run, repeat, masks, erase, undo, bad input.
use cabal_map_tools::{call_tool, is_edit_tool, result_json, tool_defs, Config, Sessions};
use serde_json::{json, Value};

fn open(tag: &str) -> (std::path::PathBuf, Sessions) {
    let tmp = std::env::temp_dir().join(format!("cabal_scatter_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mcl = cabal_map::testdata::write_tiny_data_dir(&tmp.join("Data"), "world_01.mcl");
    let mut s = Sessions::new(Config { workspace: tmp.join("ws"), ..Config::default() });
    call_tool("map_open", &json!({"path": mcl.to_string_lossy()}), &mut s).unwrap();
    (tmp, s)
}

fn call(s: &mut Sessions, tool: &str, args: Value) -> Value {
    result_json(call_tool(tool, &args, s))
}

fn args(extra: Value) -> Value {
    let mut a = json!({
        "region": {"shape": "circle", "center": [12000, 12000], "radius": 1800},
        "palette": [
            {"model": "Object\\scatter\\tree.EBM", "weight": 3, "scale": [0.8, 1.2], "spacing": 150, "bounds_min": [-50, 0, -50], "bounds_max": [50, 300, 50]},
            {"model": "Object\\scatter\\rock.EBM", "weight": 1, "yaw": [0, 90], "snap": "bottom", "max_tilt": 20, "bounds_min": [-50, 0, -50], "bounds_max": [50, 80, 50]}
        ],
        "density": 3, "seed": 5
    });
    for (k, v) in extra.as_object().unwrap() {
        a[k] = v.clone();
    }
    a
}

#[test]
fn dry_run_matches_the_real_run_and_changes_nothing() {
    let (tmp, mut s) = open("dry");
    let before = call(&mut s, "map_info", json!({}));
    let d = call(&mut s, "map_scatter", args(json!({"dry_run": true})));
    assert_eq!(d["isError"], false, "{d}");
    let dv = &d["structured"];
    assert_eq!(dv["dry_run"], true);
    assert!(dv["placed"].as_u64().unwrap() > 20 && dv["placements"].as_array().unwrap().len() as u64 == dv["placed"].as_u64().unwrap().min(100));
    assert_eq!(call(&mut s, "map_info", json!({})), before, "dry run left the map as it was");
    let r = call(&mut s, "map_scatter", args(json!({})));
    assert_eq!(r["isError"], false, "{r}");
    assert_eq!(r["structured"]["placed"], dv["placed"], "same seed, same plan");
    assert!(r["content"][0]["text"].as_str().unwrap().contains("undo steps: 1"));
    // spacing: 150 between trees
    let l = call(&mut s, "map_list_entities", json!({"name": "tree", "limit": 500}));
    assert!(l["content"][0]["text"].as_str().unwrap().contains("Object\\scatter\\tree.EBM"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn repeat_adds_nothing_undo_removes_all_in_one_step() {
    let (tmp, mut s) = open("rep");
    let n0 = call(&mut s, "map_info", json!({}))["content"][0]["text"].as_str().unwrap().to_string();
    let a = call(&mut s, "map_scatter", args(json!({})));
    let placed = a["structured"]["placed"].as_u64().unwrap();
    let b = call(&mut s, "map_scatter", args(json!({"seed": 6})));
    assert!(b["structured"]["placed"].as_u64().unwrap() <= 1, "second pass fills at most the rounding remainder: {}", b["structured"]["placed"]);
    assert!(b["structured"]["existing"].as_u64().unwrap() >= placed);
    let c = call(&mut s, "map_scatter", args(json!({"seed": 7, "density": 0.5})));
    assert_eq!(c["structured"]["placed"], 0);
    // each placing call is one undo step; the empty ones leave no step
    call_tool("map_undo", &json!({}), &mut s).unwrap();
    if b["structured"]["placed"].as_u64().unwrap() > 0 {
        call_tool("map_undo", &json!({}), &mut s).unwrap();
    }
    let info = |s: &mut Sessions| call(s, "map_info", json!({}))["content"][0]["text"].as_str().unwrap().lines().take(4).collect::<Vec<_>>().join("\n");
    assert_eq!(info(&mut s), n0.lines().take(4).collect::<Vec<_>>().join("\n"));
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn masks_and_rejection_reasons() {
    let (tmp, mut s) = open("mask");
    call(&mut s, "map_set_blocked", json!({"rect": [0, 0, 119, 255], "blocked": true}));
    let r = call(&mut s, "map_scatter", args(json!({"dry_run": true, "masks": {"skip_blocked": true}})));
    let v = &r["structured"];
    assert!(v["rejected"]["blocked_cell"].as_u64().unwrap() > 0, "{v}");
    assert!(v["placements"].as_array().unwrap().iter().all(|p| p["pos"][0].as_f64().unwrap() >= 12000.0));
    assert!(v["rejected_spots"].as_array().unwrap().iter().any(|p| p["reason"] == "blocked_cell"));
    let r = call(&mut s, "map_scatter", args(json!({"dry_run": true, "masks": {"slope": [30, 60]}})));
    assert_eq!(r["structured"]["placed"], 0);
    assert!(r["structured"]["rejected"]["slope"].as_u64().unwrap() > 0);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn erase_only_listed_models_or_everything() {
    let (tmp, mut s) = open("erase");
    call(&mut s, "map_scatter", args(json!({})));
    let region = json!({"shape": "circle", "center": [12000, 12000], "radius": 2000});
    assert_eq!(call(&mut s, "map_scatter_erase", json!({"region": region})) ["isError"], true, "needs models or all");
    let d = call(&mut s, "map_scatter_erase", json!({"region": region, "models": ["Object\\scatter\\rock.EBM"], "dry_run": true}));
    let rocks = d["structured"]["count"].as_u64().unwrap();
    assert!(rocks > 3);
    let e = call(&mut s, "map_scatter_erase", json!({"region": region, "models": ["Object/scatter/rock.ebm"]}));
    assert_eq!(e["isError"], false, "{e}");
    assert_eq!(e["structured"]["count"].as_u64().unwrap(), rocks);
    let l = call(&mut s, "map_list_entities", json!({"name": "rock"}));
    assert!(l["content"][0]["text"].as_str().unwrap().starts_with("0 matching"));
    let all = call(&mut s, "map_scatter_erase", json!({"region": region, "all": true}));
    assert!(all["structured"]["count"].as_u64().unwrap() > 10);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bad_arguments_and_tool_registration() {
    let (tmp, mut s) = open("bad");
    for (a, why) in [
        (json!({"region": {"shape": "blob"}, "palette": [{"model": "x"}]}), "unknown region shape"),
        (json!({"region": {"shape": "circle", "center": [1, 2]}, "palette": [{"model": "x"}]}), "radius"),
        (json!({"region": {"shape": "circle", "center": [1, 2], "radius": 5}, "palette": []}), "palette"),
        (json!({"region": {"shape": "circle", "center": [1, 2], "radius": 5}, "palette": [{"model": "Object\\no\\such.EBM"}]}), "not in the map"),
    ] {
        let r = call(&mut s, "map_scatter", a);
        assert_eq!(r["isError"], true);
        assert!(r["content"][0]["text"].as_str().unwrap().contains(why), "{r}");
    }
    let r = call(&mut s, "map_scatter", args(json!({"masks": {"water": "sometimes"}})));
    assert_eq!(r["isError"], true);
    let names: Vec<String> = tool_defs(false).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert!(names.contains(&"map_scatter".into()) && names.contains(&"map_scatter_erase".into()));
    assert!(is_edit_tool("map_scatter") && is_edit_tool("map_scatter_erase"));
    let _ = std::fs::remove_dir_all(&tmp);
}
