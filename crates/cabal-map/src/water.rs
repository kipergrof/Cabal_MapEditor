//! Water of a map. The `.mcl` has no water mesh: the sea is a set of `.ewt` stuff instances (one 1600x1600 tile each, bounds in the
//! stuff table) lying at the header `ReflectLevel`, plus four global parameters in the last 16 bytes (see docs/mcl-format.md).
use crate::edit::{Editor, Report};
use crate::mcl::*;
use crate::{Error, Result};

/// `.ewt` stuff = water tile. `.gls` (glass) shares the reflect plane but is a different object and is not treated as water.
pub fn is_water_stuff(name: &[u8]) -> bool {
    name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(b".ewt")
}

/// Axis-aligned world rectangle of one water tile at height `y`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaterTile {
    pub x0: f32,
    pub z0: f32,
    pub x1: f32,
    pub z1: f32,
    pub y: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Water {
    /// Header `ReflectLevel` (world Y of the water plane).
    pub level: f32,
    /// `0xAARRGGBB` (the original editor's water colour).
    pub argb: u32,
    pub operation: u32,
    pub bump: f32,
    pub speed: f32,
    pub tiles: Vec<WaterTile>,
}

fn qrot(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let t = [2.0 * (q[1] * v[2] - q[2] * v[1]), 2.0 * (q[2] * v[0] - q[0] * v[2]), 2.0 * (q[0] * v[1] - q[1] * v[0])];
    [
        v[0] + q[3] * t[0] + (q[1] * t[2] - q[2] * t[1]),
        v[1] + q[3] * t[1] + (q[2] * t[0] - q[0] * t[2]),
        v[2] + q[3] * t[2] + (q[0] * t[1] - q[1] * t[0]),
    ]
}

