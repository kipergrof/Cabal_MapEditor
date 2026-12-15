//! Model scatter: places a weighted mix of models over a region, on the visual ground, with masks, spacing and clumping.
//!
//! This is a pure planner plus a thin apply step, so the editor's brush, the MCP tools, the pattern recognition work and a
//! terrain generator all drive the same code:
//!
//! ```text
//! let sc = Scatter { region, palette, density, cluster, masks, seed };
//! let plan = scatter::plan(&mcl, &sc)?;          // no change to the map; counts and reasons are in the plan
//! editor.scatter(&sc)?;                          // plan + apply as ONE undo step (inside a stroke: part of the stroke)
//! ```
//!
//! Rules:
//! * Deterministic: the same map, `Scatter` and `seed` give the same placements (own PRNG, no hash-order dependence).
//! * Units are world units (1 cell = 100). Entity Y is relative to the step layer (see `surface`), objects rest on the
//!   visual ground: `y = base - step`, where `step` is the raise of the step layer over the visual surface.
//! * `density` is objects per 10x10 cells (1e6 square units). The target count of a region is `density * area`; objects of
//!   the palette models that already stand in the region count toward it, so painting the same spot again fills up to the
//!   density and then adds nothing.
//! * `spacing` of an item is the least distance of its origin to any other object origin: all objects already on the map,
//!   and the ones placed by the same call (the larger of the two items' spacings applies between two new objects).
//! * Masks only decide whether a candidate spot is accepted; a rejected spot is counted under the reason that failed first.
use crate::edit::{Editor, Report};
use crate::group::{rotate_vec, terrain_normal, Snap};
use crate::mcl::*;
use crate::place::client_height;
use crate::surface::Surface;
use crate::terrain_mesh::extract_layers;
use crate::water::Water;
use crate::{Error, Result};
use std::collections::HashMap;

pub type V3 = [f32; 3];
pub const WORLD: f32 = CELL * A_DIM as f32;
/// Area of one density unit in square world units (10 x 10 cells).
pub const DENSITY_AREA: f32 = 1_000_000.0;
const TRIES: usize = 24;
const TRIES_CLUSTER: usize = 64;
const MAX_SPOTS_PER_REASON: usize = 3;
/// Strokes with at most this many points use the exact distance test; longer ones the raster of the region.
const EXACT_STROKE_POINTS: usize = 16;

// ---- region -----------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Region {
    /// Every point within `radius` of the polyline `points`; one point is a circle.
    Stroke { points: Vec<[f32; 2]>, radius: f32 },
    /// Axis-aligned rectangle `min`..`max` (x, z).
    Rect { min: [f32; 2], max: [f32; 2] },
    Polygon(Vec<[f32; 2]>),
    /// Whole cells `(cx, cz)`.
    Cells(Vec<(i32, i32)>),
}

/// The region clipped to the map, rasterised for area and sampling.
struct Area {
    region: Region,
    cells: Vec<bool>,
    x0: f32,
    z0: f32,
    x1: f32,
    z1: f32,
    step: f32,
    w: usize,
    h: usize,
    mask: Vec<bool>,
    /// number of true samples
    count: usize,
}

fn seg_dist2(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dz * dz;
    let t = if l2 <= 1e-9 { 0.0 } else { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dz) / l2).clamp(0.0, 1.0) };
    let (qx, qz) = (a[0] + t * dx - p[0], a[1] + t * dz - p[1]);
    qx * qx + qz * qz
}

