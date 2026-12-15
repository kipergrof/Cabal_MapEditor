//! Model browser back end shared by the GUI and the MCP tools: user cache / config folders, a shared model index and the
//! `models_search` / `model_thumbnail` tools. Nothing here writes below the game's Data folder.
use crate::Out;
use cabal_ebm::index::{self, Index, Kind, Query, SizeClass};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// `CABAL_MAP_CACHE` overrides the default per-user cache folder.
pub fn cache_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("CABAL_MAP_CACHE") {
        return PathBuf::from(p);
    }
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("cabal-map-editor")
}

/// Folder of the config file (favourites and recent models live next to it).
pub fn config_dir() -> PathBuf {
    crate::settings::config_path().parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."))
}

pub fn index_cache_file(data_dir: &Path) -> PathBuf {
    cache_dir().join(index::index_cache_name(data_dir))
}

pub fn thumb_cache_dir() -> PathBuf {
    cache_dir().join("thumbs")
}

type Memo = Mutex<HashMap<PathBuf, (Instant, Arc<Index>)>>;

/// Index of a Data folder, scanned (with the disk cache) at most once per `max_age` per process.
pub fn shared_index(data_dir: &Path, max_age: Duration) -> Arc<Index> {
    static MEMO: OnceLock<Memo> = OnceLock::new();
    let memo = MEMO.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((t, i)) = memo.lock().unwrap().get(data_dir) {
        if t.elapsed() < max_age {
            return i.clone();
        }
    }
    let (idx, _) = index::scan(data_dir, Some(&index_cache_file(data_dir)), None);
    let idx = Arc::new(idx);
    memo.lock().unwrap().insert(data_dir.to_path_buf(), (Instant::now(), idx.clone()));
    idx
}

pub fn is_model_tool(name: &str) -> bool {
    // style tools also work without an open map
    matches!(name, "models_search" | "model_thumbnail") || crate::style_tools::OWNS.contains(&name)
}

pub fn tool_defs() -> Vec<Value> {
    let t = |name: &str, desc: &str, props: Value, req: &[&str]| json!({"name": name, "description": desc, "inputSchema": {"type": "object", "properties": props, "required": req}});
    vec![
        t(
            "models_search",
            "Search the game's model library (Data\\Object, .EBM meshes and .EBS billboards). Returns paths in the form map_add_entity takes, with kind, triangle count and bounds size. With no query/folder it lists the top-level folders. Use model_thumbnail to look at a result.",
            json!({
                "query": {"type": "string", "description": "words that must all occur in the path (case-insensitive)"},
                "folder": {"type": "string", "description": "folder below Data\\Object, e.g. Object\\snow"},
                "kind": {"type": "string", "enum": ["mesh", "billboard"]},
                "size": {"type": "string", "enum": ["small", "medium", "large", "huge"], "description": "longest bounds edge: < 200, < 800, < 3000, more (world units, a cell is 100)"},
                "in_map": {"type": "boolean", "description": "only models that the open map already uses"},
                "limit": {"type": "integer", "description": "default 30, max 200"},
                "offset": {"type": "integer"},
                "data_dir": {"type": "string", "description": "game Data folder (default: the configured one / the open map's)"}
            }),
            &[],
        ),
        t(
            "model_thumbnail",
            "Picture of one model (PNG, 3/4 view, auto-framed) so you can see what it is. 'path' as returned by models_search.",
            json!({
                "path": {"type": "string"},
                "size": {"type": "integer", "description": "pixels, 64..1024 (default 256)"},
                "data_dir": {"type": "string"}
            }),
            &["path"],
        ),
    ]
}

fn used_set(names: &[String]) -> HashSet<String> {
    names.iter().map(|n| n.replace('/', "\\").to_lowercase()).collect()
}

fn describe(e: &index::Entry, in_map: bool) -> String {
    let x = e.extent();
    let mut s = format!("{}  {}  {} tris  {:.0}x{:.0}x{:.0}  {}", e.rel, if e.kind == Kind::Mesh { "mesh" } else { "billboard" }, e.tris, x[0], x[1], x[2], format!("{:?}", e.size_class()).to_lowercase());
    if in_map {
        s += "  [in map]";
    }
    if let Some(r) = &e.err {
        s += &format!("  [unusable: {r}]");
    }
    s
}

