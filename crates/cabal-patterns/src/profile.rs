//! The per-map profile (versioned JSON) and the full analysis behind it.
use crate::areas::{self, ObjRaster, Window};
use crate::extract::MapData;
use crate::gameplay::{self, SpawnProfile};
use crate::groundtex::{self, GroundProfile};
use crate::objects::{self, ObjectProfile};
use crate::terrain::{self, TerrainGrids, TerrainProfile};
use crate::walknet::{self, WalkGrids, WalkProfile};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bump when any measurement changes: cached profiles of another version are recomputed.
pub const SCHEMA: &str = "cabal-patterns/1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Source {
    pub path: String,
    pub size: u64,
    /// Modification time, seconds since the Unix epoch.
    pub modified: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MapProfile {
    pub schema: String,
    pub map: String,
    pub source: Option<Source>,
    pub terrain: TerrainProfile,
    pub walk: WalkProfile,
    pub ground: GroundProfile,
    pub objects: ObjectProfile,
    /// Present when the server Data folder has spawns for this world.
    pub spawns: Option<SpawnProfile>,
    /// Share of ground cells under water.
    pub water_share: f32,
    /// Model themes, roles and colour schemes (filled by the style analysis, issue #35); free-form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Value>,
    /// Analysis time (ms).
    pub millis: u64,
}

/// Everything computed for one map; the grids feed overlays, areas and search.
pub struct Analysis {
    pub data: MapData,
    pub terrain: TerrainGrids,
    pub walk: WalkGrids,
    pub objs: ObjRaster,
    pub profile: MapProfile,
    pub windows: Vec<Window>,
}

pub fn analyse(data: MapData, source: Option<Source>) -> Analysis {
    let t0 = std::time::Instant::now();
    let t = terrain::grids(&data);
    let w = walknet::grids(&data, &t);
    let o = areas::obj_raster(&data);
    let ground_cells = data.ground.iter().filter(|g| **g).count().max(1) as f32;
    let profile = MapProfile {
        schema: SCHEMA.into(),
        map: data.name.clone(),
        source,
        terrain: terrain::profile(&data, &t),
        walk: walknet::profile(&data, &w),
        ground: groundtex::profile(&data, &t),
        objects: objects::profile(&data, &t, &w),
        spawns: gameplay::profile(&data, &w),
        water_share: crate::grid::round(data.water.iter().filter(|b| **b).count() as f32 / ground_cells, 3),
        style: None,
        millis: 0,
    };
    let windows = areas::windows(&data, &t, &w, &o);
    let mut a = Analysis { data, terrain: t, walk: w, objs: o, profile, windows };
    a.profile.millis = t0.elapsed().as_millis() as u64;
    a
}

/// JSON with f32 noise removed (0.279 instead of 0.27900001406669617).
pub fn clean_json<T: Serialize>(v: &T) -> Value {
    fn fix(v: &mut Value) {
        match v {
            Value::Number(n) if n.is_f64() => {
                let f = n.as_f64().unwrap() as f32;
                if let Ok(x) = format!("{}", f).parse::<f64>() {
                    if let Some(m) = serde_json::Number::from_f64(x) {
                        *n = m;
                    }
                }
            }
            Value::Array(a) => a.iter_mut().for_each(fix),
            Value::Object(o) => o.values_mut().for_each(fix),
            _ => {}
        }
    }
    let mut j = serde_json::to_value(v).unwrap_or(Value::Null);
    fix(&mut j);
    j
}

/// Numeric leaves of a JSON value as `path -> number` (arrays by index), e.g. `walk.corridor_width.1`.
pub fn flatten(v: &Value) -> Vec<(String, f64)> {
    fn go(prefix: &str, v: &Value, out: &mut Vec<(String, f64)>) {
        match v {
            Value::Number(n) => {
                if let Some(f) = n.as_f64() {
                    out.push((prefix.to_string(), f));
                }
            }
            Value::Array(a) => {
                // [name, number] pairs read as name-keyed entries (border shares, densities by band)
                if a.iter().all(|e| matches!(e, Value::Array(p) if p.len() == 2 && p[0].is_string() && p[1].is_number())) {
                    for e in a {
                        let p = e.as_array().unwrap();
                        out.push((format!("{prefix}.{}", p[0].as_str().unwrap()), p[1].as_f64().unwrap()));
                    }
                } else {
                    for (i, e) in a.iter().enumerate() {
                        go(&format!("{prefix}.{i}"), e, out);
                    }
                }
            }
            Value::Object(o) => {
                for (k, e) in o {
                    go(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, e, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    go("", v, &mut out);
    out
}
