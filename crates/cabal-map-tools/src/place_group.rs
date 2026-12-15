//! MCP tool `map_place_group`: an anchor model plus items placed by relations; the editor solves the positions
//! (cabal_map::arrange). The AI says what stands next to what, never raw coordinates of every object.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::arrange::{Anchor, Face, Group, Item, Rel};
use cabal_map::edit::Rect;
use cabal_map::mcl::CELL;
use cabal_map::render::{render_view, Mark, ViewOptions};
use serde_json::{json, Value};

pub const OWNS: [&str; 1] = ["map_place_group"];

fn num(v: Option<&Value>, what: &str) -> Result<Option<f32>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(x) => x.as_f64().map(|f| Some(f as f32)).ok_or_else(|| format!("'{what}' must be a number")),
    }
}

fn scale_of(v: Option<&Value>) -> Result<[f32; 2], String> {
    match v {
        None | Some(Value::Null) => Ok([1.0, 1.0]),
        Some(Value::Array(a)) if a.len() == 2 => {
            let (x, y) = (a[0].as_f64().ok_or("scale must be numbers")? as f32, a[1].as_f64().ok_or("scale must be numbers")? as f32);
            Ok([x.min(y), x.max(y)])
        }
        Some(x) => x.as_f64().map(|f| [f as f32; 2]).ok_or_else(|| "'scale' must be a number or [min, max]".to_string()),
    }
}

pub(crate) fn parse(a: &A) -> Result<(Group, bool, bool), String> {
    let an = a.0.get("anchor").filter(|v| v.is_object()).ok_or("missing 'anchor' {model, at:[cx,cz], yaw?, scale?}")?;
    let model = an.get("model").and_then(|v| v.as_str()).ok_or("anchor.model is required")?.to_string();
    let at = an.get("at").and_then(|v| v.as_array()).filter(|v| v.len() == 2).ok_or("anchor.at must be [cx, cz] (cells)")?;
    let at = [at[0].as_f64().ok_or("anchor.at must be numbers")? as f32, at[1].as_f64().ok_or("anchor.at must be numbers")? as f32];
    if !(0.0..256.0).contains(&at[0]) || !(0.0..256.0).contains(&at[1]) {
        return Err("anchor.at must be inside the map (0..256 cells)".into());
    }
    let anchor = Anchor { model, at, yaw: num(an.get("yaw"), "anchor.yaw")?.unwrap_or(0.0), scale: scale_of(an.get("scale"))?[0] };
    let mut items = Vec::new();
    for (i, v) in a.0.get("items").and_then(|v| v.as_array()).cloned().unwrap_or_default().iter().enumerate() {
        let model = v.get("model").and_then(|x| x.as_str()).ok_or_else(|| format!("items[{i}].model is required"))?.to_string();
        let rel = Rel::parse(v.get("relation").or_else(|| v.get("rel")).and_then(|x| x.as_str()).ok_or_else(|| format!("items[{i}].relation is required"))?).map_err(|e| e.0)?;
        let target = match v.get("target") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if s == "anchor" => None,
            Some(x) => Some(x.as_u64().ok_or_else(|| format!("items[{i}].target must be \"anchor\" or an earlier item index"))? as usize),
        };
        let face = match v.get("face") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(Face::parse(s).map_err(|e| e.0)?),
            Some(x) => Some(Face::Yaw(x.as_f64().ok_or_else(|| format!("items[{i}].face must be a word or degrees"))? as f32)),
        };
        let count = v.get("count").and_then(|x| x.as_u64()).unwrap_or(1).clamp(1, 64) as usize;
        items.push(Item { model, rel, target, count, gap: num(v.get("gap"), "gap")?.unwrap_or(0.0).clamp(0.0, 40.0), face, scale: scale_of(v.get("scale"))? });
    }
    let g = Group { anchor, items, grid: a.bool("grid", true), avoid: a.bool("avoid", true), clear: a.bool("clear", false), seed: a.0.get("seed").and_then(|s| s.as_u64()).unwrap_or(1) };
    Ok((g, a.bool("dry_run", false), a.bool("preview", false)))
}

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    let (g, dry, preview) = parse(a)?;
    let sess = s.session_a(a)?;
    let r = sess.ed.place_group(&g, dry).map_err(|e| e.0)?;
    let short = |m: &str| m.rsplit(['\\', '/']).next().unwrap_or(m).to_string();
    let mut t = format!("{}group of {} objects around {} at cell [{:.0},{:.0}]:\n", if dry { "dry run (nothing changed): " } else { "" }, r.placed.iter().filter(|p| !p.note.as_deref().is_some_and(|n| n.contains("skipped"))).count(), short(&g.anchor.model), g.anchor.at[0], g.anchor.at[1]);
    for p in &r.placed {
        let who = p.item.map_or("anchor".to_string(), |i| format!("item {i}"));
        t += &format!("  {who} {} at cell [{:.1},{:.1}] yaw {:.0} scale {:.2}{}\n", short(&p.model), p.pos[0] / CELL, p.pos[2] / CELL, p.yaw, p.scale, p.note.as_deref().map(|n| format!(" ({n})")).unwrap_or_default());
    }
    if !r.removed.is_empty() {
        t += &format!("{} existing objects {} under the group: {}\n", r.removed.len(), if dry { "would be removed" } else { "removed" }, r.removed.iter().map(|x| short(&x.1)).collect::<Vec<_>>().join(", "));
    }
    if let Some(rep) = &r.report {
        let (u, re) = sess.ed.undo_depth();
        t += &format!("{} (undo steps: {u}, redo: {re})\n", rep.summary);
    }
    let mut out = vec![Out::Text(t)];
    if preview {
        let (cx, cz) = (g.anchor.at[0] as i32, g.anchor.at[1] as i32);
        let reach = r.placed.iter().map(|p| ((p.pos[0] / CELL - g.anchor.at[0]).abs().max((p.pos[2] / CELL - g.anchor.at[1]).abs())) as i32).max().unwrap_or(4) + 4;
        let rect = Rect::new((cx - reach).max(0), (cz - reach).max(0), (cx + reach).min(255), (cz + reach).min(255));
        let marks: Vec<Mark> = r.placed.iter().map(|p| Mark { x0: p.pos[0] / CELL, z0: p.pos[2] / CELL, x1: p.pos[0] / CELL, z1: p.pos[2] / CELL, colour: if p.item.is_none() { [255, 210, 40] } else if p.note.is_some() { [255, 70, 70] } else { [80, 220, 255] }, label: String::new(), dot: true }).collect();
        let o = ViewOptions { size: 512, ground: true, blocked: true, entities: !dry, marks, ..Default::default() };
        out.push(Out::Image(render_view(&sess.ed.mcl, rect, &o).map_err(|e| e.0)?.png));
    }
    Ok(out)
}

