//! Shared MCP tool implementations: used by the `cabal-map mcp` stdio server and by the GUI editor's control endpoint.
//! Open maps live in memory; edits never touch the source file. `map_save` writes new files under the workspace.
use base64::Engine;
use cabal_map::edit::*;
use cabal_map::mcl::{client_block_md5, Mcl, CELL};
use cabal_map::render::{self, ViewOptions};
use cabal_map::validate::{validate, Severity};
use cabal_map::Tmap;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

pub mod bake;
pub mod autofill;
pub mod autofill_eval;
mod autofill_tool;
pub mod environment;
pub mod export;
pub mod import;
pub mod problems;
pub mod group_tools;
pub mod minimap;
pub mod server;
pub mod modeldb;
pub mod new_map;
mod recover;
pub mod settings;
pub mod style_tools;
pub mod texpaint;
mod scatter_tool;
pub mod terrain_gen;
pub mod heatmap;
pub mod compare;
pub mod prefabs;
pub mod sound_zones;
mod path_tool;
mod walk_tool;
mod patterns_tool;
pub mod spawn_brush;
pub mod generation_brief;
pub mod critique;
pub mod place_group;
pub mod design_plan;
pub mod examples;
pub mod region_critique;
pub mod annotate;

const MAX_VIEW: u32 = 1280;

#[derive(Clone, Debug)]
pub struct Config {
    /// Default output folder (relative output paths resolve against it).
    pub workspace: PathBuf,
    pub allow_overwrite: bool,
    /// Game client `Data` folder (model lookup); also write-protected.
    pub data_dir: Option<PathBuf>,
    pub serpent_data_dir: Option<PathBuf>,
    pub map_texture_dir: Option<PathBuf>,
    pub map_samples_dir: Option<PathBuf>,
    /// Never written to (recursively), besides `data_dir`.
    pub protected_dirs: Vec<PathBuf>,
    /// Server `Data` folder (read only; also write-protected).
    pub server_data_dir: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Config {
        Config { workspace: settings::default_workspace(), allow_overwrite: false, data_dir: None, serpent_data_dir: None, map_texture_dir: None, map_samples_dir: None, protected_dirs: Vec::new(), server_data_dir: None }
    }
}

pub struct Session {
    pub ed: Editor,
    pub source: PathBuf,
    pub orig_bytes: Vec<u8>,
    /// Server spawns/NPCs/warps of this map's world, loaded on demand (see `server`).
    pub server: Option<cabal_server_data::ServerWorld>,
    pub bake: cabal_map_bake::apply::BakeHistory,
    /// The AI's design plan for this map (named, themed regions), see design_plan.
    pub plan: Option<design_plan::DesignPlan>,
}

pub struct Sessions {
    pub cfg: Config,
    pub sessions: HashMap<String, Session>,
    pub last: Option<String>,
    counter: usize,
}

pub enum Out {
    Text(String),
    Image(Vec<u8>),
    /// Machine-readable companion of the text output (MCP result field `structured`).
    Structured(Value),
}

pub type ToolResult = Result<Vec<Out>, String>;

impl Sessions {
    pub fn new(cfg: Config) -> Sessions {
        Sessions { cfg, sessions: HashMap::new(), last: None, counter: 0 }
    }
}

/// Executes one tool against the sessions. Unknown names are an error result.
pub fn call_tool(name: &str, args: &Value, s: &mut Sessions) -> ToolResult {
    s.call(name, args)
}

/// MCP `tools/call` result object.
pub fn result_json(r: ToolResult) -> Value {
    match r {
        Ok(outs) => {
            let structured = outs.iter().find_map(|o| if let Out::Structured(v) = o { Some(v.clone()) } else { None });
            let mut r = json!({"content": outs.into_iter().filter_map(content).collect::<Vec<_>>(), "isError": false});
            if let Some(v) = structured {
                r["structured"] = v;
            }
            r
        }
        Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
    }
}

/// Inverse of `result_json` (used when forwarding to the GUI).
pub fn json_to_result(v: &Value) -> ToolResult {
    let mut outs = Vec::new();
    for c in v.get("content").and_then(|c| c.as_array()).cloned().unwrap_or_default() {
        match c.get("type").and_then(|t| t.as_str()) {
            Some("image") => {
                let d = c.get("data").and_then(|d| d.as_str()).unwrap_or("");
                outs.push(Out::Image(base64::engine::general_purpose::STANDARD.decode(d).map_err(|e| e.to_string())?));
            }
            _ => outs.push(Out::Text(c.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string())),
        }
    }
    if let Some(sv) = v.get("structured") {
        outs.push(Out::Structured(sv.clone()));
    }
    if v.get("isError").and_then(|b| b.as_bool()).unwrap_or(false) {
        return Err(outs.iter().filter_map(|o| if let Out::Text(t) = o { Some(t.as_str()) } else { None }).collect::<Vec<_>>().join("\n"));
    }
    Ok(outs)
}

/// Tools that change the document (the GUI refuses them while "Allow AI edits" is off).
pub fn is_edit_tool(name: &str) -> bool {
    if style_tools::OWNS.contains(&name) || server::READ_ONLY.contains(&name) || environment::READ_ONLY.contains(&name) || minimap::READ_ONLY.contains(&name) || texpaint::READ_ONLY.contains(&name) || patterns_tool::READ_ONLY.contains(&name) || heatmap::READ_ONLY.contains(&name) || compare::READ_ONLY.contains(&name) || sound_zones::READ_ONLY.contains(&name) || prefabs::READ_ONLY.contains(&name) || generation_brief::READ_ONLY.contains(&name) || critique::READ_ONLY.contains(&name) || design_plan::READ_ONLY.contains(&name) || examples::READ_ONLY.contains(&name) {
        return false;
    }
    !matches!(
        name,
        "map_info" | "map_view" | "map_get_cells" | "map_list_entities" | "map_list_textures" | "map_list_npcs" | "map_list_warps" | "map_list_models" | "map_diff" | "map_validate" | "map_save" | "map_export_map" | "map_focus" | "map_camera" | "map_select" | "map_playtest" | "map_path" | "models_search" | "model_thumbnail"
    )
}

fn content(o: Out) -> Option<Value> {
    Some(match o {
        Out::Text(t) => json!({"type": "text", "text": t}),
        Out::Image(b) => json!({"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(b), "mimeType": "image/png"}),
        Out::Structured(_) => return None,
    })
}

// ---- argument helpers ----------------------------------------------------------------------------------------

pub(crate) struct A<'a>(pub(crate) &'a Value);

impl<'a> A<'a> {
    fn str(&self, k: &str) -> Option<&'a str> {
        self.0.get(k).and_then(|v| v.as_str())
    }
    fn req_str(&self, k: &str) -> Result<&'a str, String> {
        self.str(k).ok_or_else(|| format!("missing string argument '{}'", k))
    }
    fn f(&self, k: &str) -> Result<Option<f32>, String> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_f64().map(|x| Some(x as f32)).ok_or_else(|| format!("'{}' must be a number", k)),
        }
    }
    fn u(&self, k: &str) -> Result<Option<usize>, String> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_u64().map(|x| Some(x as usize)).ok_or_else(|| format!("'{}' must be a non-negative integer", k)),
        }
    }
    fn req_u(&self, k: &str) -> Result<usize, String> {
        self.u(k)?.ok_or_else(|| format!("missing integer argument '{}'", k))
    }
    fn bool(&self, k: &str, default: bool) -> bool {
        self.0.get(k).and_then(|v| v.as_bool()).unwrap_or(default)
    }
    fn vec(&self, k: &str, n: usize) -> Result<Option<Vec<f32>>, String> {
        match self.0.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::Array(a)) if a.len() == n && a.iter().all(|x| x.is_number()) => Ok(Some(a.iter().map(|x| x.as_f64().unwrap() as f32).collect())),
            _ => Err(format!("'{}' must be an array of {} numbers", k, n)),
        }
    }
    fn vec3(&self, k: &str) -> Result<Option<[f32; 3]>, String> {
        Ok(self.vec(k, 3)?.map(|v| [v[0], v[1], v[2]]))
    }
    /// `rect` (array or "x0,z0,x1,z1") or `block` (0..63).
    fn rect_opt(&self, k: &str) -> Result<Option<Rect>, String> {
        match self.0.get(k) {
            Some(Value::Array(a)) if a.len() == 4 && a.iter().all(|x| x.as_i64().is_some()) => {
                let v: Vec<i32> = a.iter().map(|x| x.as_i64().unwrap() as i32).collect();
                Ok(Some(Rect::new(v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3]))))
            }
            Some(Value::String(s)) => Rect::parse(s).map(Some).map_err(|e| e.to_string()),
            None | Some(Value::Null) => Ok(None),
            _ => Err(format!("'{}' must be [x0,z0,x1,z1] (integers)", k)),
        }
    }
    fn rect_or_block(&self) -> Result<Option<Rect>, String> {
        if let Some(r) = self.rect_opt("rect")? {
            return Ok(Some(r));
        }
        match self.u("block")? {
            Some(b) => Rect::block(b).map(Some).map_err(|e| e.to_string()),
            None => Ok(None),
        }
    }
    fn rect(&self) -> Result<Rect, String> {
        self.rect_or_block()?.ok_or_else(|| "give 'rect' [x0,z0,x1,z1] (cells) or 'block' (0..63)".to_string())
    }
}

