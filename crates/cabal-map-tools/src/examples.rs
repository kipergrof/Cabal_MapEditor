//! `map_examples`: real areas of the learned maps that show a theme (found by keywords in the model names), described
//! relative to their anchor model so the AI can rebuild the composition with map_place_group or copy it with a prefab.
//! Similar real exemplars beat rules and random examples in LLM layout studies (LayoutGPT); this hands them over.
use super::critique::{real_maps, Obj};
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::mcl::CELL;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub const OWNS: [&str; 1] = ["map_examples"];
pub const READ_ONLY: [&str; 1] = ["map_examples"];

/// Search window and step (cells); objects listed within `REACH` cells of the anchor.
const WIN: usize = 24;
const STEP: usize = 6;
const REACH: f32 = 12.0;

fn short(m: &str) -> &str {
    m.rsplit(['\\', '/']).next().unwrap_or(m)
}

#[derive(Clone, Debug, Serialize)]
pub struct Member {
    pub model: String,
    pub count: usize,
    /// Distance from the anchor (cells): min / median / max.
    pub dist: [f32; 3],
    /// Where it stands in the anchor's frame: front, behind, left, right (most common).
    pub side: String,
    /// faces anchor / away / same yaw as anchor / free.
    pub facing: String,
    /// map_place_group item that rebuilds it.
    pub item: Value,
}

#[derive(Clone, Debug, Serialize)]
pub struct Example {
    pub map: String,
    pub path: String,
    /// Cells (x0, z0, x1, z1) around the anchor.
    pub rect: [i32; 4],
    pub anchor: String,
    pub anchor_cell: [f32; 2],
    pub anchor_yaw: f32,
    pub matched: usize,
    pub objects: usize,
    pub members: Vec<Member>,
}

fn wrap(d: f32) -> f32 {
    (d + 180.0).rem_euclid(360.0) - 180.0
}

