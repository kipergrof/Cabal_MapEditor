//! MCP tool `map_autofill_blocked`: JSON arguments for `autofill`.
use super::{e2s, Out, Session, ToolResult, A};
use crate::autofill::{apply, preview, Mode, ModelStore, Params, Scope};
use cabal_map::mcl::A_DIM;
use serde_json::{json, Value};
use std::sync::{Mutex, OnceLock};

pub(crate) fn store() -> &'static Mutex<ModelStore> {
    static S: OnceLock<Mutex<ModelStore>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(ModelStore::new(None)))
}

fn strings(a: &A, k: &str) -> Result<Vec<String>, String> {
    match a.0.get(k) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(v)) => v.iter().map(|x| x.as_str().map(String::from).ok_or_else(|| format!("'{k}' must be an array of strings"))).collect(),
        Some(Value::String(s)) => Ok(vec![s.clone()]),
        _ => Err(format!("'{k}' must be an array of strings")),
    }
}

pub fn definition() -> Value {
    let rect = super::rect_p();
    super::tool(
        "map_autofill_blocked",
        "Propose (and apply) blocked cells from the real model geometry: each entity's .ebm triangles are placed like the viewport does and \
         a cell counts as covered when solid geometry occupies enough of it inside a height band above the terrain. Overhead arches and flat \
         decals do not block. dry_run only reports the counts and a sample of cells. mode 'add' (default) never unblocks; 'replace' makes the scope \
         equal to the proposal. One undo step. Needs the Data folder (models are read from Data\\Object). \
         Grass, bushes and decals never block on real maps: pass them in 'exclude' (map_generation_brief lists them as autofill_exclude).",
        json!({
            "rect": rect, "block": {"type": "integer"},
            "entities": {"type": "array", "items": {"type": "integer"}, "description": "entity ids; scope = the cells their geometry touches"},
            "band": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "[lo, hi] height above the terrain in world units (default [20, 250])"},
            "min_cover": {"type": "number", "description": "fraction of a cell (8x8 bins) that must be occupied, 0..1 (default 0.25)"},
            "fill_max": {"type": "integer", "description": "also block enclosed uncovered pockets of up to this many cells (interior of buildings / rock masses); 0 = off"},
            "mode": {"type": "string", "enum": ["add", "replace"]},
            "dry_run": {"type": "boolean", "description": "only report, change nothing (default false)"},
            "include": {"type": "array", "items": {"type": "string"}, "description": "model path patterns (substring or * wildcard); empty = all"},
            "exclude": {"type": "array", "items": {"type": "string"}, "description": "model path patterns to skip"},
            "skip_blend": {"type": "boolean", "description": "skip alpha-blended models (default false: trees and rocks are often flagged blended but have solid trunks)"},
            "skip_additive": {"type": "boolean", "description": "skip additive / colour-blended models such as light cones (default false)"},
            "skip_alpha_test": {"type": "boolean", "description": "skip colour-keyed / alpha-tested models (default false)"}
        }),
        &[],
        true,
    )
}

pub fn params_from(a: &A) -> Result<Params, String> {
    let d = Params::default();
    let (lo, hi) = match a.vec("band", 2)? {
        Some(b) => (b[0], b[1]),
        None => (d.band_lo, d.band_hi),
    };
    Ok(Params {
        band_lo: lo,
        band_hi: hi,
        min_cover: a.f("min_cover")?.unwrap_or(d.min_cover),
        fill_max: a.u("fill_max")?.map_or(d.fill_max, |n| n as u32),
        skip_blend: a.bool("skip_blend", d.skip_blend),
        skip_additive: a.bool("skip_additive", d.skip_additive),
        skip_alpha_test: a.bool("skip_alpha_test", d.skip_alpha_test),
        include: strings(a, "include")?,
        exclude: strings(a, "exclude")?,
    })
}

pub fn run(sess: &mut Session, a: &A, fallback_data: Option<std::path::PathBuf>) -> ToolResult {
    let params = params_from(a)?;
    let mode = match a.str("mode").unwrap_or("add") {
        "add" => Mode::AddOnly,
        "replace" => Mode::Replace,
        m => return Err(format!("unknown mode '{m}' (add, replace)")),
    };
    let scope = match (a.rect_or_block()?, a.0.get("entities")) {
        (Some(r), _) => Scope::Rect(r),
        (None, Some(Value::Array(v))) => Scope::Entities(v.iter().map(|x| x.as_u64().map(|n| n as usize).ok_or("'entities' must be non-negative integers")).collect::<Result<_, _>>()?),
        _ => Scope::Map,
    };
    let dd = sess.ed.data_dir.clone().or(fallback_data);
    if dd.is_none() {
        return Err("no Data folder known: open the map from ...\\Data\\Map or pass --data-dir (models are read from Data\\Object)".into());
    }
    let p = {
        let mut st = store().lock().map_err(|_| "model cache poisoned".to_string())?;
        st.set_data_dir(dd);
        preview(&sess.ed.mcl, &mut st, &params, &scope, mode).map_err(e2s)?
    };
    let mut s = p.summary();
    let sample = |v: &[u32]| v.iter().take(40).map(|&c| format!("({},{})", c as usize / A_DIM, c as usize % A_DIM)).collect::<Vec<_>>().join(" ");
    if !p.would_block.is_empty() {
        s += &format!("\nwould block (first 40): {}", sample(&p.would_block));
    }
    if !p.would_unblock.is_empty() {
        s += &format!("\nwould unblock (first 40): {}", sample(&p.would_unblock));
    }
    if a.bool("dry_run", false) {
        return Ok(vec![Out::Text(format!("dry run, nothing changed\n{s}"))]);
    }
    let r = apply(&mut sess.ed, &p).map_err(e2s)?;
    let (u, re) = sess.ed.undo_depth();
    Ok(vec![Out::Text(format!("{}\n{}\n(undo steps: {}, redo: {})", r.summary, s, u, re))])
}
