//! Top-down PNG previews. Axes (verified against the game): image x = world X (cx), image y = world Z (cz);
//! the colour map has 8 px per cell, one 256x256 DXT1 image per 32x32-cell block (block j = bx*8+bz).
use crate::dxt::{self, Image};
use crate::edit::Rect;
use crate::font;
use crate::ground::{self, Combine, Ground};
use crate::mcl::*;
use crate::{Error, Result};

/// Caller-supplied overlay item, in cell units (`x1`/`z1` exclusive). `dot` draws a square marker at (x0, z0) instead of an outline.
#[derive(Clone, Debug)]
pub struct Mark {
    pub x0: f32,
    pub z0: f32,
    pub x1: f32,
    pub z1: f32,
    pub colour: [u8; 3],
    /// Digits, '-' and ',' only (the preview font).
    pub label: String,
    pub dot: bool,
}

#[derive(Clone, Debug)]
pub struct ViewOptions {
    pub size: u32,
    pub blocked: bool,
    pub grid: bool,
    pub entities: bool,
    pub npcs: bool,
    pub warps: bool,
    /// Compose the real ground (tile textures + colour map) instead of the bare colour map.
    pub ground: bool,
    pub combine: Combine,
    pub water: bool,
    pub marks: Vec<Mark>,
}

impl Default for ViewOptions {
    fn default() -> Self {
        ViewOptions { size: 768, blocked: false, grid: false, entities: false, npcs: false, warps: false, water: false, ground: false, combine: Combine::Modulate2x, marks: Vec::new() }
    }
}

impl ViewOptions {
    /// Parses a comma list of `blocked,grid,entities,npcs,warps,water`.
    pub fn with_overlays(mut self, list: &str) -> Result<Self> {
        for o in list.split(',').map(|s| s.trim()).filter(|s| !s.is_empty()) {
            match o {
                "blocked" => self.blocked = true,
                "grid" => self.grid = true,
                "entities" => self.entities = true,
                "npcs" => self.npcs = true,
                "warps" => self.warps = true,
                "water" => self.water = true,
                _ => return Err(Error::new(format!("unknown overlay '{}' (blocked, grid, entities, npcs, warps, water)", o))),
            }
        }
        Ok(self)
    }
}

pub struct View {
    pub png: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub px_per_cell: f32,
    /// (model name, marker colour, count) of entities drawn, most frequent first.
    pub legend: Vec<(String, [u8; 3], usize)>,
}

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

impl Canvas {
    fn blend(&mut self, x: i32, y: i32, c: [u8; 3], a: f32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h {
            return;
        }
        let o = (y as usize * self.w + x as usize) * 3;
        for k in 0..3 {
            self.px[o + k] = (self.px[o + k] as f32 * (1.0 - a) + c[k] as f32 * a) as u8;
        }
    }
    fn fill(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 3], a: f32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                self.blend(x, y, c, a);
            }
        }
    }
    fn outline(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, c: [u8; 3]) {
        self.fill(x0, y0, x1, y0, c, 1.0);
        self.fill(x0, y1, x1, y1, c, 1.0);
        self.fill(x0, y0, x0, y1, c, 1.0);
        self.fill(x1, y0, x1, y1, c, 1.0);
    }
    fn dot(&mut self, cx: i32, cy: i32, r: i32, c: [u8; 3]) {
        self.fill(cx - r - 1, cy - r - 1, cx + r + 1, cy + r + 1, [0, 0, 0], 0.7);
        self.fill(cx - r, cy - r, cx + r, cy + r, c, 1.0);
    }
    fn text(&mut self, x: i32, y: i32, s: &str, scale: i32, c: [u8; 3]) {
        let mut ox = x;
        for ch in s.chars() {
            if let Some(g) = font::glyph(ch) {
                for (row, bits) in g.iter().enumerate() {
                    for col in 0..font::GLYPH_W {
                        if bits >> (font::GLYPH_W - 1 - col) & 1 == 1 {
                            let (px, py) = (ox + col as i32 * scale, y + row as i32 * scale);
                            self.fill(px + 1, py + 1, px + scale, py + scale, [0, 0, 0], 0.8);
                            self.fill(px, py, px + scale - 1, py + scale - 1, c, 1.0);
                        }
                    }
                }
            }
            ox += (font::GLYPH_W as i32 + 1) * scale;
        }
    }
    fn png(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.w as u32, self.h as u32);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            let mut w = enc.write_header().map_err(|e| Error::new(e.to_string()))?;
            w.write_image_data(&self.px).map_err(|e| Error::new(e.to_string()))?;
        }
        Ok(out)
    }
}

