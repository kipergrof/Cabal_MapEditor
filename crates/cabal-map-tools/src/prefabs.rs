//! Prefab save/list/place/delete MCP tools.
//! Prefab files live in `<workspace>/prefabs/<name>.prefab.json`; they hold model references and
//! relative transforms only — no model data.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::edit::{quat_mul, NewEntity, Rect};
use cabal_map::group::rotate_vec;
use cabal_map::mcl::CELL;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const OWNS: [&str; 4] = ["prefab_save", "prefab_list", "prefab_place", "prefab_delete"];
pub const READ_ONLY: [&str; 1] = ["prefab_list"];

// ---- helpers --------------------------------------------------------------------------------------------------

fn prefabs_dir(workspace: &Path) -> PathBuf {
    workspace.join("prefabs")
}

fn prefab_path(workspace: &Path, name: &str) -> PathBuf {
    prefabs_dir(workspace).join(format!("{}.prefab.json", name))
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 64 {
        return Err(format!("prefab name must be 1..64 chars, got {}", name.len()));
    }
    if !name.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c)) {
        return Err(format!("prefab name '{}' must contain only alphanumeric, _, -, or .", name));
    }
    Ok(())
}

/// Yaw quaternion (degrees about +Y): offsets and object rotations of a turned prefab use the same one, so the group
/// turns as a whole and pieces that lined up still line up.
fn yaw_q(degrees: i32) -> [f32; 4] {
    let h = (degrees as f32).to_radians() / 2.0;
    [0.0, h.sin(), 0.0, h.cos()]
}

/// Water surface meshes belong to the map's water, not to a group of objects.
fn is_water(model: &str) -> bool {
    model.to_lowercase().ends_with(".ewt")
}

// ---- tool handlers --------------------------------------------------------------------------------------------

pub(crate) fn call(s: &mut Sessions, name: &str, a: &A) -> ToolResult {
    match name {
        "prefab_save" => save(s, a),
        "prefab_list" => list(s, a),
        "prefab_place" => place(s, a),
        "prefab_delete" => delete(s, a),
        _ => Err(format!("prefabs: unhandled tool '{}'", name)),
    }
}

fn save(s: &mut Sessions, a: &A) -> ToolResult {
    let name = a.req_str("name")?;
    validate_name(name)?;

    // rect [x0,z0,x1,z1]
    let rect_arr = a.0.get("rect").and_then(|v| v.as_array()).ok_or("missing 'rect' [x0,z0,x1,z1]")?;
    if rect_arr.len() != 4 || !rect_arr.iter().all(|x| x.as_i64().is_some()) {
        return Err("'rect' must be [x0,z0,x1,z1] (integers)".into());
    }
    let rv: Vec<i32> = rect_arr.iter().map(|x| x.as_i64().unwrap() as i32).collect();
    let rect = Rect::new(rv[0].min(rv[2]), rv[1].min(rv[3]), rv[0].max(rv[2]), rv[1].max(rv[3]));
    rect.check().map_err(|e| e.0.clone())?;

    let _walk_overrides = a.bool("walk_overrides", false);

    let sess = s.session_a(a)?;

    // pivot = centroid cell of the rect
    let (cx, cz) = (((rect.x0 + rect.x1) as f32 / 2.0).floor() as i32, ((rect.z0 + rect.z1) as f32 / 2.0).floor() as i32);
    let pivot_world = [cx as f32 * CELL + CELL * 0.5, 0.0_f32, cz as f32 * CELL + CELL * 0.5];

    // collect entities inside rect
    let mut entities = Vec::new();
    let mut water = 0;
    for e in &sess.ed.mcl.entities {
        let ecx = (e.pos[0] / CELL).floor() as i32;
        let ecz = (e.pos[2] / CELL).floor() as i32;
        if rect.contains(ecx, ecz) {
            let model = sess.ed.mcl.stuff_name(e.stuff);
            if is_water(&model) {
                water += 1;
                continue;
            }
            // bounds travel with the prefab: placing it needs no .EBM file
            let bounds = sess.ed.mcl.stuffs.get(e.stuff as usize).map(|st| json!([st.vmin, st.vmax]));
            entities.push(json!({
                "model": model,
                "pos": [e.pos[0] - pivot_world[0], e.pos[1] - pivot_world[1], e.pos[2] - pivot_world[2]],
                "rot": e.rot,
                "scale": e.scale,
                "bounds": bounds,
            }));
        }
    }

    // walk_overrides: blocked cells inside rect relative to pivot
    let walk_arr: Vec<Value> = if _walk_overrides {
        let mut v = Vec::new();
        for x in rect.x0..=rect.x1 {
            for z in rect.z0..=rect.z1 {
                let attr = sess.ed.mcl.aget(x as usize, z as usize);
                if attr & 0x01 != 0 {
                    v.push(json!({"dx": x - cx, "dz": z - cz, "blocked": true}));
                }
            }
        }
        v
    } else {
        Vec::new()
    };

    let n = entities.len();
    let prefab = json!({
        "name": name,
        "version": 1,
        "pivot": [cx, cz],
        "entities": entities,
        "walk_overrides": walk_arr,
    });

    let workspace = s.cfg.workspace.clone();
    let dir = prefabs_dir(&workspace);
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create prefabs dir: {e}"))?;
    let path = prefab_path(&workspace, name);
    let json_str = serde_json::to_string_pretty(&prefab).map_err(|e| e.to_string())?;
    std::fs::write(&path, json_str).map_err(|e| format!("{}: {e}", path.display()))?;

    let note = if water > 0 { format!("; {water} water surface mesh(es) left out (water belongs to the map: map_set_water)") } else { String::new() };
    Ok(vec![Out::Text(format!("saved prefab '{}': {} entities, pivot ({},{}){}", name, n, cx, cz, note))])
}