fn describe(map: &str, path: &str, o: &[Obj], anchor: usize, origin: (i32, i32)) -> Example {
    let a = &o[anchor];
    let ar = a.extent * 0.5;
    let near: Vec<&Obj> = o.iter().enumerate().filter(|(i, q)| *i != anchor && (q.x - a.x).hypot(q.z - a.z) <= REACH * CELL).map(|(_, q)| q).collect();
    let mut groups: BTreeMap<&str, Vec<&Obj>> = BTreeMap::new();
    for q in &near {
        groups.entry(q.model.as_str()).or_default().push(q);
    }
    let mut members: Vec<Member> = groups
        .into_iter()
        .map(|(model, qs)| {
            let mut d: Vec<f32> = qs.iter().map(|q| (q.x - a.x).hypot(q.z - a.z) / CELL).collect();
            d.sort_by(|x, y| x.partial_cmp(y).unwrap());
            let mut sides: BTreeMap<&str, usize> = BTreeMap::new();
            let mut faces: BTreeMap<&str, usize> = BTreeMap::new();
            for q in &qs {
                let (dx, dz) = (q.x - a.x, q.z - a.z);
                // into the anchor's frame: +Z front, +X right
                let (s, c) = (-a.yaw.to_radians()).sin_cos();
                let (lx, lz) = (dx * c + dz * s, -dx * s + dz * c);
                let side = if lz.abs() >= lx.abs() { if lz >= 0.0 { "front" } else { "behind" } } else if lx >= 0.0 { "right" } else { "left" };
                *sides.entry(side).or_default() += 1;
                let to_anchor = (-dx).atan2(-dz).to_degrees();
                // exact same yaw first (rows, walls); 30 deg: objects beside the anchor's axis still read as facing it
                let f = if wrap(q.yaw - a.yaw).abs() < 5.0 {
                    "same yaw as anchor"
                } else if wrap(q.yaw - to_anchor).abs() < 30.0 {
                    "faces anchor"
                } else if wrap(q.yaw - to_anchor - 180.0).abs() < 30.0 {
                    "away"
                } else {
                    "free"
                };
                *faces.entry(f).or_default() += 1;
            }
            let top = |m: &BTreeMap<&str, usize>| m.iter().max_by_key(|x| x.1).map(|x| x.0.to_string()).unwrap_or_default();
            let (side, facing) = (top(&sides), top(&faces));
            let med = d[d.len() / 2];
            let own = qs.iter().map(|q| q.extent).sum::<f32>() / qs.len() as f32 * 0.5;
            let gap = ((med * CELL - ar - own) / CELL).max(0.0);
            let face = match facing.as_str() {
                "faces anchor" => "target",
                "away" => "away",
                "same yaw as anchor" => "same",
                _ => "random",
            };
            let spread = sides.len() >= 3 && qs.len() >= 3;
            let relation = if spread { "around" } else if gap < 0.6 { side.as_str() } else { "near" };
            let scale = qs.iter().map(|q| q.scale).fold(f32::MAX, f32::min);
            let scale_hi = qs.iter().map(|q| q.scale).fold(f32::MIN, f32::max);
            // f64 so the JSON shows 1.79, not the f32 expansion 1.7899999618530273
            let r2 = |v: f32| (v as f64 * 100.0).round() / 100.0;
            let item = json!({"model": model, "relation": relation, "count": qs.len(), "gap": (gap as f64 * 10.0).round() / 10.0, "face": face, "scale": [r2(scale), r2(scale_hi)]});
            Member { model: model.to_string(), count: qs.len(), dist: [d[0], med, d[d.len() - 1]], side, facing, item }
        })
        .collect();
    members.sort_by(|x, y| x.dist[1].partial_cmp(&y.dist[1]).unwrap());
    let (cx, cz) = ((a.x / CELL) as i32 - origin.0 * 256, (a.z / CELL) as i32 - origin.1 * 256);
    let r = REACH as i32;
    Example {
        map: map.to_string(),
        path: path.to_string(),
        rect: [(cx - r).max(0), (cz - r).max(0), (cx + r).min(255), (cz + r).min(255)],
        anchor: a.model.clone(),
        anchor_cell: [a.x / CELL - origin.0 as f32 * 256.0, a.z / CELL - origin.1 as f32 * 256.0],
        anchor_yaw: a.yaw,
        matched: 0,
        objects: near.len() + 1,
        members,
    }
}

/// Best windows of the learned maps for `keywords` (matched in model file names), at most 2 per map.
pub fn find(maps: &[(String, String, Vec<Obj>)], keywords: &[String], top: usize) -> Vec<Example> {
    let kw: Vec<String> = keywords.iter().map(|k| k.to_lowercase()).filter(|k| !k.is_empty()).collect();
    let hit = |m: &str| kw.iter().any(|k| short(m).contains(k.as_str()));
    let mut cands: Vec<(usize, usize, [usize; 2])> = Vec::new(); // (score, map, window origin)
    for (mi, (_, _, o)) in maps.iter().enumerate() {
        // prefix sums of matched objects per cell
        let mut ps = vec![0usize; 257 * 257];
        let mut grid = vec![0usize; 256 * 256];
        for q in o.iter().filter(|q| hit(&q.model)) {
            let (cx, cz) = ((q.x / CELL).floor() as i64, (q.z / CELL).floor() as i64);
            if (0..256).contains(&cx) && (0..256).contains(&cz) {
                grid[cx as usize * 256 + cz as usize] += 1;
            }
        }
        for x in 0..256 {
            for z in 0..256 {
                ps[(x + 1) * 257 + z + 1] = grid[x * 256 + z] + ps[x * 257 + z + 1] + ps[(x + 1) * 257 + z] - ps[x * 257 + z];
            }
        }
        let sum = |x0: usize, z0: usize| ps[(x0 + WIN) * 257 + z0 + WIN] - ps[x0 * 257 + z0 + WIN] - ps[(x0 + WIN) * 257 + z0] + ps[x0 * 257 + z0];
        for x0 in (0..=256 - WIN).step_by(STEP) {
            for z0 in (0..=256 - WIN).step_by(STEP) {
                let n = sum(x0, z0);
                if n >= 2 {
                    cands.push((n, mi, [x0, z0]));
                }
            }
        }
    }
    cands.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut out: Vec<Example> = Vec::new();
    let mut taken: Vec<(usize, [usize; 2])> = Vec::new();
    for (n, mi, w) in cands {
        if out.len() >= top {
            break;
        }
        if taken.iter().filter(|t| t.0 == mi).count() >= 2 || taken.iter().any(|t| t.0 == mi && t.1[0].abs_diff(w[0]) < WIN && t.1[1].abs_diff(w[1]) < WIN) {
            continue;
        }
        let (name, path, o) = &maps[mi];
        // anchor: the biggest matching model in the window
        let inside = |q: &Obj| {
            let (cx, cz) = ((q.x / CELL) as usize, (q.z / CELL) as usize);
            cx >= w[0] && cx < w[0] + WIN && cz >= w[1] && cz < w[1] + WIN
        };
        let Some(anchor) = o.iter().enumerate().filter(|(_, q)| hit(&q.model) && inside(q)).max_by(|a, b| a.1.extent.partial_cmp(&b.1.extent).unwrap()).map(|(i, _)| i) else { continue };
        let mut ex = describe(name, path, o, anchor, (0, 0));
        ex.matched = n;
        taken.push((mi, w));
        out.push(ex);
    }
    out
}

