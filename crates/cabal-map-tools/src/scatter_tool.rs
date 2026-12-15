//! MCP tools `map_scatter` and `map_scatter_erase`: JSON front end of `cabal_map::scatter`.
use super::{e2s, rep, tool, Out, Session, ToolResult, A};
use crate::autofill::{apply as autofill_apply, preview, Mode, Params, Scope};
use cabal_map::group::Snap;
use cabal_map::mcl::CELL;
use cabal_map::scatter::*;
use serde_json::{json, Value};

const LIST_CAP: usize = 100;

fn region_schema() -> Value {
    json!({
        "type": "object",
        "description": "world units (1 cell = 100). shape circle {center:[x,z], radius}, stroke {points:[[x,z],...], radius} (a brush path), rect {min:[x,z], max:[x,z]}, polygon {points:[[x,z],...]}, cells {rect:[cx0,cz0,cx1,cz1]} or {cells:[[cx,cz],...]} (cell units)",
        "properties": {"shape": {"type": "string", "enum": ["circle", "stroke", "rect", "polygon", "cells"]}}
    })
}

pub fn tool_defs() -> Vec<Value> {
    let v2 = json!({"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2});
    vec![
        tool(
            "map_scatter",
            "Scatter a weighted mix of models over a region, on the visual ground (model brush; same code as the editor's Scatter tool). \
             Real maps cluster objects (points of interest, ridge feet, blocking clumps on the floors): scatter per area and purpose, not the whole map at one density (see map_generation_brief). \
             Deterministic for a given seed. density = objects per 10x10 cells; objects of the palette models already in the region count toward it \
             (additive=true: they do not), so repeating the call over the same region adds nothing once the density is reached. Spacing holds against every object on the map and the new ones. \
             Masks reject spots (walkable / blocked cells, slope, height, water, ground textures, distance from walkable cells, NPCs, warps). \
             dry_run returns counts, the reasons spots were rejected and the planned objects without changing the map. One undo step. \
             Models not yet in the map's table need their .EBM in the Data folder or bounds_min / bounds_max.",
            json!({
                "region": region_schema(),
                "palette": {"type": "array", "minItems": 1, "items": {"type": "object", "properties": {
                    "model": {"type": "string", "description": "path relative to Data\\Object as the map's table stores it"},
                    "weight": {"type": "number", "description": "relative share (default 1)"},
                    "scale": {"description": "number, or [min, max] drawn uniformly (default 1)"},
                    "yaw": {"description": "\"random\" (default), degrees, or [min, max] degrees"},
                    "spacing": {"type": "number", "description": "least distance to any other object origin, world units (default 100)"},
                    "y_offset": {"type": "number", "description": "added to the resting height (default 0)"},
                    "snap": {"type": "string", "enum": ["origin", "bottom"], "description": "origin (default): the model origin rests on the ground; bottom: the lowest point of its bounds"},
                    "max_tilt": {"type": "number", "description": "0 (default) = upright; else lean toward the slope by at most this many degrees"},
                    "bounds_min": {"type": "array", "items": {"type": "number"}}, "bounds_max": {"type": "array", "items": {"type": "number"}}
                }, "required": ["model"]}},
                "density": {"type": "number", "description": "objects per 10x10 cells (1,000,000 square world units); default 1"},
                "seed": {"type": "integer", "description": "default 1"},
                "cluster": {"type": "object", "description": "clumps instead of an even spread: spacing = mean distance of clump centres, radius = clump size (sigma), seed (default = seed)", "properties": {"spacing": {"type": "number"}, "radius": {"type": "number"}, "seed": {"type": "integer"}}},
                "masks": {"type": "object", "properties": {
                    "skip_walkable": {"type": "boolean"}, "skip_blocked": {"type": "boolean"},
                    "slope": v2.clone(), "height": v2.clone(),
                    "water": {"type": "string", "enum": ["any", "skip", "only"], "description": "skip = not under water, only = only under water"},
                    "textures": {"type": "array", "items": {"type": "integer"}, "description": "ground texture ids"},
                    "textures_mode": {"type": "string", "enum": ["only", "not"], "description": "default only"},
                    "path_distance": {"description": "[min, max] world units from the nearest walkable cell (cell resolution)", "type": "array", "items": {"type": "number"}},
                    "npc_clearance": {"type": "number"}, "warp_clearance": {"type": "number"},
                    "allow_under_floor": {"type": "boolean", "description": "default false: spots where a floor or stairs hide the ground are skipped"}
                }},
                "dry_run": {"type": "boolean", "description": "plan only, change nothing"},
                "additive": {"type": "boolean", "description": "add 'density' on top of the palette models already in the region instead of counting them toward it (default false; use it when building a map in several passes with shared models)"},
                "mark_blocked": {"type": "boolean", "description": "afterwards block the cells under the new solid models with the walkability auto-fill (needs the Data folder; same undo step; default false)"}
            }),
            &["region", "palette"],
            true,
        ),
        tool(
            "map_scatter_erase",
            "Remove placed objects whose origin lies in a region (the eraser of the model brush). Give 'models' to remove only those models, or all=true for every object. One undo step; dry_run counts only.",
            json!({"region": region_schema(), "models": {"type": "array", "items": {"type": "string"}}, "all": {"type": "boolean"}, "dry_run": {"type": "boolean"}}),
            &["region"],
            true,
        ),
    ]
}

fn num(v: &Value, what: &str) -> Result<f32, String> {
    v.as_f64().map(|x| x as f32).ok_or_else(|| format!("{what} must be a number"))
}

fn pair(v: Option<&Value>, what: &str) -> Result<Option<[f32; 2]>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) if a.len() == 2 => Ok(Some([num(&a[0], what)?, num(&a[1], what)?])),
        _ => Err(format!("{what} must be [a, b]")),
    }
}

