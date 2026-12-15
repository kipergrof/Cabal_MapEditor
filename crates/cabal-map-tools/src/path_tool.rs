//! MCP tool `map_place_path`: repeat a model along a polyline with correct spacing and rotation.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::edit::NewEntity;
use cabal_map::mcl::CELL;
use serde_json::{json, Value};

pub const OWNS: [&str; 1] = ["map_place_path"];

// ---- math helpers -----------------------------------------------------------------------------------------

/// Y-axis rotation quaternion from an angle in radians (x,y,z,w).
fn y_quat(angle_rad: f32) -> [f32; 4] {
    let half = angle_rad * 0.5;
    [0.0, half.sin(), 0.0, half.cos()]
}

/// Walk the polyline and emit `(cell_pos, angle_rad)` every `spacing` cells.
fn sample_path(points: &[[f32; 2]], spacing: f32) -> Vec<([f32; 2], f32)> {
    let mut result = Vec::new();
    let mut accum = 0.0f32; // remainder carried from the previous segment
    for seg in points.windows(2) {
        let (p0, p1) = (seg[0], seg[1]);
        let dx = p1[0] - p0[0];
        let dz = p1[1] - p0[1];
        let len = (dx * dx + dz * dz).sqrt();
        if len < 1e-4 {
            continue;
        }
        let angle = dz.atan2(dx);
        // first sample offset within this segment; 0.0 on the very first segment
        let mut t = if accum > 0.0 { spacing - accum } else { 0.0 };
        while t <= len {
            let frac = t / len;
            result.push(([p0[0] + dx * frac, p0[1] + dz * frac], angle));
            t += spacing;
        }
        accum = (len - (t - spacing)).rem_euclid(spacing);
    }
    result
}

/// Total polyline length in cells.
fn path_length(points: &[[f32; 2]]) -> f32 {
    points.windows(2).map(|s| {
        let dx = s[1][0] - s[0][0];
        let dz = s[1][1] - s[0][1];
        (dx * dx + dz * dz).sqrt()
    }).sum()
}

// ---- preview PNG ------------------------------------------------------------------------------------------

/// 256×256 (or `size`×`size`) PNG: dark bg, blue = corner points, green = sampled positions, faint red = walk band.
fn preview_png(
    all_pts: &[[f32; 2]],
    sampled: &[([f32; 2], f32)],
    corners: &[[f32; 2]],
    width: f32,
    size: u32,
) -> Vec<u8> {
    // find bounds so we can scale to the image
    let all_x: Vec<f32> = all_pts.iter().map(|p| p[0])
        .chain(sampled.iter().map(|(p, _)| p[0]))
        .collect();
    let all_z: Vec<f32> = all_pts.iter().map(|p| p[1])
        .chain(sampled.iter().map(|(p, _)| p[1]))
        .collect();
    let (min_x, max_x) = (all_x.iter().cloned().fold(f32::MAX, f32::min), all_x.iter().cloned().fold(f32::MIN, f32::max));
    let (min_z, max_z) = (all_z.iter().cloned().fold(f32::MAX, f32::min), all_z.iter().cloned().fold(f32::MIN, f32::max));
    let span = (max_x - min_x).max(max_z - min_z).max(1.0);
    let pad = size as f32 * 0.1;
    let inner = size as f32 - 2.0 * pad;

    let to_px = |cx: f32, cz: f32| -> (i32, i32) {
        let px = (pad + (cx - min_x) / span * inner) as i32;
        let pz = (pad + (cz - min_z) / span * inner) as i32;
        (px.clamp(0, size as i32 - 1), pz.clamp(0, size as i32 - 1))
    };

    // RGBA image buffer (dark background)
    let mut buf = vec![30u8; (size * size * 4) as usize];
    let set_pixel = |buf: &mut Vec<u8>, px: i32, pz: i32, r: u8, g: u8, b: u8, a: u8| {
        if px >= 0 && pz >= 0 && (px as u32) < size && (pz as u32) < size {
            let idx = ((pz as u32 * size + px as u32) * 4) as usize;
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = a;
        }
    };

    // faint red walk band: draw along each segment
    if width > 0.0 {
        for seg in all_pts.windows(2) {
            let dx = seg[1][0] - seg[0][0];
            let dz = seg[1][1] - seg[0][1];
            let len = (dx * dx + dz * dz).sqrt().max(1e-4);
            let steps = (len * inner / span * 4.0) as usize + 2;
            for i in 0..=steps {
                let t = i as f32 / steps as f32;
                let cx = seg[0][0] + dx * t;
                let cz = seg[0][1] + dz * t;
                // paint a small cross at ±width offset
                for w in [-width, 0.0, width] {
                    let nx = -dz / len * w;
                    let nz = dx / len * w;
                    let (px, pz) = to_px(cx + nx, cz + nz);
                    for dpx in -1i32..=1 {
                        for dpz in -1i32..=1 {
                            set_pixel(&mut buf, px + dpx, pz + dpz, 160, 40, 40, 200);
                        }
                    }
                }
            }
        }
    }

    // green dots at sampled positions
    for (pos, _) in sampled {
        let (px, pz) = to_px(pos[0], pos[1]);
        for dpx in -2i32..=2 {
            for dpz in -2i32..=2 {
                if dpx * dpx + dpz * dpz <= 4 {
                    set_pixel(&mut buf, px + dpx, pz + dpz, 60, 220, 60, 255);
                }
            }
        }
    }

    // blue dots at corner/input points
    for pos in corners {
        let (px, pz) = to_px(pos[0], pos[1]);
        for dpx in -3i32..=3 {
            for dpz in -3i32..=3 {
                if dpx * dpx + dpz * dpz <= 9 {
                    set_pixel(&mut buf, px + dpx, pz + dpz, 60, 100, 240, 255);
                }
            }
        }
    }

    // encode as PNG via raw DEFLATE-less approach: use the `png` crate path that is already in-tree
    // The project uses `image` crate elsewhere; fall back to a minimal manual PNG if unavailable.
    png_encode_rgba(&buf, size, size)
}

