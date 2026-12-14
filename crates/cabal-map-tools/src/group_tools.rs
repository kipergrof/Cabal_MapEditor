//! Batch entity tools: transform / clone / delete many models in one undo step.
use super::*;
use cabal_map::group::{GroupSpec, Pivot, Snap};

pub const NAMES: [&str; 3] = ["map_transform_entities", "map_clone_entities", "map_delete_entities"];

/// Ids from `ids`, or every entity matching `rect` / `block` / `name`. An empty selector is refused unless `all` is true.
fn select(sess: &Session, a: &A) -> Result<Vec<usize>, String> {
    let n = sess.ed.mcl.entities.len();
    let mut ids: Vec<usize> = match a.0.get("ids") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(v)) => v.iter().map(|x| x.as_u64().map(|i| i as usize).ok_or("'ids' must be non-negative integers")).collect::<Result<_, _>>()?,
        _ => return Err("'ids' must be an array of entity ids".into()),
    };
    if let Some(&bad) = ids.iter().find(|&&i| i >= n) {
        return Err(format!("entity {} does not exist ({} entities)", bad, n));
    }
    let rect = a.rect_or_block()?;
    let name = a.str("name").filter(|s| !s.is_empty());
    if ids.is_empty() && rect.is_none() && name.is_none() {
        if !a.bool("all", false) {
            return Err("give 'ids', or 'rect' / 'block' / 'name' filters, or all=true".into());
        }
        return Ok((0..n).collect());
    }
    if rect.is_some() || name.is_some() {
        let f = EntityFilter { rect, block: None, name: name.map(String::from), limit: None };
        let hits = sess.ed.list_entities(&f).map_err(e2s)?;
        let found: Vec<usize> = hits.items.iter().map(|e| e.id).collect();
        // with explicit ids the filters narrow them down
        ids = if ids.is_empty() { found } else { ids.into_iter().filter(|i| found.contains(i)).collect() };
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

fn spec(a: &A, ids: &[usize]) -> Result<GroupSpec, String> {
    let pivot = match (a.vec3("pivot")?, a.u("pivot_entity")?) {
        (Some(p), _) => Pivot::At(p),
        (None, Some(i)) => Pivot::Entity(i),
        _ => Pivot::Centroid,
    };
    let snap = match a.str("snap_ground") {
        None | Some("none") | Some("") => None,
        Some("origin") => Some(Snap::Origin),
        Some("bottom") => Some(Snap::Bottom),
        Some(o) => return Err(format!("snap_ground must be \"origin\" or \"bottom\", not \"{}\"", o)),
    };
    let s = GroupSpec {
        pivot,
        translate: a.vec3("translate")?.unwrap_or([0.0; 3]),
        yaw_deg: a.f("yaw")?.unwrap_or(0.0),
        scale: a.f("scale")?.unwrap_or(1.0),
        individual: a.bool("individual", false),
        snap,
        align_slope: a.bool("align_slope", false),
    };
    if !(s.scale > 0.0 && s.scale <= 1000.0) {
        return Err("'scale' must be a factor in (0, 1000]".into());
    }
    if ids.is_empty() {
        return Err("no entity matches".into());
    }
    Ok(s)
}

pub(crate) fn call(sess: &mut Session, name: &str, a: &A) -> ToolResult {
    let ids = select(sess, a)?;
    match name {
        "map_transform_entities" => {
            let s = spec(a, &ids)?;
            let r = sess.ed.group_edit(&ids, &s).map_err(e2s)?;
            let pivot = cabal_map::group::pivot_of(&sess.ed.mcl, &ids, s.pivot).map_err(e2s)?;
            let mut out = rep(sess, Report { summary: format!("{} of {} selected entities changed (pivot {:.1},{:.1},{:.1})", r.changed, ids.len(), pivot[0], pivot[1], pivot[2]), changed: r.changed })?;
            if r.changed == 0 {
                out.push(Out::Text("nothing changed: no undo step was recorded".into()));
            }
            Ok(out)
        }
        "map_clone_entities" => {
            if ids.is_empty() {
                return Err("no entity matches".into());
            }
            let (r, new) = sess.ed.clone_entities(&ids, a.vec3("offset")?.unwrap_or([100.0, 0.0, 0.0])).map_err(e2s)?;
            let list = if new.len() > 50 { format!("{}..{}", new[0], new[new.len() - 1]) } else { format!("{:?}", new) };
            rep(sess, Report { summary: format!("{}; new ids {}", r.summary, list), changed: r.changed })
        }
        _ => {
            if ids.is_empty() {
                return Err("no entity matches".into());
            }
            let r = sess.ed.remove_entities(&ids).map_err(e2s)?;
            rep(sess, r)
        }
    }
}

pub fn tool_defs() -> Vec<Value> {
    let v3 = |d: &str| json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": d});
    let rect = rect_p();
    let sel = |mut p: Value| {
        p["ids"] = json!({"type": "array", "items": {"type": "integer", "minimum": 0}, "description": "entity ids (see map_list_entities); with rect/name the filters narrow them down"});
        p["rect"] = rect.clone();
        p["block"] = json!({"type": "integer", "minimum": 0, "maximum": 63});
        p["name"] = json!({"type": "string", "description": "case-insensitive substring of the model path"});
        p["all"] = json!({"type": "boolean", "description": "select every entity (needed when no ids/filter is given)"});
        p
    };
    vec![
        tool(
            "map_transform_entities",
            "Transform many entities as ONE undo step. Applied in this order: scale, rotate (yaw), translate, snap_ground. Rotate and scale work about the pivot (default: centroid of the selection) and change positions AND each entity's own yaw/scale; individual=true rotates/scales each model in place. Pitch and roll are kept. Y is relative to the terrain; snap_ground=\"origin\" sets Y=0 (the model origin on the ground), \"bottom\" lifts the model so the lowest point of its rotated bounds box touches the ground; align_slope tilts the model to the terrain normal first (yaw kept). Select with ids or rect/block/name filters.",
            sel(json!({"translate": v3("world units dx,dy,dz"), "yaw": {"type": "number", "description": "degrees about the vertical axis (positive = +Z toward +X)"}, "scale": {"type": "number", "description": "uniform factor"}, "pivot": v3("x, relative y, z of the pivot"), "pivot_entity": {"type": "integer", "description": "use this entity's position as the pivot"}, "individual": {"type": "boolean"}, "snap_ground": {"type": "string", "enum": ["none", "origin", "bottom"]}, "align_slope": {"type": "boolean"}})),
            &[],
            true,
        ),
        tool("map_clone_entities", "Duplicate many entities in one undo step, shifted by 'offset' (default [100,0,0]). Returns the new ids (appended at the end).", sel(json!({"offset": v3("world units")})), &[], true),
        tool("map_delete_entities", "Delete many entities in one undo step (ids are those before the call; the remaining entities shift down).", sel(json!({})), &[], true),
    ]
}