fn points(v: Option<&Value>, what: &str) -> Result<Vec<[f32; 2]>, String> {
    match v {
        Some(Value::Array(a)) => a.iter().map(|p| pair(Some(p), what)?.ok_or_else(|| format!("{what} must be [x, z] pairs"))).collect(),
        _ => Err(format!("{what} must be an array of [x, z] pairs")),
    }
}

pub fn parse_region(v: &Value) -> Result<Region, String> {
    let shape = v.get("shape").and_then(|s| s.as_str()).ok_or("region.shape is required (circle, stroke, rect, polygon, cells)")?;
    let radius = || v.get("radius").map(|r| num(r, "region.radius")).transpose()?.ok_or_else(|| "region.radius is required".to_string());
    Ok(match shape {
        "circle" => Region::Stroke { points: vec![pair(v.get("center"), "region.center")?.ok_or("region.center [x, z] is required")?], radius: radius()? },
        "stroke" => Region::Stroke { points: points(v.get("points"), "region.points")?, radius: radius()? },
        "rect" => Region::Rect { min: pair(v.get("min"), "region.min")?.ok_or("region.min is required")?, max: pair(v.get("max"), "region.max")?.ok_or("region.max is required")? },
        "polygon" => Region::Polygon(points(v.get("points"), "region.points")?),
        "cells" => {
            if let Some(Value::Array(r)) = v.get("rect") {
                let n: Vec<i64> = r.iter().filter_map(|x| x.as_i64()).collect();
                if n.len() != 4 {
                    return Err("region.rect must be [cx0, cz0, cx1, cz1]".into());
                }
                let (x0, x1, z0, z1) = (n[0].min(n[2]).clamp(0, 255) as i32, n[0].max(n[2]).clamp(0, 255) as i32, n[1].min(n[3]).clamp(0, 255) as i32, n[1].max(n[3]).clamp(0, 255) as i32);
                Region::Cells((x0..=x1).flat_map(|x| (z0..=z1).map(move |z| (x, z))).collect())
            } else {
                let c = v.get("cells").and_then(|c| c.as_array()).ok_or("region.cells or region.rect is required")?;
                Region::Cells(c.iter().map(|p| match p.as_array().map(|a| (a.first().and_then(|x| x.as_i64()), a.get(1).and_then(|x| x.as_i64()))) {
                    Some((Some(x), Some(z))) => Ok((x as i32, z as i32)),
                    _ => Err("region.cells must be [cx, cz] pairs".to_string()),
                }).collect::<Result<_, _>>()?)
            }
        }
        s => return Err(format!("unknown region shape '{s}'")),
    })
}

fn vec3(v: Option<&Value>, what: &str) -> Result<Option<[f32; 3]>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(a)) if a.len() == 3 => Ok(Some([num(&a[0], what)?, num(&a[1], what)?, num(&a[2], what)?])),
        _ => Err(format!("{what} must be [x, y, z]")),
    }
}