/// Minimal RGBA PNG encoder (zlib + filter type 0 per row). No external dependency required.
fn png_encode_rgba(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    // Build raw DEFLATE data: PNG filter byte 0 (None) prepended to each row
    let row_bytes = (width * 4) as usize;
    let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
    for row in 0..height as usize {
        raw.push(0u8); // filter=None
        raw.extend_from_slice(&rgba[row * row_bytes..(row + 1) * row_bytes]);
    }

    // zlib stream (RFC 1950): CMF=0x78 FLG=0x9C (level 6 deflate), then deflate blocks, then adler32
    let compressed = zlib_compress(&raw);

    let mut out = Vec::new();
    // PNG signature
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    // IHDR
    png_chunk(&mut out, b"IHDR", &{
        let mut b = Vec::new();
        b.extend_from_slice(&width.to_be_bytes());
        b.extend_from_slice(&height.to_be_bytes());
        b.push(8); // bit depth
        b.push(6); // colour type RGBA
        b.push(0); // compression
        b.push(0); // filter
        b.push(0); // interlace
        b
    });
    // IDAT
    png_chunk(&mut out, b"IDAT", &compressed);
    // IEND
    png_chunk(&mut out, b"IEND", &[]);
    out
}

fn png_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let crc = crc32(tag, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(prefix: &[u8], data: &[u8]) -> u32 {
    // CRC-32 table-based, same polynomial as PNG spec
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for n in 0..256u32 {
            let mut c = n;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 };
            }
            t[n as usize] = c;
        }
        t
    });
    let mut crc = 0xFFFF_FFFFu32;
    for &b in prefix.iter().chain(data.iter()) {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Zlib compress (level 1, uncompressed blocks fallback for simplicity via stored blocks).
fn zlib_compress(data: &[u8]) -> Vec<u8> {
    // Use stored (non-compressed) DEFLATE blocks for correctness without pulling in flate2.
    // CMF=0x78 (deflate, window=32K), FLG=0x01 (makes CMF*256+FLG divisible by 31).
    let mut out = vec![0x78u8, 0x01];
    let chunk_size = 65535usize;
    let mut pos = 0;
    while pos < data.len() || data.is_empty() {
        let end = (pos + chunk_size).min(data.len());
        let slice = &data[pos..end];
        let last = end >= data.len();
        out.push(if last { 0x01 } else { 0x00 }); // BFINAL, BTYPE=00
        let len = slice.len() as u16;
        let nlen = !len;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&nlen.to_le_bytes());
        out.extend_from_slice(slice);
        pos = end;
        if data.is_empty() {
            break;
        }
    }
    // adler32
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in data {
        s1 = (s1 + b as u32) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    out.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());
    out
}

