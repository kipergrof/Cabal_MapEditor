//! MCP tool `spawn_brush`: paint or erase monster spawn rectangles on walkable cells.
//! Distributes `size×size` spawn rects greedily with spacing constraints; one undo step per stroke.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::mcl::{Mcl, ATTR_BLOCKED, A_DIM};
use cabal_map::render::{render_view, Mark, ViewOptions};
use cabal_map::Rect;
use serde_json::{json, Value};

pub const OWNS: [&str; 1] = ["spawn_brush"];

// ---- helpers --------------------------------------------------------------------------------------------

/// Deterministic pseudo-shuffle: sort by FNV-1a hash of (x,z).
fn sorted_by_hash(mut cells: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    cells.sort_unstable_by_key(|&(x, z)| {
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in x.to_le_bytes().iter().chain(z.to_le_bytes().iter()) {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    });
    cells
}

/// Walkable cell centres inside `rect` (attr grid is x-major: `attr[cx*256+cz]`).
fn walkable_cells(mcl: &Mcl, rect: Rect) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for x in rect.x0..=rect.x1 {
        for z in rect.z0..=rect.z1 {
            if (x as usize) < A_DIM && (z as usize) < A_DIM {
                let idx = x as usize * A_DIM + z as usize;
                if idx < mcl.attr.len() && mcl.attr[idx] & ATTR_BLOCKED == 0 {
                    out.push((x as i64, z as i64));
                }
            }
        }
    }
    out
}

/// Chebyshev distance guard.
fn too_close(cx: i64, cz: i64, placed: &[(i64, i64)], spacing: i64) -> bool {
    placed.iter().any(|&(px, pz)| (cx - px).abs().max((cz - pz).abs()) < spacing)
}

fn make_preview(mcl: &Mcl, rect: Rect, marks: Vec<Mark>, size: u32) -> Result<Vec<u8>, String> {
    let o = ViewOptions { size, marks, ..Default::default() };
    Ok(render_view(mcl, rect, &o).map_err(|e| e.0)?.png)
}

