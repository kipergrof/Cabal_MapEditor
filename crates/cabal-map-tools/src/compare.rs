//! MCP tools: `map_compare` (diff two .mcl files) and `map_restore` (copy layers from another .mcl).
use super::{tool, Out, Sessions, ToolResult};
use cabal_map::mcl::Mcl;
use cabal_map::terrain_mesh::{build_block, extract_layers};
use serde_json::{json, Value};
use std::path::Path;

pub const OWNS: [&str; 2] = ["map_compare", "map_restore"];
pub const READ_ONLY: [&str; 1] = ["map_compare"];

// Heights are H_DIM=257 vertices per axis, attrs are A_DIM=256 cells per axis.
const H_DIM: usize = 257;
const A_DIM: usize = 256;

/// Parse optional rect from args: defaults to full map (0,0,255,255 for cells / 0,0,256,256 for vertices).
fn parse_rect(a: &super::A) -> Result<(usize, usize, usize, usize), String> {
    match a.0.get("rect") {
        Some(Value::Array(v)) if v.len() == 4 => {
            let nums: Vec<i64> = v.iter().filter_map(|x| x.as_i64()).collect();
            if nums.len() != 4 {
                return Err("'rect' must be [x0,z0,x1,z1] integers".into());
            }
            let (x0, z0, x1, z1) = (nums[0].min(nums[2]), nums[1].min(nums[3]), nums[0].max(nums[2]), nums[1].max(nums[3]));
            if x0 < 0 || z0 < 0 || x1 > 255 || z1 > 255 {
                return Err(format!("'rect' out of bounds [0..255]: [{x0},{z0},{x1},{z1}]"));
            }
            Ok((x0 as usize, z0 as usize, x1 as usize, z1 as usize))
        }
        None | Some(Value::Null) => Ok((0, 0, 255, 255)),
        _ => Err("'rect' must be [x0,z0,x1,z1]".into()),
    }
}

fn parse_what(a: &super::A) -> Vec<&'static str> {
    match a.0.get("what") {
        Some(Value::Array(v)) => {
            let mut out = Vec::new();
            for item in v {
                match item.as_str() {
                    Some("height") => out.push("height"),
                    Some("attr") => out.push("attr"),
                    Some("textures") => out.push("textures"),
                    Some("entities") => out.push("entities"),
                    _ => {}
                }
            }
            if out.is_empty() { vec!["height", "attr", "textures", "entities"] } else { out }
        }
        _ => vec!["height", "attr", "textures", "entities"],
    }
}

// ---- map_compare -----------------------------------------------------------------------------------------

pub(crate) fn call(s: &mut Sessions, name: &str, a: &super::A) -> ToolResult {
    match name {
        "map_compare" => compare(s, a),
        "map_restore" => restore(s, a),
        _ => unreachable!(),
    }
}

fn compare(s: &mut Sessions, a: &super::A) -> ToolResult {
    let other_path = a.0.get("other").and_then(|v| v.as_str()).ok_or("missing required argument 'other'")?;
    let preview = a.bool("preview", false);
    let size = a.u("preview_size")?.unwrap_or(512).clamp(64, 1280) as u32;
    let (x0, z0, x1, z1) = parse_rect(a)?;

    let sess = s.session_a(a)?;
    let mcl = &sess.ed.mcl;
    let other = Mcl::load(Path::new(other_path)).map_err(|e| format!("{other_path}: {e}"))?;

    // --- height vertices (x0..=x1+1, z0..=z1+1) ---
    let total_verts = (x1 - x0 + 2) * (z1 - z0 + 2);
    let mut height_changed = 0usize;
    for x in x0..=(x1 + 1) {
        for z in z0..=(z1 + 1) {
            let k = x * H_DIM + z;
            if mcl.height[k] != other.height[k] {
                height_changed += 1;
            }
        }
    }

    // --- attr cells ---
    let total_cells = (x1 - x0 + 1) * (z1 - z0 + 1);
    let mut attr_changed = 0usize;
    for x in x0..=x1 {
        for z in z0..=z1 {
            let k = x * A_DIM + z;
            if mcl.attr[k] != other.attr[k] {
                attr_changed += 1;
            }
        }
    }

    // --- texture layers ---
    let cur_layers = extract_layers(mcl);
    let oth_layers = extract_layers(&other);
    let mut tex_changed = 0usize;
    for x in x0..=x1 {
        for z in z0..=z1 {
            let k = x * A_DIM + z;
            if cur_layers.layers.tile1[k] != oth_layers.layers.tile1[k] || cur_layers.layers.tile2[k] != oth_layers.layers.tile2[k] {
                tex_changed += 1;
            }
        }
    }

    // --- entity / NPC / warp counts (whole map, not rect-limited — counts only) ---
    let ent_diff = mcl.entities.len() as i64 - other.entities.len() as i64;
    let npc_diff = mcl.npcs.len() as i64 - other.npcs.len() as i64;
    let warp_diff = mcl.warps.len() as i64 - other.warps.len() as i64;

    let hp = if total_verts > 0 { height_changed as f64 / total_verts as f64 * 100.0 } else { 0.0 };
    let ap = if total_cells > 0 { attr_changed as f64 / total_cells as f64 * 100.0 } else { 0.0 };
    let tp = if total_cells > 0 { tex_changed as f64 / total_cells as f64 * 100.0 } else { 0.0 };

    let rect_desc = if (x0, z0, x1, z1) == (0, 0, 255, 255) {
        "whole map".to_string()
    } else {
        format!("rect [{x0},{z0},{x1},{z1}]")
    };

    let summary = format!(
        "compare vs {other_path} ({rect_desc}):\n\
         height vertices changed: {height_changed}/{total_verts} ({hp:.1}%)\n\
         attr cells changed:      {attr_changed}/{total_cells} ({ap:.1}%)\n\
         texture cells changed:   {tex_changed}/{total_cells} ({tp:.1}%)\n\
         entity count: current={} other={} diff={:+}\n\
         npc count:    current={} other={} diff={:+}\n\
         warp count:   current={} other={} diff={:+}",
        mcl.entities.len(), other.entities.len(), ent_diff,
        mcl.npcs.len(), other.npcs.len(), npc_diff,
        mcl.warps.len(), other.warps.len(), warp_diff,
    );

    let mut outs = vec![Out::Text(summary)];

    if preview {
        let png = diff_png(mcl, &other, x0, z0, x1, z1, size)?;
        outs.push(Out::Image(png));
    }

    Ok(outs)
}

