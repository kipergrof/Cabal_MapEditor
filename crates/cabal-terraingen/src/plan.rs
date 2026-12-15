//! The layout the terrain has to serve: region, open areas, paths, points to connect, areas to keep.
//! Coordinates are cells (floats; cell (cx, cz) spans cx..cx+1), heights world units.
use crate::grid::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    Circle { cx: f32, cz: f32, r: f32 },
    /// Inclusive cell rectangle.
    Rect { x0: i32, z0: i32, x1: i32, z1: i32 },
    Polygon { points: Vec<[f32; 2]> },
}

impl Shape {
    /// Signed distance (cells) from point (x, z) to the shape outline, negative inside.
    pub fn sdf(&self, x: f32, z: f32) -> f32 {
        match self {
            Shape::Circle { cx, cz, r } => ((x - cx).powi(2) + (z - cz).powi(2)).sqrt() - r,
            Shape::Rect { x0, z0, x1, z1 } => {
                let (cx, cz) = ((*x0 as f32 + *x1 as f32 + 1.0) * 0.5, (*z0 as f32 + *z1 as f32 + 1.0) * 0.5);
                let (hx, hz) = ((*x1 - *x0 + 1) as f32 * 0.5, (*z1 - *z0 + 1) as f32 * 0.5);
                let (dx, dz) = ((x - cx).abs() - hx, (z - cz).abs() - hz);
                let out = (dx.max(0.0).powi(2) + dz.max(0.0).powi(2)).sqrt();
                out + dx.max(dz).min(0.0)
            }
            Shape::Polygon { points } => {
                if points.len() < 3 {
                    return f32::MAX;
                }
                let mut d = f32::MAX;
                let mut inside = false;
                let n = points.len();
                for i in 0..n {
                    let (a, b) = (points[i], points[(i + 1) % n]);
                    d = d.min(seg_dist([x, z], a, b).0);
                    if (a[1] > z) != (b[1] > z) && x < (b[0] - a[0]) * (z - a[1]) / (b[1] - a[1]) + a[0] {
                        inside = !inside;
                    }
                }
                if inside { -d } else { d }
            }
        }
    }

    pub fn contains_cell(&self, cx: usize, cz: usize) -> bool {
        self.sdf(cx as f32 + 0.5, cz as f32 + 0.5) <= 0.0
    }

    /// A cell inside the shape (its centre cell), for connectivity checks.
    pub fn anchor(&self) -> (f32, f32) {
        match self {
            Shape::Circle { cx, cz, .. } => (*cx, *cz),
            Shape::Rect { x0, z0, x1, z1 } => ((*x0 + *x1) as f32 * 0.5 + 0.5, (*z0 + *z1) as f32 * 0.5 + 0.5),
            Shape::Polygon { points } => {
                let n = points.len().max(1) as f32;
                let c = (points.iter().map(|p| p[0]).sum::<f32>() / n, points.iter().map(|p| p[1]).sum::<f32>() / n);
                if self.sdf(c.0, c.1) <= 0.0 {
                    return c;
                }
                // concave polygon: nearest inside cell centre to the centroid
                let mut best = (f32::MAX, c);
                for x in 0..C {
                    for z in 0..C {
                        let p = (x as f32 + 0.5, z as f32 + 0.5);
                        if self.sdf(p.0, p.1) <= 0.0 {
                            let d = (p.0 - c.0).powi(2) + (p.1 - c.1).powi(2);
                            if d < best.0 {
                                best = (d, p);
                            }
                        }
                    }
                }
                best.1
            }
        }
    }

    fn valid(&self) -> Result<(), String> {
        let ok = match self {
            Shape::Circle { cx, cz, r } => cx.is_finite() && cz.is_finite() && *r > 0.0 && r.is_finite(),
            Shape::Rect { x0, z0, x1, z1 } => x0 <= x1 && z0 <= z1,
            Shape::Polygon { points } => points.len() >= 3 && points.iter().all(|p| p[0].is_finite() && p[1].is_finite()),
        };
        if ok { Ok(()) } else { Err(format!("invalid shape {self:?}")) }
    }
}

/// Distance from `p` to segment a-b and the parameter t (0..1) of the nearest point.
pub fn seg_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> (f32, f32) {
    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dz * dz;
    let t = if l2 > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dz) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (qx, qz) = (a[0] + dx * t, a[1] + dz * t);
    (((p[0] - qx).powi(2) + (p[1] - qz).powi(2)).sqrt(), t)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Region {
    Whole,
    Rect { x0: i32, z0: i32, x1: i32, z1: i32 },
    /// Union of shapes and/or explicit cells (`cx*256+cz`).
    Mask {
        #[serde(default)]
        shapes: Vec<Shape>,
        #[serde(default)]
        cells: Vec<u32>,
    },
}

impl Default for Region {
    fn default() -> Self {
        Region::Whole
    }
}

