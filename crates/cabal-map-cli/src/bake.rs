//! `cabal-map bake`: shadow baking from the command line.
use cabal_map::mcl::Mcl;
use cabal_map_bake::apply::{self, Mode};
use cabal_map_bake::Control;
use cabal_map_tools::bake::{prepare, Request};
use cabal_map_tools::settings::{self, Settings};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "  bake <mcl> -o <out.mcl> [--before <old.mcl>] [--mode relight|full] [--scope changes|whole|rect|entities] [--rect x0,z0,x1,z1 | --block N] [--entities 1,2,3]
       [--sun x,y,z] [--ambient f] [--diffuse f] [--darkness f] [--softness px] [--samples n] [--sun-radius deg] [--foliage-opacity f] [--max-shadow units]
       [--no-terrain-shadows] [--no-object-shadows] [--cast-flag-only] [--before-has-object-shadows] [--max-gain f] [--dark-guard n]
       [--unlit-map <file.map> | --unlit-png <2048x2048.png>] [--dry-run] [--preview out.png]
                                   re-bake lighting into the colour maps; --before = the state the colour maps were lit for (default: the input itself)";

pub fn run(rest: &[String], parse: impl Fn(&[String], &[&str]) -> (Vec<String>, Vec<(String, Option<String>)>), settings_from: impl Fn(&[(String, Option<String>)]) -> Settings) -> Result<bool, String> {
    let flags = ["--no-terrain-shadows", "--no-object-shadows", "--cast-flag-only", "--before-has-object-shadows", "--dry-run"];
    let (pos, opts) = parse(rest, &flags);
    let get = |n: &str| opts.iter().find(|(k, _)| k == n).and_then(|(_, v)| v.clone());
    let has = |n: &str| opts.iter().any(|(k, _)| k == n);
    let path = pos.first().ok_or("missing <mcl>")?;
    let mcl = Mcl::load(path).map_err(|e| e.0)?;
    let mut st = settings_from(&opts);
    if st.data_dir.is_none() {
        st.data_dir = settings::detect_data_dir(Path::new(path));
    }
    let mut a = Map::new();
    for (flag, key) in [("--mode", "mode"), ("--scope", "scope"), ("--rect", "rect"), ("--unlit-map", "unlit_map"), ("--unlit-png", "unlit_png")] {
        if let Some(v) = get(flag) {
            a.insert(key.into(), json!(v));
        }
    }
    if get("--rect").is_some() && get("--scope").is_none() {
        a.insert("scope".into(), json!("rect"));
    }
    if let Some(b) = get("--block") {
        a.insert("block".into(), json!(b.parse::<u64>().map_err(|_| "bad --block")?));
        a.entry("scope").or_insert(json!("rect"));
    }
    let nums = |s: &str| -> Result<Vec<f64>, String> { s.split(',').map(|x| x.trim().parse::<f64>().map_err(|_| format!("bad number list '{s}'"))).collect() };
    if let Some(v) = get("--sun") {
        a.insert("sun".into(), json!(nums(&v)?));
    }
    if let Some(v) = get("--entities") {
        a.insert("entities".into(), json!(nums(&v)?.iter().map(|x| *x as u64).collect::<Vec<_>>()));
        a.entry("scope").or_insert(json!("entities"));
    }
    for (flag, key) in [("--ambient", "ambient"), ("--diffuse", "diffuse"), ("--darkness", "darkness"), ("--softness", "softness"), ("--sun-radius", "sun_radius"), ("--foliage-opacity", "foliage_opacity"), ("--max-shadow", "max_shadow"), ("--max-gain", "max_gain")] {
        if let Some(v) = get(flag) {
            a.insert(key.into(), json!(v.parse::<f64>().map_err(|_| format!("bad {flag}"))?));
        }
    }
    for (flag, key) in [("--samples", "samples"), ("--dark-guard", "dark_guard")] {
        if let Some(v) = get(flag) {
            a.insert(key.into(), json!(v.parse::<u64>().map_err(|_| format!("bad {flag}"))?));
        }
    }
    for (flag, key, val) in [("--no-terrain-shadows", "terrain_shadows", false), ("--no-object-shadows", "object_shadows", false), ("--cast-flag-only", "require_cast_flag", true), ("--before-has-object-shadows", "before_has_object_shadows", true)] {
        if has(flag) {
            a.insert(key.into(), json!(val));
        }
    }
    let req = Request::from_json(&Value::Object(a), &mcl)?;
    let original = match get("--before") {
        Some(p) => Mcl::load(&p).map_err(|e| format!("{p}: {}", e.0))?,
        None => mcl.clone(),
    };
    let ctl = Control::default();
    let t0 = std::time::Instant::now();
    let (prep, note) = prepare(&req, &original, &mcl, &[], st.data_dir.as_deref(), &ctl)?;
    if !note.is_empty() {
        eprintln!("note: {note}");
    }
    let Some(prep) = prep else {
        println!("nothing to bake: no change in scope (give --before <old.mcl> to compare against, or --scope whole|rect)");
        return Ok(true);
    };
    eprintln!("light computed in {:.1}s ({} occluder triangles from {} models)", t0.elapsed().as_secs_f32(), prep.tri_count, prep.instance_count);
    if let Some(p) = get("--preview") {
        let (w, h, rgb) = prep.preview(prep.old.is_some(), 1280);
        std::fs::write(&p, apply::png_bytes(w, h, &rgb).map_err(|e| e.0)?).map_err(|e| format!("{p}: {e}"))?;
        println!("wrote preview {p}");
    }
    let mut out_mcl = mcl.clone();
    let stats = prep.apply_to(&mut out_mcl).map_err(|e| e.0)?;
    println!(
        "{}: {} of {} texels changed ({} darker, {} brighter, {} clamped, {} kept dark), {} DXT blocks re-encoded in {} colour-map blocks, mean light {:.1} -> {:.1}",
        if prep.mode == Mode::Full { "full bake" } else { "relight" },
        stats.changed_texels,
        stats.texels,
        stats.darker,
        stats.brighter,
        stats.clamped,
        stats.guarded,
        stats.dxt_blocks_reencoded,
        stats.blocks_touched,
        stats.mean_light_before,
        stats.mean_light_after
    );
    if has("--dry-run") {
        println!("dry run: nothing written");
        return Ok(true);
    }
    let out = PathBuf::from(get("-o").ok_or("missing -o out.mcl")?);
    cabal_map_tools::check_write_target(&st.to_config(false), &out, &[Path::new(path)])?;
    let name = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    std::fs::write(&out, out_mcl.to_bytes(&name)).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("wrote {}", out.display());
    Ok(true)
}

