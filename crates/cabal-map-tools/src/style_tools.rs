//! MCP tools over `cabal-style`: describe a model, find models by theme / role / colour / size, list themes, colour
//! scheme of a map or area, placed objects that do not fit. Short text by default, `detail: true` adds JSON.
use crate::{modeldb, Out, ToolResult};
use cabal_ebm::index::{Kind, SizeClass};
use cabal_map::mcl::Mcl;
use cabal_style::color::hex;
use cabal_style::db::{AreaProfile, StyleDb, StyleQuery};
use cabal_style::roles::Role;
use cabal_style::scheme::{map_look, Layer, Scheme};
use cabal_style::usage::MapUse;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const OWNS: [&str; 5] = ["model_describe", "models_find_style", "style_themes", "map_colour_scheme", "map_misfits"];

type Memo = Mutex<HashMap<PathBuf, (Instant, Arc<StyleDb>)>>;

/// Style database of a Data folder, built (with the caches of the user cache folder) at most once per `max_age`.
pub fn shared_style(data_dir: &Path, max_age: Duration) -> Arc<StyleDb> {
    static MEMO: OnceLock<Memo> = OnceLock::new();
    let memo = MEMO.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((t, d)) = memo.lock().unwrap().get(data_dir) {
        if t.elapsed() < max_age {
            return d.clone();
        }
    }
    let idx = modeldb::shared_index(data_dir, max_age);
    let db = Arc::new(StyleDb::build(&idx, Some(&modeldb::cache_dir()), None));
    memo.lock().unwrap().insert(data_dir.to_path_buf(), (Instant::now(), db.clone()));
    db
}

pub fn tool_defs() -> Vec<Value> {
    let t = |name: &str, desc: &str, props: Value, req: &[&str]| json!({"name": name, "description": desc, "inputSchema": {"type": "object", "properties": props, "required": req}});
    let rect = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "cell rect [x0,z0,x1,z1], inclusive"});
    let common = |mut p: Value| {
        p["data_dir"] = json!({"type": "string", "description": "game Data folder (default: the configured one / the open map's)"});
        p["detail"] = json!({"type": "boolean", "description": "also return the full result as JSON"});
        p
    };
    let note = " The first call on a client analyses every model and map (EP39: about 20 s); later calls read the cache.";
    vec![
        t("model_describe", &format!("What a model is and how it looks: role (building, wall, fence, tree, plant, rock, prop, floor, road, light, effect, collision-only) with confidence and evidence, themes (kinds of places it is used in; * = inferred from similar models because no map uses it), 3-6 main colours with shares, lightness / saturation / warmth.{note}"), common(json!({"path": {"type": "string", "description": "model path as models_search returns it"}})), &["path"]),
        t(
            "models_find_style",
            &format!("Find models by theme, role, colour and size, e.g. theme='snow village', role='building', colour='white'. Ranked by theme confidence, or by how well they fit a map / area with 'fits'.{note}"),
            common(json!({
                "theme": {"type": "string", "description": "words that must occur in a theme's name or tags (see style_themes)"},
                "role": {"type": "string", "enum": Role::ALL.iter().map(|r| r.name()).collect::<Vec<_>>()},
                "colour": {"type": "string", "description": "colour family (white, grey, black, red, orange, yellow, brown, sand, olive, green, teal, blue, purple, pink, ice) or #rrggbb"},
                "size": {"type": "string", "enum": ["small", "medium", "large", "huge"]},
                "kind": {"type": "string", "enum": ["mesh", "billboard"]},
                "fits": {"type": "string", "description": "rank by fit to this map: 'open' (the open map) or a map file name of the Data folder (world_03)"},
                "rect": rect.clone(),
                "include_effects": {"type": "boolean", "description": "also list effects and collision-only models"},
                "limit": {"type": "integer", "description": "default 20, max 200"},
                "offset": {"type": "integer"}
            })),
            &[],
        ),
        t("style_themes", &format!("Themes found in the maps (groups of models used together, named from folder words, place type and ground colour) with their maps and model counts.{note}"), common(json!({"query": {"type": "string", "description": "words that must occur in the name or tags"}})), &[]),
        t(
            "map_colour_scheme",
            &format!("Colour scheme of the open map (or 'map_name' from the Data folder), or of a rect / block: ground, objects, sky, fog and light with dominant and accent colours, and the ground / object contrast.{note}"),
            common(json!({"map_name": {"type": "string"}, "rect": rect.clone(), "block": {"type": "integer", "minimum": 0, "maximum": 63}})),
            &[],
        ),
        t(
            "map_misfits",
            &format!("Placed objects that do not fit their area (32x32 cells) by theme and colour, lowest score first, with the reason. Open map or 'map_name'.{note}"),
            common(json!({"map_name": {"type": "string"}, "rect": rect, "block": {"type": "integer", "minimum": 0, "maximum": 63}, "threshold": {"type": "number", "description": "list scores below this (default 0.35)"}, "limit": {"type": "integer", "description": "default 20"}})),
            &[],
        ),
    ]
}