fn in_polygon(poly: &[[f32; 2]], p: [f32; 2]) -> bool {
    let mut inside = false;
    let mut j = poly.len() - 1;
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

impl Area {
    fn exact_available(&self) -> bool {
        match &self.region {
            Region::Stroke { points, .. } => points.len() <= EXACT_STROKE_POINTS,
            _ => true,
        }
    }

    fn exact(&self, x: f32, z: f32) -> bool {
        match &self.region {
            Region::Stroke { points, radius } => {
                let r2 = radius * radius;
                if points.len() == 1 {
                    let (dx, dz) = (x - points[0][0], z - points[0][1]);
                    return dx * dx + dz * dz <= r2;
                }
                points.windows(2).any(|s| seg_dist2([x, z], s[0], s[1]) <= r2)
            }
            Region::Rect { min, max } => x >= min[0] && x <= max[0] && z >= min[1] && z <= max[1],
            Region::Polygon(p) => in_polygon(p, [x, z]),
            Region::Cells(_) => {
                let (cx, cz) = ((x / CELL).floor() as i32, (z / CELL).floor() as i32);
                (0..A_DIM as i32).contains(&cx) && (0..A_DIM as i32).contains(&cz) && self.cells[cx as usize * A_DIM + cz as usize]
            }
        }
    }

    fn new(region: &Region) -> Result<Area> {
        let (mut x0, mut z0, mut x1, mut z1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut grow = |x: f32, z: f32| {
            x0 = x0.min(x);
            z0 = z0.min(z);
            x1 = x1.max(x);
            z1 = z1.max(z);
        };
        let mut cells = Vec::new();
        let pts: &[[f32; 2]] = match region {
            Region::Stroke { points, .. } => points,
            Region::Polygon(p) => p,
            Region::Rect { min, max } => &[*min, *max],
            Region::Cells(_) => &[],
        };
        if pts.iter().any(|p| !(p[0].is_finite() && p[1].is_finite())) {
            return Err(Error::new("region has non-finite coordinates"));
        }
        match region {
            Region::Stroke { points, radius } => {
                if points.is_empty() || !(*radius > 0.0 && radius.is_finite()) {
                    return Err(Error::new("stroke region needs at least one point and a radius > 0"));
                }
                for p in points {
                    grow(p[0] - radius, p[1] - radius);
                    grow(p[0] + radius, p[1] + radius);
                }
            }
            Region::Rect { min, max } => {
                grow(min[0].min(max[0]), min[1].min(max[1]));
                grow(min[0].max(max[0]), min[1].max(max[1]));
            }
            Region::Polygon(p) => {
                if p.len() < 3 {
                    return Err(Error::new("polygon region needs at least 3 points"));
                }
                for q in p {
                    grow(q[0], q[1]);
                }
            }
            Region::Cells(c) => {
                cells = vec![false; A_DIM * A_DIM];
                for &(cx, cz) in c {
                    if (0..A_DIM as i32).contains(&cx) && (0..A_DIM as i32).contains(&cz) {
                        cells[cx as usize * A_DIM + cz as usize] = true;
                        grow(cx as f32 * CELL, cz as f32 * CELL);
                        grow((cx + 1) as f32 * CELL, (cz + 1) as f32 * CELL);
                    }
                }
            }
        }
        let empty = Area { region: region.clone(), cells: cells.clone(), x0: 0.0, z0: 0.0, x1: 0.0, z1: 0.0, step: 1.0, w: 0, h: 0, mask: Vec::new(), count: 0 };
        if x0 > x1 || z0 > z1 {
            return Ok(empty);
        }
        let (x0, z0, x1, z1) = (x0.max(0.0), z0.max(0.0), x1.min(WORLD), z1.min(WORLD));
        if x1 <= x0 || z1 <= z0 {
            return Ok(empty);
        }
        let step = (((x1 - x0) * (z1 - z0) / 100_000.0).sqrt()).clamp(4.0, 25.0);
        let (w, h) = (((x1 - x0) / step).ceil() as usize, ((z1 - z0) / step).ceil() as usize);
        let mut a = Area { region: region.clone(), cells, x0, z0, x1, z1, step, w, h, mask: vec![false; w * h], count: 0 };
        let centre = |a: &Area, i: usize, j: usize| (a.x0 + (i as f32 + 0.5) * a.step, a.z0 + (j as f32 + 0.5) * a.step);
        match region {
            Region::Stroke { points, radius } if points.len() > EXACT_STROKE_POINTS => {
                // stamp each capsule: cost follows the covered area, not points x area
                let r2 = radius * radius;
                let segs: Vec<([f32; 2], [f32; 2])> = if points.len() == 1 { vec![(points[0], points[0])] } else { points.windows(2).map(|s| (s[0], s[1])).collect() };
                for (p, q) in segs {
                    let (sx0, sx1) = (p[0].min(q[0]) - radius, p[0].max(q[0]) + radius);
                    let (sz0, sz1) = (p[1].min(q[1]) - radius, p[1].max(q[1]) + radius);
                    let i0 = (((sx0 - a.x0) / step).floor().max(0.0)) as usize;
                    let i1 = ((((sx1 - a.x0) / step).ceil()).max(0.0) as usize).min(w);
                    let j0 = (((sz0 - a.z0) / step).floor().max(0.0)) as usize;
                    let j1 = ((((sz1 - a.z0) / step).ceil()).max(0.0) as usize).min(h);
                    for i in i0..i1 {
                        for j in j0..j1 {
                            let c = centre(&a, i, j);
                            if !a.mask[i * h + j] && seg_dist2([c.0, c.1], p, q) <= r2 {
                                a.mask[i * h + j] = true;
                            }
                        }
                    }
                }
            }
            _ => {
                for i in 0..w {
                    for j in 0..h {
                        let c = centre(&a, i, j);
                        a.mask[i * h + j] = a.exact(c.0, c.1);
                    }
                }
            }
        }
        a.count = a.mask.iter().filter(|b| **b).count();
        Ok(a)
    }

    /// Area in square world units (raster estimate).
    fn units(&self) -> f32 {
        self.count as f32 * self.step * self.step
    }

    fn inside(&self, x: f32, z: f32) -> bool {
        if self.w == 0 || x < self.x0 || z < self.z0 || x >= self.x1 || z >= self.z1 {
            return false;
        }
        if self.exact_available() {
            return self.exact(x, z);
        }
        let (i, j) = (((x - self.x0) / self.step) as usize, ((z - self.z0) / self.step) as usize);
        i < self.w && j < self.h && self.mask[i * self.h + j]
    }
}

// ---- palette, masks ----------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum YawMode {
    Random,
    Fixed(f32),
    /// Uniform in `lo..hi` degrees.
    Range(f32, f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaletteItem {
    /// Model path as the map's model table stores it (relative to `Data\Object`).
    pub model: String,
    /// Bounding box of the model; needed when the model is not in the map's table yet.
    pub bounds: Option<(V3, V3)>,
    /// Relative share of this model in the mix (> 0).
    pub weight: f32,
    /// Uniform scale, uniformly drawn from `min..=max`.
    pub scale: [f32; 2],
    pub yaw: YawMode,
    /// Least distance to any other object origin, world units.
    pub spacing: f32,
    /// Added to the resting height (positive lifts).
    pub y_offset: f32,
    /// `Origin`: the model origin rests on the ground. `Bottom`: the lowest point of its rotated bounds does.
    pub snap: Snap,
    /// 0: upright. Otherwise tilt toward the terrain normal, by at most this many degrees.
    pub max_tilt: f32,
}

impl PaletteItem {
    pub fn new(model: impl Into<String>) -> PaletteItem {
        PaletteItem { model: model.into(), bounds: None, weight: 1.0, scale: [1.0, 1.0], yaw: YawMode::Random, spacing: 100.0, y_offset: 0.0, snap: Snap::Origin, max_tilt: 0.0 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WaterMask {
    #[default]
    Any,
    /// Skip spots where the ground lies below a water surface.
    SkipUnder,
    /// Only spots under water.
    OnlyUnder,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextureMask {
    pub textures: Vec<u32>,
    /// true: only on these textures; false: never on them.
    pub only: bool,
}

/// All masks are optional; the default accepts every spot on the map.
#[derive(Clone, Debug, PartialEq)]
pub struct Masks {
    pub skip_walkable: bool,
    pub skip_blocked: bool,
    /// Terrain tilt range in degrees (visual surface).
    pub slope: Option<[f32; 2]>,
    /// Visual ground height range (world Y).
    pub height: Option<[f32; 2]>,
    pub water: WaterMask,
    /// Ground texture = the heavier of detail / base texture of the cell.
    pub texture: Option<TextureMask>,
    /// Distance from the nearest walkable cell, `[min, max]` world units (approximate, one cell resolution). Walkable cells are 0.
    pub path_dist: Option<[f32; 2]>,
    /// Least distance to any NPC.
    pub npc_clearance: f32,
    /// Least distance to any warp rectangle.
    pub warp_clearance: f32,
    /// Skip spots under raised step layer (house floors, stairs, bridges): the visual ground there is hidden.
    pub skip_stepable: bool,
}

impl Default for Masks {
    fn default() -> Masks {
        Masks { skip_walkable: false, skip_blocked: false, slope: None, height: None, water: WaterMask::Any, texture: None, path_dist: None, npc_clearance: 0.0, warp_clearance: 0.0, skip_stepable: true }
    }
}

/// Clumps instead of an even spread: a hashed grid of clump centres, spots are accepted with a Gaussian falloff around them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cluster {
    /// Mean distance between clump centres, world units.
    pub spacing: f32,
    /// Standard deviation of a clump, world units.
    pub radius: f32,
    /// Same seed = same clump centres, so repeated dabs and strokes grow the same clumps.
    pub seed: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Scatter {
    pub region: Region,
    pub palette: Vec<PaletteItem>,
    /// Objects per 10 x 10 cells.
    pub density: f32,
    pub cluster: Option<Cluster>,
    pub masks: Masks,
    pub seed: u64,
    /// Add `density` on top of what is there; default false: palette models already in the region count toward it
    /// (a brush stroke repeated over the same ground adds nothing once the density is reached).
    pub additive: bool,
}

impl Scatter {
    pub fn new(region: Region, palette: Vec<PaletteItem>, density: f32, seed: u64) -> Scatter {
        Scatter { region, palette, density, cluster: None, masks: Masks::default(), seed, additive: false }
    }

    fn validate(&self) -> Result<()> {
        if self.palette.is_empty() {
            return Err(Error::new("the palette is empty"));
        }
        if !(self.density >= 0.0 && self.density.is_finite()) {
            return Err(Error::new("density must be a number >= 0"));
        }
        for it in &self.palette {
            if !(it.weight > 0.0 && it.weight.is_finite()) {
                return Err(Error::new(format!("{}: weight must be > 0", it.model)));
            }
            if !(it.scale[0] > 0.0 && it.scale[1] >= it.scale[0] && it.scale[1] <= 1000.0) {
                return Err(Error::new(format!("{}: scale range must satisfy 0 < min <= max <= 1000", it.model)));
            }
            if !(it.spacing >= 0.0 && it.spacing.is_finite() && it.y_offset.is_finite() && it.max_tilt >= 0.0) {
                return Err(Error::new(format!("{}: spacing, y_offset or max_tilt out of range", it.model)));
            }
        }
        if let Some(c) = &self.cluster {
            if !(c.spacing > 0.0 && c.radius > 0.0) {
                return Err(Error::new("cluster spacing and radius must be > 0"));
            }
        }
        Ok(())
    }
}

// ---- environment (precomputed per terrain) ---------------------------------------------------------------------------

/// Terrain facts the masks read. Build once per terrain and reuse for every dab of a stroke.
pub struct Env {
    pub surface: Surface,
    water: Vec<[f32; 5]>,
    walk_dist: Option<Vec<f32>>,
    ground_tex: Option<Vec<u8>>,
}

/// Chamfer distance (cells) from every cell to the nearest walkable cell.
fn walk_distance(m: &Mcl) -> Vec<f32> {
    const INF: f32 = 1e9;
    let mut d: Vec<f32> = m.attr.iter().map(|a| if a & ATTR_BLOCKED == 0 { 0.0 } else { INF }).collect();
    let at = |x: i32, z: i32| (x as usize) * A_DIM + z as usize;
    let n = A_DIM as i32;
    let s2 = std::f32::consts::SQRT_2;
    for x in 0..n {
        for z in 0..n {
            let mut v = d[at(x, z)];
            for (dx, dz, c) in [(-1, 0, 1.0), (0, -1, 1.0), (-1, -1, s2), (-1, 1, s2)] {
                let (nx, nz) = (x + dx, z + dz);
                if (0..n).contains(&nx) && (0..n).contains(&nz) {
                    v = v.min(d[at(nx, nz)] + c);
                }
            }
            d[at(x, z)] = v;
        }
    }
    for x in (0..n).rev() {
        for z in (0..n).rev() {
            let mut v = d[at(x, z)];
            for (dx, dz, c) in [(1, 0, 1.0), (0, 1, 1.0), (1, 1, s2), (1, -1, s2)] {
                let (nx, nz) = (x + dx, z + dz);
                if (0..n).contains(&nx) && (0..n).contains(&nz) {
                    v = v.min(d[at(nx, nz)] + c);
                }
            }
            d[at(x, z)] = v;
        }
    }
    d.into_iter().map(|v| if v >= INF { f32::MAX } else { v * CELL }).collect()
}

/// Heavier ground texture per cell (`[cx*256+cz]`): the detail texture where its weight (255 - alpha, averaged over the corners) is the larger.
fn ground_textures(m: &Mcl) -> Vec<u8> {
    let ex = extract_layers(m);
    let l = &ex.layers;
    let mut out = vec![0u8; A_DIM * A_DIM];
    for cx in 0..A_DIM {
        for cz in 0..A_DIM {
            let c = cx * A_DIM + cz;
            let a = [(cx, cz), (cx + 1, cz), (cx, cz + 1), (cx + 1, cz + 1)].iter().map(|&(x, z)| l.alpha[x * H_DIM + z] as u32).sum::<u32>() / 4;
            out[c] = if l.tile1[c] != 0 && (a < 128 || l.tile2[c] == 0) { l.tile1[c] } else { l.tile2[c] };
        }
    }
    out
}

impl Env {
    pub fn new(m: &Mcl, masks: &Masks) -> Env {
        Env::with_surface(m, Surface::of(m), masks)
    }

    /// With a surface the caller already has.
    pub fn with_surface(m: &Mcl, surface: Surface, masks: &Masks) -> Env {
        let water = if masks.water == WaterMask::Any { Vec::new() } else { Water::of(m).union_rects() };
        Env { surface, water, walk_dist: masks.path_dist.map(|_| walk_distance(m)), ground_tex: masks.texture.as_ref().map(|_| ground_textures(m)) }
    }

    fn under_water(&self, x: f32, z: f32, ground: f32) -> bool {
        self.water.iter().any(|r| x >= r[0] && x <= r[2] && z >= r[1] && z <= r[3] && ground < r[4])
    }
}

// ---- result ----------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    OutOfMap,
    Clump,
    Walkable,
    Blocked,
    PathDistance,
    Texture,
    Slope,
    Height,
    Water,
    Stepable,
    Npc,
    Warp,
    Spacing,
}

impl Reject {
    pub const ALL: [Reject; 13] = [Reject::OutOfMap, Reject::Clump, Reject::Walkable, Reject::Blocked, Reject::PathDistance, Reject::Texture, Reject::Slope, Reject::Height, Reject::Water, Reject::Stepable, Reject::Npc, Reject::Warp, Reject::Spacing];
    pub fn name(self) -> &'static str {
        match self {
            Reject::OutOfMap => "outside_map",
            Reject::Clump => "between_clumps",
            Reject::Walkable => "walkable_cell",
            Reject::Blocked => "blocked_cell",
            Reject::PathDistance => "path_distance",
            Reject::Texture => "ground_texture",
            Reject::Slope => "slope",
            Reject::Height => "height",
            Reject::Water => "water",
            Reject::Stepable => "under_floor",
            Reject::Npc => "near_npc",
            Reject::Warp => "near_warp",
            Reject::Spacing => "spacing",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// Index into the palette.
    pub item: usize,
    pub model: String,
    pub bounds: (V3, V3),
    /// x, Y relative to the step layer, z.
    pub pos: V3,
    pub rot: [f32; 4],
    pub scale: V3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RejectedSpot {
    pub pos: [f32; 2],
    pub reason: Reject,
}

#[derive(Clone, Debug, Default)]
pub struct ScatterPlan {
    pub placements: Vec<Placement>,
    /// Region area, square world units.
    pub area: f32,
    /// `density * area`.
    pub target: f32,
    /// Palette-model objects already inside the region.
    pub existing: usize,
    /// Objects asked for (`target - existing`, rounded at random with the seed).
    pub wanted: usize,
    pub attempts: usize,
    pub rejected: Vec<(Reject, usize)>,
    /// A few example spots per reason.
    pub spots: Vec<RejectedSpot>,
}

impl ScatterPlan {
    pub fn summary(&self) -> String {
        let mut s = format!("{} placed of {} wanted (target {:.1} over {:.0} cells, {} already there)", self.placements.len(), self.wanted, self.target, self.area / (CELL * CELL), self.existing);
        let rej: Vec<String> = self.rejected.iter().filter(|r| r.1 > 0).map(|r| format!("{} {}", r.0.name(), r.1)).collect();
        if !rej.is_empty() {
            s += &format!("; rejected spots: {}", rej.join(", "));
        }
        s
    }
}

// ---- random numbers and quaternions ---------------------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Rng {
        let mut r = Rng(seed ^ 0x9E37_79B9_7F4A_7C15);
        r.next();
        r
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    fn f(&mut self) -> f32 {
        (self.next() >> 40) as f32 / (1u64 << 24) as f32
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f()
    }
}

fn hash3(seed: u64, a: i32, b: i32) -> u64 {
    let mut z = seed ^ (a as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (b as u32 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn qmul(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    [
        a[3] * b[0] + a[0] * b[3] + a[1] * b[2] - a[2] * b[1],
        a[3] * b[1] - a[0] * b[2] + a[1] * b[3] + a[2] * b[0],
        a[3] * b[2] + a[0] * b[1] - a[1] * b[0] + a[2] * b[3],
        a[3] * b[3] - a[0] * b[0] - a[1] * b[1] - a[2] * b[2],
    ]
}

/// Rotation about Y by `yaw` degrees, tilted from up toward the unit normal `n`, by at most `max_deg`.
fn orientation(yaw: f32, n: V3, max_deg: f32) -> [f32; 4] {
    let h = (yaw as f64).to_radians() / 2.0;
    let q_yaw = [0.0, h.sin(), 0.0, h.cos()];
    let (axis, s) = ([n[2] as f64, 0.0, -(n[0] as f64)], (n[0] as f64).hypot(n[2] as f64));
    let q = if max_deg <= 0.0 || s < 1e-9 {
        q_yaw
    } else {
        let theta = s.atan2(n[1] as f64).min((max_deg as f64).to_radians());
        let half = theta / 2.0;
        let k = half.sin() / s;
        qmul([axis[0] * k, 0.0, axis[2] * k, half.cos()], q_yaw)
    };
    let l = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    [(q[0] / l) as f32, (q[1] / l) as f32, (q[2] / l) as f32, (q[3] / l) as f32]
}

/// Lowest Y (relative to the origin) of the rotated, scaled bounds box.
fn bottom(b: &(V3, V3), rot: [f32; 4], scale: V3) -> f32 {
    let mut low = f32::MAX;
    for k in 0..8 {
        let v = [
            if k & 1 == 0 { b.0[0] } else { b.1[0] } * scale[0],
            if k & 2 == 0 { b.0[1] } else { b.1[1] } * scale[1],
            if k & 4 == 0 { b.0[2] } else { b.1[2] } * scale[2],
        ];
        low = low.min(rotate_vec(rot, v)[1]);
    }
    low
}

// ---- models in the table -------------------------------------------------------------------------------------------------

fn norm(s: &str) -> String {
    s.replace('/', "\\").to_lowercase()
}

/// Table index of `model` (case, slash style and an optional leading `Object\` folder are ignored).
pub fn find_model(m: &Mcl, model: &str) -> Option<i32> {
    let want = norm(model);
    let with_prefix = format!("object\\{}", want);
    m.stuffs.iter().position(|s| {
        let n = norm(&decode_cp949(&s.name));
        n == want || n == with_prefix
    }).map(|i| i as i32)
}

fn item_bounds(m: &Mcl, it: &PaletteItem) -> Result<(V3, V3)> {
    if let Some(b) = it.bounds {
        return Ok(b);
    }
    find_model(m, &it.model).and_then(|i| m.stuffs.get(i as usize)).map(|s| (s.vmin, s.vmax)).ok_or_else(|| Error::new(format!("model '{}' is not in the map's table and no bounds were given", it.model)))
}

// ---- spatial grid ------------------------------------------------------------------------------------------------------

struct Grid {
    cell: f32,
    map: HashMap<(i32, i32), Vec<[f32; 3]>>,
}

impl Grid {
    fn new(cell: f32) -> Grid {
        Grid { cell: cell.max(1.0), map: HashMap::new() }
    }
    fn key(&self, x: f32, z: f32) -> (i32, i32) {
        ((x / self.cell).floor() as i32, (z / self.cell).floor() as i32)
    }
    fn add(&mut self, x: f32, z: f32, spacing: f32) {
        let k = self.key(x, z);
        self.map.entry(k).or_default().push([x, z, spacing]);
    }
    /// Is any stored point nearer than `max(spacing, its own spacing)`? Reach is one grid cell: `cell` >= every spacing.
    fn blocked(&self, x: f32, z: f32, spacing: f32) -> bool {
        let (kx, kz) = self.key(x, z);
        for i in kx - 1..=kx + 1 {
            for j in kz - 1..=kz + 1 {
                if let Some(v) = self.map.get(&(i, j)) {
                    for p in v {
                        let need = spacing.max(p[2]);
                        let (dx, dz) = (p[0] - x, p[1] - z);
                        if dx * dx + dz * dz < need * need {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
}

fn clump_accept(c: &Cluster, x: f32, z: f32, rng: &mut Rng) -> bool {
    let (ci, cj) = ((x / c.spacing).floor() as i32, (z / c.spacing).floor() as i32);
    let two_s2 = 2.0 * c.radius * c.radius;
    let mut p = 0.0f32;
    for di in -1..=1 {
        for dj in -1..=1 {
            let (gi, gj) = (ci + di, cj + dj);
            let h = hash3(c.seed, gi, gj);
            // 3 in 4 grid cells hold a clump centre, so the clumps are irregular
            if h & 3 == 0 {
                continue;
            }
            let (ux, uz) = (((h >> 8) & 0xFFFF) as f32 / 65536.0, ((h >> 24) & 0xFFFF) as f32 / 65536.0);
            let (cx, cz) = ((gi as f32 + ux) * c.spacing, (gj as f32 + uz) * c.spacing);
            let d2 = (cx - x) * (cx - x) + (cz - z) * (cz - z);
            p = p.max((-d2 / two_s2).exp());
        }
    }
    rng.f() < p
}

// ---- planner -------------------------------------------------------------------------------------------------------------

fn dist_to_rect(x: f32, z: f32, r: [i32; 4]) -> f32 {
    let (x0, x1) = (r[0].min(r[2]) as f32, r[0].max(r[2]) as f32);
    let (z0, z1) = (r[1].min(r[3]) as f32, r[1].max(r[3]) as f32);
    let (dx, dz) = ((x0 - x).max(x - x1).max(0.0), (z0 - z).max(z - z1).max(0.0));
    dx.hypot(dz)
}

/// Plans the scatter on a map without changing it.
pub fn plan(m: &Mcl, s: &Scatter) -> Result<ScatterPlan> {
    plan_with(m, &Env::new(m, &s.masks), s)
}

/// `plan` with a prepared environment (must have been built for masks that include the ones `s` uses).
pub fn plan_with(m: &Mcl, env: &Env, s: &Scatter) -> Result<ScatterPlan> {
    s.validate()?;
    let mk = &s.masks;
    if (mk.path_dist.is_some() && env.walk_dist.is_none()) || (mk.texture.is_some() && env.ground_tex.is_none()) {
        return Err(Error::new("environment was built without the data the masks need"));
    }
    let bounds: Vec<(V3, V3)> = s.palette.iter().map(|it| item_bounds(m, it)).collect::<Result<_>>()?;
    let area = Area::new(&s.region)?;
    let mut rng = Rng::new(s.seed);
    let stuff_ids: Vec<Option<i32>> = s.palette.iter().map(|it| find_model(m, &it.model)).collect();
    let max_sp = s.palette.iter().map(|i| i.spacing).fold(0.0f32, f32::max);

    let mut existing = 0usize;
    for e in &m.entities {
        if !s.additive && stuff_ids.contains(&Some(e.stuff)) && area.inside(e.pos[0], e.pos[2]) {
            existing += 1;
        }
    }
    let units = area.units();
    let target = s.density * units / DENSITY_AREA;
    let missing = (target - existing as f32).max(0.0);
    let wanted = missing.floor() as usize + usize::from(rng.f() < missing.fract());

    let mut plan = ScatterPlan { area: units, target, existing, wanted, rejected: Reject::ALL.iter().map(|r| (*r, 0)).collect(), ..Default::default() };
    if wanted == 0 || area.count == 0 {
        return Ok(plan);
    }

    let mut grid = Grid::new(max_sp);
    let pad = max_sp;
    for e in &m.entities {
        if e.pos[0] >= area.x0 - pad && e.pos[0] <= area.x1 + pad && e.pos[2] >= area.z0 - pad && e.pos[2] <= area.z1 + pad {
            grid.add(e.pos[0], e.pos[2], 0.0);
        }
    }
    let samples: Vec<u32> = (0..area.mask.len() as u32).filter(|&i| area.mask[i as usize]).collect();
    let total_w: f32 = s.palette.iter().map(|i| i.weight).sum();
    let tries = if s.cluster.is_some() { TRIES_CLUSTER } else { TRIES };
    let sf = &env.surface;
    let mut spot_counts = [0usize; 13];

    let mut reject = |plan: &mut ScatterPlan, r: Reject, x: f32, z: f32| {
        let k = Reject::ALL.iter().position(|a| *a == r).unwrap();
        plan.rejected[k].1 += 1;
        if spot_counts[k] < MAX_SPOTS_PER_REASON {
            spot_counts[k] += 1;
            plan.spots.push(RejectedSpot { pos: [x, z], reason: r });
        }
    };

    for _ in 0..wanted {
        let mut pick = rng.f() * total_w;
        let mut item = s.palette.len() - 1;
        for (i, it) in s.palette.iter().enumerate() {
            if pick < it.weight {
                item = i;
                break;
            }
            pick -= it.weight;
        }
        let it = &s.palette[item];
        for _ in 0..tries {
            plan.attempts += 1;
            let k = samples[(rng.next() % samples.len() as u64) as usize] as usize;
            let (i, j) = (k / area.h, k % area.h);
            let x = area.x0 + (i as f32 + rng.f()) * area.step;
            let z = area.z0 + (j as f32 + rng.f()) * area.step;
            if x < 0.0 || z < 0.0 || x >= WORLD || z >= WORLD {
                reject(&mut plan, Reject::OutOfMap, x, z);
                continue;
            }
            if !area.inside(x, z) {
                // jitter left the region (exact edge): not counted, just another try
                continue;
            }
            if let Some(c) = &s.cluster {
                if !clump_accept(c, x, z, &mut rng) {
                    reject(&mut plan, Reject::Clump, x, z);
                    continue;
                }
            }
            let (cx, cz) = ((x / CELL) as usize, (z / CELL) as usize);
            let blocked = m.aget(cx, cz) & ATTR_BLOCKED != 0;
            if mk.skip_walkable && !blocked {
                reject(&mut plan, Reject::Walkable, x, z);
                continue;
            }
            if mk.skip_blocked && blocked {
                reject(&mut plan, Reject::Blocked, x, z);
                continue;
            }
            if let (Some([lo, hi]), Some(d)) = (mk.path_dist, &env.walk_dist) {
                let v = d[cx * A_DIM + cz];
                if v < lo || v > hi {
                    reject(&mut plan, Reject::PathDistance, x, z);
                    continue;
                }
            }
            if let (Some(t), Some(g)) = (&mk.texture, &env.ground_tex) {
                if t.textures.contains(&(g[cx * A_DIM + cz] as u32)) != t.only {
                    reject(&mut plan, Reject::Texture, x, z);
                    continue;
                }
            }
            let ground = sf.height(x, z);
            let n = terrain_normal(sf, x, z);
            if let Some([lo, hi]) = mk.slope {
                let a = (n[1] as f64).clamp(-1.0, 1.0).acos().to_degrees() as f32;
                if a < lo || a > hi {
                    reject(&mut plan, Reject::Slope, x, z);
                    continue;
                }
            }
            if let Some([lo, hi]) = mk.height {
                if ground < lo || ground > hi {
                    reject(&mut plan, Reject::Height, x, z);
                    continue;
                }
            }
            if mk.water != WaterMask::Any && env.under_water(x, z, ground) != (mk.water == WaterMask::OnlyUnder) {
                reject(&mut plan, Reject::Water, x, z);
                continue;
            }
            let step = client_height(m, x, z) - ground;
            if mk.skip_stepable && step > 30.0 {
                reject(&mut plan, Reject::Stepable, x, z);
                continue;
            }
            if mk.npc_clearance > 0.0 && m.npcs.iter().any(|n| (n.pos[0] - x).hypot(n.pos[2] - z) < mk.npc_clearance) {
                reject(&mut plan, Reject::Npc, x, z);
                continue;
            }
            if mk.warp_clearance > 0.0 && m.warps.iter().any(|w| dist_to_rect(x, z, w.rect) < mk.warp_clearance) {
                reject(&mut plan, Reject::Warp, x, z);
                continue;
            }
            if grid.blocked(x, z, it.spacing) {
                reject(&mut plan, Reject::Spacing, x, z);
                continue;
            }
            let yaw = match it.yaw {
                YawMode::Random => rng.range(0.0, 360.0),
                YawMode::Fixed(d) => d,
                YawMode::Range(a, b) => rng.range(a.min(b), a.max(b)),
            };
            let sc = if it.scale[1] > it.scale[0] { rng.range(it.scale[0], it.scale[1]) } else { it.scale[0] };
            let scale = [sc; 3];
            let rot = orientation(yaw, n, it.max_tilt);
            let base = match it.snap {
                Snap::Origin => 0.0,
                Snap::Bottom => -bottom(&bounds[item], rot, scale),
            };
            let y = base + it.y_offset - step;
            grid.add(x, z, it.spacing);
            plan.placements.push(Placement { item, model: it.model.clone(), bounds: bounds[item], pos: [x, y, z], rot, scale });
            break;
        }
    }
    Ok(plan)
}

/// Ids of the entities whose origin lies in the region; `models` limits it to those models (None = every object).
pub fn erase_ids(m: &Mcl, region: &Region, models: Option<&[String]>) -> Result<Vec<usize>> {
    let area = Area::new(region)?;
    let set: Option<Vec<i32>> = models.map(|ms| ms.iter().filter_map(|n| find_model(m, n)).collect());
    Ok(m.entities.iter().enumerate().filter(|(_, e)| set.as_ref().map_or(true, |s| s.contains(&e.stuff)) && area.inside(e.pos[0], e.pos[2])).map(|(i, _)| i).collect())
}

// ---- editor ----------------------------------------------------------------------------------------------------------------

impl Editor {
    /// Fills in the bounds of palette models that are not in the table yet from the `.EBM` files of the data folder.
    pub fn scatter_resolve(&self, s: &mut Scatter) {
        for it in &mut s.palette {
            if it.bounds.is_none() && find_model(&self.mcl, &it.model).is_none() {
                if let Some((_, lo, hi)) = self.ebm_bounds(&it.model) {
                    it.bounds = Some((lo, hi));
                }
            }
        }
    }

    /// Plans and applies the scatter; one undo step (or part of the open stroke). Needs the plan to be built on this map.
    pub fn scatter(&mut self, s: &Scatter) -> Result<(ScatterPlan, Report)> {
        let env = Env::new(&self.mcl, &s.masks);
        self.scatter_with(&env, s)
    }

    /// `scatter` with a prepared environment (a stroke builds it once).
    pub fn scatter_with(&mut self, env: &Env, s: &Scatter) -> Result<(ScatterPlan, Report)> {
        let mut s = s.clone();
        self.scatter_resolve(&mut s);
        let plan = plan_with(&self.mcl, env, &s)?;
        let r = self.apply_placements(&plan.placements)?;
        Ok((plan, r))
    }

    /// Adds the placements as one undo step; model table entries are created for new models (once each).
    pub fn apply_placements(&mut self, ps: &[Placement]) -> Result<Report> {
        if ps.is_empty() {
            return Ok(Report { summary: "scatter: nothing placed".into(), changed: 0 });
        }
        let mut idx: HashMap<String, i32> = HashMap::new();
        let mut new_stuffs: Vec<(String, Stuff)> = Vec::new();
        for p in ps {
            if idx.contains_key(&p.model) || new_stuffs.iter().any(|n| n.0 == p.model) {
                continue;
            }
            match self.find_stuff(&p.model) {
                Some(i) => {
                    idx.insert(p.model.clone(), i);
                }
                None => {
                    let st = self.new_stuff_for(&p.model, Some(p.bounds))?.expect("model is not in the table");
                    new_stuffs.push((p.model.clone(), st));
                }
            }
        }
        self.begin_pub();
        for (name, st) in new_stuffs {
            self.mcl.stuffs.push(st);
            idx.insert(name, self.mcl.stuffs.len() as i32 - 1);
        }
        let flag = if self.mcl.header.version >= V_ENTITY_EX { Some(0) } else { None };
        self.mcl.entities.reserve(ps.len());
        for p in ps {
            self.mcl.entities.push(Placed { pos: p.pos, rot: p.rot, scale: p.scale, stuff: idx[&p.model], flag });
        }
        Ok(Report { summary: format!("scatter: {} objects placed; {} entities", ps.len(), self.mcl.entities.len()), changed: ps.len() })
    }

    /// Removes the objects whose origin is in the region (only `models` when given); one undo step.
    pub fn scatter_erase(&mut self, region: &Region, models: Option<&[String]>) -> Result<Report> {
        let ids = erase_ids(&self.mcl, region, models)?;
        self.remove_entities(&ids)
    }
}