// ---- map_restore -----------------------------------------------------------------------------------------

fn restore(s: &mut Sessions, a: &super::A) -> ToolResult {
    let other_path = a.0.get("other").and_then(|v| v.as_str()).ok_or("missing required argument 'other'")?;
    // rect is required for restore
    let rect_val = a.0.get("rect").ok_or("'rect' [x0,z0,x1,z1] is required for map_restore")?;
    if matches!(rect_val, Value::Null) {
        return Err("'rect' [x0,z0,x1,z1] is required for map_restore".into());
    }
    let (x0, z0, x1, z1) = parse_rect(a)?;
    let what = parse_what(a);

    let other = Mcl::load(Path::new(other_path)).map_err(|e| format!("{other_path}: {e}"))?;

    let sess = s.session_a(a)?;

    let do_height = what.contains(&"height");
    let do_attr = what.contains(&"attr");
    let do_textures = what.contains(&"textures");
    let do_entities = what.contains(&"entities");

    let desc = format!(
        "restore {} from {} rect [{x0},{z0},{x1},{z1}]",
        what.join("+"),
        other_path
    );

    let r = sess.ed.modify(&desc, |m| {
        let mut n = 0usize;

        if do_height {
            for x in x0..=(x1 + 1) {
                for z in z0..=(z1 + 1) {
                    let k = x * H_DIM + z;
                    if m.height[k] != other.height[k] {
                        m.height[k] = other.height[k];
                        n += 1;
                    }
                }
            }
        }

        if do_attr {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let k = x * A_DIM + z;
                    if m.attr[k] != other.attr[k] {
                        m.attr[k] = other.attr[k];
                        n += 1;
                    }
                }
            }
        }

        if do_textures {
            // Extract layers from both, copy tile1/tile2/alpha for the rect, rebuild affected blocks.
            let mut ex = extract_layers(m);
            let oth_layers = extract_layers(&other);
            let mut tex_n = 0usize;
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let k = x * A_DIM + z;
                    if ex.layers.tile1[k] != oth_layers.layers.tile1[k] || ex.layers.tile2[k] != oth_layers.layers.tile2[k] {
                        ex.layers.tile1[k] = oth_layers.layers.tile1[k];
                        ex.layers.tile2[k] = oth_layers.layers.tile2[k];
                        tex_n += 1;
                    }
                }
            }
            // copy vertex alpha for x0..=x1+1, z0..=z1+1
            for x in x0..=(x1 + 1) {
                for z in z0..=(z1 + 1) {
                    let k = x * H_DIM + z;
                    ex.layers.alpha[k] = oth_layers.layers.alpha[k];
                }
            }
            if tex_n > 0 {
                // rebuild affected blocks (include one extra block around the rect for shared alpha)
                let bx0 = (x0.saturating_sub(1)) / 32;
                let bx1 = (x1 + 1).min(255) / 32;
                let bz0 = (z0.saturating_sub(1)) / 32;
                let bz1 = (z1 + 1).min(255) / 32;
                for bx in bx0..=bx1 {
                    for bz in bz0..=bz1 {
                        m.blocks[bx * 8 + bz] = build_block(&ex.layers, &ex.heights, (m.index_x, m.index_z), bx, bz);
                    }
                }
                n += tex_n;
            }
        }

        // Rebuild terrain blocks for height changes
        if do_height && n > 0 {
            let ex = extract_layers(m);
            let bx0 = x0 / 32;
            let bx1 = (x1 + 1).min(255) / 32;
            let bz0 = z0 / 32;
            let bz1 = (z1 + 1).min(255) / 32;
            for bx in bx0..=bx1 {
                for bz in bz0..=bz1 {
                    m.blocks[bx * 8 + bz] = build_block(&ex.layers, &ex.heights, (m.index_x, m.index_z), bx, bz);
                }
            }
        }

        if do_entities {
            // Replace entities count is informational only; full restore copies the whole entity list
            // (rect-based entity restore is complex; restore counts as 1 change if lists differ)
            let cur_len = m.entities.len();
            let oth_len = other.entities.len();
            if cur_len != oth_len {
                m.entities = other.entities.clone();
                m.npcs = other.npcs.clone();
                m.warps = other.warps.clone();
                n += 1;
            }
        }

        Ok(n)
    });

    let report = r.map_err(|e| e.0)?;
    let (u, re) = sess.ed.undo_depth();
    Ok(vec![Out::Text(format!("{}\n(undo steps: {u}, redo: {re})", report.summary))])
}

