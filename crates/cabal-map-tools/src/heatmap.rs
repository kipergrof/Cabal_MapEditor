//! MCP tool `map_heatmap`: visual analysis overlays of a 256×256 map as PNG heat maps.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::mcl::{Mcl, A_DIM, ATTR_BLOCKED, CELL};
use serde_json::{json, Value};
use std::collections::VecDeque;

pub const OWNS: [&str; 1] = ["map_heatmap"];
/// Read-only: never modifies the map document.
pub const READ_ONLY: [&str; 1] = ["map_heatmap"];

// ---- color helpers -------------------------------------------------------

/// Heat gradient: blue(0) → green(0.5) → red(1).
fn heat(t: f32) -> [u8; 3] {
    let r = (t * 2.0).min(1.0);
    let g = (1.0 - (t * 2.0 - 1.0).abs()).max(0.0);
    let b = (1.0 - t * 2.0).max(0.0);
    [(r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8]
}

fn lerp_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t) as u8,
    ]
}

// ---- BFS -----------------------------------------------------------------

fn neighbors(x: usize, z: usize) -> impl Iterator<Item = (usize, usize)> {
    let mut v = Vec::with_capacity(4);
    if x > 0 { v.push((x - 1, z)); }
    if x < A_DIM - 1 { v.push((x + 1, z)); }
    if z > 0 { v.push((x, z - 1)); }
    if z < A_DIM - 1 { v.push((x, z + 1)); }
    v.into_iter()
}

/// BFS distance from every cell in `starts` through non-blocked cells. `u32::MAX` = unreachable.
fn bfs_distance(attr: &[u32], starts: &[(usize, usize)]) -> Vec<u32> {
    let mut dist = vec![u32::MAX; A_DIM * A_DIM];
    let mut q = VecDeque::new();
    for &(x, z) in starts {
        let k = x * A_DIM + z;
        if k < attr.len() && attr[k] & ATTR_BLOCKED == 0 && dist[k] == u32::MAX {
            dist[k] = 0;
            q.push_back((x, z));
        }
    }
    while let Some((x, z)) = q.pop_front() {
        let d = dist[x * A_DIM + z];
        for (nx, nz) in neighbors(x, z) {
            let k = nx * A_DIM + nz;
            if attr[k] & ATTR_BLOCKED == 0 && dist[k] == u32::MAX {
                dist[k] = d + 1;
                q.push_back((nx, nz));
            }
        }
    }
    dist
}

// ---- PNG encoding --------------------------------------------------------

/// Encode a 256×256 RGB pixel grid into a PNG, optionally scaled up with nearest-neighbor.
fn encode_png(pixels: &[[u8; 3]], size: u32) -> Result<Vec<u8>, String> {
    let scale = ((size as usize).div_ceil(A_DIM)).max(1);
    let out_w = A_DIM * scale;
    let out_h = A_DIM * scale;
    let mut data = vec![0u8; out_w * out_h * 3];
    for x in 0..A_DIM {
        for z in 0..A_DIM {
            let c = pixels[x * A_DIM + z];
            for dx in 0..scale {
                for dz in 0..scale {
                    let px = x * scale + dx;
                    let pz = z * scale + dz;
                    let i = (pz * out_w + px) * 3;
                    data[i..i + 3].copy_from_slice(&c);
                }
            }
        }
    }
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(std::io::Cursor::new(&mut buf), out_w as u32, out_h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.write_header().map_err(|e| e.to_string())?.write_image_data(&data).map_err(|e| e.to_string())?;
    }
    Ok(buf)
}

// ---- per-kind pixel generators -------------------------------------------