fn list(s: &mut Sessions, _a: &A) -> ToolResult {
    let dir = prefabs_dir(&s.cfg.workspace);
    if !dir.exists() {
        return Ok(vec![Out::Text("no prefabs found (workspace/prefabs/ does not exist)".into())]);
    }
    let entries = std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut lines = vec!["name  entities  modified".to_string()];
    let mut count = 0;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) == Some("json") && p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s.ends_with(".prefab")) {
            let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
            let name = stem.trim_end_matches(".prefab");
            let n_entities = std::fs::read_to_string(&p)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v["entities"].as_array().map(|a| a.len()))
                .unwrap_or(0);
            let modified = entry.metadata().ok().and_then(|m| m.modified().ok()).map(|t| {
                let secs = t.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
                format!("{}", secs)
            }).unwrap_or_else(|| "?".into());
            lines.push(format!("{}  {}  {}", name, n_entities, modified));
            count += 1;
        }
    }
    if count == 0 {
        return Ok(vec![Out::Text("no prefabs found".into())]);
    }
    Ok(vec![Out::Text(lines.join("\n"))])
}

fn place(s: &mut Sessions, a: &A) -> ToolResult {
    let name = a.req_str("name")?;
    validate_name(name)?;

    // target cell
    let at = a.0.get("at").and_then(|v| v.as_array()).ok_or("missing 'at' [cx,cz]")?;
    if at.len() != 2 || !at.iter().all(|x| x.as_i64().is_some()) {
        return Err("'at' must be [cx,cz] (integers)".into());
    }
    let (tcx, tcz) = (at[0].as_i64().unwrap() as i32, at[1].as_i64().unwrap() as i32);

    let rotate = a.0.get("rotate").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
    if rotate % 90 != 0 {
        return Err(format!("'rotate' must be 0, 90, 180 or 270, got {}", rotate));
    }
    let scale = a.0.get("scale").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
    if scale <= 0.0 {
        return Err("'scale' must be > 0".into());
    }
    let preview = a.bool("preview", false);

    // load prefab
    let workspace = s.cfg.workspace.clone();
    let path = prefab_path(&workspace, name);
    let json_str = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let prefab: Value = serde_json::from_str(&json_str).map_err(|e| format!("invalid prefab JSON: {e}"))?;
    let entities = prefab["entities"].as_array().ok_or("prefab missing 'entities' array")?;

    // pivot world position for the target cell
    let pivot_world = [tcx as f32 * CELL + CELL * 0.5, 0.0_f32, tcz as f32 * CELL + CELL * 0.5];

    if preview {
        // return text summary only (no edit)
        return Ok(vec![Out::Text(format!(
            "prefab '{}': {} entities would be placed at cell ({},{}), rotate={}°, scale={}",
            name, entities.len(), tcx, tcz, rotate, scale
        ))]);
    }

    // build NewEntity list; offsets and rotations turn by the same quaternion
    let q = yaw_q(rotate);
    let mut items: Vec<NewEntity> = Vec::with_capacity(entities.len());
    for (i, ent) in entities.iter().enumerate() {
        let model = ent["model"].as_str().ok_or_else(|| format!("entity {}: missing model", i))?;
        let pos_arr = ent["pos"].as_array().ok_or_else(|| format!("entity {}: missing pos", i))?;
        if pos_arr.len() != 3 {
            return Err(format!("entity {}: pos must have 3 elements", i));
        }
        let (dx, dy, dz) = (
            pos_arr[0].as_f64().unwrap_or(0.0) as f32,
            pos_arr[1].as_f64().unwrap_or(0.0) as f32,
            pos_arr[2].as_f64().unwrap_or(0.0) as f32,
        );
        let off = rotate_vec(q, [dx * scale, 0.0, dz * scale]);
        let pos = [pivot_world[0] + off[0], pivot_world[1] + dy * scale, pivot_world[2] + off[2]];

        let rot = if let Some(ra) = ent["rot"].as_array() {
            if ra.len() == 4 {
                [ra[0].as_f64().unwrap_or(0.0) as f32, ra[1].as_f64().unwrap_or(0.0) as f32, ra[2].as_f64().unwrap_or(0.0) as f32, ra[3].as_f64().unwrap_or(1.0) as f32]
            } else {
                [0.0, 0.0, 0.0, 1.0]
            }
        } else {
            [0.0, 0.0, 0.0, 1.0]
        };

        let ent_scale = if let Some(sa) = ent["scale"].as_array() {
            if sa.len() == 3 {
                [sa[0].as_f64().unwrap_or(1.0) as f32 * scale, sa[1].as_f64().unwrap_or(1.0) as f32 * scale, sa[2].as_f64().unwrap_or(1.0) as f32 * scale]
            } else {
                [scale; 3]
            }
        } else {
            [scale; 3]
        };

        if is_water(model) {
            continue;
        }
        let rot = quat_mul(q, rot);
        let f3 = |v: &Value| -> Option<[f32; 3]> { let a = v.as_array().filter(|a| a.len() == 3)?; Some([a[0].as_f64()? as f32, a[1].as_f64()? as f32, a[2].as_f64()? as f32]) };
        let bounds = ent["bounds"].as_array().filter(|b| b.len() == 2).and_then(|b| Some((f3(&b[0])?, f3(&b[1])?)));
        items.push(NewEntity { model: model.to_string(), pos, rot, scale: ent_scale, bounds });
    }

    let sess = s.session_a(a)?;
    let r = sess.ed.add_entities(&items).map_err(|e| e.0.clone())?;
    let (u, re) = sess.ed.undo_depth();
    Ok(vec![Out::Text(format!(
        "{}\nplaced prefab '{}' at cell ({},{}), rotate={}°, scale={}\n(undo steps: {}, redo: {})",
        r.summary, name, tcx, tcz, rotate, scale, u, re
    ))])
}