// ---- argument parsing -------------------------------------------------------------------------------------

fn parse_points(v: &Value) -> Result<Vec<[f32; 2]>, String> {
    let arr = v.as_array().ok_or("'points' must be an array of [cx,cz] pairs")?;
    if arr.len() < 2 {
        return Err("'points' must have at least 2 entries".into());
    }
    arr.iter().enumerate().map(|(i, p)| {
        let pair = p.as_array().filter(|a| a.len() == 2).ok_or_else(|| format!("points[{}] must be [cx,cz]", i))?;
        let cx = pair[0].as_f64().ok_or_else(|| format!("points[{}][0] must be a number", i))? as f32;
        let cz = pair[1].as_f64().ok_or_else(|| format!("points[{}][1] must be a number", i))? as f32;
        Ok([cx, cz])
    }).collect()
}

// ---- tool call --------------------------------------------------------------------------------------------

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    // parse points
    let points_val = a.0.get("points").ok_or("missing 'points' (array of [cx,cz])")?;
    let pts = parse_points(points_val)?;
    let model = a.0.get("model").and_then(|v| v.as_str()).ok_or("missing 'model' string")?;
    let spacing = a.f("spacing")?.unwrap_or(2.0).max(0.01);
    let corner_model: Option<&str> = a.0.get("corner_model").and_then(|v| v.as_str());
    let width = a.f("width")?.unwrap_or(0.0).max(0.0);
    let blocked = a.0.get("blocked").and_then(|v| v.as_bool()).unwrap_or(true);
    let align = a.0.get("align").and_then(|v| v.as_bool()).unwrap_or(true);
    let preview = a.0.get("preview").and_then(|v| v.as_bool()).unwrap_or(false);
    let preview_size = a.u("preview_size")?.unwrap_or(256).clamp(64, 1280) as u32;
    // optional model bounds for models not yet in the map's stuff table and without a readable .EBM
    let bounds: Option<([f32; 3], [f32; 3])> = match (a.vec3("bounds_min")?, a.vec3("bounds_max")?) {
        (Some(lo), Some(hi)) => Some((lo, hi)),
        _ => None,
    };

    // sample positions along the polyline
    let sampled = sample_path(&pts, spacing);
    let total_length = path_length(&pts);

    if preview {
        let png = preview_png(&pts, &sampled, &pts, width, preview_size);
        let text = format!(
            "preview: {} model placements along {:.1} cells ({} points, spacing {:.1})",
            sampled.len(),
            total_length,
            pts.len(),
            spacing
        );
        return Ok(vec![Out::Text(text), Out::Image(png)]);
    }

    // --- actual edit ---
    let sess = s.session_a(a)?;

    // build entity list: sampled positions + corner_model at input points
    let ident_rot = [0.0f32, 0.0, 0.0, 1.0];
    let scale = [1.0f32; 3];

    let mut items: Vec<NewEntity> = sampled.iter().map(|(cell_pos, angle)| {
        let rot = if align { y_quat(*angle) } else { ident_rot };
        NewEntity {
            model: model.to_string(),
            pos: [cell_pos[0] * CELL, 0.0, cell_pos[1] * CELL],
            rot,
            scale,
            bounds,
        }
    }).collect();

    let corner_count = if let Some(cm) = corner_model {
        let corner_items: Vec<NewEntity> = pts.iter().map(|p| NewEntity {
            model: cm.to_string(),
            pos: [p[0] * CELL, 0.0, p[1] * CELL],
            rot: ident_rot,
            scale,
            bounds,
        }).collect();
        let n = corner_items.len();
        items.extend(corner_items);
        n
    } else {
        0
    };

    let model_count = sampled.len();
    let total_items = items.len();

    // one undo stroke covering entity placements + optional walk block
    sess.ed.begin_stroke();

    let entity_result = sess.ed.add_entities(&items);
    if let Err(e) = entity_result {
        sess.ed.end_stroke(false);
        return Err(e.0);
    }

    // walk blocking
    let attr_result = if width > 0.0 {
        // For each cell within `width` of any path segment, set/clear blocked bit.
        // Sample the path densely (every 0.5 cells) and mark cells within `width`.
        let dense = sample_path(&pts, 0.5f32.min(spacing * 0.5));
        let iwidth = width.ceil() as i32;
        let mut attr_ok = true;
        'outer: for (pos, _) in &dense {
            for dcx in -iwidth..=iwidth {
                for dcz in -iwidth..=iwidth {
                    let fx = dcx as f32;
                    let fz = dcz as f32;
                    if (fx * fx + fz * fz).sqrt() <= width {
                        let cx = (pos[0] + fx as f32).round() as i32;
                        let cz = (pos[1] + fz as f32).round() as i32;
                        if cx < 0 || cz < 0 || cx > 255 || cz > 255 {
                            continue;
                        }
                        let rect = cabal_map::edit::Rect::new(cx, cz, cx, cz);
                        if sess.ed.set_attr_bit(rect, 1, blocked).is_err() {
                            attr_ok = false;
                            break 'outer;
                        }
                    }
                }
            }
        }
        attr_ok
    } else {
        true
    };

    sess.ed.end_stroke(true);

    if !attr_result {
        return Err("walk-block operation failed for one or more cells".into());
    }

    let (u, re) = sess.ed.undo_depth();
    let mut text = format!(
        "{} models placed along {:.1} cells ({} path model(s){}); {} entities total\n(undo steps: {}, redo: {})",
        total_items,
        total_length,
        model_count,
        if corner_count > 0 { format!(", {} corner model(s)", corner_count) } else { String::new() },
        sess.ed.mcl.entities.len(),
        u,
        re,
    );
    if width > 0.0 {
        text += &format!("; walk {} within {:.1} cells of path", if blocked { "blocked" } else { "cleared" }, width);
    }

    Ok(vec![Out::Text(text)])
}

