//! Shadow baking as a tool: shared by the MCP tool `map_bake_shadows`, the `cabal-map bake` command and the GUI dialog.
use crate::{Config, Out, Session, ToolResult};
use cabal_map::edit::Rect;
use cabal_map::mcl::Mcl;
use cabal_map_bake::apply::{self, Applied, Job, Mode, Prepared, RelightLimits, Scope, UnlitMap};
use cabal_map_bake::{BakeParams, Control, DirModels, StaticModels, TEXELS};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub enum ScopeSpec {
    Changes,
    Whole,
    Cells(Rect),
    Entities(Vec<usize>),
}

#[derive(Clone, Debug)]
pub enum UnlitSource {
    /// Original-editor `.map` file (its separate colour map).
    MapFile(PathBuf),
    Png(PathBuf),
}

/// Everything a bake needs besides the maps.
#[derive(Clone, Debug)]
pub struct Request {
    pub mode: Mode,
    pub scope: ScopeSpec,
    pub params: BakeParams,
    pub before_objects: bool,
    pub limits: RelightLimits,
    pub unlit: Option<UnlitSource>,
}

impl Request {
    /// Defaults for a map: the sun comes from the map's light block.
    pub fn for_map(mcl: &Mcl) -> Request {
        let mut params = BakeParams::default();
        if let Some(s) = BakeParams::sun_from_mcl(mcl) {
            params.sun = s;
        }
        Request { mode: Mode::Relight, scope: ScopeSpec::Changes, params, before_objects: false, limits: RelightLimits::default(), unlit: None }
    }

    pub fn from_json(a: &Value, mcl: &Mcl) -> Result<Request, String> {
        let mut r = Request::for_map(mcl);
        let f = |k: &str| -> Result<Option<f32>, String> {
            match a.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => v.as_f64().map(|x| Some(x as f32)).ok_or_else(|| format!("'{k}' must be a number")),
            }
        };
        let b = |k: &str| a.get(k).and_then(|v| v.as_bool());
        r.mode = match a.get("mode").and_then(|v| v.as_str()).unwrap_or("relight") {
            "relight" => Mode::Relight,
            "full" => Mode::Full,
            m => return Err(format!("mode '{m}' (relight|full)")),
        };
        if let Some(Value::Array(v)) = a.get("sun") {
            if v.len() != 3 || !v.iter().all(|x| x.is_number()) {
                return Err("'sun' must be [x,y,z]".into());
            }
            r.params.sun = [v[0].as_f64().unwrap() as f32, v[1].as_f64().unwrap() as f32, v[2].as_f64().unwrap() as f32];
            if r.params.sun[1] >= -0.01 {
                return Err("'sun' must point downwards (y < 0): the direction the light travels".into());
            }
        }
        let p = &mut r.params;
        for (k, slot) in [("ambient", &mut p.ambient), ("diffuse", &mut p.diffuse), ("darkness", &mut p.darkness), ("softness", &mut p.softness), ("sun_radius", &mut p.sun_radius_deg), ("foliage_opacity", &mut p.foliage_opacity), ("max_shadow", &mut p.max_shadow)] {
            if let Some(v) = f(k)? {
                if !v.is_finite() || v < 0.0 {
                    return Err(format!("'{k}' must be >= 0"));
                }
                *slot = v;
            }
        }
        if p.ambient > 1.0 || p.diffuse > 1.0 || p.darkness > 1.0 || p.foliage_opacity > 1.0 {
            return Err("ambient, diffuse, darkness and foliage_opacity are 0..1".into());
        }
        if let Some(n) = a.get("samples").and_then(|v| v.as_u64()) {
            p.samples = (n as u32).clamp(1, 64);
        }
        if let Some(v) = b("terrain_shadows") {
            p.terrain_shadows = v;
        }
        if let Some(v) = b("object_shadows") {
            p.object_shadows = v;
        }
        if let Some(v) = b("require_cast_flag") {
            p.require_cast_flag = v;
        }
        r.before_objects = b("before_has_object_shadows").unwrap_or(false);
        if let Some(v) = f("max_gain")? {
            r.limits.max_gain = v.max(1.0);
        }
        if let Some(n) = a.get("dark_guard").and_then(|v| v.as_u64()) {
            r.limits.dark_guard = n.min(255) as u8;
        }
        r.scope = match a.get("scope").and_then(|v| v.as_str()).unwrap_or("changes") {
            "changes" => ScopeSpec::Changes,
            "whole" => ScopeSpec::Whole,
            "rect" => {
                let rect = match a.get("rect") {
                    Some(Value::Array(v)) if v.len() == 4 && v.iter().all(|x| x.as_i64().is_some()) => {
                        let v: Vec<i32> = v.iter().map(|x| x.as_i64().unwrap() as i32).collect();
                        Rect::new(v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3]))
                    }
                    Some(Value::String(s)) => Rect::parse(s).map_err(|e| e.0)?,
                    _ => match a.get("block").and_then(|v| v.as_u64()) {
                        Some(n) => Rect::block(n as usize).map_err(|e| e.0)?,
                        None => return Err("scope 'rect' needs 'rect' [x0,z0,x1,z1] or 'block'".into()),
                    },
                };
                rect.check().map_err(|e| e.0)?;
                ScopeSpec::Cells(rect)
            }
            "entities" => match a.get("entities") {
                Some(Value::Array(v)) if !v.is_empty() && v.iter().all(|x| x.as_u64().is_some()) => ScopeSpec::Entities(v.iter().map(|x| x.as_u64().unwrap() as usize).collect()),
                _ => return Err("scope 'entities' needs 'entities': [ids]".into()),
            },
            s => return Err(format!("scope '{s}' (changes|whole|rect|entities)")),
        };
        if let Some(p) = a.get("unlit_map").and_then(|v| v.as_str()) {
            r.unlit = Some(UnlitSource::MapFile(p.into()));
        }
        if let Some(p) = a.get("unlit_png").and_then(|v| v.as_str()) {
            r.unlit = Some(UnlitSource::Png(p.into()));
        }
        Ok(r)
    }

    fn scope(&self) -> Scope {
        match &self.scope {
            ScopeSpec::Changes => Scope::Changes,
            ScopeSpec::Whole => Scope::Whole,
            ScopeSpec::Cells(r) => Scope::Cells(*r),
            ScopeSpec::Entities(v) => Scope::Entities(v.clone()),
        }
    }
}

