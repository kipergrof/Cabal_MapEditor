//! Flat per-map grids and object lists every analysis works on (no GUI, no model files needed).
use cabal_map::ground::{all_blocks, NO_TEX};
use cabal_map::mcl::*;
use cabal_map::place::client_height;
use cabal_map::surface::Surface;
use cabal_map::water::{is_water_stuff, Water};

pub const N: usize = A_DIM; // cells per side
pub const NH: usize = H_DIM; // grid points per side

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjKind {
    Model,
    Billboard,
    Effect,
    Other,
}

#[derive(Clone, Debug)]
pub struct Obj {
    /// Lower-case model path with `/` separators; key for "same model".
    pub model: String,
    pub kind: ObjKind,
    /// World x, z (units) and absolute world y of the origin.
    pub x: f32,
    pub z: f32,
    pub y: f32,
    pub yaw: f32,
    /// Mean of the three scale factors.
    pub scale: f32,
    /// Horizontal footprint radius (units) and height of the scaled bounds.
    pub radius: f32,
    pub height: f32,
    pub stepable: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub x: f32,
    pub z: f32,
}

#[derive(Clone, Debug, Default)]
pub struct ServerLayer {
    /// Spawn rectangles in cells (x0, z0, x1, z1) with the species level when known.
    pub spawns: Vec<([i32; 4], i64, Option<i64>)>,
    pub npcs: Vec<(i32, i32)>,
    pub warps: Vec<(i32, i32)>,
}

/// Grids are x-major like the map: `[x * N + z]`.
#[derive(Clone, Debug)]
pub struct MapData {
    pub name: String,
    /// Visual surface height at grid points `[x * NH + z]`.
    pub h: Vec<f32>,
    pub walk: Vec<bool>,
    /// Cell has a terrain face (ground layer).
    pub ground: Vec<bool>,
    /// Base / detail texture key per cell (hash of the texture bytes), 0 = none.
    pub tex_base: Vec<u64>,
    pub tex_detail: Vec<u64>,
    /// Mean detail weight per cell 0..1 (0 = only base visible).
    pub detail_w: Vec<f32>,
    /// Mean colour-map RGB per cell (baked light x colour).
    pub color: Vec<[u8; 3]>,
    /// Water plane covers the cell and the ground lies below it.
    pub water: Vec<bool>,
    /// Mean colour of each texture key (decoded top mip), for readable reports.
    pub tex_rgb: Vec<(u64, [u8; 3])>,
    pub objs: Vec<Obj>,
    pub npcs: Vec<Point>,
    pub server: Option<ServerLayer>,
}

pub fn tex_key(dds: &[u8]) -> u64 {
    if dds.is_empty() {
        return 0;
    }
    let d = md5::compute(dds).0;
    u64::from_le_bytes(d[..8].try_into().unwrap()) | 1
}