/// `spawn_density`: number of spawn rects (server data) covering each cell.
fn pixels_spawn_density(mcl: &Mcl, server: Option<&cabal_server_data::ServerWorld>) -> (Vec<[u8; 3]>, String) {
    let mut counts = vec![0u32; A_DIM * A_DIM];
    if let Some(w) = server {
        for sp in &w.spawns {
            let (x0, y0, x1, y1) = sp.cell_rect();
            let (x0, y0) = (x0.max(0) as usize, y0.max(0) as usize);
            let (x1, y1) = ((x1 as usize).min(A_DIM - 1), (y1 as usize).min(A_DIM - 1));
            for x in x0..=x1 {
                for z in y0..=y1 {
                    counts[x * A_DIM + z] += 1;
                }
            }
        }
    }
    let max_c = counts.iter().copied().max().unwrap_or(0);
    let pixels: Vec<[u8; 3]> = counts.iter().map(|&c| {
        if c == 0 {
            [255, 255, 255] // white = no spawns
        } else {
            let t = if max_c > 0 { c as f32 / max_c as f32 } else { 0.0 };
            // yellow=low, red=high
            lerp_rgb([255, 255, 0], [255, 0, 0], t)
        }
    }).collect();
    let total_spawns = server.map_or(0, |w| w.spawns.len());
    let covered = counts.iter().filter(|&&c| c > 0).count();
    let summary = format!(
        "spawn_density: {} spawns, {} cells covered ({:.1}%), max overlap {}{}",
        total_spawns,
        covered,
        covered as f32 / (A_DIM * A_DIM) as f32 * 100.0,
        max_c,
        if server.is_none() { " (no server data loaded)" } else { "" }
    );
    let _ = mcl; // not needed directly
    (pixels, summary)
}

/// `walkable`: green=walkable, red=blocked (all cells are within map bounds for a 256×256 map).
fn pixels_walkable(mcl: &Mcl) -> (Vec<[u8; 3]>, String) {
    let mut walkable = 0usize;
    let mut blocked = 0usize;
    let pixels: Vec<[u8; 3]> = (0..A_DIM * A_DIM).map(|k| {
        let b = mcl.attr[k] & ATTR_BLOCKED != 0;
        if b { blocked += 1; [200, 30, 30] } else { walkable += 1; [30, 180, 60] }
    }).collect();
    let total = A_DIM * A_DIM;
    let summary = format!(
        "walkable: {} walkable ({:.1}%), {} blocked ({:.1}%)",
        walkable, walkable as f32 / total as f32 * 100.0,
        blocked, blocked as f32 / total as f32 * 100.0,
    );
    (pixels, summary)
}

/// `walk_distance`: BFS from all warp entry cells. green=close, yellow=mid, red=far, black=unreachable.
fn pixels_walk_distance(mcl: &Mcl) -> (Vec<[u8; 3]>, String) {
    // Warp rect [x0,z0,x1,z1] in cell coords
    let starts: Vec<(usize, usize)> = mcl.warps.iter().flat_map(|w| {
        let (x0, z0, x1, z1) = (w.rect[0].max(0) as usize, w.rect[1].max(0) as usize, (w.rect[2] as usize).min(A_DIM - 1), (w.rect[3] as usize).min(A_DIM - 1));
        (x0..=x1).flat_map(move |x| (z0..=z1).map(move |z| (x, z)))
    }).collect();

    let dist = bfs_distance(&mcl.attr, &starts);
    let max_d = dist.iter().copied().filter(|&d| d != u32::MAX).max().unwrap_or(0);
    let unreachable = dist.iter().filter(|&&d| d == u32::MAX).count();
    let total = A_DIM * A_DIM;

    let pixels: Vec<[u8; 3]> = dist.iter().map(|&d| {
        if d == u32::MAX {
            [0, 0, 0] // black = unreachable
        } else if max_d == 0 {
            [0, 200, 0]
        } else {
            heat(d as f32 / max_d as f32)
        }
    }).collect();

    let summary = format!(
        "walk_distance: {} warp cells as sources, max BFS distance {}, {} unreachable ({:.1}%)",
        starts.len(),
        max_d,
        unreachable,
        unreachable as f32 / total as f32 * 100.0,
    );
    (pixels, summary)
}