fn item(v: &Value) -> Result<PaletteItem, String> {
    let model = v.get("model").and_then(|m| m.as_str()).ok_or("every palette entry needs 'model'")?;
    let mut it = PaletteItem::new(model);
    let f = |k: &str| v.get(k).filter(|x| !x.is_null()).map(|x| num(x, k)).transpose();
    if let Some(w) = f("weight")? {
        it.weight = w;
    }
    if let Some(s) = f("spacing")? {
        it.spacing = s;
    }
    if let Some(s) = f("y_offset")? {
        it.y_offset = s;
    }
    if let Some(s) = f("max_tilt")? {
        it.max_tilt = s;
    }
    it.scale = match v.get("scale") {
        None | Some(Value::Null) => [1.0, 1.0],
        Some(Value::Array(_)) => pair(v.get("scale"), "scale")?.unwrap(),
        Some(n) => [num(n, "scale")?; 2],
    };
    it.yaw = match v.get("yaw") {
        None | Some(Value::Null) => YawMode::Random,
        Some(Value::String(s)) if s == "random" => YawMode::Random,
        Some(Value::Array(_)) => {
            let p = pair(v.get("yaw"), "yaw")?.unwrap();
            YawMode::Range(p[0], p[1])
        }
        Some(n) => YawMode::Fixed(n.as_f64().ok_or("yaw must be \"random\", degrees or [min, max]")? as f32),
    };
    it.snap = match v.get("snap").and_then(|s| s.as_str()) {
        None | Some("origin") => Snap::Origin,
        Some("bottom") => Snap::Bottom,
        Some(s) => return Err(format!("unknown snap '{s}' (origin, bottom)")),
    };
    if let (Some(a), Some(b)) = (vec3(v.get("bounds_min"), "bounds_min")?, vec3(v.get("bounds_max"), "bounds_max")?) {
        it.bounds = Some((a, b));
    }
    Ok(it)
}

pub fn parse_scatter(a: &A) -> Result<Scatter, String> {
    let region = parse_region(a.0.get("region").ok_or("missing 'region'")?)?;
    let palette = a.0.get("palette").and_then(|p| p.as_array()).ok_or("missing 'palette' (array)")?.iter().map(item).collect::<Result<Vec<_>, _>>()?;
    let seed = a.0.get("seed").and_then(|s| s.as_u64()).unwrap_or(1);
    let mut sc = Scatter::new(region, palette, a.f("density")?.unwrap_or(1.0), seed);
    sc.additive = a.bool("additive", false);
    if let Some(c) = a.0.get("cluster").filter(|c| c.is_object()) {
        let g = |k: &str| c.get(k).map(|x| num(x, k)).transpose();
        sc.cluster = Some(Cluster { spacing: g("spacing")?.ok_or("cluster.spacing is required")?, radius: g("radius")?.ok_or("cluster.radius is required")?, seed: c.get("seed").and_then(|s| s.as_u64()).unwrap_or(seed) });
    }
    if let Some(m) = a.0.get("masks").filter(|m| m.is_object()) {
        let mk = &mut sc.masks;
        let flag = |k: &str| m.get(k).and_then(|b| b.as_bool()).unwrap_or(false);
        mk.skip_walkable = flag("skip_walkable");
        mk.skip_blocked = flag("skip_blocked");
        mk.slope = pair(m.get("slope"), "masks.slope")?;
        mk.height = pair(m.get("height"), "masks.height")?;
        mk.path_dist = pair(m.get("path_distance"), "masks.path_distance")?;
        mk.water = match m.get("water").and_then(|w| w.as_str()) {
            None | Some("any") => WaterMask::Any,
            Some("skip") => WaterMask::SkipUnder,
            Some("only") => WaterMask::OnlyUnder,
            Some(w) => return Err(format!("masks.water must be any, skip or only (got '{w}')")),
        };
        if let Some(t) = m.get("textures").and_then(|t| t.as_array()).filter(|t| !t.is_empty()) {
            let only = match m.get("textures_mode").and_then(|s| s.as_str()) {
                None | Some("only") => true,
                Some("not") => false,
                Some(s) => return Err(format!("masks.textures_mode must be only or not (got '{s}')")),
            };
            mk.texture = Some(TextureMask { textures: t.iter().filter_map(|x| x.as_u64().map(|n| n as u32)).collect(), only });
        }
        mk.npc_clearance = m.get("npc_clearance").map(|x| num(x, "npc_clearance")).transpose()?.unwrap_or(0.0);
        mk.warp_clearance = m.get("warp_clearance").map(|x| num(x, "warp_clearance")).transpose()?.unwrap_or(0.0);
        mk.skip_stepable = !flag("allow_under_floor");
    }
    Ok(sc)
}