fn e2s(e: cabal_map::Error) -> String {
    e.0
}

fn rep(sess: &Session, r: Report) -> ToolResult {
    let (u, re) = sess.ed.undo_depth();
    Ok(vec![Out::Text(format!("{}\n(undo steps: {}, redo: {})", r.summary, u, re))])
}

// ---- path safety -----------------------------------------------------------------------------------------------

/// Lexical normalisation (resolves . and ..); parent is canonicalised when it exists so symlinks cannot hide a target.
fn normalize(p: &Path) -> PathBuf {
    // Try full canonicalize first (resolves symlinks, UNC prefixes, 8.3 names).
    if let Ok(c) = std::fs::canonicalize(p) {
        return c;
    }
    let abs = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let mut out = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => { out.pop(); }
            Component::CurDir => {}
            c => out.push(c.as_os_str()),
        }
    }
    // Canonicalize the longest existing prefix so the result uses the real
    // on-disk casing/UNC form even when the final component does not exist yet.
    let mut best = out.clone();
    loop {
        if let Ok(c) = std::fs::canonicalize(&best) {
            let suffix = out.strip_prefix(&best).unwrap_or(Path::new(""));
            return c.join(suffix);
        }
        match best.parent() {
            Some(p) if p != best => best = p.to_path_buf(),
            _ => break,
        }
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    let (a, b) = (normalize(a), normalize(b));
    a.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase() == b.to_string_lossy().trim_start_matches(r"\\?\").to_lowercase()
}

/// Shared write guard: never the listed files, never inside a protected folder or overwriting an existing file next to a
/// listed file (the opened map's folder), unless `allow_overwrite`.
pub fn check_write_target(cfg: &Config, out: &Path, protect: &[&Path]) -> Result<(), String> {
    for p in protect {
        if same_path(out, p) {
            return Err(format!("refusing to overwrite the opened/base file {}", p.display()));
        }
    }
    if !cfg.allow_overwrite {
        for d in cfg.data_dir.iter().chain(cfg.protected_dirs.iter()) {
            if is_under(out, d) {
                return Err(format!("refusing to write under protected folder '{}' (start with --allow-overwrite to permit)", d.display()));
            }
        }
        if out.exists() {
            for p in protect {
                if let (Some(a), Some(b)) = (normalize(out).parent().map(|x| x.to_path_buf()), normalize(p).parent().map(|x| x.to_path_buf())) {
                    if same_path(&a, &b) {
                        return Err(format!("refusing to overwrite an existing file in the folder of the opened file ({})", a.display()));
                    }
                }
            }
        }
    }
    Ok(())
}

fn lower_key(p: &Path) -> String {
    normalize(p).to_string_lossy().trim_start_matches(r"\\?\").to_lowercase().replace('\\', "/")
}

/// `p` equals `dir` or lies below it (case-insensitive, lexical).
pub fn is_under(p: &Path, dir: &Path) -> bool {
    let (p, d) = (lower_key(p), lower_key(dir));
    let d = d.trim_end_matches('/');
    p == d || p.starts_with(&format!("{d}/"))
}

// ---- tool dispatch -----------------------------------------------------------------------------------------------

impl Sessions {
    pub(crate) fn session_a(&mut self, a: &A) -> Result<&mut Session, String> {
        let id = match a.str("map") {
            Some(m) => m.to_string(),
            None => self.last.clone().ok_or("no map open: call map_open first")?,
        };
        self.sessions.get_mut(&id).ok_or_else(|| format!("unknown map session '{}'", id))
    }

    fn call(&mut self, name: &str, args: &Value) -> ToolResult {
        let a = A(args);
        if style_tools::OWNS.contains(&name) {
            let sess = a.str("map").and_then(|m| self.sessions.get(m)).or_else(|| self.last.as_ref().and_then(|l| self.sessions.get(l)));
            let dir = sess.and_then(|s| s.ed.data_dir.clone()).or_else(|| self.cfg.data_dir.clone());
            let stem = sess.map(|s| s.source.file_stem().map_or(String::new(), |x| x.to_string_lossy().to_string()));
            return style_tools::call(name, args, dir, sess.zip(stem.as_deref()).map(|(s, n)| (n, &s.ed.mcl)));
        }
        if modeldb::is_model_tool(name) {
            let sess = a.str("map").and_then(|m| self.sessions.get(m)).or_else(|| self.last.as_ref().and_then(|l| self.sessions.get(l)));
            let dir = sess.and_then(|s| s.ed.data_dir.clone()).or_else(|| self.cfg.data_dir.clone());
            let names: Vec<String> = sess.map(|s| s.ed.mcl.stuffs.iter().map(|st| cabal_map::mcl::decode_cp949(&st.name)).collect()).unwrap_or_default();
            return modeldb::call(name, args, dir, &names);
        }
        if name == "map_open" {
            return self.open(&a);
        }
        if name == "map_new" {
            return self.new_map(&a);
        }
        if name == "map_save" {
            return self.save(&a);
        }
        if name == "map_export_map" {
            return self.export_map(&a);
        }
        if server::OWNS.contains(&name) {
            return server::call(self, name, &a);
        }
        if environment::OWNS.contains(&name) {
            return environment::call(self, name, args);
        }
        if minimap::OWNS.contains(&name) {
            return minimap::call(self, name, &a);
        }
        if texpaint::OWNS.contains(&name) {
            return texpaint::call(self, name, &a);
        }
        if patterns_tool::OWNS.contains(&name) {
            return patterns_tool::call(self, name, &a);
        }
        if generation_brief::OWNS.contains(&name) {
            return generation_brief::call(self, name, &a);
        }
        if critique::OWNS.contains(&name) {
            return critique::call(self, name, &a);
        }
        if place_group::OWNS.contains(&name) {
            return place_group::call(self, name, &a);
        }
        if design_plan::OWNS.contains(&name) {
            return design_plan::call(self, name, &a);
        }
        if examples::OWNS.contains(&name) {
            return examples::call(self, name, &a);
        }
        if terrain_gen::OWNS.contains(&name) {
            return terrain_gen::call(self, name, &a);
        }
        if heatmap::OWNS.contains(&name) {
            return heatmap::call(self, name, &a);
        }
        if spawn_brush::OWNS.contains(&name) {
            return spawn_brush::call(self, name, &a);
        }
        if compare::OWNS.contains(&name) {
            return compare::call(self, name, &a);
        }
        if prefabs::OWNS.contains(&name) {
            return prefabs::call(self, name, &a);
        }
        if sound_zones::OWNS.contains(&name) {
            return sound_zones::call(self, name, &a);
        }
        if path_tool::OWNS.contains(&name) {
            return path_tool::call(self, name, &a);
        }
        if name == "map_view" {
            server::preload_overlays(self, &a);
        }
        let cfg = self.cfg.clone();
        let sess = self.session_a(&a)?;
        match name {
            "map_info" => Ok(vec![Out::Text(info_text(sess))]),
            "map_view" => view(sess, &a, &cfg.workspace),
            "map_get_cells" => cells(sess, &a),
            "map_list_entities" => {
                let rect = a.rect_opt("rect")?;
                let block = if rect.is_none() { a.u("block")? } else { None };
                let f = EntityFilter { rect, block, name: a.str("name").map(String::from), limit: Some(a.u("limit")?.unwrap_or(40).min(500)) };
                let l = sess.ed.list_entities(&f).map_err(e2s)?;
                let mut s = format!("{} matching entities (showing {}); id model pos(x,y,z) yaw-quat scale\n", l.total, l.items.len());
                for e in &l.items {
                    s += &format!("{} {} ({:.0},{:.0},{:.0}) q({:.2},{:.2},{:.2},{:.2}) s({:.2},{:.2},{:.2}) cell({},{}) block {}\n", e.id, e.model, e.pos[0], e.pos[1], e.pos[2], e.rot[0], e.rot[1], e.rot[2], e.rot[3], e.scale[0], e.scale[1], e.scale[2], (e.pos[0] / CELL).floor(), (e.pos[2] / CELL).floor(), e.block.map_or("-".into(), |b| b.to_string()));
                }
                Ok(vec![Out::Text(s)])
            }
            "map_move_entity" => {
                let id = a.req_u("id")?;
                let op = match (a.vec3("to")?, a.vec3("delta")?) {
                    (Some(t), None) => MoveOp::To(t),
                    (None, Some(d)) => MoveOp::Delta(d),
                    _ => return Err("give exactly one of 'to' [x,y,z] or 'delta' [dx,dy,dz]".into()),
                };
                let r = sess.ed.move_entity(id, op).map_err(e2s)?;
                rep(sess, r)
            }
            "map_rotate_entity" => {
                let r = sess.ed.rotate_entity(a.req_u("id")?, a.f("yaw")?.unwrap_or(0.0), a.f("pitch")?.unwrap_or(0.0), a.f("roll")?.unwrap_or(0.0), a.bool("absolute", false)).map_err(e2s)?;
                rep(sess, r)
            }
            "map_scale_entity" => {
                let id = a.req_u("id")?;
                let (f, abs) = match (a.f("factor")?, a.vec3("scale")?) {
                    (Some(f), None) => ([f; 3], a.bool("absolute", false)),
                    (None, Some(s)) => (s, a.bool("absolute", true)),
                    _ => return Err("give exactly one of 'factor' (number) or 'scale' [sx,sy,sz]".into()),
                };
                let r = sess.ed.scale_entity(id, f, abs).map_err(e2s)?;
                rep(sess, r)
            }
            "map_clone_entity" => {
                let r = sess.ed.clone_entity(a.req_u("id")?, a.vec3("offset")?.unwrap_or([100.0, 0.0, 0.0])).map_err(e2s)?;
                rep(sess, r)
            }
            "map_add_entity" => {
                let rot = match (a.vec("rotation", 4)?, a.f("yaw")?) {
                    (Some(q), _) => [q[0], q[1], q[2], q[3]],
                    (None, y) => quat_from_euler_deg(y.unwrap_or(0.0), 0.0, 0.0),
                };
                let sc = match (a.vec3("scale")?, a.f("factor")?) {
                    (Some(s), _) => s,
                    (None, Some(f)) => [f; 3],
                    _ => [1.0; 3],
                };
                let bounds = match (a.vec3("bounds_min")?, a.vec3("bounds_max")?) {
                    (Some(l), Some(h)) => Some((l, h)),
                    _ => None,
                };
                let r = sess.ed.add_entity(a.req_str("model")?, a.vec3("pos")?.ok_or("missing 'pos' [x,y,z]")?, rot, sc, bounds).map_err(e2s)?;
                rep(sess, r)
            }
            "map_add_entities" => {
                let arr = a.0.get("items").and_then(|v| v.as_array()).ok_or("missing 'items' array")?;
                let mut items = Vec::with_capacity(arr.len());
                for (i, it) in arr.iter().enumerate() {
                    let ia = A(it);
                    let ctx = |e: String| format!("item {}: {}", i, e);
                    let rot = match (ia.vec("rotation", 4).map_err(ctx)?, ia.f("yaw").map_err(ctx)?) {
                        (Some(q), _) => [q[0], q[1], q[2], q[3]],
                        (None, y) => quat_from_euler_deg(y.unwrap_or(0.0), 0.0, 0.0),
                    };
                    let scale = match (ia.vec3("scale").map_err(ctx)?, ia.f("factor").map_err(ctx)?) {
                        (Some(s), _) => s,
                        (None, Some(f)) => [f; 3],
                        _ => [1.0; 3],
                    };
                    let bounds = match (ia.vec3("bounds_min").map_err(ctx)?, ia.vec3("bounds_max").map_err(ctx)?) {
                        (Some(l), Some(h)) => Some((l, h)),
                        _ => None,
                    };
                    items.push(NewEntity { model: ia.req_str("model").map_err(ctx)?.to_string(), pos: ia.vec3("pos").map_err(ctx)?.ok_or_else(|| ctx("missing 'pos'".into()))?, rot, scale, bounds });
                }
                let r = sess.ed.add_entities(&items).map_err(e2s)?;
                rep(sess, r)
            }
            "map_clear" => {
                let what: Vec<&str> = a.0.get("what").and_then(|v| v.as_array()).ok_or("missing 'what' array")?.iter().filter_map(|x| x.as_str()).collect();
                let r = sess.ed.clear(&what).map_err(e2s)?;
                rep(sess, r)
            }
            "map_fix" => {
                let code = a.req_str("code")?;
                let fix = cabal_map::check::fix_of(code).ok_or_else(|| format!("code '{}' has no quick fix (fixable: {})", code, cabal_map::check::CODES.iter().filter(|c| c.3.is_some()).map(|c| c.0).collect::<Vec<_>>().join(", ")))?;
                let found = cabal_map::check::check(&sess.ed.mcl, &cabal_map::check::CheckOptions::default());
                let ids: Option<Vec<usize>> = match a.0.get("ids") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(v)) => Some(v.iter().map(|x| x.as_u64().map(|n| n as usize).ok_or("'ids' must be non-negative integers")).collect::<Result<_, _>>()?),
                    _ => return Err("'ids' must be an array of entity ids".into()),
                };
                let sel: Vec<_> = found.into_iter().filter(|f| f.code == code).filter(|f| ids.as_ref().map_or(true, |ids| matches!(f.location, Some(cabal_map::check::Location::Entity(i)) if ids.contains(&i)) || fix == cabal_map::check::Fix::PruneModels)).collect();
                if sel.is_empty() {
                    return Ok(vec![Out::Text(format!("no '{}' findings to fix", code))]);
                }
                let r = sess.ed.apply_fix(fix, &sel).map_err(e2s)?;
                rep(sess, r)
            }
            "map_prune_models" => {
                let r = sess.ed.prune_models().map_err(e2s)?;
                rep(sess, r)
            }
            "map_set_grid" => {
                let rect = a.rect()?;
                let heights = match a.0.get("heights") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(v)) => Some(v.iter().map(|x| x.as_f64().map(|f| f as f32).ok_or("'heights' must be numbers")).collect::<Result<Vec<f32>, _>>()?),
                    _ => return Err("'heights' must be an array of numbers".into()),
                };
                let attr = match a.0.get("attr") {
                    None | Some(Value::Null) => None,
                    Some(Value::Array(v)) => Some(v.iter().map(|x| x.as_u64().filter(|n| *n <= u32::MAX as u64).map(|n| n as u32).ok_or("'attr' must be unsigned integers")).collect::<Result<Vec<u32>, _>>()?),
                    _ => return Err("'attr' must be an array of integers".into()),
                };
                if heights.is_none() && attr.is_none() {
                    return Err("give 'heights' and/or 'attr'".into());
                }
                let r = sess.ed.set_grid(rect, heights.as_deref(), attr.as_deref()).map_err(e2s)?;
                rep(sess, r)
            }
            "map_paint_image" => {
                let rect = a.rect()?;
                let b64 = a.req_str("rgba")?;
                let raw = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|e| format!("'rgba' is not base64: {}", e))?;
                let r = sess.ed.paint_image(rect, &raw, a.f("opacity")?.unwrap_or(1.0)).map_err(e2s)?;
                rep(sess, r)
            }
            n if group_tools::NAMES.contains(&n) => group_tools::call(sess, n, &a),
            "map_delete_entity" => {
                let r = sess.ed.delete_entity(a.req_u("id")?).map_err(e2s)?;
                rep(sess, r)
            }
            "map_set_blocked" => {
                let rect = a.rect()?;
                // 0x1F = the five defined attribute bits
                let mask = if a.bool("all_bits", false) { 0x1F } else { a.u("bit")?.unwrap_or(1) as u32 };
                let r = sess.ed.set_attr_bit(rect, mask, a.bool("blocked", true)).map_err(e2s)?;
                rep(sess, r)
            }
            "map_set_water" => {
                let argb = match a.0.get("color") {
                    None | Some(Value::Null) => None,
                    Some(Value::Number(n)) => Some(n.as_u64().ok_or("color must be a non-negative integer or \"#AARRGGBB\"")? as u32),
                    Some(Value::String(t)) => Some(u32::from_str_radix(t.trim_start_matches('#').trim_start_matches("0x"), 16).map_err(|_| "color must be hex AARRGGBB")?),
                    _ => return Err("color must be a number or \"#AARRGGBB\"".into()),
                };
                let op = a.u("operation")?.map(|v| v as u32);
                let r = sess.ed.set_water(a.f("level")?, argb, op, a.f("bump")?, a.f("speed")?).map_err(e2s)?;
                rep(sess, r)
            }
            "map_set_height" => {
                let rect = a.rect()?;
                let op = match (a.f("value")?, a.f("delta")?) {
                    (Some(v), None) => HeightOp::Set(v),
                    (None, Some(d)) => HeightOp::Delta(d),
                    _ => return Err("give exactly one of 'value' or 'delta'".into()),
                };
                let r = sess.ed.set_height(rect, op).map_err(e2s)?;
                rep(sess, r)
            }
            "map_flatten" => {
                let rect = a.rect()?;
                let t = match a.0.get("target") {
                    Some(Value::Number(n)) => FlattenTarget::Value(n.as_f64().unwrap() as f32),
                    Some(Value::String(s)) if s == "average" => FlattenTarget::Average,
                    None | Some(Value::Null) => FlattenTarget::Average,
                    _ => return Err("'target' must be a number or \"average\"".into()),
                };
                let r = sess.ed.flatten(rect, t).map_err(e2s)?;
                rep(sess, r)
            }
            "map_smooth" => {
                let rect = a.rect()?;
                let r = sess.ed.smooth(rect, a.u("radius")?.unwrap_or(1)).map_err(e2s)?;
                rep(sess, r)
            }
            "map_set_face_texture" => {
                let rect = a.rect()?;
                let layer = match a.str("layer").unwrap_or("both") {
                    "base" => Layer::Base,
                    "detail" => Layer::Detail,
                    "both" => Layer::Both,
                    l => return Err(format!("layer '{}' (base|detail|both)", l)),
                };
                let r = sess.ed.set_face_texture(rect, a.req_u("texture")? as u32, layer).map_err(e2s)?;
                rep(sess, r)
            }
            "map_list_textures" => {
                let mut s = String::from("id bytes size fmt base_faces detail_faces\n");
                for t in sess.ed.list_textures() {
                    s += &format!("{} {} {}x{} {} {} {}\n", t.id, t.bytes, t.width, t.height, t.format, t.base_faces, t.detail_faces);
                }
                Ok(vec![Out::Text(s)])
            }
            "map_paint_colormap" => {
                let rect = a.rect()?;
                let rgb = parse_colour(a.0.get("color"))?;
                let r = sess.ed.paint_colormap(rect, rgb, a.f("opacity")?.unwrap_or(1.0)).map_err(e2s)?;
                rep(sess, r)
            }
            "map_copy_colormap" => {
                let src = a.rect_opt("src").map_err(|e| e.to_string())?.ok_or("missing 'src' [x0,z0,x1,z1]")?;
                let dst = a.vec("dst", 2)?.ok_or("missing 'dst' [x,z] (top-left cell)")?;
                let r = sess.ed.copy_colormap(src, dst[0] as i32, dst[1] as i32, a.f("opacity")?.unwrap_or(1.0)).map_err(e2s)?;
                rep(sess, r)
            }
            "map_list_npcs" => {
                let mut s = String::from("idx name npc_id type tag pos model\n");
                for n in sess.ed.list_npcs() {
                    s += &format!("{} {} id={} type={} tag={} ({:.0},{:.0},{:.0}) cell({},{}) {}\n", n.id, n.name, n.npc_id, n.npc_type, n.tag, n.pos[0], n.pos[1], n.pos[2], (n.pos[0] / CELL).floor(), (n.pos[2] / CELL).floor(), n.model);
                }
                Ok(vec![Out::Text(s)])
            }
            "map_list_warps" => {
                let w = sess.ed.list_warps();
                let mut s = format!("{} warps\n", w.len());
                for x in w {
                    s += &format!("{} rect {:?} target world {} warp index {}\n", x.id, x.rect, x.target_world, x.warp_index);
                }
                Ok(vec![Out::Text(s)])
            }
            "map_list_models" => models(sess, &a),
            "map_bake_shadows" => bake::run(sess, &cfg, args),
            "map_autofill_blocked" => autofill_tool::run(sess, &a, cfg.data_dir.clone()),
            walk_tool::NAME => walk_tool::run(sess, &a),
            "map_scatter" => scatter_tool::run(sess, &a, cfg.data_dir.clone()),
            "map_scatter_erase" => scatter_tool::run_erase(sess, &a),
            "map_undo" => {
                let r = sess.ed.undo().map_err(e2s)?;
                Ok(vec![Out::Text(r.summary)])
            }
            "map_redo" => {
                let r = sess.ed.redo().map_err(e2s)?;
                Ok(vec![Out::Text(r.summary)])
            }
            "map_diff" => Ok(vec![Out::Text(sess.ed.diff().text())]),
            "map_validate" => {
                let t = match a.str("tmap") {
                    Some(p) => Some(Tmap::load(p).map_err(e2s)?),
                    None => None,
                };
                let probe = sess.ed.data_dir.as_deref().map(problems::ModelProbe::shared);
                let f = |n: &str| probe.as_ref().map_or(cabal_map::check::ModelStatus::Skipped, |p| p.status(n));
                let srv = |m: &Mcl| sess.server.as_ref().map(|w| problems::server_findings(w, m)).unwrap_or_default();
                let opts = cabal_map::check::CheckOptions { tmap: t.as_ref(), original: Some(&sess.orig_bytes), probe: probe.as_ref().map(|_| &f as &dyn Fn(&str) -> cabal_map::check::ModelStatus), extra: Some(&srv) };
                let issues = cabal_map::validate::validate_with(&sess.ed.mcl, &opts);
                let errs = issues.iter().filter(|i| i.severity == Severity::Error).count();
                let mut s: String = cabal_map::check::text_lines(&issues).iter().map(|l| format!("{}\n", l)).collect();
                s += &format!("{} error(s)", errs);
                let findings: Vec<_> = issues.into_iter().filter(|i| i.code != "fact").collect();
                Ok(vec![Out::Text(s), Out::Structured(problems::findings_json(&findings))])
            }
            _ => Err(format!("unhandled tool {}", name)),
        }
    }

    fn open(&mut self, a: &A) -> ToolResult {
        let p = PathBuf::from(a.req_str("path")?);
        if import::is_map_file(&p) {
            return self.open_map(a, &p);
        }
        let raw = std::fs::read(&p).map_err(|e| format!("{}: {}", p.display(), e))?;
        let mcl = Mcl::parse(&raw).map_err(e2s)?;
        let mut ed = Editor::new(mcl);
        // .../Data/Map/world_NN.mcl -> .../Data; the detected client folder is write-protected from now on
        let detected = settings::detect_data_dir(&p);
        ed.data_dir = detected.clone().or_else(|| self.cfg.data_dir.clone());
        if let Some(d) = detected {
            if !self.cfg.protected_dirs.iter().any(|x| is_under(&d, x) && is_under(x, &d)) {
                self.cfg.protected_dirs.push(d);
            }
        }
        self.counter += 1;
        let id = format!("m{}", self.counter);
        let sess = Session { ed, source: p.clone(), orig_bytes: raw, server: None, bake: Default::default(), plan: None };
        let mut s = format!("opened {} as session '{}'\n{}", p.display(), id, info_text(&sess));
        s += &format!("\nmodel data dir: {}", sess.ed.data_dir.as_ref().map_or("not found (add_entity needs bounds for new models)".into(), |d| d.display().to_string()));
        self.sessions.insert(id.clone(), sess);
        self.last = Some(id);
        Ok(vec![Out::Text(s)])
    }

    fn resolve_out(&self, p: &str) -> PathBuf {
        let pb = PathBuf::from(p);
        if pb.is_absolute() { pb } else { self.cfg.workspace.join(pb) }
    }

    pub fn check_target(&self, out: &Path, protect: &[&Path]) -> Result<(), String> {
        check_write_target(&self.cfg, out, protect)
    }

    fn export_map(&mut self, a: &A) -> ToolResult {
        let args = export::args_from_json(a.0, &self.cfg)?;
        let cfg = self.cfg.clone();
        let sess = self.session_a(a)?;
        let o = export::export_map(&sess.ed.mcl, &sess.source, &args, &cfg, &|_| {})?;
        Ok(vec![Out::Text(o.summary)])
    }

    fn save(&mut self, a: &A) -> ToolResult {
        let out = self.resolve_out(a.req_str("out_path")?);
        let tmap_base = a.str("tmap_base").map(PathBuf::from);
        let tmap_out = match (&tmap_base, a.str("tmap_out")) {
            (Some(b), None) => Some(self.cfg.workspace.join(b.file_name().unwrap_or_default())),
            (_, Some(o)) => Some(self.resolve_out(o)),
            (None, None) => None,
        };
        if tmap_out.is_some() && tmap_base.is_none() {
            return Err("'tmap_out' needs 'tmap_base'".into());
        }
        let md5_name = a.str("md5_name").map(String::from);
        let sync_rect = a.rect_opt("sync_rect")?;
        if let Some(r) = sync_rect {
            r.check().map_err(e2s)?;
            if tmap_base.is_none() {
                return Err("'sync_rect' needs 'tmap_base'".into());
            }
        }
        let source = self.session_a(a)?.source.clone();
        let mut protect: Vec<&Path> = vec![&source];
        if let Some(b) = &tmap_base {
            protect.push(b);
        }
        self.check_target(&out, &protect)?;
        if let Some(t) = &tmap_out {
            self.check_target(t, &protect)?;
            if same_path(t, &out) {
                return Err("tmap_out equals out_path".into());
            }
        }
        let sess = self.session_a(a)?;
        let name = md5_name.unwrap_or_else(|| out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let bytes = sess.ed.mcl.to_bytes(&name);
        std::fs::write(&out, &bytes).map_err(|e| format!("{}: {}", out.display(), e))?;
        let mut s = format!("saved {} ({} bytes)", out.display(), bytes.len());
        if client_block_md5(&bytes) != client_block_md5(&sess.orig_bytes) {
            s += "\nWARNING: bytes [40,552) changed: regenerate the client's xdata.enc checksum of this block";
        } else {
            s += "\nclient xdata block [40,552) unchanged: xdata.enc stays valid";
        }
        let errs = validate(&sess.ed.mcl, None, None).iter().filter(|i| i.severity == Severity::Error).count();
        s += &format!("\nvalidation errors: {}", errs);
        if let (Some(b), Some(t)) = (&tmap_base, &tmap_out) {
            let mut tm = Tmap::load(b).map_err(e2s)?;
            let before = tm.diff_blocked_in(&sess.ed.mcl.attr, sync_rect).len();
            let n = tm.sync_from_attr_in(&sess.ed.mcl.attr, sync_rect);
            if let Some(parent) = t.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            tm.save(t).map_err(e2s)?;
            let scope = match sync_rect {
                Some(r) => format!("cells {},{},{},{} only", r.x0, r.z0, r.x1, r.z1),
                None => "whole grid".to_string(),
            };
            s += &format!("\nsaved tmap {} (synced: {}; base mismatches {}, dwords written {})", t.display(), scope, before, n);
        }
        Ok(vec![Out::Text(s)])
    }
}

