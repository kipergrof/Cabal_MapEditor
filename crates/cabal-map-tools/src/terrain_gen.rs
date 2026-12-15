//! Terrain generator as a tool: JSON request parsing and the MCP tool `map_generate_terrain`; shared by the CLI
//! command `cabal-map terrain-gen` and the editor dialog.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::edit::Rect;
use cabal_map::mcl::Mcl;
use cabal_map::render::{render_view, ViewOptions};
use cabal_terraingen::{presets, Output, Plan, Region, Settings};
use serde_json::{json, Value};
use std::path::PathBuf;

pub const OWNS: [&str; 1] = ["map_generate_terrain"];

#[derive(Clone, Debug)]
pub struct Request {
    pub plan: Plan,
    pub settings: Settings,
    pub seed: u64,
    /// `.mcl` with the same texture table whose texture use picks the role textures.
    pub texture_stats: Option<PathBuf>,
}

impl Request {
    pub fn from_json(a: &Value) -> Result<Request, String> {
        let name = a.get("preset").and_then(|v| v.as_str()).unwrap_or("forest-hills");
        let base = presets::preset(name).ok_or_else(|| format!("unknown preset '{name}' ({})", presets::NAMES.join(", ")))?;
        let settings = match a.get("settings") {
            Some(v @ Value::Object(_)) => cabal_terraingen::merge_settings(&base, v)?,
            None | Some(Value::Null) => base,
            _ => return Err("'settings' must be an object".into()),
        };
        let mut plan = match a.get("plan") {
            Some(v @ Value::Object(_)) => Plan::from_json(v)?,
            None | Some(Value::Null) => Plan::default(),
            _ => return Err("'plan' must be an object".into()),
        };
        if let Some(Value::Array(r)) = a.get("region") {
            let v: Vec<i32> = r.iter().filter_map(|x| x.as_i64()).map(|x| x as i32).collect();
            if v.len() != 4 {
                return Err("'region' must be [x0,z0,x1,z1]".into());
            }
            plan.region = Region::Rect { x0: v[0].min(v[2]), z0: v[1].min(v[3]), x1: v[0].max(v[2]), z1: v[1].max(v[3]) };
            plan.validate()?;
        }
        let seed = match a.get("seed") {
            None | Some(Value::Null) => 1,
            Some(v) => v.as_u64().ok_or("'seed' must be a non-negative integer")?,
        };
        let texture_stats = a.get("texture_stats_from").and_then(|v| v.as_str()).map(PathBuf::from);
        Ok(Request { plan, settings, seed, texture_stats })
    }

    pub fn run(&self, mcl: &Mcl) -> Result<Output, String> {
        let stats = match &self.texture_stats {
            Some(p) => Some(Mcl::load(p).map_err(|e| format!("{}: {e}", p.display()))?),
            None => None,
        };
        cabal_terraingen::run_with(mcl, &self.plan, &self.settings, self.seed, stats.as_ref())
    }
}

/// Top-down preview of the changed area (textured ground, blocked cells tinted).
pub fn preview_png(mcl: &Mcl, out: &Output, size: u32) -> Result<Vec<u8>, String> {
    let rect = cabal_terraingen::gen::grown_rect(&out.report, 4).unwrap_or(Rect::new(0, 0, 255, 255));
    let o = ViewOptions { size, ground: true, blocked: true, ..Default::default() };
    Ok(render_view(mcl, rect, &o).map_err(|e| e.0)?.png)
}