fn mean_rgb(dds: &[u8]) -> Option<[u8; 3]> {
    let img = cabal_map::dxt::decode_dxt1(dds).ok()?;
    let mut s = [0u64; 3];
    for p in img.rgb.chunks_exact(3) {
        for k in 0..3 {
            s[k] += p[k] as u64;
        }
    }
    let n = (img.w * img.h).max(1) as u64;
    Some([(s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8])
}

fn kind_of(name: &str) -> ObjKind {
    let ext = name.rsplit('.').next().unwrap_or("");
    match ext {
        "ebm" => ObjKind::Model,
        "ebs" => ObjKind::Billboard,
        "eff" | "efx" | "ept" => ObjKind::Effect,
        _ => ObjKind::Other,
    }
}

fn yaw_deg(q: [f32; 4]) -> f32 {
    let (x, y, z, w) = (q[0] as f64, q[1] as f64, q[2] as f64, q[3] as f64);
    (2.0 * (w * y + x * z)).atan2(1.0 - 2.0 * (y * y + x * x)).to_degrees() as f32
}

impl MapData {
    pub fn from_mcl(name: &str, m: &Mcl) -> MapData {
        let sf = Surface::of(m);
        let mut walk = vec![false; N * N];
        for (i, w) in walk.iter_mut().enumerate() {
            *w = m.attr.get(i).map_or(false, |a| a & ATTR_BLOCKED == 0);
        }
        let keys: Vec<u64> = m.textures.iter().map(|t| tex_key(t)).collect();
        let mut tex_rgb: Vec<(u64, [u8; 3])> = Vec::new();
        for (t, k) in m.textures.iter().zip(&keys) {
            if *k != 0 && !tex_rgb.iter().any(|(kk, _)| kk == k) {
                if let Some(c) = mean_rgb(t) {
                    tex_rgb.push((*k, c));
                }
            }
        }
        let key = |t: u16| if t == NO_TEX { 0 } else { keys.get(t as usize).copied().unwrap_or(0) };
        let (mut ground, mut tb, mut td, mut dw) = (vec![false; N * N], vec![0u64; N * N], vec![0u64; N * N], vec![0f32; N * N]);
        for (j, b) in all_blocks(m).iter().enumerate() {
            let (ox, oz) = (j / 8 * BLOCK_CELLS, j % 8 * BLOCK_CELLS);
            for lx in 0..BLOCK_CELLS {
                for lz in 0..BLOCK_CELLS {
                    let c = &b.cells[lx * BLOCK_CELLS + lz];
                    let i = (ox + lx) * N + oz + lz;
                    tb[i] = key(c.t2);
                    td[i] = key(c.t1);
                    ground[i] = c.t2 != NO_TEX || c.t1 != NO_TEX;
                    if c.t1 != NO_TEX {
                        dw[i] = 1.0 - c.a.iter().map(|&a| a as f32).sum::<f32>() / (4.0 * 255.0);
                    }
                }
            }
        }
        let mut color = vec![[0u8; 3]; N * N];
        for (j, cm) in m.color_maps.iter().enumerate() {
            let Ok(img) = cabal_map::dxt::decode_dxt1(cm) else { continue };
            let ppc = (img.w / BLOCK_CELLS).max(1);
            let (ox, oz) = (j / 8 * BLOCK_CELLS, j % 8 * BLOCK_CELLS);
            for lx in 0..BLOCK_CELLS {
                for lz in 0..BLOCK_CELLS {
                    let mut s = [0u32; 3];
                    for py in 0..ppc {
                        for px in 0..ppc {
                            // image row = Z, column = X (as the 2D view draws it)
                            let p = img.get((lx * ppc + px).min(img.w - 1), (lz * ppc + py).min(img.h - 1));
                            for k in 0..3 {
                                s[k] += p[k] as u32;
                            }
                        }
                    }
                    let n = (ppc * ppc) as u32;
                    color[(ox + lx) * N + oz + lz] = [(s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8];
                }
            }
        }
        let wat = Water::of(m);
        let mut water = vec![false; N * N];
        for t in &wat.tiles {
            let (x0, x1) = (((t.x0 / CELL).floor().max(0.0)) as usize, ((t.x1 / CELL).ceil().min(N as f32)) as usize);
            let (z0, z1) = (((t.z0 / CELL).floor().max(0.0)) as usize, ((t.z1 / CELL).ceil().min(N as f32)) as usize);
            for x in x0..x1 {
                for z in z0..z1 {
                    let hc = (sf.at(x, z) + sf.at(x + 1, z) + sf.at(x, z + 1) + sf.at(x + 1, z + 1)) / 4.0;
                    if hc < wat.level {
                        water[x * N + z] = true;
                    }
                }
            }
        }
        let mut objs = Vec::new();
        for (e, stepable) in m.entities.iter().map(|e| (e, false)).chain(m.stepables.iter().map(|e| (e, true))) {
            let Some(st) = usize::try_from(e.stuff).ok().and_then(|i| m.stuffs.get(i)) else { continue };
            if is_water_stuff(&st.name) {
                continue;
            }
            let model = decode_cp949(&st.name).to_lowercase().replace('\\', "/");
            let sc = [e.scale[0].abs(), e.scale[1].abs(), e.scale[2].abs()];
            let ext = [(st.vmax[0] - st.vmin[0]).abs() * sc[0], (st.vmax[1] - st.vmin[1]).abs() * sc[1], (st.vmax[2] - st.vmin[2]).abs() * sc[2]];
            let finite = ext.iter().all(|v| v.is_finite() && *v < 1e6);
            objs.push(Obj {
                kind: kind_of(&model),
                model,
                x: e.pos[0],
                z: e.pos[2],
                y: e.pos[1] + client_height(m, e.pos[0], e.pos[2]),
                yaw: yaw_deg(e.rot),
                scale: (sc[0] + sc[1] + sc[2]) / 3.0,
                radius: if finite { ext[0].max(ext[2]) * 0.5 } else { 0.0 },
                height: if finite { ext[1] } else { 0.0 },
                stepable,
            });
        }
        let npcs = m.npcs.iter().map(|n| Point { x: n.pos[0], z: n.pos[2] }).collect();
        MapData { name: name.to_string(), h: sf.h, walk, ground, tex_base: tb, tex_detail: td, detail_w: dw, color, water, tex_rgb, objs, npcs, server: None }
    }

    pub fn hp(&self, x: usize, z: usize) -> f32 {
        self.h[x * NH + z]
    }

    /// Mean height of a cell's four corners.
    pub fn hc(&self, x: usize, z: usize) -> f32 {
        (self.hp(x, z) + self.hp(x + 1, z) + self.hp(x, z + 1) + self.hp(x + 1, z + 1)) * 0.25
    }

    /// Steepest corner-to-corner slope of a cell in degrees.
    pub fn slope_deg(&self, x: usize, z: usize) -> f32 {
        let (a, b, c, d) = (self.hp(x, z), self.hp(x + 1, z), self.hp(x, z + 1), self.hp(x + 1, z + 1));
        let gx = ((b - a) + (d - c)) * 0.5 / CELL;
        let gz = ((c - a) + (d - b)) * 0.5 / CELL;
        (gx * gx + gz * gz).sqrt().atan().to_degrees()
    }

    pub fn n_walk(&self) -> usize {
        self.walk.iter().filter(|w| **w).count()
    }
}

/// Server spawns / NPCs / warps of a world, when the server Data folder has them.
pub fn load_server(dir: &std::path::Path, world: u32) -> Option<ServerLayer> {
    let w = cabal_server_data::world::ServerWorld::load(dir, world).ok()?;
    if w.spawns.is_empty() && w.npcs.is_empty() {
        return None;
    }
    let mut out = ServerLayer::default();
    for s in &w.spawns {
        let (x0, y0, x1, y1) = s.cell_rect();
        let lvl = w.mobs.info(s.species).map(|i| i.level);
        out.spawns.push(([x0 as i32, y0 as i32, x1 as i32, y1 as i32], s.species, lvl));
    }
    out.npcs = w.npcs.iter().map(|n| (n.x as i32, n.y as i32)).collect();
    out.warps = w.warps.iter().filter(|wp| wp.world == Some(world as i64)).filter_map(|wp| Some((wp.x? as i32, wp.y? as i32))).collect();
    Some(out)
}