fn model_colour(name: &str) -> [u8; 3] {
    let mut h: u32 = 2166136261;
    for b in name.to_lowercase().bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    // keep markers bright against dark terrain
    [90 + (h & 0x7F) as u8 + 38, 90 + ((h >> 8) & 0x7F) as u8 + 38, 90 + ((h >> 16) & 0x7F) as u8 + 38]
}

fn canvas_size(rect: Rect, size: u32) -> Result<(f32, usize, usize)> {
    rect.check()?;
    if !(16..=2048).contains(&size) {
        return Err(Error::new("size must be 16..2048"));
    }
    let ppc = size as f32 / rect.width().max(rect.height()) as f32;
    let w = ((rect.width() as f32 * ppc).round() as usize).max(1);
    let h = ((rect.height() as f32 * ppc).round() as usize).max(1);
    Ok((ppc, w, h))
}

pub fn render_view(mcl: &Mcl, rect: Rect, o: &ViewOptions) -> Result<View> {
    let (ppc, w, h) = canvas_size(rect, o.size)?;
    let mut cv = Canvas { w, h, px: vec![0; w * h * 3] };
    let mut cache: Vec<Option<Option<Image>>> = vec![None; BLOCKS];
    let ground = o.ground.then(|| Ground::build(mcl));
    let src_per_px = 8.0 / ppc; // source colour-map pixels per output pixel
    let sub: &[f32] = if src_per_px > 1.5 { &[0.25, 0.75] } else { &[0.5] };
    for oy in 0..h {
        for ox in 0..w {
            let mut acc = [0u32; 3];
            for sy in sub {
                for sx in sub {
                    let mx = (rect.x0 as f32 * 8.0 + (ox as f32 + sx) * src_per_px).clamp(0.0, 2047.0) as usize;
                    let my = (rect.z0 as f32 * 8.0 + (oy as f32 + sy) * src_per_px).clamp(0.0, 2047.0) as usize;
                    let j = mx / 256 * 8 + my / 256;
                    let img = cache[j].get_or_insert_with(|| dxt::decode_dxt1(&mcl.color_maps[j]).ok());
                    let mut c = img.as_ref().map_or([60, 60, 60], |i| i.get(mx % 256, my % 256));
                    if let Some(g) = &ground {
                        let (cx, cz) = (rect.x0 as f32 + (ox as f32 + sx) / ppc, rect.z0 as f32 + (oy as f32 + sy) / ppc);
                        if let Some(t) = g.colour_at(cx, cz, ppc) {
                            let m = [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0];
                            let r = ground::combine(o.combine, t, m);
                            c = [(r[0] * 255.0 + 0.5) as u8, (r[1] * 255.0 + 0.5) as u8, (r[2] * 255.0 + 0.5) as u8];
                        }
                    }
                    for k in 0..3 {
                        acc[k] += c[k] as u32;
                    }
                }
            }
            let n = (sub.len() * sub.len()) as u32;
            let p = (oy * w + ox) * 3;
            for k in 0..3 {
                cv.px[p + k] = (acc[k] / n) as u8;
            }
        }
    }
    let cell_px = |c: i32, c0: i32| ((c - c0) as f32 * ppc).round() as i32;
    if o.blocked {
        for cx in rect.x0..=rect.x1 {
            for cz in rect.z0..=rect.z1 {
                if mcl.aget(cx as usize, cz as usize) & ATTR_BLOCKED != 0 {
                    cv.fill(cell_px(cx, rect.x0), cell_px(cz, rect.z0), cell_px(cx + 1, rect.x0) - 1, cell_px(cz + 1, rect.z0) - 1, [230, 30, 30], 0.38);
                }
            }
        }
    }
    if o.water {
        water_overlay(mcl, rect, ppc, &mut cv);
    }
    let label_step;
    if o.grid {
        let minor = if ppc >= 16.0 { 1 } else if ppc >= 3.0 { 8 } else { 32 };
        label_step = if ppc >= 16.0 { 4 } else if ppc >= 6.0 { 8 } else { 32 };
        for c in rect.x0..=rect.x1 + 1 {
            if c % minor == 0 {
                let a = if c % 32 == 0 { 0.8 } else if c % 8 == 0 { 0.45 } else { 0.2 };
                let x = cell_px(c, rect.x0);
                cv.fill(x, 0, x, h as i32 - 1, [255, 255, 255], a);
            }
        }
        for c in rect.z0..=rect.z1 + 1 {
            if c % minor == 0 {
                let a = if c % 32 == 0 { 0.8 } else if c % 8 == 0 { 0.45 } else { 0.2 };
                let y = cell_px(c, rect.z0);
                cv.fill(0, y, w as i32 - 1, y, [255, 255, 255], a);
            }
        }
        for c in rect.x0..=rect.x1 {
            if c % label_step == 0 {
                cv.text(cell_px(c, rect.x0) + 2, 2, &c.to_string(), 1, [255, 255, 0]);
            }
        }
        for c in rect.z0..=rect.z1 {
            if c % label_step == 0 {
                cv.text(2, cell_px(c, rect.z0) + 2, &c.to_string(), 1, [255, 255, 0]);
            }
        }
    }
    let mut legend: Vec<(String, [u8; 3], usize)> = Vec::new();
    if o.entities {
        let inside: Vec<usize> = (0..mcl.entities.len())
            .filter(|&i| {
                let e = &mcl.entities[i];
                rect.contains((e.pos[0] / CELL).floor() as i32, (e.pos[2] / CELL).floor() as i32)
            })
            .collect();
        let label = inside.len() <= 150 && ppc >= 5.0;
        let r = ((ppc / 6.0) as i32).clamp(1, 3);
        for &i in &inside {
            let e = &mcl.entities[i];
            let name = mcl.stuff_name(e.stuff);
            let col = model_colour(&name);
            let (px, py) = (((e.pos[0] / CELL - rect.x0 as f32) * ppc) as i32, ((e.pos[2] / CELL - rect.z0 as f32) * ppc) as i32);
            cv.dot(px, py, r, col);
            if label {
                cv.text(px + r + 2, py - 2, &i.to_string(), 1, col);
            }
            match legend.iter_mut().find(|l| l.0 == name) {
                Some(l) => l.2 += 1,
                None => legend.push((name, col, 1)),
            }
        }
        legend.sort_by(|a, b| b.2.cmp(&a.2));
        legend.truncate(24);
    }
    if o.npcs {
        for (i, n) in mcl.npcs.iter().enumerate() {
            if rect.contains((n.pos[0] / CELL).floor() as i32, (n.pos[2] / CELL).floor() as i32) {
                let (px, py) = (((n.pos[0] / CELL - rect.x0 as f32) * ppc) as i32, ((n.pos[2] / CELL - rect.z0 as f32) * ppc) as i32);
                cv.fill(px - 4, py - 4, px + 4, py + 4, [255, 255, 255], 1.0);
                cv.fill(px - 3, py - 3, px + 3, py + 3, [220, 40, 220], 1.0);
                cv.text(px + 6, py - 2, &i.to_string(), 1, [255, 160, 255]);
            }
        }
    }
    if o.warps {
        // warp RECT units are unverified (no shipped map has warps); treated as world units like entity positions
        for w in &mcl.warps {
            let f = |v: i32, c0: i32| ((v as f32 / CELL - c0 as f32) * ppc) as i32;
            cv.outline(f(w.rect[0], rect.x0), f(w.rect[1], rect.z0), f(w.rect[2], rect.x0), f(w.rect[3], rect.z0), [0, 255, 255]);
        }
    }
    for m in &o.marks {
        let f = |v: f32, c0: i32| ((v - c0 as f32) * ppc) as i32;
        let (px, py) = (f(m.x0, rect.x0), f(m.z0, rect.z0));
        if m.dot {
            if rect.contains(m.x0.floor() as i32, m.z0.floor() as i32) {
                cv.fill(px - 4, py - 4, px + 4, py + 4, [255, 255, 255], 1.0);
                cv.fill(px - 3, py - 3, px + 3, py + 3, m.colour, 1.0);
                cv.text(px + 6, py - 2, &m.label, 1, m.colour);
            }
        } else if m.x1 > rect.x0 as f32 && m.x0 <= (rect.x1 + 1) as f32 && m.z1 > rect.z0 as f32 && m.z0 <= (rect.z1 + 1) as f32 {
            cv.outline(px, py, f(m.x1, rect.x0) - 1, f(m.z1, rect.z0) - 1, m.colour);
            cv.text(px + 2, py + 2, &m.label, 1, m.colour);
        }
    }
    Ok(View { png: cv.png()?, width: w, height: h, px_per_cell: ppc, legend })
}

