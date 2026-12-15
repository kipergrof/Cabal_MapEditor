//! MCP tools for the MCL sound and ambience zone layers.
//! sound_map / ambience_map: 256×256 u8 arrays, one zone id per cell [cx*256+cz].
//! ambience_sets: per-zone list of (CP949 filename, ratio f32) pairs.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::mcl::{decode_cp949, encode_cp949};
use serde_json::{json, Value};

pub const OWNS: [&str; 4] = ["map_zones_info", "map_zones_view", "map_paint_zone", "map_set_ambience_zone"];
pub const READ_ONLY: [&str; 2] = ["map_zones_info", "map_zones_view"];

const DIM: usize = 256;

// zone 0 = black; zone n uses ZONE_COLORS[n % 16]
const ZONE_COLORS: [[u8; 3]; 16] = [
    [0, 0, 0],
    [220, 50, 50],
    [50, 180, 50],
    [50, 100, 220],
    [200, 160, 0],
    [160, 0, 200],
    [0, 180, 180],
    [220, 120, 0],
    [120, 220, 0],
    [0, 120, 220],
    [220, 0, 120],
    [120, 0, 220],
    [180, 220, 0],
    [0, 220, 120],
    [220, 180, 120],
    [120, 180, 220],
];

fn zone_color(id: u8) -> [u8; 3] {
    ZONE_COLORS[id as usize % 16]
}

/// Encode a 256×256 zone map as a scaled RGB PNG (nearest-neighbour).
fn zone_png(map: &[u8], size: usize) -> Result<Vec<u8>, String> {
    let size = size.clamp(64, 1280);
    // scale factor: each source cell maps to this many pixels
    let scale = size as f32 / DIM as f32;
    let out_w = ((DIM as f32 * scale).round() as usize).max(1);
    let out_h = out_w;
    let mut px = vec![0u8; out_w * out_h * 3];
    for py in 0..out_h {
        let cz = ((py as f32 / scale) as usize).min(DIM - 1);
        for px_x in 0..out_w {
            let cx = ((px_x as f32 / scale) as usize).min(DIM - 1);
            let id = map[cx * DIM + cz];
            let [r, g, b] = zone_color(id);
            let base = (py * out_w + px_x) * 3;
            px[base] = r;
            px[base + 1] = g;
            px[base + 2] = b;
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, out_w as u32, out_h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&px).map_err(|e| e.to_string())?;
    }
    Ok(out)
}

/// Count cells per zone id; returns sorted (id, count) vec.
fn zone_counts(map: &[u8]) -> Vec<(u8, usize)> {
    let mut counts = [0usize; 256];
    for &id in map {
        counts[id as usize] += 1;
    }
    let mut v: Vec<(u8, usize)> = counts.iter().enumerate().filter(|(_, &c)| c > 0).map(|(i, &c)| (i as u8, c)).collect();
    v.sort_by_key(|&(id, _)| id);
    v
}