fn delete(s: &mut Sessions, a: &A) -> ToolResult {
    let name = a.req_str("name")?;
    validate_name(name)?;
    let path = prefab_path(&s.cfg.workspace, name);
    if !path.exists() {
        return Err(format!("prefab '{}' not found", name));
    }
    std::fs::remove_file(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(vec![Out::Text(format!("deleted prefab '{}'", name))])
}

// ---- tool definitions -----------------------------------------------------------------------------------------

pub fn tool_defs() -> Vec<Value> {
    let rect = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "cell rect [x0,z0,x1,z1] (1 cell = 100 world units)"});
    let at = json!({"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2, "description": "target cell [cx,cz] for the pivot"});
    vec![
        tool(
            "prefab_save",
            "Save the objects inside a cell rect as a named prefab (JSON file in workspace/prefabs/). \
             Positions are stored relative to the centroid pivot. The file holds only model references, no model data, and is shareable. \
             Optional walk_overrides saves the blocked attribute of cells inside the rect.",
            json!({
                "name": {"type": "string", "description": "prefab name (alphanumeric, _, -, .; max 64 chars)"},
                "rect": rect,
                "walk_overrides": {"type": "boolean", "description": "also save blocked cells inside the rect (default false)"}
            }),
            &["name", "rect"],
            true,
        ),
        tool(
            "prefab_list",
            "List all saved prefabs in workspace/prefabs/: name, entity count, last-modified timestamp.",
            json!({}),
            &[],
            false,
        ),
        tool(
            "prefab_place",
            "Place a saved prefab on the map. The pivot lands on cell 'at'; objects are rotated around Y (0/90/180/270°) and uniformly scaled. \
             All entities are added in one undo step. preview=true returns a summary without editing.",
            json!({
                "name": {"type": "string", "description": "prefab name"},
                "at": at,
                "rotate": {"type": "integer", "enum": [0, 90, 180, 270], "description": "degrees around Y axis (default 0)"},
                "scale": {"type": "number", "minimum": 0.001, "description": "uniform scale factor (default 1.0)"},
                "preview": {"type": "boolean", "description": "return a summary without editing (default false)"}
            }),
            &["name", "at"],
            true,
        ),
        tool(
            "prefab_delete",
            "Delete a saved prefab file from workspace/prefabs/.",
            json!({"name": {"type": "string", "description": "prefab name"}}),
            &["name"],
            false,
        ),
    ]
}