impl Water {
    pub fn of(m: &Mcl) -> Water {
        let level = m.header.reflect_level;
        let is_w: Vec<bool> = m.stuffs.iter().map(|s| is_water_stuff(&s.name)).collect();
        let mut tiles = Vec::new();
        for e in m.entities.iter().chain(m.stepables.iter()) {
            let Some(s) = usize::try_from(e.stuff).ok().and_then(|i| m.stuffs.get(i).filter(|_| is_w[i])) else { continue };
            // footprint = stuff bounds x scale, rotated about the origin, translated; Y is relative to the reflect plane
            let (mut x0, mut z0, mut x1, mut z1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
            for cx in [s.vmin[0], s.vmax[0]] {
                for cz in [s.vmin[2], s.vmax[2]] {
                    let p = qrot(e.rot, [cx * e.scale[0], 0.0, cz * e.scale[2]]);
                    x0 = x0.min(e.pos[0] + p[0]);
                    x1 = x1.max(e.pos[0] + p[0]);
                    z0 = z0.min(e.pos[2] + p[2]);
                    z1 = z1.max(e.pos[2] + p[2]);
                }
            }
            if [x0, z0, x1, z1].iter().all(|v| v.is_finite()) && x1 > x0 && z1 > z0 {
                tiles.push(WaterTile { x0, z0, x1, z1, y: level + e.pos[1] });
            }
        }
        Water { level, argb: m.water.1, operation: m.water.0, bump: m.water.2, speed: m.water.3, tiles }
    }

    pub fn is_empty(&self) -> bool {
        self.tiles.is_empty()
    }

    /// Bounding rectangle of all tiles (x0, z0, x1, z1).
    pub fn extent(&self) -> Option<[f32; 4]> {
        let mut it = self.tiles.iter();
        let f = it.next()?;
        Some(it.fold([f.x0, f.z0, f.x1, f.z1], |a, t| [a[0].min(t.x0), a[1].min(t.z0), a[2].max(t.x1), a[3].max(t.z1)]))
    }

    /// Disjoint rectangles covering the union of the tiles, `[x0, z0, x1, z1, y]` (overlapping translucent tiles would blend twice).
    pub fn union_rects(&self) -> Vec<[f32; 5]> {
        let mut ys: Vec<f32> = self.tiles.iter().map(|t| t.y).collect();
        ys.sort_by(f32::total_cmp);
        ys.dedup();
        let mut out = Vec::new();
        for y in ys {
            let ts: Vec<&WaterTile> = self.tiles.iter().filter(|t| t.y == y).collect();
            let mut zs: Vec<f32> = ts.iter().flat_map(|t| [t.z0, t.z1]).collect();
            zs.sort_by(f32::total_cmp);
            zs.dedup();
            for sl in zs.windows(2) {
                let mut iv: Vec<(f32, f32)> = ts.iter().filter(|t| t.z0 <= sl[0] && t.z1 >= sl[1]).map(|t| (t.x0, t.x1)).collect();
                iv.sort_by(|a, b| a.0.total_cmp(&b.0));
                let mut cur: Option<(f32, f32)> = None;
                for (a, b) in iv {
                    match &mut cur {
                        Some(c) if a <= c.1 => c.1 = c.1.max(b),
                        _ => {
                            if let Some(c) = cur.replace((a, b)) {
                                out.push([c.0, sl[0], c.1, sl[1], y]);
                            }
                        }
                    }
                }
                if let Some(c) = cur {
                    out.push([c.0, sl[0], c.1, sl[1], y]);
                }
            }
        }
        out
    }

    /// Viewport colour. The map colour looks like a modulation of a water texture that is not part of the data (many are near
    /// white), so it is multiplied with a sea blue and the alpha is scaled into a readable translucent range.
    pub fn rgba(&self) -> [f32; 4] {
        let c = |sh: u32| ((self.argb >> sh) & 0xFF) as f32 / 255.0;
        [c(16) * 0.45, c(8) * 0.65, c(0) * 0.9, 0.3 + 0.35 * c(24)]
    }

    pub fn summary(&self) -> String {
        match self.extent() {
            None => "none (no water tiles)".into(),
            Some(e) => format!(
                "{} tiles over x {:.0}..{:.0} z {:.0}..{:.0}, level {:.0}, colour 0x{:08x}, op {}, bump {}, speed {}",
                self.tiles.len(), e[0], e[2], e[1], e[3], self.level, self.argb, self.operation, self.bump, self.speed
            ),
        }
    }
}

impl Editor {
    /// Edits the reflect level and/or the water parameters; one undo step, none when nothing changes.
    pub fn set_water(&mut self, level: Option<f32>, argb: Option<u32>, operation: Option<u32>, bump: Option<f32>, speed: Option<f32>) -> Result<Report> {
        for (n, v) in [("level", level), ("bump", bump), ("speed", speed)] {
            if let Some(v) = v {
                if !v.is_finite() || v.abs() > 1.0e6 {
                    return Err(Error::new(format!("water {n} {v} out of range")));
                }
            }
        }
        let mut w = self.mcl.water;
        let mut lv = self.mcl.header.reflect_level;
        let mut n = 0;
        if let Some(v) = level.filter(|v| v.to_bits() != lv.to_bits()) {
            lv = v;
            n += 1;
        }
        if let Some(v) = operation.filter(|v| *v != w.0) {
            w.0 = v;
            n += 1;
        }
        if let Some(v) = argb.filter(|v| *v != w.1) {
            w.1 = v;
            n += 1;
        }
        if let Some(v) = bump.filter(|v| v.to_bits() != w.2.to_bits()) {
            w.2 = v;
            n += 1;
        }
        if let Some(v) = speed.filter(|v| v.to_bits() != w.3.to_bits()) {
            w.3 = v;
            n += 1;
        }
        if n == 0 {
            return Ok(Report { summary: "water unchanged".into(), changed: 0 });
        }
        self.begin_pub();
        self.mcl.header.reflect_level = lv;
        self.mcl.water = w;
        Ok(Report { summary: format!("water: level {:.0}, colour 0x{:08x}, op {}, bump {}, speed {}", lv, w.1, w.0, w.2, w.3), changed: n })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdata::tiny_mcl;

    pub fn water_map() -> Mcl {
        let mut m = tiny_mcl();
        m.stuffs.push(Stuff { name: b"Object\\por\\sea.ewt".to_vec(), vmin: [0.0, -55.0, 0.0], vmax: [1600.0, -45.0, 1600.0] });
        m.stuffs.push(Stuff { name: b"Object\\snow\\glass.gls".to_vec(), vmin: [-500.0, -1.0, -500.0], vmax: [500.0, 1.0, 500.0] });
        let (sea, glass) = (m.stuffs.len() as i32 - 2, m.stuffs.len() as i32 - 1);
        let at = |x: f32, z: f32, st: i32| Placed { pos: [x, 0.0, z], rot: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], stuff: st, flag: None };
        m.entities.push(at(1600.0, 3200.0, sea));
        m.entities.push(at(3200.0, 3200.0, sea));
        m.entities.push(at(5000.0, 5000.0, glass));
        m.header.reflect_level = -50.0;
        m.water = (4, 0xDFCEDDE0, 0.035, 0.7);
        Mcl::parse(&m.to_bytes("world_01.mcl")).unwrap()
    }