// ---- tool definition --------------------------------------------------------------------------------------

pub fn tool_defs() -> Vec<Value> {
    let pt = json!({"type": "array", "items": {"type": "number"}, "minItems": 2, "maxItems": 2, "description": "cell coordinate [cx, cz]"});
    vec![tool(
        "map_place_path",
        "Draw a polyline in cell coordinates and repeat a model along it with correct spacing and Y-axis rotation. \
         Corner pieces can be placed at every input point. Optionally blocks (or clears) the cells within a half-width \
         of the path. The whole operation is one undo step. preview=true returns a PNG showing the placements without \
         changing the map. Models not yet in the map's table need their .EBM in the Data folder or bounds_min/bounds_max. \
         Points are in cell units (1 cell = 100 world units).",
        json!({
            "points": {
                "type": "array",
                "items": pt,
                "minItems": 2,
                "description": "polyline vertices in cell coordinates, e.g. [[10,10],[20,10],[20,20]]"
            },
            "model": {
                "type": "string",
                "description": "model path as stored in the map table, e.g. \"Object\\\\fence\\\\fence_a.EBM\""
            },
            "spacing": {
                "type": "number",
                "description": "cells between model placements (default 2.0)"
            },
            "corner_model": {
                "type": "string",
                "description": "optional model placed at every input point (corners/joints)"
            },
            "width": {
                "type": "number",
                "description": "walk-block half-width in cells; 0 = no attribute change (default 0)"
            },
            "blocked": {
                "type": "boolean",
                "description": "if width>0: set blocked bit (true, default) or clear it (false)"
            },
            "align": {
                "type": "boolean",
                "description": "rotate each model to face the segment direction (default true)"
            },
            "preview": {
                "type": "boolean",
                "description": "return a PNG with placement dots, no map change (default false)"
            },
            "preview_size": {
                "type": "integer",
                "description": "preview PNG edge length in pixels (default 256, max 1280)"
            },
            "bounds_min": {
                "type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3,
                "description": "model bounding box minimum [x,y,z] in world units (only needed for models without a readable .EBM)"
            },
            "bounds_max": {
                "type": "array", "items": {"type": "number"}, "minItems": 3, "maxItems": 3,
                "description": "model bounding box maximum [x,y,z] in world units (see bounds_min)"
            }
        }),
        &["points", "model"],
        true,
    )]
}