fn parse_colour(v: Option<&Value>) -> Result<[u8; 3], String> {
    match v {
        Some(Value::Array(a)) if a.len() == 3 && a.iter().all(|x| x.as_u64().map_or(false, |n| n <= 255)) => Ok([a[0].as_u64().unwrap() as u8, a[1].as_u64().unwrap() as u8, a[2].as_u64().unwrap() as u8]),
        Some(Value::String(s)) if s.len() == 7 && s.starts_with('#') => {
            let h = |i: usize| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| format!("bad colour '{}'", s));
            Ok([h(1)?, h(3)?, h(5)?])
        }
        _ => Err("'color' must be [r,g,b] (0..255) or \"#rrggbb\"".into()),
    }
}

pub(crate) fn info_text(s: &Session) -> String {
    let m = &s.ed.mcl;
    let h = &m.header;
    let (u, r) = s.ed.undo_depth();
    let d = s.ed.diff();
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for v in &cabal_map::surface::Surface::of(m).h {
        lo = lo.min(*v);
        hi = hi.max(*v);
    }
    let blocked = m.attr.iter().filter(|a| *a & 1 != 0).count();
    format!(
        "{}: version 0x{:x}, map index ({},{}), 256x256 cells (25600 units), 64 blocks (block = bx*8+bz, 32x32 cells)\nentities {}, models {}, npcs {}, warps {}, textures {}, stepables {}\nwater: {}\nheight {:.1}..{:.1}, blocked cells {} of 65536, fog colour 0x{:08x}\nundo {} / redo {}; {}",
        s.source.display(), h.version, m.index_x, m.index_z, m.entities.len(), m.stuffs.len(), m.npcs.len(), m.warps.len(), m.textures.len(), m.stepables.len(), cabal_map::water::Water::of(m).summary(), lo, hi, blocked, h.fog_color, u, r,
        if d.is_empty() { "unmodified".to_string() } else { "modified".to_string() }
    )
}