/// Colour map of an original-editor `.map` on the 2048 x 2048 texel grid.
pub fn load_unlit_map(path: &Path) -> Result<UnlitMap, String> {
    let m = cabal_mapfile::map::MapFile::load(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let c = m.cells.first().ok_or("map file has no terrain cell")?;
    let mut rgb = vec![0u8; TEXELS * TEXELS * 3];
    for j in 0..8 {
        for k in 0..8 {
            let blk = c.colormap_block(j, k);
            for r in 0..256 {
                for col in 0..256 {
                    let v = blk[r * 256 + col];
                    let o = ((k * 256 + r) * TEXELS + j * 256 + col) * 3;
                    rgb[o..o + 3].copy_from_slice(&[(v >> 16) as u8, (v >> 8) as u8, v as u8]);
                }
            }
        }
    }
    UnlitMap::new(rgb).map_err(|e| e.0)
}

pub fn load_unlit(src: &UnlitSource) -> Result<UnlitMap, String> {
    match src {
        UnlitSource::MapFile(p) => load_unlit_map(p),
        UnlitSource::Png(p) => UnlitMap::load_png(p).map_err(|e| e.0),
    }
}

/// Slow part of a bake: no document is touched. `history` is the document's commit history.
pub fn prepare(req: &Request, original: &Mcl, current: &Mcl, history: &[(usize, Applied)], data_dir: Option<&Path>, ctl: &Control) -> Result<(Option<Prepared>, String), String> {
    let unlit = match (&req.mode, &req.unlit) {
        (Mode::Full, Some(s)) => Some(load_unlit(s)?),
        (Mode::Full, None) => return Err("mode 'full' needs 'unlit_map' (.map file) or 'unlit_png' (2048x2048 colour map before lighting)".into()),
        _ => None,
    };
    let mut note = String::new();
    let job_params = req.params.clone();
    let prep = match data_dir {
        Some(d) => prepare_with(req, &job_params, original, current, history, &DirModels::new(d), unlit.as_ref(), ctl)?,
        None => {
            if job_params.object_shadows {
                note = "no Data folder known: object shadows skipped (terrain shadows only)".into();
            }
            let mut p = job_params;
            p.object_shadows = false;
            prepare_with(req, &p, original, current, history, &StaticModels::default(), unlit.as_ref(), ctl)?
        }
    };
    Ok((prep, note))
}

fn prepare_with(req: &Request, params: &BakeParams, original: &Mcl, current: &Mcl, history: &[(usize, Applied)], models: &dyn cabal_map_bake::Models, unlit: Option<&UnlitMap>, ctl: &Control) -> Result<Option<Prepared>, String> {
    let job = Job { mode: req.mode.clone(), scope: req.scope(), params: params.clone(), before: original, before_objects: req.before_objects, history, unlit, limits: req.limits.clone() };
    apply::prepare(&job, current, models, ctl).map_err(|e| e.0)
}

fn stats_json(st: &apply::Stats, p: &Prepared) -> Value {
    json!({
        "rect_texels": [p.rect.x0, p.rect.z0, p.rect.x1, p.rect.z1],
        "rect_cells": { "x0": p.rect.x0 / 8, "z0": p.rect.z0 / 8, "x1": (p.rect.x1 + 7) / 8 - 1, "z1": (p.rect.z1 + 7) / 8 - 1 },
        "texels": st.texels, "changed_texels": st.changed_texels, "darker": st.darker, "brighter": st.brighter,
        "clamped": st.clamped, "kept_dark": st.guarded, "colour_map_blocks_touched": st.blocks_touched, "dxt_blocks_reencoded": st.dxt_blocks_reencoded,
        "mean_light_before": st.mean_light_before, "mean_light_after": st.mean_light_after,
        "occluder_triangles": p.tri_count, "occluder_instances": p.instance_count, "seconds": p.seconds,
    })
}

/// MCP tool `map_bake_shadows`.
pub fn run(sess: &mut Session, cfg: &Config, a: &Value) -> ToolResult {
    let req = Request::from_json(a, &sess.ed.mcl)?;
    let dry = a.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
    let preview = a.get("preview").and_then(|v| v.as_bool()).unwrap_or(false);
    let size = a.get("preview_size").and_then(|v| v.as_u64()).unwrap_or(768).clamp(64, 1280) as usize;
    sess.bake.prune(sess.ed.undo_depth().0);
    let data = sess.ed.data_dir.clone().or_else(|| cfg.data_dir.clone());
    let ctl = Control::default();
    let (prep, note) = prepare(&req, sess.ed.original(), &sess.ed.mcl, &sess.bake.records, data.as_deref(), &ctl)?;
    let Some(prep) = prep else {
        return Ok(vec![Out::Text("nothing to bake: no model, terrain or other change in scope (use scope 'whole' or 'rect' to bake the lighting of an area)".into())]);
    };
    let mut outs = Vec::new();
    let mut text;
    if dry {
        let st = prep.dry_run(&sess.ed.mcl).map_err(|e| e.0)?;
        text = format!("dry run (nothing changed): {}", serde_json::to_string(&stats_json(&st, &prep)).unwrap());
    } else {
        let (r, st) = prep.commit(&mut sess.ed, &mut sess.bake).map_err(|e| e.0)?;
        let (u, re) = sess.ed.undo_depth();
        text = format!("{}\n{}\n(undo steps: {}, redo: {})", r.summary, serde_json::to_string(&stats_json(&st, &prep)).unwrap(), u, re);
    }
    if !note.is_empty() {
        text += &format!("\nnote: {note}");
    }
    outs.push(Out::Text(text));
    if preview {
        let (w, h, rgb) = prep.preview(prep.old.is_some(), size);
        outs.push(Out::Image(apply::png_bytes(w, h, &rgb).map_err(|e| e.0)?));
    }
    Ok(outs)
}

pub fn tool_def() -> Value {
    let rect = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "cell rect [x0,z0,x1,z1] for scope 'rect'"});
    let num = |d: &str| json!({"type": "number", "description": d});
    crate::tool(
        "map_bake_shadows",
        "Re-bake lighting into the colour maps (colour x light, 8 px per cell). mode 'relight' (default) multiplies the CURRENT colour map by new light / old light, where the old light is the map as loaded or as last baked: use it after moving/adding/removing models or editing terrain; scope 'changes' finds the affected area itself. mode 'full' recomputes colour = unlit colour x light and needs unlit_map (.map) or unlit_png. Light = ambient + diffuse * max(0, N.-sun) * visibility; terrain and (alpha-tested) model shadows, soft by sun_radius samples + blur. Note: original maps carry slope shading and terrain shadows but no object shadows, so a first bake adds the object shadows of its scope. DXT1 re-encoding is lossy: only touched 4x4 blocks are re-encoded. One undo step. dry_run returns statistics only; preview adds a PNG (grey = new light; red/blue = darker/brighter than before).",
        json!({
            "mode": {"type": "string", "enum": ["relight", "full"]},
            "scope": {"type": "string", "enum": ["changes", "whole", "rect", "entities"], "description": "default changes: where models/terrain differ from the before-state, plus the shadow length"},
            "rect": rect, "block": {"type": "integer"}, "entities": {"type": "array", "items": {"type": "integer"}, "description": "entity ids for scope 'entities' (their shadow zones)"},
            "sun": {"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": "direction the light travels [x,y,z], y < 0 (default: the map's own light block)"},
            "ambient": num("material ambient 0..1 (default 0.16; the maps do not store it)"), "diffuse": num("material diffuse 0..1 (default 0.80)"),
            "darkness": num("share of direct light a shadow removes, 0..1 (default 1)"), "softness": num("shadow blur radius in texels (default 1)"),
            "samples": {"type": "integer", "description": "sun-disk samples per texel 1..64 (default 4)"}, "sun_radius": num("sun disk radius in degrees (default 0.5)"),
            "foliage_opacity": num("light blocked by alpha-tested foliage 0..1 (default 0.85)"), "max_shadow": num("longest shadow in world units (default 8000)"),
            "terrain_shadows": {"type": "boolean"}, "object_shadows": {"type": "boolean"}, "require_cast_flag": {"type": "boolean", "description": "only models whose own style has the cast-shadow bit"},
            "before_has_object_shadows": {"type": "boolean", "description": "relight: the loaded colour map already contains object shadows (default false: original maps have none)"},
            "max_gain": num("relight: largest brightening factor (default 8)"), "dark_guard": {"type": "integer", "description": "relight: texels darker than this are not brightened (default 8)"},
            "unlit_map": {"type": "string", "description": "full: original-editor .map whose colour map is the unlit colour"}, "unlit_png": {"type": "string", "description": "full: 2048x2048 PNG of the unlit colour"},
            "dry_run": {"type": "boolean"}, "preview": {"type": "boolean"}, "preview_size": {"type": "integer"}
        }),
        &[],
        true,
    )
}