// ---- PNG diff overlay ------------------------------------------------------------------------------------

/// 256×256 diff overlay, scaled up to `size` with nearest-neighbour.
fn diff_png(
    mcl: &Mcl,
    other: &Mcl,
    x0: usize, z0: usize, x1: usize, z1: usize,
    size: u32,
) -> Result<Vec<u8>, String> {
    // Build 256×256 RGBA pixel grid
    let mut pixels = vec![[40u8, 40, 40, 255]; 256 * 256]; // dark grey = same

    for x in x0..=x1 {
        for z in z0..=z1 {
            let k = x * A_DIM + z;

            // Height: compare bucket (rounded to nearest 10wu)
            let h_cur = mcl.height[x * H_DIM + z];
            let h_oth = other.height[x * H_DIM + z];
            let h_changed = (h_cur - h_oth).abs() > 0.5;

            let attr_changed = mcl.attr[k] != other.attr[k];

            let color: [u8; 4] = match (h_changed, attr_changed) {
                (false, false) => [40, 40, 40, 255],   // same: dark grey
                (true, false) => [220, 180, 0, 255],   // height only: yellow
                (false, true) => [220, 50, 50, 255],   // attr only: red
                (true, true) => [220, 120, 0, 255],    // both: orange
            };

            // Map x=col, z=row (z grows downward in image)
            pixels[z * 256 + x] = color;
        }
    }

    // Scale to `size` with nearest-neighbour
    let scale = (size as usize).max(1);
    let out_w = scale;
    let out_h = scale;
    let mut rgba = vec![0u8; out_w * out_h * 4];
    for py in 0..out_h {
        for px in 0..out_w {
            let sx = px * 256 / out_w;
            let sz = py * 256 / out_h;
            let [r, g, b, al] = pixels[sz * 256 + sx];
            let off = (py * out_w + px) * 4;
            rgba[off] = r; rgba[off + 1] = g; rgba[off + 2] = b; rgba[off + 3] = al;
        }
    }

    // Encode PNG
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, out_w as u32, out_h as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().map_err(|e| e.to_string())?;
        writer.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    Ok(buf)
}

// ---- tool definitions ------------------------------------------------------------------------------------

pub fn tool_defs() -> Vec<Value> {
    let rect_schema = json!({
        "type": "array",
        "items": {"type": "integer"},
        "minItems": 4,
        "maxItems": 4,
        "description": "[x0,z0,x1,z1] inclusive cell range"
    });
    vec![
        tool(
            "map_compare",
            "Compare the open map against another .mcl file and report what differs: height vertices changed (count + %), \
             attr/walkability cells changed, texture layer cells changed, entity/NPC/warp count difference. \
             Optionally returns a PNG diff overlay: yellow=height changed, red=attr changed, orange=both, dark grey=same. \
             'rect' limits the comparison to a sub-region (default: whole map). Read-only; no undo step.",
            json!({
                "map": {"type": "string", "description": "open session id (default: last opened)"},
                "other": {"type": "string", "description": "path to another .mcl file to compare against"},
                "rect": rect_schema.clone(),
                "preview": {"type": "boolean", "description": "return a PNG diff overlay"},
                "preview_size": {"type": "integer", "description": "pixel size of the preview image (64..1280, default 512)"}
            }),
            &["other"],
            true,
        ),
        tool(
            "map_restore",
            "Copy the specified layers (height, attr, textures, entities) from another .mcl file into the open map \
             within the given rect. Creates one undo step. 'what' defaults to all layers. \
             'entities' restores the full entity/NPC/warp lists (not rect-filtered).",
            json!({
                "map": {"type": "string", "description": "open session id (default: last opened)"},
                "other": {"type": "string", "description": "path to .mcl to restore FROM"},
                "rect": rect_schema,
                "what": {
                    "type": "array",
                    "items": {"type": "string", "enum": ["height", "attr", "textures", "entities"]},
                    "description": "which layers to restore (default: all)"
                }
            }),
            &["other", "rect"],
            true,
        ),
    ]
}