fn view(s: &mut Session, a: &A, workspace: &Path) -> ToolResult {
    // rects are inclusive (cells 0..255); an end of exactly 256 can only mean "exclusive end" and is read as 255
    let mut rect = a.rect_or_block()?.unwrap_or(Rect::new(0, 0, 255, 255));
    if rect.x1 == 256 {
        rect.x1 = 255;
    }
    if rect.z1 == 256 {
        rect.z1 = 255;
    }
    let size = a.u("size")?.unwrap_or(640) as u32;
    let size = size.min(MAX_VIEW);
    let kind = a.str("kind").unwrap_or("view");
    let ov = match a.0.get("overlays") {
        Some(Value::Array(v)) => v.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(","),
        Some(Value::String(x)) => x.clone(),
        _ => "blocked".into(),
    };
    let (ov, mut marks) = server::split_overlays(s, &ov);
    // review overlays: design-plan regions and facing ticks
    let (ov, extra, note) = annotate::split(s, workspace, &ov, rect)?;
    marks.extend(extra);
    let m = &s.ed.mcl;
    match kind {
        "view" => {
            let ground = a.bool("ground", false);
            let o = ViewOptions { size, ground, marks, ..Default::default() }.with_overlays(&ov).map_err(e2s)?;
            let v = render::render_view(m, rect, &o).map_err(e2s)?;
            let mut t = format!("view cells x {}..{} z {}..{}, {}x{} px ({:.1} px/cell). image x = world X (cell cx), image y = world Z (cell cz); overlays: {}; ground: {}", rect.x0, rect.x1, rect.z0, rect.z1, v.width, v.height, v.px_per_cell, ov, if ground { "textured" } else { "colour map" });
            t += &note;
            if !v.legend.is_empty() {
                t += "\nentity markers (colour = model; numbers = entity ids):";
                for (n, c, k) in &v.legend {
                    t += &format!("\n  rgb({},{},{}) x{} {}", c[0], c[1], c[2], k, n);
                }
            }
            Ok(vec![Out::Text(t), Out::Image(v.png)])
        }
        "heightmap" => {
            let (p, lo, hi) = render::render_heightmap(m, rect, size).map_err(e2s)?;
            Ok(vec![Out::Text(format!("heightmap x {}..{} z {}..{}: black {:.1} .. white {:.1}", rect.x0, rect.x1, rect.z0, rect.z1, lo, hi)), Out::Image(p)])
        }
        "attr" => {
            let p = render::render_attr(m, rect, size).map_err(e2s)?;
            Ok(vec![Out::Text("attr map: green walkable, red blocked 0x01, blue 0x02 no-battle, yellow 0x04 town, orange 0x08/0x10".into()), Out::Image(p)])
        }
        k => Err(format!("kind '{}' (view|heightmap|attr)", k)),
    }
}

