//! Generator settings: one serialisable struct, every quantity with its unit.
//!
//! Units: heights, depths and rises in world units (1 cell = 100 units); lengths, widths and radii in cells; counts per
//! 10,000 cells (a 100 x 100-cell area) so a preset means the same on a small region as on the whole map. A `Range`
//! is sampled per feature from the seed, so learned min/max profiles map onto it directly.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Range {
    pub min: f32,
    pub max: f32,
}

impl Range {
    pub const fn new(min: f32, max: f32) -> Range {
        Range { min, max }
    }
    pub const fn zero() -> Range {
        Range { min: 0.0, max: 0.0 }
    }
    pub fn lerp(&self, t: f32) -> f32 {
        self.min + (self.max - self.min) * t
    }
    pub fn is_zero(&self) -> bool {
        self.min == 0.0 && self.max == 0.0
    }
    pub fn mid(&self) -> f32 {
        (self.min + self.max) * 0.5
    }
    fn check(&self, what: &str, lo: f32, hi: f32) -> Result<(), String> {
        if !(self.min.is_finite() && self.max.is_finite()) || self.min > self.max || self.min < lo || self.max > hi {
            return Err(format!("{what}: range {}..{} must be finite, min <= max, within {lo}..{hi}", self.min, self.max));
        }
        Ok(())
    }
}

/// Large-scale relief: domain-warped fractal noise plus floor levels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Relief {
    /// Peak-to-mean amplitude of the gentle undulation of the floors (units).
    pub amplitude: Range,
    /// Main landform size (cells): wavelength of the noise.
    pub scale: Range,
    /// Height difference between the lowest and highest valley floors (units).
    pub floor_spread: Range,
    /// Domain warp as a share of `scale`, 0..1.5: bends ridges and valleys so they do not look like noise blobs.
    pub warp: f32,
    /// Share of the area (0..0.8) raised into steep mountain massifs: the ground farthest from the floors.
    pub massif_share: Range,
    /// Height of the massifs above the floor (units).
    pub massif_height: Range,
}

/// Network of open floors (clearings joined by winding corridors) that the massifs leave free. Used when the plan
/// has no open areas or paths; with a plan, the plan's own elements are the floors.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Floors {
    /// Clearings per 10,000 cells.
    pub count: Range,
    /// Clearing radius (cells).
    pub radius: Range,
    /// Corridor width (cells).
    pub corridor: Range,
    /// Extra corridors beyond the spanning tree, as a share of the clearings (0..1): loops instead of dead ends.
    pub loops: f32,
}

/// Round hills.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hills {
    /// Hills per 10,000 cells.
    pub count: Range,
    pub height: Range,
    pub radius: Range,
}

/// Wandering valleys with a flat floor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Valleys {
    pub count: Range,
    pub depth: Range,
    /// Full width of the floor plus banks (cells).
    pub width: Range,
}

/// Raised tables with terraced steps (the risers are cliffs).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Plateaus {
    pub count: Range,
    /// Total height of the top above the surroundings.
    pub height: Range,
    pub radius: Range,
    /// Number of steps from the foot to the top (1 = a single table).
    pub steps: Range,
}

/// Cliff lines: sharp height steps along warped contour lines.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cliffs {
    /// Number of cliff contour levels (0 = none).
    pub levels: Range,
    pub height: Range,
}

/// Mountains along the map border (or the region border, see `on_region_edge`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rim {
    /// Band width from the edge (cells).
    pub width: Range,
    /// Crest height above the base (units).
    pub height: Range,
    /// 0 = smooth wall, 1 = broken ridged crest.
    pub roughness: f32,
    /// Also raise a rim along region edges that are not on the map border.
    pub on_region_edge: bool,
}

/// Narrow, deep cuts (always blocked).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ravines {
    pub count: Range,
    pub depth: Range,
    pub width: Range,
}

/// Round depressions with a flat bottom.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Basins {
    pub count: Range,
    pub depth: Range,
    pub radius: Range,
}

/// Erosion-like smoothing after synthesis.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Erosion {
    /// Water droplets per 10,000 cells (hydraulic erosion carves gullies and fills hollows); 0 = off.
    pub droplets: u32,
    /// Material a droplet can carry, relative; 0..4.
    pub strength: f32,
    /// Thermal erosion passes (material slides down where a slope exceeds `talus`).
    pub thermal_passes: u32,
    /// Rise per cell (units) above which thermal erosion moves material.
    pub talus: f32,
}