fn plan_json(p: &ScatterPlan, dry: bool) -> Value {
    let rejected: serde_json::Map<String, Value> = p.rejected.iter().filter(|r| r.1 > 0).map(|r| (r.0.name().to_string(), json!(r.1))).collect();
    let spots: Vec<Value> = p.spots.iter().map(|s| json!({"x": s.pos[0], "z": s.pos[1], "reason": s.reason.name()})).collect();
    let mut v = json!({"placed": p.placements.len(), "wanted": p.wanted, "target": p.target, "existing": p.existing, "area_cells": p.area / (CELL * CELL), "attempts": p.attempts, "rejected": rejected, "rejected_spots": spots, "dry_run": dry});
    if dry {
        v["placements"] = Value::Array(p.placements.iter().take(LIST_CAP).map(|q| json!({"model": q.model, "pos": q.pos, "rot": q.rot, "scale": q.scale[0]})).collect());
        v["placements_truncated"] = json!(p.placements.len() > LIST_CAP);
    }
    v
}

pub fn run(sess: &mut Session, a: &A, fallback_data: Option<std::path::PathBuf>) -> ToolResult {
    let mut sc = parse_scatter(a)?;
    let dry = a.bool("dry_run", false);
    if sess.ed.data_dir.is_none() {
        sess.ed.data_dir = fallback_data.clone();
    }
    sess.ed.scatter_resolve(&mut sc);
    if dry {
        let p = plan(&sess.ed.mcl, &sc).map_err(e2s)?;
        return Ok(vec![Out::Text(format!("dry run, nothing changed\n{}", p.summary())), Out::Structured(plan_json(&p, true))]);
    }
    let first_new = sess.ed.mcl.entities.len();
    let mark = a.bool("mark_blocked", false);
    if mark && sess.ed.data_dir.is_none() {
        return Err("mark_blocked needs the Data folder (models are read from Data\\Object)".into());
    }
    sess.ed.begin_stroke();
    let mut applied = false;
    let res = (|| -> Result<(ScatterPlan, String), String> {
        let (p, r) = sess.ed.scatter(&sc).map_err(e2s)?;
        applied = !p.placements.is_empty();
        let mut msg = r.summary;
        if mark && !p.placements.is_empty() {
            let ids: Vec<usize> = (first_new..sess.ed.mcl.entities.len()).collect();
            let dd = sess.ed.data_dir.clone();
            let pv = {
                let mut st = crate::autofill_tool::store().lock().map_err(|_| "model cache poisoned".to_string())?;
                st.set_data_dir(dd);
                preview(&sess.ed.mcl, &mut st, &Params::default(), &Scope::Entities(ids), Mode::AddOnly).map_err(e2s)?
            };
            let ar = autofill_apply(&mut sess.ed, &pv).map_err(e2s)?;
            msg += &format!("; {}", ar.summary);
        }
        Ok((p, msg))
    })();
    match res {
        Ok((p, msg)) => {
            sess.ed.end_stroke(!p.placements.is_empty());
            let (u, re) = sess.ed.undo_depth();
            Ok(vec![Out::Text(format!("{}\n{}\n(undo steps: {}, redo: {})", msg, p.summary(), u, re)), Out::Structured(plan_json(&p, false))])
        }
        Err(e) => {
            // a failure after the objects were placed takes them out again
            sess.ed.end_stroke(applied);
            if applied {
                let _ = sess.ed.undo();
            }
            Err(e)
        }
    }
}

pub fn run_erase(sess: &mut Session, a: &A) -> ToolResult {
    let region = parse_region(a.0.get("region").ok_or("missing 'region'")?)?;
    let models: Option<Vec<String>> = match a.0.get("models") {
        Some(Value::Array(m)) if !m.is_empty() => Some(m.iter().filter_map(|x| x.as_str().map(String::from)).collect()),
        _ => None,
    };
    if models.is_none() && !a.bool("all", false) {
        return Err("give 'models' (only those are removed) or all=true (every object under the region)".into());
    }
    let ids = erase_ids(&sess.ed.mcl, &region, models.as_deref()).map_err(e2s)?;
    let structured = json!({"count": ids.len(), "ids": ids.iter().take(LIST_CAP).collect::<Vec<_>>(), "dry_run": a.bool("dry_run", false)});
    if a.bool("dry_run", false) {
        return Ok(vec![Out::Text(format!("dry run: {} objects would be removed", ids.len())), Out::Structured(structured)]);
    }
    let r = sess.ed.remove_entities(&ids).map_err(e2s)?;
    let mut out = rep(sess, r)?;
    out.push(Out::Structured(structured));
    Ok(out)
}