fn cells(s: &mut Session, a: &A) -> ToolResult {
    let rect = a.rect()?;
    if rect.width() * rect.height() > 4096 {
        return Err(format!("rect has {} cells; limit is 4096 (e.g. 64x64)", rect.width() * rect.height()));
    }
    let g = s.ed.get_attr(rect).map_err(e2s)?;
    let m = &s.ed.mcl;
    let mut t = format!("cells x {}..{} (columns), z {}..{} (rows). # blocked, . open, n no-battle, t town, a attack-flag\n", rect.x0, rect.x1, rect.z0, rect.z1);
    let mut blocked = 0;
    for (i, row) in g.iter().enumerate() {
        t += &format!("{:>3} ", rect.z0 + i as i32);
        for a in row {
            let c = if a & 1 != 0 {
                blocked += 1;
                '#'
            } else if a & 0x04 != 0 {
                't'
            } else if a & 0x02 != 0 {
                'n'
            } else if a & 0x18 != 0 {
                'a'
            } else {
                '.'
            };
            t.push(c);
        }
        t.push('\n');
    }
    let sf = cabal_map::surface::Surface::of(m);
    let (mut lo, mut hi, mut sum, mut n) = (f32::MAX, f32::MIN, 0.0f64, 0u32);
    for x in rect.x0..=rect.x1 + 1 {
        for z in rect.z0..=rect.z1 + 1 {
            let h = sf.at(x as usize, z as usize);
            lo = lo.min(h);
            hi = hi.max(h);
            sum += h as f64;
            n += 1;
        }
    }
    t += &format!("blocked {} / {} cells; height min {:.1} max {:.1} avg {:.1} (vertices x {}..{} z {}..{})", blocked, rect.width() * rect.height(), lo, hi, sum / n as f64, rect.x0, rect.x1 + 1, rect.z0, rect.z1 + 1);
    if let Some(step) = a.u("height_step")? {
        let step = step.max(1);
        let cols: Vec<i32> = (rect.x0..=rect.x1 + 1).step_by(step).collect();
        if cols.len() <= 40 {
            t += &format!("\nheights every {} vertices (rows z, columns x {:?}):", step, cols);
            for z in (rect.z0..=rect.z1 + 1).step_by(step) {
                t += &format!("\n{:>3}:", z);
                for x in &cols {
                    t += &format!(" {:.0}", sf.at(*x as usize, z as usize));
                }
            }
        } else {
            t += "\n(height_step too small for this rect: more than 40 columns)";
        }
    }
    Ok(vec![Out::Text(t)])
}