impl Region {
    pub fn cells(&self) -> Vec<bool> {
        let mut m = vec![false; C * C];
        match self {
            Region::Whole => m.iter_mut().for_each(|v| *v = true),
            Region::Rect { x0, z0, x1, z1 } => {
                for cx in (*x0).max(0)..=(*x1).min(255) {
                    for cz in (*z0).max(0)..=(*z1).min(255) {
                        m[ci(cx as usize, cz as usize)] = true;
                    }
                }
            }
            Region::Mask { shapes, cells } => {
                for s in shapes {
                    for cx in 0..C {
                        for cz in 0..C {
                            if s.contains_cell(cx, cz) {
                                m[ci(cx, cz)] = true;
                            }
                        }
                    }
                }
                for &c in cells {
                    if (c as usize) < C * C {
                        m[c as usize] = true;
                    }
                }
            }
        }
        m
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenArea {
    pub shape: Shape,
    /// Target floor height (units); `None` = follow the generated ground, only made gentle.
    #[serde(default)]
    pub height: Option<f32>,
    #[serde(default)]
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathSpec {
    /// Polyline (cells), at least two points.
    pub points: Vec<[f32; 2]>,
    /// Walkable width (cells); `None` = `walk.path_width` from the settings.
    #[serde(default)]
    pub width: Option<f32>,
}

/// A raised, always blocked wall of ground along a polyline: the thin ridges that split the regions of real maps.
/// A path crossing it cuts a passage.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RidgeSpec {
    /// Polyline (cells), at least two points.
    pub points: Vec<[f32; 2]>,
    /// Blocked core width (cells); `None` = 6. The flanks add about the same on each side.
    #[serde(default)]
    pub width: Option<f32>,
    /// Crest height above the ground (units); `None` = 500.
    #[serde(default)]
    pub height: Option<f32>,
}

impl RidgeSpec {
    pub fn width(&self) -> f32 {
        self.width.unwrap_or(6.0)
    }
    pub fn height(&self) -> f32 {
        self.height.unwrap_or(500.0)
    }
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Plan {
    pub region: Region,
    pub open_areas: Vec<OpenArea>,
    pub paths: Vec<PathSpec>,
    pub ridges: Vec<RidgeSpec>,
    /// Points (cells) that must all be reachable from each other: warps, spawns, gates.
    pub connect: Vec<[f32; 2]>,
    /// Areas left exactly as they are (heights, walkability, textures).
    pub keep: Vec<Shape>,
}

impl Plan {
    pub fn from_json(v: &serde_json::Value) -> Result<Plan, String> {
        let p: Plan = serde_json::from_value(v.clone()).map_err(|e| format!("plan: {e}"))?;
        p.validate()?;
        Ok(p)
    }

    pub fn validate(&self) -> Result<(), String> {
        if let Region::Rect { x0, z0, x1, z1 } = self.region {
            if x0 > x1 || z0 > z1 || x1 < 0 || z1 < 0 || x0 > 255 || z0 > 255 {
                return Err(format!("region rect {x0},{z0},{x1},{z1} is empty or outside the map"));
            }
        }
        if let Region::Mask { shapes, .. } = &self.region {
            shapes.iter().try_for_each(Shape::valid)?;
        }
        for a in &self.open_areas {
            a.shape.valid()?;
            if a.height.is_some_and(|h| !h.is_finite()) {
                return Err("open area height must be finite".into());
            }
        }
        for p in &self.paths {
            if p.points.len() < 2 || p.points.iter().any(|q| !q[0].is_finite() || !q[1].is_finite()) {
                return Err("a path needs at least two finite points".into());
            }
            if p.width.is_some_and(|w| !(1.0..=64.0).contains(&w)) {
                return Err("path width must be 1..64 cells".into());
            }
        }
        for r in &self.ridges {
            if r.points.len() < 2 || r.points.iter().any(|q| !q[0].is_finite() || !q[1].is_finite()) {
                return Err("a ridge needs at least two finite points".into());
            }
            if !(2.0..=40.0).contains(&r.width()) || !(50.0..=4000.0).contains(&r.height()) {
                return Err("ridge width must be 2..40 cells and height 50..4000 units".into());
            }
        }
        self.keep.iter().try_for_each(Shape::valid)?;
        if self.connect.iter().any(|q| !q[0].is_finite() || !q[1].is_finite()) {
            return Err("connect points must be finite".into());
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.open_areas.is_empty() && self.paths.is_empty() && self.connect.is_empty() && self.ridges.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_and_region() {
        let r = Shape::Rect { x0: 10, z0: 10, x1: 19, z1: 19 };
        assert!(r.contains_cell(10, 10) && r.contains_cell(19, 19) && !r.contains_cell(20, 15));
        assert!((r.sdf(25.0, 15.0) - 5.0).abs() < 1e-4);
        let c = Shape::Circle { cx: 50.0, cz: 50.0, r: 5.0 };
        assert!(c.contains_cell(50, 50) && !c.contains_cell(56, 50));
        let p = Shape::Polygon { points: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]] };
        assert!(p.sdf(5.0, 5.0) < 0.0 && p.sdf(12.0, 5.0) > 0.0);
        let m = Region::Rect { x0: 0, z0: 0, x1: 9, z1: 4 }.cells();
        assert_eq!(m.iter().filter(|&&b| b).count(), 50);
        let j = serde_json::json!({"region": {"rect": {"x0": 1, "z0": 2, "x1": 30, "z1": 40}}, "open_areas": [{"shape": {"circle": {"cx": 10, "cz": 10, "r": 4}}}], "paths": [{"points": [[1, 1], [5, 5]]}]});
        let plan = Plan::from_json(&j).unwrap();
        assert_eq!(plan.open_areas.len(), 1);
        assert!(Plan::from_json(&serde_json::json!({"paths": [{"points": [[1, 1]]}]})).is_err());
    }
}