pub fn tool_defs() -> Vec<Value> {
    let face = json!({"description": "target (front toward the target), away, same (same yaw as the target: rows, walls), random, or degrees. Default: along/against = same, near = random, the rest = target"});
    vec![tool(
        "map_place_group",
        "Place a group of models by relations instead of coordinates: an anchor model at a cell, then items next to it (or to an earlier item) \
         as near, around (ring of count), along (a row continuing the target sideways: walls and fences, pieces touch), against (flush to its back), \
         front, behind, left, right. The editor computes positions from the model bounds, rests every object on the ground, turns built pieces on \
         the 90-degree grid (grid=true), keeps items off each other and off big existing objects (avoid=true) and reports what it adjusted. \
         Use it for every point of interest (camp: tent anchor, fire in front, crates against, palms near; ruin: wall along wall, statue in front). \
         Studies on AI scene layout found typed coordinates no better than random placement and solved relations far better. A model's front is its \
         local +Z. One undo step; dry_run shows the solution without changing the map; preview adds a top-down image (yellow anchor, blue items, red adjusted).",
        json!({
            "anchor": {"type": "object", "properties": {"model": {"type": "string"}, "at": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "cells [cx, cz]"}, "yaw": {"type": "number", "description": "degrees (snapped to 90 when grid)"}, "scale": {"type": "number"}}, "required": ["model", "at"]},
            "items": {"type": "array", "items": {"type": "object", "properties": {
                "model": {"type": "string"},
                "relation": {"type": "string", "enum": ["near", "around", "along", "against", "front", "behind", "left", "right"]},
                "target": {"description": "\"anchor\" (default) or the index of an earlier item (its first object)"},
                "count": {"type": "integer", "minimum": 1, "maximum": 64},
                "gap": {"type": "number", "description": "extra distance beyond touching, cells"},
                "face": face,
                "scale": {"description": "number or [min, max]"}
            }, "required": ["model", "relation"]}},
            "grid": {"type": "boolean", "description": "default true: anchor and same-facing items on the 90-degree grid"},
            "avoid": {"type": "boolean", "description": "default true"},
            "clear": {"type": "boolean", "description": "remove the existing objects under the group's footprints in the same undo step (clear the ground before building a point of interest); default false"},
            "seed": {"type": "integer"},
            "dry_run": {"type": "boolean"},
            "preview": {"type": "boolean"}
        }),
        &["anchor"],
        true,
    )]
}