fn walk_ebm(dir: &Path, out: &mut Vec<PathBuf>, budget: &mut usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let p = e.path();
        if p.is_dir() {
            walk_ebm(&p, out, budget);
        } else if p.extension().map_or(false, |x| x.eq_ignore_ascii_case("ebm")) {
            out.push(p);
        }
    }
}

fn models(s: &mut Session, a: &A) -> ToolResult {
    let filter = a.str("filter").unwrap_or("").to_lowercase();
    let m = &s.ed.mcl;
    let mut counts = vec![0usize; m.stuffs.len()];
    for e in &m.entities {
        if let Some(c) = usize::try_from(e.stuff).ok().and_then(|i| counts.get_mut(i)) {
            *c += 1;
        }
    }
    let mut t = String::from("stuff table: idx name bounds-min bounds-max instances\n");
    let mut shown = 0;
    for (i, st) in m.stuffs.iter().enumerate() {
        let name = cabal_map::mcl::decode_cp949(&st.name);
        if name.to_lowercase().contains(&filter) {
            shown += 1;
            if shown <= 120 {
                t += &format!("{} {} ({:.0},{:.0},{:.0})..({:.0},{:.0},{:.0}) x{}\n", i, name, st.vmin[0], st.vmin[1], st.vmin[2], st.vmax[0], st.vmax[1], st.vmax[2], counts[i]);
            }
        }
    }
    t += &format!("{} table entries match{}\n", shown, if shown > 120 { " (first 120 shown)" } else { "" });
    let dir = a.str("object_dir").map(PathBuf::from).or_else(|| s.ed.data_dir.as_ref().map(|d| d.join("Object")));
    if let Some(dir) = dir.filter(|d| d.is_dir()) {
        let base = s.ed.data_dir.clone().filter(|b| dir.starts_with(b)).unwrap_or_else(|| dir.clone());
        let mut files = Vec::new();
        let mut budget = 300_000usize;
        walk_ebm(&dir, &mut files, &mut budget);
        files.sort();
        let mut n = 0;
        let mut list = String::new();
        for f in &files {
            let rel = f.strip_prefix(&base).unwrap_or(f).to_string_lossy().replace('/', "\\");
            if rel.to_lowercase().contains(&filter) {
                n += 1;
                if n <= 80 {
                    let known = m.stuffs.iter().any(|st| cabal_map::mcl::decode_cp949(&st.name).eq_ignore_ascii_case(&rel));
                    list += &format!("{}{}\n", rel, if known { "  [in table]" } else { "" });
                }
            }
        }
        t += &format!(".EBM files under {}: {} match{}\n{}", dir.display(), n, if n > 80 { " (first 80 shown)" } else { "" }, list);
    } else {
        t += "no object dir found (pass object_dir to list .EBM files)\n";
    }
    Ok(vec![Out::Text(t)])
}

// ---- tool definitions ----------------------------------------------------------------------------------------------

pub(crate) fn tool(name: &str, desc: &str, props: Value, required: &[&str], with_map: bool) -> Value {
    let mut p = props.as_object().cloned().unwrap_or_default();
    if with_map {
        p.insert("map".into(), json!({"type": "string", "description": "session id from map_open (default: the last opened map)"}));
    }
    json!({"name": name, "description": desc, "inputSchema": {"type": "object", "properties": p, "required": required}})
}

fn rect_p() -> Value {
    json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "cell rect [x0,z0,x1,z1], inclusive, cells 0..255 (1 cell = 100 world units; image x = X, image y = Z)"})
}