/// Tints the cells that lie below a water tile's plane (what the 3D view shows under water).
fn water_overlay(mcl: &Mcl, rect: Rect, ppc: f32, cv: &mut Canvas) {
    let w = crate::water::Water::of(mcl);
    // fixed blue so the tint reads against the colour map whatever the sea colour is
    let col = [30, 110, 220];
    let sf = crate::surface::Surface::of(mcl);
    for t in &w.tiles {
        let (cx0, cx1) = (((t.x0 / CELL).floor() as i32).max(rect.x0), (((t.x1 / CELL).ceil() as i32) - 1).min(rect.x1));
        let (cz0, cz1) = (((t.z0 / CELL).floor() as i32).max(rect.z0), (((t.z1 / CELL).ceil() as i32) - 1).min(rect.z1));
        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                let (x, z) = (cx as usize, cz as usize);
                let h = (sf.at(x, z) + sf.at((x + 1).min(256), z) + sf.at(x, (z + 1).min(256)) + sf.at((x + 1).min(256), (z + 1).min(256))) / 4.0;
                if h < t.y {
                    let px = |c: i32, c0: i32| ((c - c0) as f32 * ppc).round() as i32;
                    cv.fill(px(cx, rect.x0), px(cz, rect.z0), px(cx + 1, rect.x0) - 1, px(cz + 1, rect.z0) - 1, col, 0.55);
                }
            }
        }
    }
}

