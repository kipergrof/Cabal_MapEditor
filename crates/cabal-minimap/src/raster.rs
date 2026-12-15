//! Map-space render: ground, water, soft height shading and objects, `ppc` pixels per cell, pixel (x, y) = cell (x, z) with row 0
//! at z = 0. The client file layout (flip, scale, margin) is applied afterwards by `layout`.
use crate::models::ModelSource;
use crate::objects::{self, Shading};
use crate::Canvas;
use cabal_map::dxt;
use cabal_map::ground::{combine, Combine, Ground};
use cabal_map::mcl::{Mcl, ATTR_BLOCKED, BLOCKS, BLOCK_CELLS, CELL};
use cabal_map::water::Water;

#[derive(Clone, Debug)]
pub struct RenderOptions {
    /// Pixels per cell of the map-space image (1, 2, 4 or 8).
    pub ppc: usize,
    pub water: bool,
    pub objects: bool,
    /// Height shading strength (0 = off).
    pub height_shade: f32,
    /// Strength of the light term on object surfaces.
    pub object_light: f32,
    /// Weight of the baked colour map (light and shadow), 1 = as the client draws the ground.
    pub light_map: f32,
    /// Opacity of foliage-like objects (alpha-tested / blended parts) over the ground; solid objects are always opaque.
    pub object_opacity: f32,
    /// Gain on the object colours.
    pub object_gain: f32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        RenderOptions { ppc: 4, water: true, objects: true, height_shade: 0.0, object_light: 0.4, light_map: 1.0, object_opacity: 1.0, object_gain: 1.0 }
    }
}

pub struct Raster {
    pub ppc: usize,
    pub image: Canvas,
    /// 256x256 (`[z * 256 + x]`): the cell has terrain.
    pub footprint: Vec<bool>,
    /// 256x256 (`[z * 256 + x]`): the walkability bit is set.
    pub blocked: Vec<bool>,
    pub objects_drawn: usize,
    pub notes: Vec<String>,
}

fn box_down(src: &Canvas, f: usize) -> Canvas {
    if f == 1 {
        return src.clone();
    }
    let mut o = Canvas::new(src.w / f, src.h / f);
    for y in 0..o.h {
        for x in 0..o.w {
            let mut acc = [0u32; 3];
            for dy in 0..f {
                for dx in 0..f {
                    let p = src.get(x * f + dx, y * f + dy);
                    for k in 0..3 {
                        acc[k] += p[k] as u32;
                    }
                }
            }
            let n = (f * f) as u32;
            o.set(x, y, [(acc[0] / n) as u8, (acc[1] / n) as u8, (acc[2] / n) as u8, 255]);
        }
    }
    o
}

/// Ground only: composed tile textures + colour map (the client's add-signed combine), one canvas. `light_map` scales the
/// colour map's deviation from neutral grey (1 = as baked, 0 = tile textures only).
pub fn ground_image(mcl: &Mcl, ground: &Ground, ppc: usize, light_map: f32) -> Canvas {
    let side = 256 * ppc;
    let mut out = Canvas::new(side, side);
    let f = 8 / ppc;
    let bp = BLOCK_CELLS * ppc;
    for j in 0..BLOCKS {
        let (bx, bz) = (j / 8, j % 8);
        let Ok(cm) = dxt::decode_dxt1(&mcl.color_maps[j]) else { continue };
        let (ox, oz) = ((bx * BLOCK_CELLS) as f32, (bz * BLOCK_CELLS) as f32);
        let ppc8 = cm.w as f32 / BLOCK_CELLS as f32;
        let mut c = Canvas::new(cm.w, cm.h);
        for y in 0..cm.h {
            for x in 0..cm.w {
                let m = cm.get(x, y);
                let m = [m[0] as f32 / 255.0, m[1] as f32 / 255.0, m[2] as f32 / 255.0];
                let m = m.map(|v| 0.5 + (v - 0.5) * light_map);
                let rgb = match ground.colour_at(ox + (x as f32 + 0.5) / ppc8, oz + (y as f32 + 0.5) / ppc8, ppc8) {
                    Some(t) => combine(Combine::AddSigned, t, m),
                    None => m,
                };
                c.set(x, y, [(rgb[0] * 255.0 + 0.5) as u8, (rgb[1] * 255.0 + 0.5) as u8, (rgb[2] * 255.0 + 0.5) as u8, 255]);
            }
        }
        let c = box_down(&c, f);
        for y in 0..bp {
            for x in 0..bp {
                out.set(bx * bp + x, bz * bp + y, c.get(x, y));
            }
        }
    }
    out
}

