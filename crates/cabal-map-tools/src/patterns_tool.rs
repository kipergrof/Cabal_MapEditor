//! MCP tools over `cabal-patterns`: the learned style profile of a map folder, similar places and the style score of the
//! open map (in memory, unsaved edits included). Read-only; the scanned folder is never written.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_patterns::api::{self, Library};
use cabal_patterns::profile::{analyse, clean_json, Analysis};
use cabal_patterns::extract::MapData;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

pub const OWNS: [&str; 3] = ["patterns_style", "patterns_similar", "patterns_score"];
pub const READ_ONLY: [&str; 3] = OWNS;

// merging (template clustering) costs seconds even from the disk cache, so keep one library per folder + filter
fn libraries() -> &'static Mutex<HashMap<String, Arc<Library>>> {
    static L: OnceLock<Mutex<HashMap<String, Arc<Library>>>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(HashMap::new()))
}

fn list(a: &A, k: &str) -> Vec<String> {
    match a.0.get(k) {
        Some(Value::Array(v)) => v.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect(),
        _ => Vec::new(),
    }
}

pub fn library_pub(s: &Sessions, a: &A) -> Result<Arc<Library>, String> {
    library(s, a)
}

fn library(s: &Sessions, a: &A) -> Result<Arc<Library>, String> {
    let dir: PathBuf = match a.str("maps_dir") {
        Some(d) => PathBuf::from(d),
        None => s.cfg.data_dir.clone().ok_or("no Data folder configured: pass maps_dir (client Data folder or a folder of .mcl maps)")?,
    };
    let (only, exclude) = (list(a, "only"), list(a, "exclude"));
    let refresh = a.bool("refresh", false);
    let key = format!("{}|{}|{}", dir.display(), only.join(","), exclude.join(","));
    if !refresh {
        if let Some(l) = libraries().lock().unwrap().get(&key) {
            return Ok(l.clone());
        }
    }
    let lib = Arc::new(api::library_for(&dir, s.cfg.server_data_dir.clone(), 4, &exclude, &only, refresh)?);
    libraries().lock().unwrap().insert(key, lib.clone());
    Ok(lib)
}

fn open_analysis(s: &mut Sessions, a: &A) -> Result<Analysis, String> {
    let server_dir = s.cfg.server_data_dir.clone();
    let sess = s.session_a(a)?;
    let name = sess.source.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "map".into());
    let mut d = MapData::from_mcl(&name, &sess.ed.mcl);
    if let (Some(dir), Some(w)) = (server_dir, cabal_server_data::world_from_map_name(&sess.source.to_string_lossy())) {
        d.server = cabal_patterns::extract::load_server(&dir, w);
    }
    Ok(analyse(d, None))
}

fn rect(a: &A) -> Result<Option<[usize; 4]>, String> {
    match a.0.get("rect") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(v)) if v.len() == 4 => {
            let r: Vec<usize> = v.iter().map(|x| x.as_u64().map(|n| n as usize).ok_or("'rect' must be 4 cell numbers")).collect::<Result<_, _>>()?;
            api::parse_rect(&format!("{},{},{},{}", r[0], r[1], r[2], r[3])).map(Some)
        }
        _ => Err("'rect' must be [x0,z0,x1,z1]".into()),
    }
}