/// Walkability rules (rise = height range over a cell's four corners, units per 100-unit cell).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Walk {
    /// Steepest walkable cell outside the plan.
    pub max_rise: f32,
    /// Steepest cell inside open areas.
    pub open_rise: f32,
    /// Steepest cell on paths.
    pub path_rise: f32,
    /// Cells at least this steep are cliffs: always blocked.
    pub cliff_rise: f32,
    /// Walkable pockets smaller than this (cells) and not part of the plan are blocked.
    pub min_area: usize,
    /// Blocked ring along the map edge (cells, >= 1).
    pub border: usize,
    /// Width of paths the plan gives without one, and of connecting corridors (cells).
    pub path_width: Range,
}

/// Texture roles; `None` = picked from the map's own texture table by how the map uses it.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TextureRoles {
    pub flat: Option<u8>,
    pub slope: Option<u8>,
    pub cliff: Option<u8>,
    pub path: Option<u8>,
    /// Ground above `high_above` (units over the base); `None` = no separate high texture.
    pub high: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Textures {
    pub enabled: bool,
    pub roles: TextureRoles,
    /// Rise (units) from which ground counts as slope.
    pub slope_rise: f32,
    /// Height above the base (units) from which the `high` texture is used.
    pub high_above: f32,
    /// Width of the blended edge between textures (cells).
    pub blend: f32,
    /// Irregularity of texture edges, 0..1.
    pub edge_noise: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Objects {
    /// Entities and NPCs keep their height above the ground (they move with it).
    FollowGround,
    /// Entities and NPCs keep their absolute world height.
    KeepWorldHeight,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Name of the preset these settings came from (informational).
    pub preset: String,
    /// Base ground level (units); `None` = mean visual height of the region before generation.
    pub base_height: Option<f32>,
    pub relief: Relief,
    pub floors: Floors,
    pub hills: Hills,
    pub valleys: Valleys,
    pub plateaus: Plateaus,
    pub cliffs: Cliffs,
    pub rim: Rim,
    pub ravines: Ravines,
    pub basins: Basins,
    pub erosion: Erosion,
    pub walk: Walk,
    pub textures: Textures,
    /// Soft transition to untouched terrain at region and keep-area edges (cells).
    pub edge_blend: f32,
    /// Distance (cells) around plan elements over which landforms fade out, so terrain serves the layout.
    pub plan_clearance: f32,
    pub objects: Objects,
    /// Keep the ground under stepable objects (houses, bridges) unchanged.
    pub protect_stepables: bool,
    /// Re-light the colour maps with the existing bake (relight mode).
    pub shading: bool,
}

impl Default for Relief {
    fn default() -> Self {
        Relief { amplitude: Range::new(40.0, 90.0), scale: Range::new(12.0, 20.0), floor_spread: Range::new(300.0, 600.0), warp: 0.8, massif_share: Range::new(0.15, 0.25), massif_height: Range::new(600.0, 1200.0) }
    }
}
impl Default for Floors {
    fn default() -> Self {
        Floors { count: Range::new(2.0, 3.0), radius: Range::new(9.0, 15.0), corridor: Range::new(7.0, 12.0), loops: 0.3 }
    }
}
impl Default for Hills {
    fn default() -> Self {
        Hills { count: Range::new(2.0, 4.0), height: Range::new(250.0, 600.0), radius: Range::new(6.0, 14.0) }
    }
}
impl Default for Valleys {
    fn default() -> Self {
        Valleys { count: Range::zero(), depth: Range::new(200.0, 400.0), width: Range::new(10.0, 18.0) }
    }
}
impl Default for Plateaus {
    fn default() -> Self {
        Plateaus { count: Range::zero(), height: Range::new(300.0, 600.0), radius: Range::new(10.0, 20.0), steps: Range::new(1.0, 2.0) }
    }
}
impl Default for Cliffs {
    fn default() -> Self {
        Cliffs { levels: Range::zero(), height: Range::new(200.0, 400.0) }
    }
}
impl Default for Rim {
    fn default() -> Self {
        Rim { width: Range::new(12.0, 30.0), height: Range::new(900.0, 1400.0), roughness: 0.5, on_region_edge: false }
    }
}
impl Default for Ravines {
    fn default() -> Self {
        Ravines { count: Range::zero(), depth: Range::new(300.0, 600.0), width: Range::new(2.0, 4.0) }
    }
}
impl Default for Basins {
    fn default() -> Self {
        Basins { count: Range::zero(), depth: Range::new(150.0, 300.0), radius: Range::new(8.0, 14.0) }
    }
}
impl Default for Erosion {
    fn default() -> Self {
        Erosion { droplets: 6000, strength: 1.0, thermal_passes: 4, talus: 260.0 }
    }
}
impl Default for Walk {
    fn default() -> Self {
        Walk { max_rise: 90.0, open_rise: 50.0, path_rise: 40.0, cliff_rise: 150.0, min_area: 400, border: 2, path_width: Range::new(4.0, 6.0) }
    }
}
impl Default for Textures {
    fn default() -> Self {
        Textures { enabled: true, roles: TextureRoles::default(), slope_rise: 55.0, high_above: 900.0, blend: 2.0, edge_noise: 0.5 }
    }
}
impl Default for Settings {
    fn default() -> Self {
        crate::presets::preset("forest-hills").unwrap()
    }
}

impl Settings {
    pub fn from_json(v: &serde_json::Value) -> Result<Settings, String> {
        let s: Settings = serde_json::from_value(v.clone()).map_err(|e| format!("settings: {e}"))?;
        s.validate()?;
        Ok(s)
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap()
    }

    pub fn validate(&self) -> Result<(), String> {
        const H: f32 = 20000.0;
        let r = &self.relief;
        r.amplitude.check("relief.amplitude", 0.0, H)?;
        r.scale.check("relief.scale", 1.0, 256.0)?;
        r.floor_spread.check("relief.floor_spread", 0.0, H)?;
        r.massif_share.check("relief.massif_share", 0.0, 0.8)?;
        r.massif_height.check("relief.massif_height", 0.0, H)?;
        if !(0.0..=1.5).contains(&r.warp) {
            return Err("relief.warp must be 0..1.5".into());
        }
        for (n, c, a, b) in [
            ("hills", &self.hills.count, &self.hills.height, &self.hills.radius),
            ("plateaus", &self.plateaus.count, &self.plateaus.height, &self.plateaus.radius),
            ("basins", &self.basins.count, &self.basins.depth, &self.basins.radius),
            ("valleys", &self.valleys.count, &self.valleys.depth, &self.valleys.width),
            ("ravines", &self.ravines.count, &self.ravines.depth, &self.ravines.width),
        ] {
            c.check(&format!("{n}.count"), 0.0, 200.0)?;
            a.check(&format!("{n}.height/depth"), 0.0, H)?;
            b.check(&format!("{n}.radius/width"), 0.5, 256.0)?;
        }
        self.floors.count.check("floors.count", 0.0, 50.0)?;
        self.floors.radius.check("floors.radius", 1.0, 128.0)?;
        self.floors.corridor.check("floors.corridor", 1.0, 64.0)?;
        if !(0.0..=1.0).contains(&self.floors.loops) {
            return Err("floors.loops must be 0..1".into());
        }
        self.plateaus.steps.check("plateaus.steps", 1.0, 8.0)?;
        self.cliffs.levels.check("cliffs.levels", 0.0, 8.0)?;
        self.cliffs.height.check("cliffs.height", 0.0, H)?;
        self.rim.width.check("rim.width", 0.0, 128.0)?;
        self.rim.height.check("rim.height", 0.0, H)?;
        if !(0.0..=1.0).contains(&self.rim.roughness) {
            return Err("rim.roughness must be 0..1".into());
        }
        let w = &self.walk;
        if !(w.path_rise > 0.0 && w.path_rise <= w.open_rise.max(w.path_rise) && w.open_rise <= w.max_rise && w.max_rise < w.cliff_rise) {
            return Err("walk: need 0 < path_rise, open_rise <= max_rise < cliff_rise".into());
        }
        if w.border == 0 || w.border > 64 {
            return Err("walk.border must be 1..64 (the map edge must be blocked)".into());
        }
        w.path_width.check("walk.path_width", 1.0, 64.0)?;
        if !(0.0..=4.0).contains(&self.erosion.strength) || self.erosion.droplets > 200_000 || self.erosion.thermal_passes > 64 {
            return Err("erosion: strength 0..4, droplets <= 200000, thermal_passes <= 64".into());
        }
        if !(0.0..=64.0).contains(&self.edge_blend) || !(0.0..=64.0).contains(&self.plan_clearance) {
            return Err("edge_blend and plan_clearance must be 0..64 cells".into());
        }
        if !(0.0..=8.0).contains(&self.textures.blend) || !(0.0..=1.0).contains(&self.textures.edge_noise) {
            return Err("textures: blend 0..8 cells, edge_noise 0..1".into());
        }
        if let Some(b) = self.base_height {
            if !b.is_finite() || b.abs() > H {
                return Err("base_height out of range".into());
            }
        }
        Ok(())
    }
}