fn blend(c: &mut [u8], tint: [f32; 3], a: f32) {
    for k in 0..3 {
        c[k] = (c[k] as f32 * (1.0 - a) + tint[k] * a).clamp(0.0, 255.0) as u8;
    }
}

/// Tints pixels lying below a water tile's plane.
fn paint_water(img: &mut Canvas, mcl: &Mcl) {
    let w = Water::of(mcl);
    let ppc = (img.w / 256) as f32;
    let col = w.rgba();
    let tint = [col[0] * 255.0 * 1.2, col[1] * 255.0 * 1.2, col[2] * 255.0 * 1.2];
    let alpha = (col[3] * 1.1).min(0.8);
    // rounding outwards makes neighbouring rectangles share a pixel row/column: tint every pixel once or the seam shows as a darker line
    let mut done = vec![false; img.w * img.h];
    for r in w.union_rects() {
        let (px0, px1) = (((r[0] / CELL) * ppc).floor().max(0.0) as usize, (((r[2] / CELL) * ppc).ceil() as usize).min(img.w));
        let (py0, py1) = (((r[1] / CELL) * ppc).floor().max(0.0) as usize, (((r[3] / CELL) * ppc).ceil() as usize).min(img.h));
        for y in py0..py1 {
            for x in px0..px1 {
                let h = objects::terrain_height(mcl, (x as f32 + 0.5) / ppc * CELL, (y as f32 + 0.5) / ppc * CELL);
                if h < r[4] && !std::mem::replace(&mut done[y * img.w + x], true) {
                    let mut p = img.get(x, y);
                    blend(&mut p, tint, alpha);
                    img.set(x, y, p);
                }
            }
        }
    }
}

/// Multiplies the image by a soft hillshade (light from the north-west, flat ground = 1).
fn height_shade(img: &mut Canvas, mcl: &Mcl, strength: f32) {
    let ppc = (img.w / 256) as f32;
    for y in 0..img.h {
        for x in 0..img.w {
            let (wx, wz) = ((x as f32 + 0.5) / ppc * CELL, (y as f32 + 0.5) / ppc * CELL);
            let e = CELL * 0.5;
            let dx = objects::terrain_height(mcl, wx + e, wz) - objects::terrain_height(mcl, wx - e, wz);
            let dz = objects::terrain_height(mcl, wx, wz + e) - objects::terrain_height(mcl, wx, wz - e);
            // slope towards the light (-x, -z) brightens
            let s = ((-dx - dz) / (2.0 * e)).clamp(-1.5, 1.5);
            let f = 1.0 + strength * s * 0.5;
            let mut p = img.get(x, y);
            for k in 0..3 {
                p[k] = (p[k] as f32 * f).clamp(0.0, 255.0) as u8;
            }
            img.set(x, y, p);
        }
    }
}

pub fn render(mcl: &Mcl, models: Option<&dyn ModelSource>, o: &RenderOptions) -> Raster {
    let ppc = o.ppc.clamp(1, 8).next_power_of_two().min(8);
    let ground = Ground::build(mcl);
    let mut notes = Vec::new();
    let mut image = ground_image(mcl, &ground, ppc, o.light_map);
    if o.water {
        paint_water(&mut image, mcl);
    }
    if o.height_shade > 0.0 {
        height_shade(&mut image, mcl, o.height_shade);
    }
    let mut objects_drawn = 0;
    if o.objects {
        match models {
            Some(m) => {
                let inst = objects::instances(mcl, m);
                objects_drawn = inst.len();
                let tg = objects::draw_parallel(image.w, image.h, ppc as f32, mcl, &inst, Shading { light: o.object_light, foliage_opacity: o.object_opacity });
                objects::composite(&mut image, &tg, o.object_gain);
            }
            None => notes.push("no model source: objects skipped".to_string()),
        }
    }
    let mut footprint = vec![false; 256 * 256];
    let mut blocked = vec![false; 256 * 256];
    for (j, b) in ground.blocks.iter().enumerate() {
        let (bx, bz) = (j / 8, j % 8);
        for lx in 0..BLOCK_CELLS {
            for lz in 0..BLOCK_CELLS {
                let c = &b.cells[lx * BLOCK_CELLS + lz];
                let (cx, cz) = (bx * BLOCK_CELLS + lx, bz * BLOCK_CELLS + lz);
                footprint[cz * 256 + cx] = c.t1 != cabal_map::ground::NO_TEX || c.t2 != cabal_map::ground::NO_TEX;
                blocked[cz * 256 + cx] = mcl.aget(cx, cz) & ATTR_BLOCKED != 0;
            }
        }
    }
    Raster { ppc, image, footprint, blocked, objects_drawn, notes }
}