fn rect_arg(args: &Value) -> Result<Option<[u32; 4]>, String> {
    if let Some(b) = args.get("block").and_then(|v| v.as_u64()) {
        if b > 63 {
            return Err("block must be 0..63".into());
        }
        let (bx, bz) = ((b / 8) as u32 * 32, (b % 8) as u32 * 32);
        return Ok(Some([bx, bz, bx + 31, bz + 31]));
    }
    match args.get("rect").and_then(|v| v.as_array()) {
        None => Ok(None),
        Some(a) if a.len() == 4 => {
            let v: Vec<u32> = a.iter().map(|x| x.as_u64().unwrap_or(0).min(255) as u32).collect();
            Ok(Some([v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])]))
        }
        _ => Err("rect must be [x0,z0,x1,z1]".into()),
    }
}

fn swatches(l: &Layer) -> String {
    if l.is_empty() {
        return "-".into();
    }
    l.palette.iter().map(|s| format!("{} {} {:.0}%", s.name(), hex(s.rgb), s.share * 100.0)).collect::<Vec<_>>().join(", ")
}

pub fn scheme_text(s: &Scheme) -> String {
    let mut o = format!("{}{}: {}\n", s.map, s.rect.map_or(String::new(), |r| format!(" cells {},{}..{},{}", r[0], r[1], r[2], r[3])), s.words.join("; "));
    for (n, l) in [("ground", &s.ground), ("objects", &s.objects), ("sky", &s.sky)] {
        o += &format!("  {n}: {}", swatches(l));
        if let Some(a) = &l.accent {
            o += &format!("  (accent {} {})", a.name(), hex(a.rgb));
        }
        o += "\n";
    }
    let c = |v: Option<[u8; 3]>| v.map_or("unset".to_string(), hex);
    o += &format!("  fog {}, light {}, ambient {}; lightness objects-ground {:+.2}, colour distance {:.2}\n", c(s.fog), c(s.light), c(s.ambient), s.lightness_contrast, s.colour_contrast);
    o
}

/// The open map as `MapUse` (+ its look, computed from the in-memory map).
fn open_map(map: Option<(&str, &Mcl)>, data_dir: &Path) -> Option<(MapUse, cabal_style::scheme::MapLook)> {
    let (name, m) = map?;
    let name = if name.to_lowercase().ends_with(".mcl") { &name[..name.len() - 4] } else { name };
    Some((MapUse::of(name, m), map_look(m, data_dir, name)))
}

fn profile(db: &StyleDb, args: &Value, map: Option<(&str, &Mcl)>, rect: Option<[u32; 4]>) -> Result<AreaProfile, String> {
    match args.get("map_name").and_then(|v| v.as_str()) {
        Some(n) => db.profile_of_map(n, rect).ok_or_else(|| format!("no map '{n}' in {}\\Map", db.data_dir.display())),
        None => {
            let (u, l) = open_map(map, &db.data_dir).ok_or("no map open: open one or pass map_name")?;
            // a Data-folder map keeps its area themes; edited copies are matched by name
            let mi = db.maps.iter().position(|x| x.name.eq_ignore_ascii_case(&u.name));
            Ok(db.profile(&u, Some(&l), mi, rect))
        }
    }
}

/// Profile of the open (possibly edited) map, for the model browser's "fits this map" sort.
pub fn open_profile(db: &StyleDb, map: (&str, &Mcl)) -> Option<AreaProfile> {
    profile(db, &Value::Null, Some(map), None).ok()
}

/// `map` = (file stem, map) of the open map, if any.
pub fn call(name: &str, args: &Value, data_dir: Option<PathBuf>, map: Option<(&str, &Mcl)>) -> ToolResult {
    let dir = args.get("data_dir").and_then(|v| v.as_str()).map(PathBuf::from).or(data_dir).ok_or("no game Data folder known: pass data_dir, configure it, or open a map from <Data>\\Map")?;
    if !dir.join("Object").is_dir() {
        return Err(format!("{} has no Object folder", dir.display()));
    }
    let db = shared_style(&dir, Duration::from_secs(120));
    call_db(name, args, &db, map)
}

