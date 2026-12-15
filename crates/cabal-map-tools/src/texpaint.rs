//! MCP tools of the terrain texture brush: `map_paint_texture`, `map_add_texture`, `map_list_texture_files`.
//! Textures can only be added from the texture folder (`<Data>\MapTexture`, else the configured texture library),
//! never from an arbitrary path.
use super::{e2s, is_under, rep, tool, Out, Sessions, ToolResult, A};
use cabal_map::edit::Editor;
use cabal_map::paint_tex::{Shape, TexMode, TexPaint};
use cabal_map::texture_src::TextureSource;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const OWNS: [&str; 3] = ["map_paint_texture", "map_add_texture", "map_list_texture_files"];
/// Tools that do not change the open map document.
pub const READ_ONLY: [&str; 1] = ["map_list_texture_files"];

const EXTS: [&str; 3] = ["png", "bmp", "dds"];

/// `<data>\MapTexture` when it exists, else the configured texture library.
pub fn texture_dir(data_dir: Option<&Path>, library: Option<&Path>) -> Option<PathBuf> {
    data_dir.map(|d| d.join("MapTexture")).filter(|d| d.is_dir()).or_else(|| library.filter(|d| d.is_dir()).map(Path::to_path_buf))
}

fn is_texture_file(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Image files below `dir` (PNG, BMP, DDS), relative with `/`, sorted; at most `cap`.
pub fn list_files(dir: &Path, cap: usize) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<String>, cap: usize) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut ents: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        ents.sort();
        for p in ents {
            if out.len() >= cap {
                return;
            }
            if p.is_dir() && depth < 3 {
                walk(base, &p, depth + 1, out, cap);
            } else if p.is_file() && is_texture_file(&p) {
                out.push(p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, dir, 0, &mut v, cap);
    v
}

/// `name` relative to `dir`, or an absolute path inside it. Anything outside is refused.
pub fn resolve(dir: &Path, name: &str) -> Result<PathBuf, String> {
    let p = Path::new(name);
    let full = if p.is_absolute() { p.to_path_buf() } else { dir.join(p) };
    if !is_under(&full, dir) {
        return Err(format!("'{name}' is not inside the texture folder {}", dir.display()));
    }
    if !is_texture_file(&full) || !full.is_file() {
        return Err(format!("'{name}' is not a PNG/BMP/DDS file in the texture folder"));
    }
    Ok(full)
}

/// Converts the file to the map's texture format (DXT1 DDS with mips) and appends it to the table. Returns (id, new).
pub fn add_file(ed: &mut Editor, dir: &Path, name: &str, size: Option<usize>) -> Result<(usize, bool), String> {
    let f = resolve(dir, name)?;
    let dds = TextureSource::from_file(&f).and_then(|t| t.to_dds(size)).map_err(e2s)?;
    ed.add_texture(dds).map_err(e2s)
}

fn parse_shape(a: &A) -> Result<Shape, String> {
    if let Some(c) = a.vec("center", 2)? {
        let radius = a.f("radius")?.ok_or("'center' needs 'radius' (cells)")?;
        return Ok(Shape::Brush { cx: c[0], cz: c[1], radius, round: a.bool("round", true) });
    }
    a.rect().map(Shape::Rect).map_err(|_| "give 'rect'/'block' (cells) or 'center' [x,z] with 'radius'".to_string())
}

pub(crate) fn call(s: &mut Sessions, name: &str, a: &A) -> ToolResult {
    let (data_override, library) = (s.cfg.data_dir.clone(), s.cfg.map_texture_dir.clone());
    if name == "map_list_texture_files" {
        let sess = s.session_a(a)?;
        let dir = texture_dir(sess.ed.data_dir.as_deref().or(data_override.as_deref()), library.as_deref()).ok_or("no texture folder: <Data>\\MapTexture does not exist and no texture library is configured")?;
        let files = list_files(&dir, 500);
        return Ok(vec![Out::Text(format!("{} image files under {}\n{}", files.len(), dir.display(), files.join("\n")))]);
    }
    let sess = s.session_a(a)?;
    match name {
        "map_add_texture" => {
            let dir = texture_dir(sess.ed.data_dir.as_deref().or(data_override.as_deref()), library.as_deref()).ok_or("no texture folder: <Data>\\MapTexture does not exist and no texture library is configured")?;
            let (id, fresh) = add_file(&mut sess.ed, &dir, a.req_str("file")?, a.u("size")?)?;
            let (u, r) = sess.ed.undo_depth();
            Ok(vec![Out::Text(format!(
                "texture {} {} (table now has {} entries); paint it with map_paint_texture texture={}\n(undo steps: {}, redo: {})",
                id,
                if fresh { "added" } else { "was already in the table" },
                sess.ed.mcl.textures.len(),
                id,
                u,
                r
            ))])
        }
        "map_paint_texture" => {
            let mode = TexMode::parse(a.str("mode").unwrap_or("layer2")).ok_or("mode: layer1 | layer2 | alpha | erase")?;
            let shape = parse_shape(a)?;
            let alpha = a.f("alpha")?.unwrap_or(255.0);
            if !(0.0..=255.0).contains(&alpha) {
                return Err("alpha must be 0..255 (weight of tile2)".into());
            }
            let p = TexPaint {
                mode,
                tex: if matches!(mode, TexMode::Layer1 | TexMode::Layer2) { a.req_u("texture")? as u32 } else { a.u("texture")?.unwrap_or(0) as u32 },
                alpha: alpha.round() as u8,
                strength: a.f("strength")?.unwrap_or(1.0),
                falloff: a.f("falloff")?.unwrap_or(0.0),
                shape,
            };
            let (r, _) = sess.ed.paint_texture(&p).map_err(e2s)?;
            rep(sess, r)
        }
        _ => Err(format!("unknown tool '{name}'")),
    }
}

pub fn tool_defs() -> Vec<Value> {
    let rect = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "cell rect [x0,z0,x1,z1], inclusive (full weight everywhere)"});
    vec![
        tool(
            "map_paint_texture",
            "Terrain texture brush, one undo step. Footprint: 'rect'/'block' (whole cells) or 'center' [x,z] (cell units, fractions allowed) + 'radius' (cells; round = circle, else square). mode layer1 = tile1 (detail layer, Mesh1: the painted texture fades in with the brush weight), layer2 = tile2 (base layer, covers the cell; hides a detail layer in proportion to the weight), alpha = move the blend alpha of existing detail cells toward 'alpha' (0 = tile1 only, 255 = tile2 only), erase = remove the detail layer. strength 0..1 scales the weight, falloff 0 (hard edge) .. 1 (linear to the rim). Texture ids come from map_list_textures / map_add_texture (1..255).",
            json!({
                "mode": {"type": "string", "enum": ["layer1", "layer2", "alpha", "erase"], "description": "default layer2"},
                "texture": {"type": "integer", "description": "texture id (layer1, layer2)"},
                "rect": rect,
                "block": {"type": "integer"},
                "center": {"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "brush centre [x,z] in cell units"},
                "radius": {"type": "number", "description": "brush radius in cells"},
                "round": {"type": "boolean", "description": "circle (default) or square"},
                "alpha": {"type": "number", "minimum": 0, "maximum": 255, "description": "alpha mode: target weight of tile2 (default 255)"},
                "strength": {"type": "number", "minimum": 0, "maximum": 1, "description": "default 1"},
                "falloff": {"type": "number", "minimum": 0, "maximum": 1, "description": "default 0 (hard)"}
            }),
            &[],
            true,
        ),
        tool(
            "map_add_texture",
            "Add a ground texture to the map's texture table (undoable). 'file' is a PNG, BMP or DXT1 DDS inside the texture folder (<Data>\\MapTexture, else the configured texture library; see map_list_texture_files); it is converted to DXT1 with mips. The same image is never added twice (the existing id is returned). Table ids stop at 255.",
            json!({"file": {"type": "string", "description": "path relative to the texture folder (or absolute inside it)"}, "size": {"type": "integer", "description": "edge length of converted images: 16..512, power of two (default: nearest to the image)"}}),
            &["file"],
            true,
        ),
        tool("map_list_texture_files", "Image files (PNG, BMP, DDS) in the texture folder that map_add_texture accepts.", json!({}), &[], true),
    ]
}
