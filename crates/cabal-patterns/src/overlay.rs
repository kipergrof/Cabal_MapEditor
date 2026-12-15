//! PNG overlays so a person can check what was recognised. Image row = Z, column = X (as the editor's 2D map).
use crate::extract::{MapData, N};
use crate::terrain::TerrainGrids;
use crate::walknet::{Part, WalkGrids};

pub const SCALE: usize = 2;

pub struct Canvas {
    pub w: usize,
    pub rgb: Vec<u8>,
}

impl Canvas {
    pub fn new() -> Canvas {
        Canvas { w: N * SCALE, rgb: vec![0; N * SCALE * N * SCALE * 3] }
    }
    pub fn cell(&mut self, x: usize, z: usize, c: [u8; 3]) {
        for dz in 0..SCALE {
            for dx in 0..SCALE {
                self.px(x * SCALE + dx, z * SCALE + dz, c);
            }
        }
    }
    pub fn px(&mut self, px: usize, py: usize, c: [u8; 3]) {
        if px < self.w && py < self.w {
            let o = (py * self.w + px) * 3;
            self.rgb[o..o + 3].copy_from_slice(&c);
        }
    }
    pub fn dot(&mut self, x: f32, z: f32, r: i32, c: [u8; 3]) {
        let (cx, cy) = ((x * SCALE as f32) as i32, (z * SCALE as f32) as i32);
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r * r && cx + dx >= 0 && cy + dy >= 0 {
                    self.px((cx + dx) as usize, (cy + dy) as usize, c);
                }
            }
        }
    }
    pub fn line(&mut self, a: (f32, f32), b: (f32, f32), c: [u8; 3]) {
        let n = (((b.0 - a.0).abs().max((b.1 - a.1).abs())) * SCALE as f32) as usize + 1;
        for k in 0..=n {
            let t = k as f32 / n as f32;
            let (x, z) = (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
            self.px((x * SCALE as f32) as usize, (z * SCALE as f32) as usize, c);
        }
    }
    pub fn rect(&mut self, x0: usize, z0: usize, x1: usize, z1: usize, c: [u8; 3]) {
        for x in x0..x1 {
            self.line((x as f32, z0 as f32), (x as f32 + 1.0, z0 as f32), c);
            self.line((x as f32, z1 as f32 - 0.01), (x as f32 + 1.0, z1 as f32 - 0.01), c);
        }
        for z in z0..z1 {
            self.line((x0 as f32, z as f32), (x0 as f32, z as f32 + 1.0), c);
            self.line((x1 as f32 - 0.01, z as f32), (x1 as f32 - 0.01, z as f32 + 1.0), c);
        }
    }
    pub fn png(&self) -> Vec<u8> {
        crate::grid::png_bytes(self.w, self.w, &self.rgb)
    }
}

impl Default for Canvas {
    fn default() -> Self {
        Canvas::new()
    }
}

/// Hill shade 0.45..1.1 from the cell heights (light from -x, -z).
pub fn shade(t: &TerrainGrids) -> Vec<f32> {
    let mut s = vec![1f32; N * N];
    for x in 0..N {
        for z in 0..N {
            let h = |a: usize, b: usize| t.hc[a.min(N - 1) * N + b.min(N - 1)];
            let gx = h(x + 1, z) - h(x.saturating_sub(1), z);
            let gz = h(x, z + 1) - h(x, z.saturating_sub(1));
            s[x * N + z] = (0.78 - (gx + gz) / 500.0).clamp(0.45, 1.1);
        }
    }
    s
}

fn mul(c: [u8; 3], k: f32) -> [u8; 3] {
    [(c[0] as f32 * k).min(255.0) as u8, (c[1] as f32 * k).min(255.0) as u8, (c[2] as f32 * k).min(255.0) as u8]
}

pub fn landforms(d: &MapData, t: &TerrainGrids) -> Canvas {
    let sh = shade(t);
    let mut c = Canvas::new();
    for x in 0..N {
        for z in 0..N {
            let i = x * N + z;
            let col = mul(t.landform[i].colour(), sh[i]);
            c.cell(x, z, col);
            // water: light diagonal hatching, so the landform below stays readable
            if d.water[i] {
                for k in 0..SCALE {
                    if (x * SCALE + z * SCALE + 2 * k) % 4 == 0 {
                        c.px(x * SCALE + k, z * SCALE + k, [200, 230, 255]);
                    }
                }
            }
        }
    }
    walk_outline(&mut c, d, [255, 255, 255]);
    let mut items: Vec<(&str, [u8; 3])> = crate::terrain::LANDFORMS.iter().map(|l| (l.name(), l.colour())).collect();
    items.push(("water hatched", [200, 230, 255]));
    items.push(("walk edge", [255, 255, 255]));
    legend(&mut c, &items);
    c
}

fn walk_outline(c: &mut Canvas, d: &MapData, col: [u8; 3]) {
    for x in 0..N {
        for z in 0..N {
            if !d.walk[x * N + z] {
                continue;
            }
            let edge = [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)].iter().any(|(dx, dz)| {
                let (a, b) = (x as i32 + dx, z as i32 + dz);
                a < 0 || b < 0 || a >= N as i32 || b >= N as i32 || !d.walk[a as usize * N + b as usize]
            });
            if edge {
                c.px(x * SCALE, z * SCALE, col);
            }
        }
    }
}

pub fn hue(k: u32) -> [u8; 3] {
    let h = (k as f32 * 0.618034).fract() * 6.0;
    let f = h.fract();
    let (a, b) = ((255.0 * (1.0 - f)) as u8, (255.0 * f) as u8);
    let c = match h as u32 {
        0 => [255, b, 0],
        1 => [a, 255, 0],
        2 => [0, 255, b],
        3 => [0, a, 255],
        4 => [b, 0, 255],
        _ => [255, 0, a],
    };
    [c[0] / 2 + 90, c[1] / 2 + 90, c[2] / 2 + 90]
}