pub fn tool_defs() -> Vec<Value> {
    let set = json!({
        "maps_dir": {"type": "string", "description": "learning set: client Data folder or a folder of .mcl maps (default: the configured Data folder)"},
        "only": {"type": "array", "items": {"type": "string"}, "description": "limit the learning set to these map names (* wildcard), e.g. the field maps of one style"},
        "exclude": {"type": "array", "items": {"type": "string"}, "description": "map names (* wildcard) to keep out of the learning set (custom or generated maps), on top of patterns-exclude.txt"},
        "refresh": {"type": "boolean", "description": "rescan instead of using the cache (default false)"}
    });
    let with = |extra: Value| {
        let mut p = set.clone();
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        p
    };
    let rect = super::rect_p();
    vec![
        tool(
            "patterns_style",
            "Style profile learned from the real maps of a folder (cached scan): ranges p10..p50..p90 of terrain, landforms, walkable structure (open areas, corridors, chokepoints, loops, dead ends), playable border, ground textures and object placement (spacing, kits, density from path to wall), plus template groups of 32x32-cell areas and placement rules. Short by default; detail=true lists every range, group and rule. open_map=true also describes the open map against the profile. Units: cells (100 world units), world units, degrees, shares 0..1.",
            with(json!({"detail": {"type": "boolean", "description": "full profile instead of the short summary"}, "open_map": {"type": "boolean", "description": "add the open map's own profile"}, "json": {"type": "boolean", "description": "also return the profile as structured JSON"}})),
            &[],
            true,
        ),
        tool(
            "patterns_similar",
            "Most similar places in the learned maps to a cell rect of the open map (rotation and mirroring tolerated). Score 0-100 = 0.6 feature similarity + 0.4 walk/height layout similarity; also names the template group of the area.",
            with(json!({"rect": rect, "top": {"type": "integer", "minimum": 1, "maximum": 50, "description": "number of places (default 8)"}})),
            &["rect"],
            true,
        ),
        tool(
            "patterns_score",
            "Score the open map (unsaved edits included) against the learned style: 0-100 per aspect (terrain, walkable structure, border, ground, objects) with plain-language findings (value vs usual p10..p90 range), plus a copy guard that reports areas copied from a learned map (also turned or mirrored). With rect only that area is scored against the template groups.",
            with(json!({"rect": rect, "findings": {"type": "integer", "minimum": 0, "description": "max findings listed (default 12)"}})),
            &[],
            true,
        ),
    ]
}

pub(super) fn call(s: &mut Sessions, name: &str, a: &A) -> ToolResult {
    let lib = library(s, a)?;
    match name {
        "patterns_style" => {
            let mut t = format!("{}\n{}", lib.report.text(), api::merged_text(&lib.merged, a.bool("detail", false)));
            if a.bool("open_map", false) {
                let an = open_analysis(s, a)?;
                t.push_str("\n\n");
                t.push_str(&api::map_text(&an.profile, Some(&lib.merged)));
            }
            let mut out = vec![Out::Text(t)];
            if a.bool("json", false) {
                out.push(Out::Structured(clean_json(&lib.merged)));
            }
            Ok(out)
        }
        "patterns_similar" => {
            let r = rect(a)?.ok_or("missing 'rect'")?;
            let n = a.u("top")?.unwrap_or(8).clamp(1, 50);
            let an = open_analysis(s, a)?;
            let sc = cabal_patterns::score::score_area(&api::area_features(&an, r), &lib.merged);
            let mut t = format!("area [{},{},{},{}] of {}: template {}\n", r[0], r[1], r[2], r[3], an.data.name, sc.groups.first().map(|g| format!("#{} {} ({})", g.0, g.1, g.2)).unwrap_or_default());
            let places = lib.similar(&an, r, n, true);
            for p in &places {
                t.push_str(&format!("  {:3}  {} [{},{},{},{}]  features {} layout {}  {}\n", p.score, p.map, p.rect[0], p.rect[1], p.rect[2], p.rect[3], p.feature_score, p.layout_score.map_or("-".into(), |v| v.to_string()), p.group.clone().unwrap_or_default()));
            }
            Ok(vec![Out::Text(t), Out::Structured(json!({"area": clean_json(&sc), "places": clean_json(&places)}))])
        }
        "patterns_score" => {
            let an = open_analysis(s, a)?;
            if let Some(r) = rect(a)? {
                let sc = cabal_patterns::score::score_area(&api::area_features(&an, r), &lib.merged);
                let mut t = format!("area [{},{},{},{}]: {} / 100, nearest templates: {}\n", r[0], r[1], r[2], r[3], sc.score, sc.groups.iter().map(|g| format!("#{} {} {}", g.0, g.1, g.2)).collect::<Vec<_>>().join("; "));
                for f in &sc.findings {
                    t.push_str(&format!("  - {f}\n"));
                }
                return Ok(vec![Out::Text(t), Out::Structured(clean_json(&sc))]);
            }
            let r = cabal_patterns::score::score_map(&an.profile, &lib.merged);
            let copies = lib.copy_index().check(&an.data.walk, &an.terrain.hc, &[an.data.name.as_str()]);
            Ok(vec![Out::Text(api::score_text(&r, &copies, a.u("findings")?.unwrap_or(12))), Out::Structured(json!({"score": clean_json(&r), "copies": clean_json(&copies)}))])
        }
        _ => Err(format!("unknown patterns tool '{name}'")),
    }
}