/// Grayscale visual-surface height map of the vertices of `rect` (white = highest). Returns (png, min, max).
pub fn render_heightmap(mcl: &Mcl, rect: Rect, size: u32) -> Result<(Vec<u8>, f32, f32)> {
    let (ppc, w, h) = canvas_size(rect, size)?;
    let sf = crate::surface::Surface::of(mcl);
    let at = |ox: usize, oy: usize| {
        let cx = (rect.x0 as usize + (ox as f32 / ppc) as usize).min(A_DIM - 1);
        let cz = (rect.z0 as usize + (oy as f32 / ppc) as usize).min(A_DIM - 1);
        sf.at(cx, cz)
    };
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for oy in 0..h {
        for ox in 0..w {
            let v = at(ox, oy);
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    let span = (hi - lo).max(1e-3);
    let mut cv = Canvas { w, h, px: vec![0; w * h * 3] };
    for oy in 0..h {
        for ox in 0..w {
            let g = (((at(ox, oy) - lo) / span) * 255.0) as u8;
            let p = (oy * w + ox) * 3;
            cv.px[p..p + 3].fill(g);
        }
    }
    Ok((cv.png()?, lo, hi))
}

/// Attribute export: green walkable, red blocked (0x01), blue/yellow/orange tint for 0x02 / 0x04 / 0x08|0x10.
pub fn render_attr(mcl: &Mcl, rect: Rect, size: u32) -> Result<Vec<u8>> {
    let (ppc, w, h) = canvas_size(rect, size)?;
    let mut cv = Canvas { w, h, px: vec![0; w * h * 3] };
    for oy in 0..h {
        for ox in 0..w {
            let cx = (rect.x0 as usize + (ox as f32 / ppc) as usize).min(A_DIM - 1);
            let cz = (rect.z0 as usize + (oy as f32 / ppc) as usize).min(A_DIM - 1);
            let a = mcl.aget(cx, cz);
            let mut c = if a & ATTR_BLOCKED != 0 { [190, 40, 40] } else { [40, 120, 50] };
            for (bit, t) in [(0x02u32, [60i32, 60, 200]), (0x04, [200, 200, 40]), (0x08, [230, 140, 30]), (0x10, [230, 140, 30])] {
                if a & bit != 0 {
                    for k in 0..3 {
                        c[k] = ((c[k] as i32 + t[k]) / 2) as u8;
                    }
                }
            }
            let p = (oy * w + ox) * 3;
            cv.px[p..p + 3].copy_from_slice(&c);
        }
    }
    cv.png()
}