pub fn call_db(name: &str, args: &Value, db: &StyleDb, map: Option<(&str, &Mcl)>) -> ToolResult {
    let detail = args.get("detail").and_then(|v| v.as_bool()).unwrap_or(false);
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).filter(|x| !x.trim().is_empty());
    let mut out = Vec::new();
    match name {
        "model_describe" => {
            let p = s("path").ok_or("missing 'path'")?;
            let i = db.find(p).ok_or_else(|| format!("'{p}' is not in the model index (use models_search)"))?;
            let d = db.describe(i);
            let mut t = d.short();
            if !d.role_why.is_empty() {
                t += &format!("\n  role evidence: {}", d.role_why.join("; "));
            }
            if let Some(e) = &d.error {
                t += &format!("\n  unreadable: {e}");
            }
            out.push(Out::Text(t));
            if detail {
                out.push(Out::Structured(serde_json::to_value(&d).unwrap_or_default()));
            }
        }
        "models_find_style" => {
            let role = match s("role") {
                Some(r) => Some(Role::parse(r).ok_or_else(|| format!("unknown role '{r}'"))?),
                None => None,
            };
            let size = match s("size") {
                Some(z) => Some(SizeClass::parse(z).ok_or_else(|| format!("size must be small, medium, large or huge, got '{z}'"))?),
                None => None,
            };
            let kind = match s("kind") {
                None => None,
                Some("mesh") => Some(Kind::Mesh),
                Some("billboard") => Some(Kind::Billboard),
                Some(k) => return Err(format!("kind must be mesh or billboard, got '{k}'")),
            };
            if let Some(c) = s("colour") {
                if cabal_style::db::ColourTarget::parse(c).is_none() {
                    return Err(format!("unknown colour '{c}': use a family name ({}) or #rrggbb", cabal_style::color::NAMED.iter().map(|n| n.0).collect::<Vec<_>>().join(", ")));
                }
            }
            if let Some(t) = s("theme") {
                if db.theme_by_name(t).is_empty() {
                    return Err(format!("no theme matches '{t}' (see style_themes)"));
                }
            }
            let rect = rect_arg(args)?;
            let fits = match s("fits") {
                None => None,
                Some("open") => Some(profile(db, &json!({}), map, rect)?),
                Some(m) => Some(db.profile_of_map(m, rect).ok_or_else(|| format!("no map '{m}' in the Data folder"))?),
            };
            let q = StyleQuery { theme: s("theme").map(String::from), role, colour: s("colour").map(String::from), size, kind, hide_effects: !args.get("include_effects").and_then(|v| v.as_bool()).unwrap_or(false), fits };
            let hits = db.search(&q);
            let limit = args.get("limit").and_then(|v| v.as_u64()).map_or(20, |v| v.clamp(1, 200) as usize);
            let off = args.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let mut t = format!("{} match{}", hits.len(), if hits.len() == 1 { "" } else { "es" });
            if hits.len() > limit {
                t += &format!(" (showing {}-{}; use offset)", off.min(hits.len()) + 1, (off + limit).min(hits.len()));
            }
            t += "\n";
            let page: Vec<&(usize, f32)> = hits.iter().skip(off).take(limit).collect();
            for (i, sc) in &page {
                t += &format!("{:.2}  {}\n", sc, db.describe(*i).short());
            }
            out.push(Out::Text(t));
            if detail {
                out.push(Out::Structured(json!(page.iter().map(|(i, sc)| json!({"score": sc, "model": db.describe(*i)})).collect::<Vec<_>>())));
            }
        }
        "style_themes" => {
            let ids: Vec<u32> = match s("query") {
                Some(q) => db.theme_by_name(q),
                None => db.themes.themes.iter().map(|t| t.id).collect(),
            };
            let mut t = format!("{} themes from {} maps ({} map families; copies counted once)\n", ids.len(), db.maps.len(), db.stats.map_families);
            for id in &ids {
                t += &db.themes.themes[*id as usize].short();
                t += "\n";
            }
            out.push(Out::Text(t));
            if detail {
                out.push(Out::Structured(json!(ids.iter().map(|i| &db.themes.themes[*i as usize]).collect::<Vec<_>>())));
            }
        }
        "map_colour_scheme" => {
            let p = profile(db, args, map, rect_arg(args)?)?;
            let sc = db.scheme(&p);
            out.push(Out::Text(scheme_text(&sc)));
            if detail {
                out.push(Out::Structured(serde_json::to_value(&sc).unwrap_or_default()));
            }
        }
        "map_misfits" => {
            let rect = rect_arg(args)?;
            let threshold = args.get("threshold").and_then(|v| v.as_f64()).unwrap_or(0.35) as f32;
            let limit = args.get("limit").and_then(|v| v.as_u64()).map_or(20, |v| v.clamp(1, 500) as usize);
            let (u, l, mi) = match s("map_name") {
                Some(n) => {
                    let mi = db.maps.iter().position(|x| x.name.eq_ignore_ascii_case(n.trim_end_matches(".mcl"))).ok_or_else(|| format!("no map '{n}' in the Data folder"))?;
                    (db.maps[mi].clone(), db.looks[mi].clone(), Some(mi))
                }
                None => {
                    let (u, l) = open_map(map, &db.data_dir).ok_or("no map open: open one or pass map_name")?;
                    let mi = db.maps.iter().position(|x| x.name.eq_ignore_ascii_case(&u.name));
                    (u, l, mi)
                }
            };
            let all = db.misfits(&u, Some(&l), mi, rect, usize::MAX);
            let total = all.len();
            let bad: Vec<_> = all.into_iter().filter(|m| m.score < threshold).take(limit).collect();
            let mut t = format!("{} of {} placed objects score below {threshold:.2}\n", bad.len(), total);
            for m in &bad {
                t += &format!("{} #{} {} at cell {},{}: {:.2} ({})\n", if m.stepable { "stepable" } else { "entity" }, m.entity, m.model, m.cell[0], m.cell[1], m.score, m.reason);
            }
            out.push(Out::Text(t));
            if detail {
                out.push(Out::Structured(json!(bad)));
            }
        }
        _ => return Err(format!("unknown tool {name}")),
    }
    Ok(out)
}
