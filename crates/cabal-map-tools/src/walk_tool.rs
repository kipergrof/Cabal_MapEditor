//! MCP tool `map_path`: walk-grid connectivity between two cells (same search the editor's walk mode uses).
use super::{tool, Out, Session, ToolResult, A};
use cabal_map::walk::{find_path, PathError};
use serde_json::{json, Value};

pub const NAME: &str = "map_path";
const DEFAULT_CELLS: usize = 200;
const MAX_CELLS: usize = 5000;

pub fn definition() -> Value {
    let cell = json!({"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2, "description": "cell [x,z], cells 0..255 (1 cell = 100 world units)"});
    tool(
        NAME,
        "Is there a walkable route between two cells? A* on the walk-attribute grid (bit 0x01 = blocked, map edge = wall), 8 directions, diagonal steps never cut a blocked corner. \
         Returns reachable, step count, length in world units and the cell list (capped; `truncated` says when cells were left out). When not reachable, `reason` tells why \
         (blocked start/target, outside the map, or no route with the number of cells reachable from the start).",
        json!({"from": cell, "to": cell, "max_cells": {"type": "integer", "minimum": 0, "maximum": MAX_CELLS, "description": "cells to list (default 200, 0 = none); the first ones along the route"}}),
        &["from", "to"],
        true,
    )
}

fn cell(a: &A, k: &str) -> Result<(i32, i32), String> {
    match a.0.get(k) {
        Some(Value::Array(v)) if v.len() == 2 && v.iter().all(|x| x.as_i64().is_some()) => Ok((v[0].as_i64().unwrap() as i32, v[1].as_i64().unwrap() as i32)),
        _ => Err(format!("'{k}' must be a cell [x,z] of two integers")),
    }
}

pub fn run(sess: &Session, a: &A) -> ToolResult {
    let (from, to) = (cell(a, "from")?, cell(a, "to")?);
    let cap = a.u("max_cells")?.unwrap_or(DEFAULT_CELLS).min(MAX_CELLS);
    let (text, structured) = match find_path(&sess.ed.mcl.attr, from, to) {
        Ok(p) => {
            let n = p.cells.len();
            let listed: Vec<Value> = p.cells.iter().take(cap).map(|c| json!([c.0, c.1])).collect();
            let truncated = listed.len() < n;
            let txt = format!(
                "reachable: yes, {} steps, length {:.0} world units ({:.1} cells), from ({},{}) to ({},{}){}",
                n - 1,
                p.length,
                p.length / cabal_map::mcl::CELL,
                from.0,
                from.1,
                to.0,
                to.1,
                if truncated { format!(" (first {} of {} cells listed)", listed.len(), n) } else { String::new() }
            );
            (txt, json!({"reachable": true, "steps": n - 1, "length": p.length, "from": [from.0, from.1], "to": [to.0, to.1], "cells": listed, "truncated": truncated}))
        }
        Err(e) => {
            let kind = match &e {
                PathError::OutOfMap(_) => "out_of_map",
                PathError::StartBlocked(_) => "start_blocked",
                PathError::GoalBlocked(_) => "target_blocked",
                PathError::NoRoute { .. } => "no_route",
            };
            let explored = if let PathError::NoRoute { explored } = &e { json!(explored) } else { Value::Null };
            (format!("reachable: no, {e}"), json!({"reachable": false, "kind": kind, "reason": e.to_string(), "explored": explored, "from": [from.0, from.1], "to": [to.0, to.1]}))
        }
    };
    Ok(vec![Out::Text(text), Out::Structured(structured)])
}