/// `map_names`: the open map's model table (for `in_map`); `data_dir`: resolved by the caller.
pub fn call(name: &str, args: &Value, data_dir: Option<PathBuf>, map_names: &[String]) -> Result<Vec<Out>, String> {
    if crate::style_tools::OWNS.contains(&name) {
        return crate::style_tools::call(name, args, data_dir, None);
    }
    let dir = args.get("data_dir").and_then(|v| v.as_str()).map(PathBuf::from).or(data_dir).ok_or("no game Data folder known: pass data_dir, configure it, or open a map from <Data>\\Map")?;
    if !dir.join("Object").is_dir() {
        return Err(format!("{} has no Object folder", dir.display()));
    }
    call_index(name, args, &shared_index(&dir, Duration::from_secs(20)), map_names)
}

/// The tools over an already built index.
pub fn call_index(name: &str, args: &Value, idx: &Index, map_names: &[String]) -> Result<Vec<Out>, String> {
    match name {
        "models_search" => search(idx, args, map_names),
        "model_thumbnail" => thumbnail(idx, args),
        _ => Err(format!("unknown tool {name}")),
    }
}

fn search(idx: &Index, args: &Value, map_names: &[String]) -> Result<Vec<Out>, String> {
    let s = |k: &str| args.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let u = |k: &str, d: usize| args.get(k).and_then(|v| v.as_u64()).map_or(d, |v| v as usize);
    let used = used_set(map_names);
    let kind = match s("kind") {
        "" => None,
        "mesh" => Some(Kind::Mesh),
        "billboard" => Some(Kind::Billboard),
        k => return Err(format!("kind must be mesh or billboard, got '{k}'")),
    };
    let size = match s("size") {
        "" => None,
        z => Some(SizeClass::parse(z).ok_or_else(|| format!("size must be small, medium, large or huge, got '{z}'"))?),
    };
    let in_map = args.get("in_map").and_then(|v| v.as_bool()).unwrap_or(false);
    let q = Query { text: s("query").into(), folder: s("folder").into(), kind, size, only: in_map.then(|| used.clone()), hide_broken: false };
    let mut out = String::new();
    if q.text.is_empty() && q.folder.is_empty() && kind.is_none() && size.is_none() && !in_map {
        out += &format!("{} models under {}\\Object. Top-level folders:\n", idx.entries.len(), idx.data_dir.display());
        for (f, n) in idx.folders().into_iter().filter(|(f, _)| !f.contains('\\')) {
            out += &format!("  {f}  ({n})\n");
        }
        out += "Pass query, folder, kind or size to list models.\n";
        return Ok(vec![Out::Text(out)]);
    }
    let hits = index::search(idx, &q);
    let (limit, off) = (u("limit", 30).clamp(1, 200), u("offset", 0));
    out += &format!("{} match{}", hits.len(), if hits.len() == 1 { "" } else { "es" });
    if hits.len() > limit {
        out += &format!(" (showing {}-{}; use offset)", off.min(hits.len()) + 1, (off + limit).min(hits.len()));
    }
    out += "\n";
    for &i in hits.iter().skip(off).take(limit) {
        let e = &idx.entries[i];
        out += &describe(e, used.contains(&e.lower));
        out += "\n";
    }
    Ok(vec![Out::Text(out)])
}