// ---- call -----------------------------------------------------------------------------------------------

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    let rect = a.rect()?;
    let erase = a.bool("erase", false);
    let preview = a.bool("preview", false);
    let species: i64 = if erase {
        a.u("species")?.map(|v| v as i64).unwrap_or(0)
    } else {
        a.u("species")?.map(|v| v as i64).ok_or("'species' is required unless erase=true")?
    };
    let density = a.0.get("density").and_then(|v| v.as_f64()).unwrap_or(3.0).max(0.0);
    let size = a.u("size")?.unwrap_or(3).clamp(1, 8) as i64;
    let interval = a.u("interval")?.unwrap_or(5000) as i64;
    let spacing = a.u("spacing")?.map(|v| v as i64).unwrap_or(size + 1);
    let preview_size = a.u("preview_size")?.unwrap_or(640).clamp(64, 1280) as u32;

    // resolve session id and load server data
    let id = match a.str("map") {
        Some(m) => m.to_string(),
        None => s.last.clone().ok_or("no map open: call map_open first")?,
    };
    let world_num = {
        let sess = s.sessions.get(&id).ok_or_else(|| format!("unknown session '{}'", id))?;
        a.u("world")?.map(|w| w as u32)
            .or_else(|| sess.source.file_name().and_then(|n| cabal_server_data::world_from_map_name(&n.to_string_lossy())))
            .ok_or("cannot infer world number: pass 'world'")?
    };
    super::server::load(s, &id, Some(world_num), None, false)?;

    // ---- ERASE ----
    if erase {
        // collect overlapping spawn indices while only borrowing server
        let overlapping: Vec<usize> = {
            let w = s.sessions[&id].server.as_ref().unwrap();
            (0..w.spawns.len())
                .filter(|&i| {
                    let (x0, y0, x1, y1) = w.spawns[i].cell_rect();
                    x0 <= rect.x1 as i64 && x1 >= rect.x0 as i64
                        && y0 <= rect.z1 as i64 && y1 >= rect.z0 as i64
                })
                .collect()
        };

        if preview {
            // borrow mcl + build marks from server, then render
            let marks: Vec<Mark> = {
                let w = s.sessions[&id].server.as_ref().unwrap();
                overlapping.iter().map(|&i| {
                    let (x0, y0, x1, y1) = w.spawns[i].cell_rect();
                    Mark { x0: x0 as f32, z0: y0 as f32, x1: (x1 + 1) as f32, z1: (y1 + 1) as f32, colour: [230, 60, 60], label: w.spawns[i].species.to_string(), dot: false }
                }).collect()
            };
            let mcl = s.sessions[&id].ed.mcl.clone();
            let png = make_preview(&mcl, rect, marks, preview_size)?;
            return Ok(vec![
                Out::Text(format!("preview: {} spawns would be removed", overlapping.len())),
                Out::Image(png),
            ]);
        }

        let count = overlapping.len();
        if count == 0 {
            return Ok(vec![Out::Text("0 spawns removed".into())]);
        }
        let w = s.sessions.get_mut(&id).unwrap().server.as_mut().unwrap();
        let depth_before = w.undo_depth().0;
        // delete in reverse order so earlier indices stay valid
        let mut indices = overlapping;
        indices.sort_unstable();
        for &i in indices.iter().rev() {
            w.spawn_delete(i)?;
        }
        w.squash_undo(depth_before);
        let (u, r) = w.undo_depth();
        return Ok(vec![Out::Text(format!(
            "{} spawns removed inside rect x{}..{} z{}..{} (server undo steps: {}, redo: {}; call server_save to write)",
            count, rect.x0, rect.x1, rect.z0, rect.z1, u, r
        ))]);
    }

    // ---- PAINT ----
    // compute candidates from mcl (read-only borrow)
    let candidates = sorted_by_hash({
        let mcl = &s.sessions[&id].ed.mcl;
        walkable_cells(mcl, rect)
    });
    let total_walkable = candidates.len();
    let desired = if total_walkable == 0 {
        0
    } else {
        ((total_walkable as f64 * density / 100.0).round() as usize).max(1)
    };

    let mut placed: Vec<(i64, i64)> = Vec::new();
    for &(cx, cz) in &candidates {
        if placed.len() >= desired {
            break;
        }
        if !too_close(cx, cz, &placed, spacing) {
            placed.push((cx, cz));
        }
    }

    // build marks (green outlined rects)
    let marks: Vec<Mark> = placed.iter().map(|&(cx, cz)| {
        let half = size / 2;
        let x0 = cx - half;
        let z0 = cz - half;
        Mark { x0: x0 as f32, z0: z0 as f32, x1: (x0 + size) as f32, z1: (z0 + size) as f32, colour: [60, 230, 90], label: species.to_string(), dot: false }
    }).collect();

    if preview {
        let mcl = s.sessions[&id].ed.mcl.clone();
        let png = make_preview(&mcl, rect, marks, preview_size)?;
        return Ok(vec![
            Out::Text(format!(
                "preview: {} spawns would be placed (walkable cells: {}, density {}/100)",
                placed.len(), total_walkable, density
            )),
            Out::Image(png),
        ]);
    }

    let count = placed.len();
    if count == 0 {
        return Ok(vec![Out::Text(format!(
            "0 spawns added (no walkable cells in rect x{}..{} z{}..{})",
            rect.x0, rect.x1, rect.z0, rect.z1
        ))]);
    }

    let w = s.sessions.get_mut(&id).unwrap().server.as_mut().unwrap();
    let depth_before = w.undo_depth().0;
    for &(cx, cz) in &placed {
        w.spawn_add(species, cx, cz, size, size, interval)?;
    }
    w.squash_undo(depth_before);
    let (u, r) = w.undo_depth();
    Ok(vec![Out::Text(format!(
        "{} spawns added (species {}, {}x{} cells, interval {}ms) in rect x{}..{} z{}..{} \
         from {} walkable cells (density {}/100); \
         (server undo steps: {}, redo: {}; call server_save to write)",
        count, species, size, size, interval,
        rect.x0, rect.x1, rect.z0, rect.z1,
        total_walkable, density, u, r
    ))])
}

// ---- tool defs --------------------------------------------------------------------------------------------

pub fn tool_defs() -> Vec<Value> {
    let rect = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "area [x0,z0,x1,z1] in map cells (inclusive)"});
    vec![tool(
        "spawn_brush",
        "Paint monster spawn rectangles on walkable cells inside a rect (greedy placement with spacing rules). \
         Erase mode removes all spawn rects overlapping the rect. One undo step per stroke. \
         preview=true returns a PNG overlay without changing anything.",
        json!({
            "map":          {"type": "string",  "description": "session id (default: last opened map)"},
            "world":        {"type": "integer", "description": "world number (required unless inferable from the map file name world_NN.mcl)"},
            "rect":         rect,
            "species":      {"type": "integer", "description": "SpeciesIdx from Mobs.scp (required unless erase=true)"},
            "erase":        {"type": "boolean", "description": "remove all spawn rows whose rect overlaps the given rect"},
            "density":      {"type": "number",  "description": "spawns per 100 walkable cells (default 3.0)"},
            "size":         {"type": "integer", "minimum": 1, "maximum": 8, "description": "spawn rect side in cells (default 3)"},
            "interval":     {"type": "integer", "description": "respawn interval ms (default 5000)"},
            "min_count":    {"type": "integer", "description": "Min field hint (default 1; informational only)"},
            "max_count":    {"type": "integer", "description": "Max field hint (default 3; informational only)"},
            "spacing":      {"type": "integer", "description": "min Chebyshev distance between spawn centres (default size+1)"},
            "preview":      {"type": "boolean", "description": "return PNG overlay without changing anything"},
            "preview_size": {"type": "integer", "description": "preview image size in pixels (64..1280, default 640)"},
            "server_data":  {"type": "string",  "description": "server Data folder (default: configured server_data_dir)"}
        }),
        &["rect", "world"],
        true,
    )]
}