pub fn text(ex: &[Example], keywords: &[String]) -> String {
    if ex.is_empty() {
        return format!("no real area found for {:?}: try other words (parts of model file names: oil, bone, skull, well, tent, wall, statue, gate, tree...) or models_find_style", keywords);
    }
    let mut s = format!("{} real area(s) for {:?} (rebuild with map_place_group: anchor + the items below, or copy exactly: map_open <path>, prefab_save rect, prefab_place):\n", ex.len(), keywords);
    for (i, e) in ex.iter().enumerate() {
        s += &format!(
            "\n#{} {} rect [{},{},{},{}] ({} matching objects, {} objects within {REACH:.0} cells)\n   anchor {} at cell [{:.0},{:.0}] yaw {:.0}\n",
            i + 1,
            e.map,
            e.rect[0],
            e.rect[1],
            e.rect[2],
            e.rect[3],
            e.matched,
            e.objects,
            short(&e.anchor),
            e.anchor_cell[0],
            e.anchor_cell[1],
            e.anchor_yaw
        );
        for m in e.members.iter().take(14) {
            s += &format!("   - {} x{}: {:.1}..{:.1} cells ({}), {}, {}\n", short(&m.model), m.count, m.dist[0], m.dist[2], m.side, m.facing, m.item);
        }
        if e.members.len() > 14 {
            s += &format!("   (+{} more models)\n", e.members.len() - 14);
        }
    }
    s
}

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    let keywords: Vec<String> = match a.0.get("keywords") {
        Some(Value::Array(v)) => v.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        Some(Value::String(t)) => t.split([',', ' ']).filter(|x| !x.is_empty()).map(String::from).collect(),
        _ => Vec::new(),
    };
    if keywords.is_empty() {
        return Err("give 'keywords': parts of model file names for the theme, e.g. [\"oil\", \"tong\"] or [\"bone\", \"skull\"]".into());
    }
    // style: limit the search to the maps of the style (as map_generation_brief does) unless 'only' is given
    let style = a.str("style").unwrap_or("");
    let auto = super::generation_brief::style_to_maps(style);
    let lib = if !auto.is_empty() && a.0.get("only").is_none() {
        let mut args2 = a.0.clone();
        if let Some(obj) = args2.as_object_mut() {
            obj.insert("only".into(), json!(auto));
        }
        super::patterns_tool::library_pub(s, &A(&args2))?
    } else {
        super::patterns_tool::library_pub(s, a)?
    };
    let paths: Vec<(String, PathBuf)> = lib.learned().iter().map(|(p, e)| (e.profile.map.clone(), p.clone())).collect();
    let real = real_maps(&paths)?;
    let maps: Vec<(String, String, Vec<Obj>)> = real.iter().zip(&paths).map(|((n, o), (_, p))| (n.clone(), p.display().to_string(), o.clone())).collect();
    let ex = find(&maps, &keywords, a.u("top")?.unwrap_or(3).clamp(1, 8));
    Ok(vec![Out::Text(text(&ex, &keywords)), Out::Structured(json!({"examples": ex}))])
}