fn thumbnail(idx: &Index, args: &Value) -> Result<Vec<Out>, String> {
    let path = args.get("path").and_then(|v| v.as_str()).ok_or("missing 'path'")?;
    let size = args.get("size").and_then(|v| v.as_u64()).map_or(256, |v| v.clamp(64, 1024)) as u32;
    let e = idx.find(path).ok_or_else(|| format!("'{path}' is not in the model index (use models_search)"))?;
    if let Some(r) = &e.err {
        return Err(format!("{} cannot be drawn: {r}", e.rel));
    }
    if e.kind != Kind::Mesh {
        return Err("the headless renderer draws .EBM meshes only; billboards need the GUI editor (attached mode)".into());
    }
    let ebm = cabal_ebm::Ebm::load(idx.path_of(e)).map_err(|x| x.to_string())?;
    let img = cabal_ebm::raster::render(&ebm, size, 30.0, 25.0);
    Ok(vec![Out::Text(format!("{} ({} tris, software render {}x{})", e.rel, e.tris, img.w, img.h)), Out::Image(index::png_rgba(img.w, img.h, &img.rgba))])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(name: &str) -> (PathBuf, Index) {
        let d = std::env::temp_dir().join(format!("cabal_modeldb_{}_{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        cabal_ebm::testdata::write_tiny_objects(&d);
        let (idx, _) = index::scan(&d, None, None);
        (d, idx)
    }

    fn text(r: Result<Vec<Out>, String>) -> String {
        match r.unwrap().remove(0) {
            Out::Text(t) => t,
            _ => panic!("not text"),
        }
    }

    #[test]
    fn search_lists_folders_then_matches() {
        let (d, idx) = index("search");
        let t = text(call_index("models_search", &json!({}), &idx, &[]));
        assert!(t.contains("3 models") && t.contains("Billboard") && t.contains("Object"), "{t}");
        let t = text(call_index("models_search", &json!({"query": "house"}), &idx, &[]));
        assert!(t.starts_with("1 match\n") && t.contains("Object\\test\\house.EBM  mesh  2 tris"), "{t}");
        let t = text(call_index("models_search", &json!({"kind": "billboard"}), &idx, &[]));
        assert!(t.contains("Billboard\\grass.ebs  billboard"), "{t}");
        let t = text(call_index("models_search", &json!({"folder": "Object\\test", "in_map": true}), &idx, &["object\\test\\tree.ebm".to_string()]));
        assert!(t.starts_with("1 match") && t.contains("tree.EBM") && t.contains("[in map]"), "{t}");
        let t = text(call_index("models_search", &json!({"query": "tree", "limit": 1}), &idx, &["Object\\test\\tree.EBM".to_string()]));
        assert!(t.contains("[in map]"), "{t}");
        assert!(call_index("models_search", &json!({"kind": "tree"}), &idx, &[]).is_err());
        assert!(call_index("models_search", &json!({"size": "gigantic"}), &idx, &[]).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn search_pages() {
        let (d, idx) = index("page");
        let t = text(call_index("models_search", &json!({"query": "o", "limit": 1, "offset": 1}), &idx, &[]));
        assert!(t.contains("showing 2-2"), "{t}");
        assert_eq!(t.lines().count(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn thumbnail_renders_a_mesh_and_refuses_billboards_headless() {
        let (d, idx) = index("thumb");
        let r = call_index("model_thumbnail", &json!({"path": "Object\\test\\house.EBM", "size": 96}), &idx, &[]).unwrap();
        assert!(matches!(&r[1], Out::Image(b) if b.starts_with(&[0x89, b'P', b'N', b'G'])));
        assert!(call_index("model_thumbnail", &json!({"path": "Billboard\\grass.ebs"}), &idx, &[]).is_err());
        assert!(call_index("model_thumbnail", &json!({"path": "Object\\none.EBM"}), &idx, &[]).is_err());
        assert!(call_index("model_thumbnail", &json!({}), &idx, &[]).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tool_defs_are_registered_as_read_tools() {
        let names: Vec<String> = crate::tool_defs(false).iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        for n in ["models_search", "model_thumbnail"] {
            assert!(names.contains(&n.to_string()));
            assert!(!crate::is_edit_tool(n), "{n} must stay usable while AI edits are off");
        }
    }

    #[test]
    fn missing_data_dir_is_a_clear_error() {
        let e = call("models_search", &json!({}), None, &[]).err().unwrap();
        assert!(e.contains("Data folder"), "{e}");
        let e = call("models_search", &json!({"data_dir": std::env::temp_dir().join("cabal_no_such_dir_xyz").to_string_lossy()}), None, &[]).err().unwrap();
        assert!(e.contains("no Object folder"), "{e}");
    }
}
