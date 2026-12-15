//! Presets. Ranges come from `cabal-map terrain-gen --survey` over the original maps of the matching style
//! (docs/terrain-gen.md, "Presets"): rim width = edge-to-first-walkable p10..p90, rim height = blocked relief over the
//! walkable median p90..p99, floor spread = walkable height p95 - p5, relief scale = height autocorrelation length,
//! walk limits = walkable rise p90 (paths) and p99 (max). Feature counts are tuned until a survey of generated maps
//! lands in the measured landform shares.
use crate::settings::*;

pub const NAMES: [&str; 4] = ["snowy-valleys", "desert-canyon", "forest-hills", "flat-arena-rim"];

pub fn preset(name: &str) -> Option<Settings> {
    let mut s = Settings {
        preset: name.to_string(),
        base_height: None,
        relief: Relief::default(),
        floors: Floors::default(),
        hills: Hills::default(),
        valleys: Valleys::default(),
        plateaus: Plateaus::default(),
        cliffs: Cliffs::default(),
        rim: Rim::default(),
        ravines: Ravines::default(),
        basins: Basins::default(),
        erosion: Erosion::default(),
        walk: Walk::default(),
        textures: Textures::default(),
        edge_blend: 8.0,
        plan_clearance: 6.0,
        objects: Objects::FollowGround,
        protect_stepables: true,
        shading: true,
    };
    match name {
        // broad glacial valleys at several floor levels between high, rough ridges
        "snowy-valleys" => {
            s.relief = Relief { amplitude: Range::new(60.0, 110.0), scale: Range::new(18.0, 27.0), floor_spread: Range::new(600.0, 1100.0), warp: 0.9, massif_share: Range::new(0.42, 0.52), massif_height: Range::new(600.0, 1400.0) };
            s.hills = Hills { count: Range::new(1.0, 2.0), height: Range::new(400.0, 900.0), radius: Range::new(10.0, 18.0) };
            s.floors = Floors { count: Range::new(1.5, 2.5), radius: Range::new(9.0, 18.0), corridor: Range::new(8.0, 14.0), loops: 0.3 };
            s.rim = Rim { width: Range::new(12.0, 40.0), height: Range::new(1000.0, 2100.0), roughness: 0.7, on_region_edge: false };
            s.cliffs = Cliffs { levels: Range::new(0.0, 1.0), height: Range::new(200.0, 350.0) };
            s.walk.max_rise = 85.0;
            s.walk.path_rise = 36.0;
            s.walk.path_width = Range::new(5.0, 8.0);
            s.erosion = Erosion { droplets: 8000, strength: 1.2, thermal_passes: 4, talus: 280.0 };
            s.textures.high_above = 900.0;
        }
        // flat sandy floors cut by terraced mesas and narrow canyons
        "desert-canyon" => {
            s.relief = Relief { amplitude: Range::new(40.0, 80.0), scale: Range::new(11.0, 13.0), floor_spread: Range::new(500.0, 650.0), warp: 1.0, massif_share: Range::new(0.15, 0.25), massif_height: Range::new(400.0, 900.0) };
            s.floors = Floors { count: Range::new(1.5, 2.5), radius: Range::new(12.0, 22.0), corridor: Range::new(10.0, 18.0), loops: 0.4 };
            s.hills = Hills { count: Range::new(0.5, 1.5), height: Range::new(200.0, 400.0), radius: Range::new(6.0, 12.0) };
            s.plateaus = Plateaus { count: Range::new(2.0, 3.5), height: Range::new(350.0, 700.0), radius: Range::new(8.0, 16.0), steps: Range::new(1.0, 3.0) };
            s.ravines = Ravines { count: Range::new(1.0, 2.0), depth: Range::new(300.0, 550.0), width: Range::new(2.0, 4.0) };
            s.cliffs = Cliffs { levels: Range::new(1.0, 2.0), height: Range::new(200.0, 350.0) };
            s.rim = Rim { width: Range::new(11.0, 40.0), height: Range::new(950.0, 1330.0), roughness: 0.45, on_region_edge: false };
            s.walk.max_rise = 95.0;
            s.walk.path_rise = 42.0;
            s.erosion = Erosion { droplets: 3000, strength: 0.7, thermal_passes: 2, talus: 320.0 };
        }
        // many rounded hills on a gently rolling floor
        "forest-hills" => {
            s.relief = Relief { amplitude: Range::new(60.0, 110.0), scale: Range::new(8.0, 17.0), floor_spread: Range::new(400.0, 800.0), warp: 0.8, massif_share: Range::new(0.30, 0.40), massif_height: Range::new(400.0, 1000.0) };
            s.floors = Floors { count: Range::new(2.0, 3.0), radius: Range::new(8.0, 14.0), corridor: Range::new(6.0, 12.0), loops: 0.35 };
            s.hills = Hills { count: Range::new(3.0, 5.0), height: Range::new(300.0, 750.0), radius: Range::new(5.0, 11.0) };
            s.basins = Basins { count: Range::new(0.3, 1.0), depth: Range::new(150.0, 300.0), radius: Range::new(6.0, 10.0) };
            s.rim = Rim { width: Range::new(9.0, 40.0), height: Range::new(750.0, 1750.0), roughness: 0.5, on_region_edge: false };
            s.walk.max_rise = 90.0;
            s.walk.path_rise = 40.0;
            s.erosion = Erosion { droplets: 7000, strength: 1.0, thermal_passes: 4, talus: 260.0 };
        }
        // a level floor walled in by a steep, narrow rim
        "flat-arena-rim" => {
            s.relief = Relief { amplitude: Range::new(0.0, 15.0), scale: Range::new(9.0, 12.0), floor_spread: Range::new(0.0, 40.0), warp: 0.5, massif_share: Range::zero(), massif_height: Range::zero() };
            s.floors = Floors { count: Range::zero(), radius: Range::new(8.0, 12.0), corridor: Range::new(6.0, 10.0), loops: 0.0 };
            s.hills = Hills { count: Range::zero(), height: Range::zero(), radius: Range::new(4.0, 6.0) };
            s.rim = Rim { width: Range::new(3.0, 8.0), height: Range::new(400.0, 900.0), roughness: 0.3, on_region_edge: true };
            s.walk.max_rise = 30.0;
            s.walk.open_rise = 25.0;
            s.walk.path_rise = 20.0;
            s.walk.border = 2;
            s.erosion = Erosion { droplets: 0, strength: 0.0, thermal_passes: 2, talus: 300.0 };
            s.edge_blend = 2.0;
        }
        _ => return None,
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_validate_and_round_trip() {
        for n in NAMES {
            let s = preset(n).unwrap();
            s.validate().unwrap();
            let back = Settings::from_json(&s.to_json()).unwrap();
            assert_eq!(back, s, "{n}");
        }
        assert!(preset("nope").is_none());
        // partial JSON fills the rest from the defaults
        let s = Settings::from_json(&serde_json::json!({"rim": {"height": {"min": 10.0, "max": 20.0}}})).unwrap();
        assert_eq!(s.rim.height, Range::new(10.0, 20.0));
    }
}