/// `empty_ground`: cells with no entity (Placed in entities list) within 2-cell radius. bright=empty, dark=covered.
fn pixels_empty_ground(mcl: &Mcl) -> (Vec<[u8; 3]>, String) {
    // Mark all cells within radius 2 of any entity as "covered"
    let mut covered = vec![false; A_DIM * A_DIM];
    for e in &mcl.entities {
        // pos is world units; convert to cell
        let cx = (e.pos[0] / CELL).round() as i32;
        let cz = (e.pos[2] / CELL).round() as i32;
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                let (nx, nz) = (cx + dx, cz + dz);
                if (0..A_DIM as i32).contains(&nx) && (0..A_DIM as i32).contains(&nz) {
                    covered[nx as usize * A_DIM + nz as usize] = true;
                }
            }
        }
    }
    let empty_count = covered.iter().filter(|&&c| !c).count();
    let total = A_DIM * A_DIM;
    let pixels: Vec<[u8; 3]> = covered.iter().map(|&c| {
        if c { [40, 40, 60] } else { [200, 220, 255] }
    }).collect();
    let summary = format!(
        "empty_ground: {} empty cells ({:.1}%), {} covered by entities (radius 2), {} total entities",
        empty_count,
        empty_count as f32 / total as f32 * 100.0,
        total - empty_count,
        mcl.entities.len(),
    );
    (pixels, summary)
}

/// `height`: visual terrain height map. blue=low, green=mid, red=high.
fn pixels_height(mcl: &Mcl) -> (Vec<[u8; 3]>, String) {
    // attr grid is 256×256; height grid is 257×257. Sample at cell centre (index cx*257+cz).
    let h_dim = 257usize;
    let heights: Vec<f32> = (0..A_DIM).flat_map(|x| {
        (0..A_DIM).map(move |z| mcl.height[x * h_dim + z])
    }).collect();
    let min_h = heights.iter().cloned().fold(f32::MAX, f32::min);
    let max_h = heights.iter().cloned().fold(f32::MIN, f32::max);
    let range = (max_h - min_h).max(1.0);
    let pixels: Vec<[u8; 3]> = heights.iter().map(|&h| heat((h - min_h) / range)).collect();
    let summary = format!(
        "height: min {:.0}, max {:.0}, range {:.0} world units",
        min_h, max_h, range
    );
    (pixels, summary)
}

// ---- call ----------------------------------------------------------------

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    let kind = a.str("kind").unwrap_or("walkable");
    let size = a.u("size")?.unwrap_or(640).clamp(64, 1280) as u32;
    let sess = s.session_a(a)?;
    let mcl = &sess.ed.mcl;

    let (pixels, summary) = match kind {
        "spawn_density" => pixels_spawn_density(mcl, sess.server.as_ref()),
        "walkable"      => pixels_walkable(mcl),
        "walk_distance" => pixels_walk_distance(mcl),
        "empty_ground"  => pixels_empty_ground(mcl),
        "height"        => pixels_height(mcl),
        other => return Err(format!("unknown kind '{}'; valid: spawn_density, walkable, walk_distance, empty_ground, height", other)),
    };

    let png = encode_png(&pixels, size)?;
    Ok(vec![Out::Text(summary), Out::Image(png)])
}

// ---- tool definitions ----------------------------------------------------

pub fn tool_defs() -> Vec<Value> {
    vec![tool(
        "map_heatmap",
        "Generate a heat-map PNG overlay of the current map for spatial analysis. \
         Kinds: spawn_density (spawn rect overlap count; white=0, yellow=low, red=high), \
         walkable (green=walkable, red=blocked), \
         walk_distance (BFS from warp cells; green=close, yellow=mid, red=far, black=unreachable), \
         empty_ground (cells with no entity within 2-cell radius; bright=empty, dark=covered), \
         height (terrain height; blue=low, green=mid, red=high). \
         Returns a text summary with key statistics and a PNG image.",
        json!({
            "kind": {
                "type": "string",
                "enum": ["spawn_density", "walkable", "walk_distance", "empty_ground", "height"],
                "description": "which analysis to render"
            },
            "size": {
                "type": "integer",
                "minimum": 64,
                "maximum": 1280,
                "description": "output image edge length in pixels (default 640; scaled from 256x256 with nearest-neighbor)"
            }
        }),
        &["kind"],
        true,
    )]
}