pub const BORDER_COLOURS: [[u8; 3]; 7] = [[255, 255, 255], [120, 120, 120], [40, 120, 255], [255, 80, 40], [255, 220, 0], [200, 0, 255], [0, 255, 200]];

pub fn regions(d: &MapData, t: &TerrainGrids, w: &WalkGrids) -> Canvas {
    let sh = shade(t);
    let mut c = Canvas::new();
    for x in 0..N {
        for z in 0..N {
            let i = x * N + z;
            let col = match w.part[i] {
                Part::Blocked => mul(if w.obj_cover[i] { [70, 55, 70] } else { [60, 60, 60] }, sh[i]),
                Part::Open => mul(hue(w.area[i]), sh[i].max(0.8)),
                Part::Corridor => mul([215, 205, 150], sh[i].max(0.8)),
            };
            c.cell(x, z, col);
            if w.skeleton[i] {
                c.px(x * SCALE, z * SCALE, [40, 40, 40]);
            }
            if w.border[i] != u8::MAX {
                c.px(x * SCALE + 1, z * SCALE + 1, BORDER_COLOURS[w.border[i] as usize]);
            }
        }
    }
    let cen = centroids(&w.area);
    for (a, b, wd, p) in &w.links {
        c.line(cen[*a as usize], cen[*b as usize], [255, 255, 255]);
        if *wd < 4.0 {
            c.dot(p.0 as f32 + 0.5, p.1 as f32 + 0.5, 3, [255, 0, 0]);
        }
    }
    for (k, p) in cen.iter().enumerate().skip(1) {
        let _ = d;
        c.dot(p.0, p.1, 2, if k == 0 { [0, 0, 0] } else { [0, 0, 0] });
    }
    legend(&mut c, &crate::walknet::BORDER_KINDS.iter().zip(BORDER_COLOURS).map(|(n, col)| (*n, col)).collect::<Vec<_>>());
    c
}

pub fn centroids(area: &[u32]) -> Vec<(f32, f32)> {
    let k = area.iter().copied().max().unwrap_or(0) as usize;
    let mut s = vec![(0f32, 0f32, 0f32); k + 1];
    for (i, a) in area.iter().enumerate() {
        let e = &mut s[*a as usize];
        e.0 += (i / N) as f32 + 0.5;
        e.1 += (i % N) as f32 + 0.5;
        e.2 += 1.0;
    }
    s.iter().map(|e| if e.2 > 0.0 { (e.0 / e.2, e.1 / e.2) } else { (0.0, 0.0) }).collect()
}

/// Colour swatches with a 3x5 pixel font label in the top-left corner.
pub fn legend(c: &mut Canvas, items: &[(&str, [u8; 3])]) {
    let mut y = 4;
    for (name, col) in items {
        let wtxt = name.len() * 4 + 12;
        for py in y - 2..y + 8 {
            for px in 2..wtxt + 4 {
                c.px(px, py, [0, 0, 0]);
            }
        }
        for py in y..y + 6 {
            for px in 4..10 {
                c.px(px, py, *col);
            }
        }
        text(c, 13, y, name, [255, 255, 255]);
        y += 10;
    }
}

const GLYPHS: &str = "abcdefghijklmnopqrstuvwxyz0123456789_-.%";
// 3x5 glyphs, rows top-down, 3 bits each (MSB = left)
const FONT: [[u8; 5]; 40] = [
    [2, 5, 7, 5, 5], [6, 5, 6, 5, 6], [3, 4, 4, 4, 3], [6, 5, 5, 5, 6], [7, 4, 6, 4, 7], [7, 4, 6, 4, 4], [3, 4, 5, 5, 3], [5, 5, 7, 5, 5],
    [7, 2, 2, 2, 7], [1, 1, 1, 5, 2], [5, 5, 6, 5, 5], [4, 4, 4, 4, 7], [5, 7, 7, 5, 5], [6, 5, 5, 5, 5], [2, 5, 5, 5, 2], [6, 5, 6, 4, 4],
    [2, 5, 5, 6, 3], [6, 5, 6, 5, 5], [3, 4, 2, 1, 6], [7, 2, 2, 2, 2], [5, 5, 5, 5, 7], [5, 5, 5, 5, 2], [5, 5, 7, 7, 5], [5, 5, 2, 5, 5],
    [5, 5, 2, 2, 2], [7, 1, 2, 4, 7], [7, 5, 5, 5, 7], [2, 6, 2, 2, 7], [6, 1, 2, 4, 7], [6, 1, 2, 1, 6], [5, 5, 7, 1, 1], [7, 4, 6, 1, 6],
    [3, 4, 6, 5, 2], [7, 1, 2, 2, 2], [2, 5, 2, 5, 2], [2, 5, 3, 1, 6], [0, 0, 0, 0, 7], [0, 0, 7, 0, 0], [0, 0, 0, 0, 2], [5, 1, 2, 4, 5],
];

pub fn text(c: &mut Canvas, x: usize, y: usize, s: &str, col: [u8; 3]) {
    for (k, ch) in s.to_lowercase().chars().enumerate() {
        let Some(g) = GLYPHS.find(ch) else { continue };
        for (r, bits) in FONT[g].iter().enumerate() {
            for b in 0..3 {
                if bits >> (2 - b) & 1 == 1 {
                    c.px(x + k * 4 + b, y + r, col);
                }
            }
        }
    }
}