pub(crate) fn call(s: &mut Sessions, name: &str, a: &A) -> ToolResult {
    match name {
        "map_zones_info" => {
            let sess = s.session_a(a)?;
            let mcl = &sess.ed.mcl;

            let sound_counts = zone_counts(&mcl.sound_map);
            let amb_counts = zone_counts(&mcl.ambience_map);

            let mut text = String::new();

            text.push_str("Sound zones (layer: sound_map):\n");
            text.push_str("  id  cells\n");
            for (id, cnt) in &sound_counts {
                text.push_str(&format!("  {:3}  {}\n", id, cnt));
            }

            // Collect all zone ids: those used in the map AND those with defined ambience_sets entries.
            let mut amb_ids: std::collections::BTreeMap<u8, usize> = amb_counts.iter().cloned().collect();
            for (i, set) in mcl.ambience_sets.iter().enumerate() {
                if !set.is_empty() && i < 256 {
                    amb_ids.entry(i as u8).or_insert(0);
                }
            }

            text.push_str("\nAmbience zones (layer: ambience_map):\n");
            text.push_str("  id  cells  sounds\n");
            for (id, cnt) in &amb_ids {
                let sounds = mcl.ambience_sets.get(*id as usize).map(|set| {
                    set.iter().map(|(b, ratio)| format!("{}({:.2})", decode_cp949(b), ratio)).collect::<Vec<_>>().join(", ")
                }).unwrap_or_default();
                text.push_str(&format!("  {:3}  {:5}  {}\n", id, cnt, sounds));
            }

            Ok(vec![Out::Text(text)])
        }

        "map_zones_view" => {
            let layer = a.str("layer").unwrap_or("sound");
            let size = a.u("size")?.unwrap_or(640);
            let sess = s.session_a(a)?;
            let mcl = &sess.ed.mcl;

            let (map, label) = match layer {
                "ambience" => (&mcl.ambience_map, "ambience"),
                _ => (&mcl.sound_map, "sound"),
            };

            let counts = zone_counts(map);
            let mut text = format!("Zone map: {} layer\n  id  cells\n", label);
            for (id, cnt) in &counts {
                text.push_str(&format!("  {:3}  {}\n", id, cnt));
            }

            let png = zone_png(map, size)?;
            Ok(vec![Out::Text(text), Out::Image(png)])
        }

        "map_paint_zone" => {
            let rect_arr = a.0.get("rect").and_then(|v| v.as_array()).ok_or("'rect' must be [x0,z0,x1,z1]")?;
            if rect_arr.len() != 4 || !rect_arr.iter().all(|x| x.as_i64().is_some()) {
                return Err("'rect' must be [x0,z0,x1,z1] (integers)".into());
            }
            let coords: Vec<i64> = rect_arr.iter().map(|x| x.as_i64().unwrap()).collect();
            let (x0, z0, x1, z1) = (
                (coords[0].min(coords[2])).clamp(0, 255) as usize,
                (coords[1].min(coords[3])).clamp(0, 255) as usize,
                (coords[0].max(coords[2])).clamp(0, 255) as usize,
                (coords[1].max(coords[3])).clamp(0, 255) as usize,
            );

            let layer = a.str("layer").ok_or("'layer' is required (\"sound\" or \"ambience\")")?;
            let zone = a.req_u("zone")?;
            if zone > 254 {
                return Err(format!("zone id {} out of range 0..254", zone));
            }
            let zone_id = zone as u8;

            let use_ambience = match layer {
                "ambience" => true,
                "sound" => false,
                other => return Err(format!("unknown layer '{}'; must be \"sound\" or \"ambience\"", other)),
            };

            let sess = s.session_a(a)?;
            let report = sess.ed.modify("paint zone", |m| {
                let map = if use_ambience { &mut m.ambience_map } else { &mut m.sound_map };
                let mut n = 0usize;
                for cx in x0..=x1 {
                    for cz in z0..=z1 {
                        let idx = cx * DIM + cz;
                        if map[idx] != zone_id {
                            map[idx] = zone_id;
                            n += 1;
                        }
                    }
                }
                Ok(n)
            }).map_err(|e| e.0)?;

            let (u, re) = sess.ed.undo_depth();
            Ok(vec![Out::Text(format!(
                "painted {} cells in {}x{} rect to zone {} on {} layer (undo steps: {}, redo: {})",
                report.changed, x1 - x0 + 1, z1 - z0 + 1, zone_id, layer, u, re
            ))])
        }

        "map_set_ambience_zone" => {
            let zone = a.req_u("zone")?;
            if zone > 254 {
                return Err(format!("zone id {} out of range 0..254", zone));
            }

            let sounds_val = a.0.get("sounds").ok_or("'sounds' is required")?;
            let sounds_arr = sounds_val.as_array().ok_or("'sounds' must be an array")?;

            let mut entries: Vec<(Vec<u8>, f32)> = Vec::with_capacity(sounds_arr.len());
            for item in sounds_arr {
                let file = item.get("file").and_then(|v| v.as_str()).ok_or("each sound entry must have a 'file' string")?;
                let ratio = item.get("ratio").and_then(|v| v.as_f64()).ok_or("each sound entry must have a 'ratio' number")? as f32;
                entries.push((encode_cp949(file), ratio));
            }

            // Warn if ratios don't sum to ~1.0
            let total: f32 = entries.iter().map(|(_, r)| r).sum();
            let warn = if !entries.is_empty() && (total - 1.0).abs() > 0.01 {
                format!(" (warning: ratios sum to {:.4}, expected 1.0)", total)
            } else {
                String::new()
            };

            let sess = s.session_a(a)?;
            let _rep = sess.ed.modify("set ambience zone", |m| {
                // Extend ambience_sets if needed
                if m.ambience_sets.len() <= zone {
                    m.ambience_sets.resize(zone + 1, Vec::new());
                }
                m.ambience_sets[zone] = entries;
                Ok(1usize)
            }).map_err(|e| e.0)?;

            let (u, re) = sess.ed.undo_depth();
            Ok(vec![Out::Text(format!(
                "ambience zone {} set with {} sound(s){} (undo steps: {}, redo: {})",
                zone, sounds_arr.len(), warn, u, re
            ))])
        }

        _ => Err(format!("unknown sound_zones tool '{}'", name)),
    }
}

pub fn tool_defs() -> Vec<Value> {
    let rect = json!({"type": "array", "items": {"type": "integer"}, "minItems": 4, "maxItems": 4, "description": "cell rect [x0,z0,x1,z1], inclusive, cells 0..255"});
    let layer = json!({"type": "string", "enum": ["sound", "ambience"], "description": "which zone layer"});
    let zone_id = json!({"type": "integer", "minimum": 0, "maximum": 254, "description": "zone id (0 = none/default)"});

    vec![
        tool(
            "map_zones_info",
            "List distinct sound zone ids (with cell counts) and ambience zone ids (with cell counts and their sound file list decoded from CP949).",
            json!({}),
            &[],
            true,
        ),
        tool(
            "map_zones_view",
            "Return a colour-coded PNG of the sound or ambience zone map (256×256, each zone id gets a distinct colour, black = zone 0) plus a zone id → cell count table.",
            json!({
                "layer": layer,
                "size": {"type": "integer", "minimum": 64, "maximum": 1280, "description": "output image edge in pixels (default 640)"}
            }),
            &[],
            true,
        ),
        tool(
            "map_paint_zone",
            "Set all cells in a rect to the given zone id on the sound or ambience layer. One undo step. Returns count of changed cells.",
            json!({
                "rect": rect,
                "layer": {"type": "string", "enum": ["sound", "ambience"], "description": "which layer to paint (required)"},
                "zone": zone_id
            }),
            &["rect", "layer", "zone"],
            true,
        ),
        tool(
            "map_set_ambience_zone",
            "Set the sound files and mix ratios for one ambience zone. 'sounds' is an array of {file, ratio} objects (UTF-8 filenames stored as CP949); empty array clears the zone. Ratios should sum to 1.0. One undo step.",
            json!({
                "zone": zone_id,
                "sounds": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "file": {"type": "string", "description": "sound filename (UTF-8)"},
                            "ratio": {"type": "number", "description": "mix ratio (0.0..1.0)"}
                        },
                        "required": ["file", "ratio"]
                    },
                    "description": "list of sound files with ratios; empty = clear zone"
                }
            }),
            &["zone", "sounds"],
            true,
        ),
    ]
}