/// One-paragraph text of a report.
pub fn summary(o: &Output) -> String {
    let r = &o.report;
    format!(
        "terrain generated (seed {}, preset {}) in {} ms: {} cells, walkable {} ({:.0}%), heights {:.0}..{:.0} (base {:.0}), walkable rise p50/p90/p99/max {:.0}/{:.0}/{:.0}/{:.0}, path max rise {:.0}, open-area max rise {:.0}, required points {} connected: {}, corridors added {}, border closed: {}, {} cells retextured ({} blended), {} blocks rebuilt, {} objects on changed ground",
        r.seed,
        r.preset,
        r.total_ms,
        r.region_cells,
        r.walkable_cells,
        r.walkable_share * 100.0,
        r.height_range[0],
        r.height_range[1],
        r.base_height,
        r.walk_rise[0],
        r.walk_rise[1],
        r.walk_rise[2],
        r.walk_rise[3],
        r.max_path_rise,
        r.max_open_rise,
        r.anchors.len(),
        r.connected,
        r.corridors,
        r.border_closed,
        r.cells_retextured,
        r.cells_blended,
        r.blocks_rebuilt,
        r.objects_on_changed_ground
    )
}

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    let req = Request::from_json(a.0)?;
    let dry = a.bool("dry_run", false);
    let preview = a.bool("preview", dry);
    let size = a.u("preview_size")?.unwrap_or(640).clamp(64, 1280) as u32;
    let sess = s.session_a(a)?;
    let out = req.run(&sess.ed.mcl)?;
    let mut outs = vec![Out::Text(format!("{}{}", if dry { "dry run (nothing changed): " } else { "" }, summary(&out)))];
    outs.push(Out::Structured(json!({"report": out.report, "settings": req.settings.to_json()})));
    if preview {
        outs.push(Out::Image(preview_png(&out.mcl, &out, size)?));
    }
    if !dry {
        let new = out.mcl;
        let r = sess.ed.modify("terrain generator", |m| {
            *m = new;
            Ok(1)
        });
        r.map_err(|e| e.0)?;
        let (u, re) = sess.ed.undo_depth();
        outs.push(Out::Text(format!("applied as one undo step (undo steps: {u}, redo: {re})")));
    }
    Ok(outs)
}

pub fn tool_defs() -> Vec<Value> {
    let pt = json!({"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2});
    let shape = json!({"type": "object", "description": "one of {\"circle\": {cx, cz, r}}, {\"rect\": {x0, z0, x1, z1}} (inclusive cells), {\"polygon\": {points: [[x,z],...]}}; cells, floats allowed"});
    vec![tool(
        "map_generate_terrain",
        "Generate terrain for the plan: hills, valleys, plateaus with steps, cliffs, rim mountains, ravines, basins (domain-warped noise + erosion), \
         then the plan is enforced: open areas and paths become walkable and gentle, every required point is connected (checked with the walk path search, \
         corridors are carved where needed), cliffs/rims/ravines are blocked, the outer map ring is blocked, region edges blend into the untouched terrain. \
         Ground textures by slope/height/landform/path from the map's own texture table (blended detail layer), colour map re-lit with the bake. \
         Both height layers are kept consistent (raise under stepable objects survives), objects follow the ground. Units: cells (1 cell = 100 world units), \
         heights world units. dry_run returns the report and a preview image without changing the map; otherwise one undo step. \
         Presets: snowy-valleys, desert-canyon, forest-hills, flat-arena-rim; 'settings' overrides any preset field (see docs/terrain-gen.md). \
         For a whole new map do not run a bare preset (that gives noise, islands and no layout): take plan and settings from map_generation_brief.",
        json!({
            "preset": {"type": "string", "enum": presets::NAMES},
            "seed": {"type": "integer", "minimum": 0},
            "settings": {"type": "object", "description": "partial Settings merged over the preset, e.g. {\"rim\": {\"height\": {\"min\": 800, \"max\": 1200}}, \"walk\": {\"path_rise\": 30}}"},
            "plan": {"type": "object", "properties": {
                "region": {"description": "\"whole\" (default), {\"rect\": {x0,z0,x1,z1}} or {\"mask\": {shapes: [...], cells: [cx*256+cz]}}"},
                "open_areas": {"type": "array", "items": {"type": "object", "properties": {"shape": shape, "height": {"type": "number", "description": "floor height in world units; omit = follow the ground"}, "name": {"type": "string"}}, "required": ["shape"]}},
                "paths": {"type": "array", "items": {"type": "object", "properties": {"points": {"type": "array", "items": pt}, "width": {"type": "number", "description": "cells"}}, "required": ["points"]}},
                "connect": {"type": "array", "items": pt, "description": "cells that must all be reachable from each other (warps, spawns)"},
                "keep": {"type": "array", "items": shape, "description": "areas left exactly as they are"}
            }},
            "region": {"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "shortcut for plan.region rect [x0,z0,x1,z1]"},
            "texture_stats_from": {"type": "string", "description": ".mcl with the same texture table whose texture use picks the role textures (for a new map built from a donor)"},
            "dry_run": {"type": "boolean"},
            "preview": {"type": "boolean", "description": "add a top-down PNG of the result (default: on for dry_run)"},
            "preview_size": {"type": "integer"}
        }),
        &[],
        true,
    )]
}