    #[test]
    fn tiles_and_extent() {
        let w = Water::of(&water_map());
        assert_eq!(w.tiles.len(), 2, "glass is not water");
        assert_eq!(w.tiles[0], WaterTile { x0: 1600.0, z0: 3200.0, x1: 3200.0, z1: 4800.0, y: -50.0 });
        assert_eq!(w.extent(), Some([1600.0, 3200.0, 4800.0, 4800.0]));
        assert_eq!((w.argb, w.operation), (0xDFCEDDE0, 4));
    }

    #[test]
    fn union_has_no_overlap() {
        let t = |x0, z0, x1, z1| WaterTile { x0, z0, x1, z1, y: 0.0 };
        let w = Water { tiles: vec![t(0.0, 0.0, 10.0, 10.0), t(5.0, 5.0, 15.0, 15.0), t(0.0, 0.0, 10.0, 10.0)], ..Default::default() };
        let r = w.union_rects();
        let area: f32 = r.iter().map(|q| (q[2] - q[0]) * (q[3] - q[1])).sum();
        assert_eq!(area, 100.0 + 100.0 - 25.0);
        for (i, a) in r.iter().enumerate() {
            for b in &r[i + 1..] {
                assert!(a[2] <= b[0] || b[2] <= a[0] || a[3] <= b[1] || b[3] <= a[1], "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn dry_map_has_no_tiles() {
        let w = Water::of(&tiny_mcl());
        assert!(w.is_empty() && w.extent().is_none());
    }

    #[test]
    fn scale_and_yaw_rotate_the_footprint() {
        let mut m = water_map();
        let (sn, cs) = std::f32::consts::FRAC_PI_4.sin_cos();
        m.entities.clear();
        let sea = m.stuffs.iter().position(|s| is_water_stuff(&s.name)).unwrap() as i32;
        // 90 degrees about Y, x2 on X: the 1600x1600 tile, x2 on X: 3200 wide in X, rotated it is 3200 deep in Z (rotated about the origin pos)
        m.entities.push(Placed { pos: [10000.0, 0.0, 10000.0], rot: [0.0, sn, 0.0, cs], scale: [2.0, 1.0, 1.0], stuff: sea, flag: None });
        let t = Water::of(&m).tiles[0];
        assert!(((t.x1 - t.x0) - 1600.0).abs() < 0.1 && ((t.z1 - t.z0) - 3200.0).abs() < 0.1, "{t:?}");
    }

    #[test]
    fn roundtrip_and_edit_with_undo() {
        let m = water_map();
        let b = m.to_bytes("world_01.mcl");
        assert_eq!(Mcl::parse(&b).unwrap().to_bytes("world_01.mcl"), b);
        let mut ed = Editor::new(m);
        assert_eq!(ed.set_water(Some(-50.0), None, None, None, None).unwrap().changed, 0);
        assert_eq!(ed.undo_depth().0, 0, "no-op leaves no undo step");
        let r = ed.set_water(Some(120.0), Some(0xFF102030), Some(8), None, Some(1.5)).unwrap();
        assert_eq!(r.changed, 4);
        assert_eq!(Water::of(&ed.mcl).tiles[0].y, 120.0);
        assert_eq!(ed.mcl.water, (8, 0xFF102030, 0.035, 1.5));
        assert!(ed.diff().other_changed.contains(&"water"));
        ed.undo().unwrap();
        assert_eq!(ed.mcl.header.reflect_level, -50.0);
        assert_eq!(ed.mcl.water, (4, 0xDFCEDDE0, 0.035, 0.7));
        assert!(ed.set_water(Some(f32::NAN), None, None, None, None).is_err());
    }

    #[test]
    fn real_data_water_maps() {
        let Some(d) = crate::testdata::data_dir() else { return crate::testdata::skipped("water maps") };
        let mut with = 0;
        for e in std::fs::read_dir(d.join("Map")).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "mcl")) {
            let m = Mcl::load(e.path()).unwrap();
            let w = Water::of(&m);
            if !w.is_empty() {
                with += 1;
                // sea maps have a non-zero operation and tiles of 1600 x scale at the reflect level
                assert!(w.operation != 0, "{:?}", e.path());
                assert!(w.tiles.iter().all(|t| (200.0..20000.0).contains(&(t.x1 - t.x0)) && (200.0..20000.0).contains(&(t.z1 - t.z0)) && t.y == w.level), "{:?}", e.path());
            }
        }
        assert!(with >= 10, "{with} maps with water");
    }
}