/// Tool list. `attached` adds the tools that only make sense with the GUI (`map_focus`, `map_select`) and the screenshot option of `map_view`.
pub fn tool_defs(attached: bool) -> Vec<Value> {
    let rect = rect_p();
    let id = json!({"type": "integer", "minimum": 0, "description": "entity id = index in the entity list (see map_list_entities); deleting an entity shifts higher ids down"});
    let v3 = |d: &str| json!({"type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3, "description": d});
    let mut v = vec![
        tool("map_open", "Open a .mcl map, or a .map source file of the original editor (companions .m/.ms/.msr beside it are read; terrain meshes are regenerated, light merged into the colour map), in memory (the file is never modified). Returns a session id and a summary.", json!({"path": {"type": "string", "description": "path of the .mcl or .map file"}, "textures_dir": {"type": "string", "description": ".map only: folder with the ground texture images (default: configured texture folder, <Data>/MapTexture beside the map)"}, "version": {"type": "integer", "description": ".map only: .mcl version to produce, 1005 (0x3ED, default), 1006 or 1007"}}), &["path"], false),
        tool("map_new", "Create a new flat 256x256-cell map (valid .mcl, not loaded in the real client yet) and open it as the current map. Ground textures come from image files (PNG/BMP/DXT1 DDS) and/or a donor .mcl; with neither, a procedural grass texture is used. Edit and save it like any opened map. To fill it like a real map, follow map_generation_brief.", json!({"version": {"description": "0x3ED, 0x3EE or 0x3EF (default 0x3EF), number or string"}, "height": {"type": "number", "description": "terrain height of the whole map (default 0)"}, "border": {"type": "boolean", "description": "block the outermost cell ring"}, "textures": {"type": "array", "items": {"type": "string"}, "description": "ground texture files (PNG, BMP or DXT1 DDS); the first is the base texture unless base_texture is set"}, "texture_size": {"type": "integer", "description": "edge length of converted images: 16, 32, ..., 512 (default: nearest power of two of the image)"}, "donor": {"type": "string", "description": "existing .mcl whose textures (and environment) are copied; never modified"}, "donor_textures": {"type": "array", "items": {"type": "integer"}, "description": "donor texture ids to take (default: its whole table)"}, "donor_environment": {"type": "boolean", "description": "also copy the donor's light, fog, reflect level and water (default true)"}, "base_texture": {"type": "integer", "description": "texture id of the ground layer (default: first non-empty)"}}), &[], false),
        tool("map_info", "Header and counts of the open map: entities, models, NPCs, warps, textures, height range, blocked cells, undo depth.", json!({}), &[], true),
        tool(
            "map_view",
            "Render a top-down PNG of an area so you can see it. Overlays: blocked (red), grid (cell/8/32 lines with coordinates), entities (dots + ids), npcs, warps, water (tint of the cells below the sea surface). kind=heightmap or attr gives those exports instead. The rect is inclusive (cells 0..255); an end coordinate of 256 is accepted and read as 255.",
            json!({"rect": rect, "block": {"type": "integer", "minimum": 0, "maximum": 63, "description": "32x32-cell block bx*8+bz instead of rect; omit both for the whole map"}, "overlays": {"type": "string", "description": "comma list: blocked,grid,entities,npcs,warps,water,spawns,server_npcs,server_warps; for the review loop also plan (design-plan regions as numbered boxes, legend in the text) and facing (tick toward each object's front, red tip) (default blocked)"}, "size": {"type": "integer", "minimum": 16, "maximum": 1280, "description": "longest side in px (default 640)"}, "ground": {"type": "boolean", "description": "compose the real ground (tile textures + colour map, kind=view only; default false = colour map only)"}, "kind": {"type": "string", "enum": ["view", "heightmap", "attr"]}}),
            &[],
            true,
        ),
        tool("map_get_cells", "Compact text grid of walkable/blocked cells for a rect (max 4096 cells) plus a height summary; optional coarse height grid.", json!({"rect": rect, "block": {"type": "integer"}, "height_step": {"type": "integer", "minimum": 1, "description": "also print vertex heights every N vertices (max 40 columns)"}}), &[], true),
        tool("map_list_entities", "List placed model instances, filtered by cell rect, block and/or model name substring.", json!({"rect": rect, "block": {"type": "integer"}, "name": {"type": "string", "description": "case-insensitive substring of the model path"}, "limit": {"type": "integer", "description": "default 40, max 500"}}), &[], true),
        tool("map_move_entity", "Move an entity. Give 'to' [x,y,z] (world units; y is relative to the terrain) or 'delta' [dx,dy,dz].", json!({"id": id, "to": v3("absolute world position"), "delta": v3("offset")}), &["id"], true),
        tool("map_rotate_entity", "Rotate an entity by yaw/pitch/roll degrees (yaw about the vertical Y axis; positive direction not verified against the client). Relative unless absolute=true.", json!({"id": id, "yaw": {"type": "number"}, "pitch": {"type": "number"}, "roll": {"type": "number"}, "absolute": {"type": "boolean"}}), &["id"], true),
        tool("map_scale_entity", "Scale an entity: 'factor' multiplies (uniform), 'scale' [sx,sy,sz] sets absolute values.", json!({"id": id, "factor": {"type": "number"}, "scale": v3("absolute scale"), "absolute": {"type": "boolean"}}), &["id"], true),
        tool("map_clone_entity", "Duplicate an entity, offset by 'offset' (default [100,0,0]). Returns the new id.", json!({"id": id, "offset": v3("world units")}), &["id"], true),
        tool("map_add_entity", "Place a model. 'model' is the stuff path relative to Data\\Object (e.g. Object\\boss\\x.EBM = file Data\\Object\\Object\\boss\\x.EBM); a new table entry is created from the .EBM header when the model is not in the map yet and is stored exactly as given (slashes become backslashes).", json!({"model": {"type": "string"}, "pos": v3("world x,y,z (y relative to terrain)"), "yaw": {"type": "number", "description": "degrees"}, "rotation": {"type": "array", "items": {"type": "number"}, "minItems": 4, "maxItems": 4, "description": "quaternion x,y,z,w instead of yaw"}, "scale": v3("default [1,1,1]"), "factor": {"type": "number"}, "bounds_min": v3("only for models without a readable .EBM"), "bounds_max": v3("see bounds_min")}), &["model", "pos"], true),
        tool("map_add_entities", "Place many models in one undo step (all-or-nothing). Each item takes the arguments of map_add_entity.", json!({"items": {"type": "array", "items": {"type": "object", "properties": {"model": {"type": "string"}, "pos": v3("world x,y,z (y relative to terrain)"), "yaw": {"type": "number"}, "rotation": {"type": "array", "items": {"type": "number"}}, "scale": v3("default [1,1,1]"), "factor": {"type": "number"}, "bounds_min": v3("only for models without a readable .EBM"), "bounds_max": v3("see bounds_min")}, "required": ["model", "pos"]}}}), &["items"], true),
        tool("map_clear", "Remove whole object sections: entities, npcs, stepables, warps, mobs, sounds (sound map, ambience map and sets).", json!({"what": {"type": "array", "items": {"type": "string", "enum": ["entities", "npcs", "stepables", "warps", "mobs", "sounds"]}}}), &["what"], true),
        tool("map_fix", "Apply the quick fix of a map_validate finding code to all its findings (or only to the entity ids given): entity-outside-map and entity-duplicate delete the entities, entity-floating and entity-buried snap them to the ground, model-unused removes unused models. One undo step.", json!({"code": {"type": "string"}, "ids": {"type": "array", "items": {"type": "integer"}, "description": "entity ids to fix (default: every finding of the code); ids shift after a delete, so re-validate"}}), &["code"], true),
        tool("map_prune_models", "Drop model table entries no entity, NPC or stepable uses (references are renumbered).", json!({}), &[], true),
        tool("map_set_grid", "Bulk terrain write for a cell rect. heights: (w+1)*(h+1) vertex heights, x-major (index (x-x0)*(h+1)+(z-z0)); attr: w*h full attribute dwords, x-major (index (x-x0)*h+(z-z0)). Either may be omitted.", json!({"rect": rect, "heights": {"type": "array", "items": {"type": "number"}}, "attr": {"type": "array", "items": {"type": "integer"}}}), &["rect"], true),
        tool("map_paint_image", "Blend an RGBA image into the colour map: 8 px per cell, rgba = base64 of (w*8)x(h*8) pixels, row = Z, column = X; alpha is the per-pixel opacity (scaled by 'opacity').", json!({"rect": rect, "rgba": {"type": "string", "description": "base64 RGBA bytes"}, "opacity": {"type": "number", "minimum": 0, "maximum": 1}}), &["rect", "rgba"], true),
        tool("map_delete_entity", "Delete an entity (higher ids shift down).", json!({"id": id}), &["id"], true),
        tool("map_set_blocked", "Block or unblock cells (attribute bit 0x01; other bits via 'bit': 2 no-battle, 4 town, 8 low attack, 16 high attack; 'bit' is a mask, so 3 sets blocked + no-battle, and all_bits covers all five). The server tmap needs map_save with tmap_base.", json!({"rect": rect, "block": {"type": "integer"}, "blocked": {"type": "boolean", "description": "default true"}, "bit": {"type": "integer", "description": "bit mask, default 1; several bits at once are allowed (e.g. 3 = blocked + no-battle)"}, "all_bits": {"type": "boolean", "description": "act on all five defined attribute bits (mask 0x1F) instead of 'bit'; with blocked=false this clears every flag of the cells"}}), &[], true),
        tool("map_set_water", "Edit the water: 'level' = header ReflectLevel (world Y of the sea plane, tiles follow), 'color' = \"#AARRGGBB\" or integer, 'operation', 'bump', 'speed'. Water tiles themselves are .ewt entities (map_list_entities name=sea).", json!({"level": {"type": "number"}, "color": {"description": "\"#AARRGGBB\" or integer"}, "operation": {"type": "integer"}, "bump": {"type": "number"}, "speed": {"type": "number"}}), &[], true),
        tool("map_set_height", "Set ('value') or raise ('delta') terrain height on the vertices of the rect (cells x0..x1+1); terrain mesh vertices follow.", json!({"rect": rect, "block": {"type": "integer"}, "value": {"type": "number"}, "delta": {"type": "number"}}), &[], true),
        tool("map_flatten", "Flatten terrain in a rect to a height or to its average.", json!({"rect": rect, "block": {"type": "integer"}, "target": {"description": "number or \"average\" (default)"}}), &[], true),
        tool("map_smooth", "Box-blur terrain heights in a rect (radius 1..16 vertices).", json!({"rect": rect, "block": {"type": "integer"}, "radius": {"type": "integer", "minimum": 1, "maximum": 16}}), &[], true),
        tool("map_list_textures", "Terrain texture table: id, size, format and how many faces use each (base layer / detail layer).", json!({}), &[], true),
        tool("map_set_face_texture", "Set the terrain texture of all faces in a cell rect. layer: base (covers every cell), detail (sparse overlay), both.", json!({"rect": rect, "block": {"type": "integer"}, "texture": {"type": "integer"}, "layer": {"type": "string", "enum": ["base", "detail", "both"]}}), &["texture"], true),
        tool("map_paint_colormap", "Paint the baked colour/light map over a cell rect (8 px per cell). Only the touched 4x4 DXT blocks are re-encoded.", json!({"rect": rect, "block": {"type": "integer"}, "color": {"description": "[r,g,b] or \"#rrggbb\""}, "opacity": {"type": "number", "minimum": 0, "maximum": 1}}), &["color"], true),
        tool("map_copy_colormap", "Copy the colour map of 'src' rect to the same-size area whose top-left cell is 'dst' [x,z]; opacity blends.", json!({"src": rect, "dst": {"type": "array", "items": {"type": "integer"}, "minItems": 2, "maxItems": 2}, "opacity": {"type": "number"}}), &["src", "dst"], true),
        bake::tool_def(),
        tool("map_list_npcs", "List NPC markers (name, npc_id, type, position).", json!({}), &[], true),
        tool("map_list_warps", "List warp rectangles (the shipped maps have none; RECT units unverified).", json!({}), &[], true),
        tool("map_list_models", "Model table of the map (with instance counts) and optionally the .EBM files under an Object directory (default: found next to the opened map).", json!({"filter": {"type": "string"}, "object_dir": {"type": "string"}}), &[], true),
        autofill_tool::definition(),
        walk_tool::definition(),
        tool("map_undo", "Undo the last edit (16 steps).", json!({}), &[], true),
        tool("map_redo", "Redo an undone edit.", json!({}), &[], true),
        tool("map_diff", "Summary of all changes against the file as opened.", json!({}), &[], true),
        tool("map_validate", "Structured map check: structure, entities/NPCs/warps, models (files when the Data folder is known), walkable islands, steep cells, optional tmap comparison, client xdata block. Text result plus a `structured` field (severity, code, message, location per finding).", json!({"tmap": {"type": "string", "description": "path of a server worldN-tmap.bin to compare"}}), &[], true),
        tool(
            "map_save",
            "Write the edited map to a new file (relative paths resolve against the workspace). Refuses the opened file, the game Data folder and configured protected folders unless the server runs with --allow-overwrite. With tmap_base the matching server tmap is written too (blocked bit synced over the whole grid unless sync_rect restricts it).",
            json!({"out_path": {"type": "string"}, "tmap_base": {"type": "string", "description": "existing worldN-tmap.bin to patch"}, "sync_rect": {"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "[x0,z0,x1,z1] cells (inclusive): sync the blocked bit only inside this rect and keep the base tmap elsewhere. Default: the whole 256x256 grid"}, "tmap_out": {"type": "string", "description": "default: workspace/<base file name>"}, "md5_name": {"type": "string", "description": "file name used in the header md5 field (default: out_path file name)"}}),
            &["out_path"],
            true,
        ),
        tool(
            "map_export_map",
            "Convert the CURRENT in-memory map (including unsaved edits) to the original map editor's source format: writes world_NN.map/.m/.ms/.msr, new textures (w<NN>_*.bmp) under MapTexture and conversion-report.txt, then runs the offline open check. Never overwrites existing files unless overwrite=true; protected folders are refused. Optional texture library / sample maps / original-editor Data folder come from the arguments or the user configuration; without them all textures are written out of the map.",
            json!({
                "out_dir": {"type": "string", "description": "folder for the .map/.m/.ms/.msr files (relative: workspace); textures go to <out_dir>/MapTexture unless data_dir is given"},
                "textures_dir": {"type": "string", "description": "texture library to match against (default: configured map_texture_dir, optional)"},
                "samples_dir": {"type": "string", "description": "folder of real .map files that supply CoordSize/SoundType per texture (default: configured map_samples_dir, optional; scanned once, cached)"},
                "data_dir": {"type": "string", "description": "Original-editor workspace Data folder: new textures go to <data_dir>/MapTexture (not if protected), out_dir defaults to <data_dir>/Map (else <workspace>/map_export), the open check reads it"},
                "keep_shop": {"type": "boolean", "description": "keep the runtime-only special shop NPC (default false)"},
                "overwrite": {"type": "boolean", "description": "replace existing files with different content (default false)"},
                "world": {"type": "integer", "description": "world number when the file is not named world_NN.mcl"}
            }),
            &[],
            true,
        ),
    ];
    v.extend(server::tool_defs());
    v.extend(modeldb::tool_defs());
    v.extend(style_tools::tool_defs());
    v.extend(group_tools::tool_defs());
    v.extend(environment::tool_defs());
    v.extend(minimap::tool_defs());
    v.extend(texpaint::tool_defs());
    v.extend(scatter_tool::tool_defs());
    v.extend(patterns_tool::tool_defs());
    v.extend(generation_brief::tool_defs());
    v.extend(critique::tool_defs());
    v.extend(place_group::tool_defs());
    v.extend(design_plan::tool_defs());
    v.extend(examples::tool_defs());
    v.extend(terrain_gen::tool_defs());
    v.extend(heatmap::tool_defs());
    v.extend(spawn_brush::tool_defs());
    v.extend(compare::tool_defs());
    v.extend(prefabs::tool_defs());
    v.extend(sound_zones::tool_defs());
    v.extend(path_tool::tool_defs());
    if attached {
        for t in v.iter_mut() {
            if t["name"] == "map_view" {
                t["inputSchema"]["properties"]["screenshot"] = json!({"type": "boolean", "description": "true: return the editor window's actual 2D viewport (what the user sees) instead of a rendered preview"});
            }
        }
        v.push(tool("map_focus", "Scroll/zoom the user's editor view to a cell rect, or to an entity (the entity is also selected). Only available while attached to the GUI.", json!({"rect": rect, "entity": id}), &[], true));
        v.push(tool("map_camera", "Point the user's 3D view at a cell from a chosen viewpoint (switches the editor to its 3D tab), then call map_view screenshot=true to see the map as a player would: models, ground, lighting. Use it in the review loop on every point of interest and passage (vision models judge mood and composition, the code tools judge geometry). Only available while attached to the GUI.", json!({"cell": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "cells [cx, cz] the camera looks at"}, "dist": {"type": "number", "description": "distance from the target, cells (default 14)"}, "pitch": {"type": "number", "description": "degrees, negative looks down (default -30; -10 near eye level, -80 almost top-down)"}, "yaw": {"type": "number", "description": "degrees the camera looks toward, 0 = +Z (default 45)"}, "lift": {"type": "number", "description": "target height above the ground, world units (default 120)"}, "blocked": {"type": "boolean", "description": "show the red blocked-cell layer (false: as a player sees it); omitted = leave the user's setting"}}), &["cell"], true));
        v.push(tool("map_select", "Get or set the selection in the user's editor. 'entities' (array of ids) replaces the selection, 'entity' selects one, 'add' adds ids, 'clear' empties it; with none of these the current selection is only reported. Returns the selected ids. Only available while attached to the GUI.", json!({"entity": id, "entities": {"type": "array", "items": {"type": "integer", "minimum": 0}}, "add": {"type": "array", "items": {"type": "integer", "minimum": 0}}, "clear": {"type": "boolean"}}), &[], true));
        v.push(tool("map_playtest", "Run the user's configured 'Test in game' command on the current map (writes <workspace>/playtest first; not a save). The command can only be set by the user in File > Settings and this tool works only when the user switched on 'allow_mcp_test_run'. Actions: start (default), status (state, exit code and last output lines), stop.", json!({"action": {"type": "string", "enum": ["start", "status", "stop"]}}), &[], true));
    }
    v
}

pub mod endpoint;
pub mod playtest;
