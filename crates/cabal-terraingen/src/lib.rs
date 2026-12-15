//! Deterministic, plan-driven terrain generator for CABAL `.mcl` maps (docs/terrain-gen.md).
//!
//! Input: a seed, a [`Plan`] (region, open areas, paths, points to connect, areas to keep) and [`Settings`] (landform
//! ranges, walk limits, texture rules). Output: a new map with heights (both layers), walkability, ground texture layers
//! and re-lit colour maps, plus a [`Report`]. No GUI, no global state: the same inputs give the same bytes.
pub mod erosion;
pub mod gen;
pub mod grid;
pub mod landform;
pub mod layout;
pub mod noise;
pub mod plan;
pub mod presets;
pub mod settings;
pub mod shade;
pub mod survey;
pub mod textures;
pub mod walkmask;

pub use gen::{Output, Report};
pub use plan::{OpenArea, PathSpec, Plan, Region, Shape};
pub use settings::{Range, Settings};

use cabal_map::mcl::Mcl;

/// Full run: generate, then re-light the changed area when `settings.shading` is on.
pub fn run(src: &Mcl, plan: &Plan, settings: &Settings, seed: u64) -> Result<Output, String> {
    run_with(src, plan, settings, seed, None)
}

/// `run` with a texture statistics map (see `gen::generate_with`).
pub fn run_with(src: &Mcl, plan: &Plan, settings: &Settings, seed: u64, texture_stats: Option<&Mcl>) -> Result<Output, String> {
    let mut out = gen::generate_with(src, plan, settings, seed, texture_stats)?;
    if settings.shading {
        if let Some(r) = gen::grown_rect(&out.report, 2) {
            let t = std::time::Instant::now();
            let note = shade::shade(src, &mut out.mcl, r, &out.weights, seed, texture_stats)?;
            out.report.ms.push(("shading".into(), t.elapsed().as_millis() as u64));
            out.report.total_ms += t.elapsed().as_millis() as u64;
            out.report.notes.push(note);
        }
    }
    Ok(out)
}

/// Deep-merges `overrides` into the JSON of `base` (objects merge key by key, everything else replaces).
pub fn merge_settings(base: &Settings, overrides: &serde_json::Value) -> Result<Settings, String> {
    fn merge(a: &mut serde_json::Value, b: &serde_json::Value) {
        match (a, b) {
            (serde_json::Value::Object(x), serde_json::Value::Object(y)) => {
                for (k, v) in y {
                    merge(x.entry(k.clone()).or_insert(serde_json::Value::Null), v);
                }
            }
            (a, b) => *a = b.clone(),
        }
    }
    let mut j = base.to_json();
    merge(&mut j, overrides);
    Settings::from_json(&j)
}