pub fn tool_defs() -> Vec<Value> {
    vec![tool(
        "map_examples",
        "Real areas of the learned maps that show a theme, found by keywords in the model file names (oil, bone, skull, well, tent, wall, statue, \
         tree...). Each example names the map, the area, its anchor model and every model around it: how many, how far from the anchor, on which \
         side, which way it faces, and a ready map_place_group item. Call it for every region theme of the design plan before building the \
         region's point of interest, and rebuild the composition (or copy it with prefab_save/prefab_place): studies on AI layout found similar \
         real examples far better than rules or random examples. Learning set as in patterns_style (maps_dir, only, exclude; default all maps).",
        json!({
            "keywords": {"description": "array of strings or a comma separated string"},
            "top": {"type": "integer", "minimum": 1, "maximum": 8, "description": "examples (default 3, at most 2 per map)"},
            "style": {"type": "string", "description": "search only the maps of this style (desert, snow, jungle, city, dungeon, lake), so the models fit the map"},
            "maps_dir": {"type": "string"},
            "only": {"type": "array", "items": {"type": "string"}},
            "exclude": {"type": "array", "items": {"type": "string"}},
            "refresh": {"type": "boolean"}
        }),
        &["keywords"],
        false,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(model: &str, x: f32, z: f32, yaw: f32) -> Obj {
        Obj { model: model.into(), x, z, yaw, scale: 1.0, extent: 200.0, walkable: true }
    }

    #[test]
    fn finds_the_oil_field_and_describes_it_around_its_anchor() {
        // an oil field: a big tank, barrels in front facing it, a fence along; elsewhere unrelated trees
        let mut o = vec![Obj { extent: 600.0, ..obj("object\\desert\\f_oilbank.ebm", 10000.0, 10000.0, 0.0) }];
        for k in 0..3 {
            o.push(obj("object\\desert\\f_oil01.ebm", 9800.0 + k as f32 * 200.0, 10500.0, 180.0));
        }
        o.push(obj("object\\desert\\fence.ebm", 10000.0, 9500.0, 0.0));
        for k in 0..20 {
            o.push(obj("object\\desert\\tree.ebm", 20000.0 + k as f32 * 150.0, 20000.0, 30.0));
        }
        let maps = vec![("world_x".to_string(), "x.mcl".to_string(), o)];
        let ex = find(&maps, &["oil".into()], 3);
        assert_eq!(ex.len(), 1, "one area");
        let e = &ex[0];
        assert!(e.anchor.ends_with("f_oilbank.ebm"));
        let barrels = e.members.iter().find(|m| m.model.ends_with("f_oil01.ebm")).unwrap();
        assert_eq!((barrels.count, barrels.side.as_str(), barrels.facing.as_str()), (3, "front", "faces anchor"), "{barrels:?}");
        let fence = e.members.iter().find(|m| m.model.ends_with("fence.ebm")).unwrap();
        assert_eq!((fence.side.as_str(), fence.facing.as_str()), ("behind", "same yaw as anchor"), "{fence:?}");
        assert!(!e.members.iter().any(|m| m.model.ends_with("tree.ebm")), "far trees are not part of it");
        assert!(find(&maps, &["nothing".into()], 3).is_empty());
    }
}
