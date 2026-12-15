//! Compares a map (or an area) with a merged profile: a 0-100 score per aspect and plain-language findings.
use crate::areas;
use crate::grid::round;
use crate::merged::{nearest_group, MergedProfile, Range};
use crate::profile::{clean_json, flatten, MapProfile};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub struct Metric {
    /// Path in the flattened profile JSON; `a-b` is a difference of two paths.
    pub path: &'static str,
    pub aspect: &'static str,
    /// What it measures, with unit.
    pub label: &'static str,
    pub high: &'static str,
    pub low: &'static str,
}

const fn m(path: &'static str, aspect: &'static str, label: &'static str, high: &'static str, low: &'static str) -> Metric {
    Metric { path, aspect, label, high, low }
}

pub const ASPECTS: [&str; 5] = ["terrain", "walkable structure", "border", "ground", "objects"];

pub const METRICS: &[Metric] = &[
    m("terrain.height.2-terrain.height.0", "terrain", "height range of the ground p2-p98 (units)", "more height difference than usual", "flatter overall than usual"),
    m("terrain.walk_slope_deg.1", "terrain", "median slope of walkable ground (deg)", "walkable ground steeper than usual", "walkable ground flatter than usual"),
    m("terrain.walk_slope_deg.2", "terrain", "p90 slope of walkable ground (deg)", "slopes on walkable ground steeper than usual", "walkable slopes gentler than usual"),
    m("terrain.block_slope_deg.1", "terrain", "median slope of blocked ground (deg)", "blocked ground steeper than usual", "blocked ground flatter than usual"),
    m("terrain.walk_steep_share", "terrain", "walkable cells steeper than 25 deg (share)", "too many steep walkable cells", "fewer steep walkable cells than usual"),
    m("terrain.landforms.plain.share", "terrain", "plain share", "more plain than usual", "less plain than usual"),
    m("terrain.landforms.hill.share", "terrain", "hill share", "more hills than usual", "fewer hills than usual"),
    m("terrain.landforms.valley.share", "terrain", "valley share", "more valleys than usual", "fewer valleys than usual"),
    m("terrain.landforms.cliff.share", "terrain", "cliff share", "more cliffs than usual", "fewer cliffs than usual"),
    m("terrain.landforms.ridge.share", "terrain", "ridge share", "more ridges than usual", "fewer ridges than usual"),
    m("terrain.landforms.rim.share", "terrain", "rim mountain share", "more rim mountains than usual", "less rim mountain than usual"),
    m("terrain.landforms.basin.share", "terrain", "basin share", "more basins than usual", "fewer basins than usual"),
    m("walk.walkable_share", "walkable structure", "walkable share of the ground", "more of the map walkable than usual", "less of the map walkable than usual"),
    m("walk.largest_share", "walkable structure", "share of the walkable cells in the largest connected part", "walkable area more connected than usual", "walkable area more broken up than usual"),
    m("walk.components", "walkable structure", "separate walkable parts", "walkable area split into more parts than usual", "fewer separate walkable parts than usual"),
    m("walk.clearance.1", "walkable structure", "median distance to the nearest wall (cells)", "walkable area wider than usual", "walkable area narrower than usual"),
    m("walk.clearance_max", "walkable structure", "widest open spot, distance to the wall (cells)", "a larger open spot than usual", "no open spot as large as usual"),
    m("walk.open_areas", "walkable structure", "open areas", "more open areas than usual", "fewer open areas than usual"),
    m("walk.open_area_cells.1", "walkable structure", "median open-area size (cells)", "open areas larger than usual", "open areas smaller than usual"),
    m("walk.open_share", "walkable structure", "walkable share in open areas", "more open, fewer corridors than usual", "more corridor, less open area than usual"),
    m("walk.corridor_width.1", "walkable structure", "median corridor width (cells)", "corridors wider than usual", "corridors narrower than usual"),
    m("walk.corridor_length.2", "walkable structure", "long corridors p90 (cells)", "corridors longer than usual", "corridors shorter than usual"),
    m("walk.loops", "walkable structure", "independent loops in the area graph", "more loops than usual", "fewer loops (more tree-like) than usual"),
    m("walk.dead_ends", "walkable structure", "dead-end corridors", "more dead ends than usual", "fewer dead ends than usual"),
    m("walk.degree.1", "walkable structure", "median links per open area", "open areas more connected than usual", "open areas less connected than usual"),
    m("walk.choke_width.1", "walkable structure", "median narrowest passage between areas (cells)", "passages between areas wider than usual", "passages between areas narrower than usual"),
    m("walk.winding.0", "walkable structure", "walking / straight distance p50", "paths more winding than usual", "paths straighter than usual"),
    m("walk.edge_distance.0", "border", "closest walkable cell to the map edge (cells)", "walkable area farther from the edge than usual", "walkable area too close to the map edge"),
    m("walk.edge_distance.1", "border", "p10 distance of walkable cells to the map edge (cells)", "border band wider than usual", "border band thinner than usual"),
    m("terrain.edge_rise", "border", "outer 24-cell band height above the median walkable height (units)", "map edge higher than usual", "map edge lower than usual (no rim)"),
    m("walk.border.rising_terrain", "border", "walkable border made by rising terrain (share)", "more terrain walls than usual", "fewer terrain walls than usual"),
    m("walk.border.drop", "border", "walkable border made by a drop (share)", "more drops at the border than usual", "fewer drops at the border than usual"),
    m("walk.border.objects", "border", "walkable border made by objects (share)", "more object-made border than usual", "less object-made border than usual"),
    m("walk.border.water", "border", "walkable border at water (share)", "more water border than usual", "less water border than usual"),
    m("walk.border.unmarked", "border", "walkable border with nothing visible (share)", "more invisible walls than usual", "fewer invisible walls than usual"),
    m("ground.textures_used", "ground", "ground textures in use", "more ground textures than usual", "fewer ground textures than usual"),
    m("ground.follows_slope", "ground", "how much slope explains the texture (0-1)", "texture tied to slope more than usual", "texture ignores the slope more than usual"),
    m("ground.transition_cells.1", "ground", "median blend width between textures (cells)", "texture transitions wider than usual", "texture transitions sharper than usual"),
    m("ground.hard_edges", "ground", "texture changes without blending (share)", "more hard texture edges than usual", "fewer hard texture edges than usual"),
    m("ground.blended_share", "ground", "ground with a visible blend (share)", "more blended ground than usual", "less blended ground than usual"),
    m("ground.brightness_by_slope.0-ground.brightness_by_slope.3", "ground", "baked brightness flat minus cliff (0-255)", "steep ground darker than usual", "steep ground not darker than flat ground as usual"),
    m("objects.per_100_cells", "objects", "models per 100 ground cells", "more objects than usual", "fewer objects than usual"),
    m("objects.density_by_band.path_centre", "objects", "models per 100 cells in the middle of paths", "path middles more cluttered than usual", "path middles emptier than usual"),
    m("objects.density_by_band.path_edge", "objects", "models per 100 cells at path edges", "path edges more cluttered than usual", "path edges emptier than usual"),
    m("objects.density_by_band.wall_foot", "objects", "models per 100 cells at the foot of walls", "wall feet more cluttered than usual", "wall feet emptier than usual"),
    m("objects.density_by_band.wall", "objects", "models per 100 cells on walls (2-6 cells out)", "walls more cluttered than usual", "walls emptier than usual"),
    m("objects.density_by_band.deep", "objects", "models per 100 cells deep in blocked areas", "more objects deep in blocked areas than usual", "fewer objects deep in blocked areas than usual"),
    m("objects.spacing.1", "objects", "median distance to the nearest model (units)", "models farther apart than usual", "models closer together than usual"),
    m("objects.evenness", "objects", "spread: < 1 clustered, > 1 even", "too evenly spread", "more clustered than usual"),
    m("objects.empty_tiles", "objects", "empty 8x8 tiles near paths (share)", "more empty stretches than usual", "fewer empty stretches than usual"),
    m("objects.tile_cv", "objects", "density variation between tiles (CV)", "density alternates more than usual", "density too uniform"),
    m("objects.same_model_neighbour", "objects", "nearest model is the same model (share)", "more same-model clumps than usual", "models more mixed than usual"),
    m("objects.distinct_models", "objects", "distinct models", "more different models than usual", "fewer different models than usual"),
    m("objects.scale.2", "objects", "scale p90", "models scaled up more than usual", "models scaled up less than usual"),
    m("objects.yaw_grid", "objects", "yaw on multiples of 90 deg (share)", "more grid-aligned than usual", "less grid-aligned than usual"),
    m("objects.in_kits", "objects", "models in repeated rigid arrangements (share)", "more repeated kits than usual", "fewer repeated kits than usual"),
];

/// Value of a metric path (with `a-b` differences) in a flattened profile.
pub fn metric_value(f: &BTreeMap<String, f64>, path: &str) -> Option<f32> {
    if let Some((a, b)) = path.split_once('-') {
        return Some((f.get(a)? - f.get(b)?) as f32);
    }
    f.get(path).map(|v| *v as f32).or_else(|| {
        // a landform / band that does not occur counts as 0
        (path.starts_with("terrain.landforms.") || path.starts_with("walk.border.") || path.starts_with("objects.density_by_band.")).then_some(0.0)
    })
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Finding {
    pub aspect: String,
    pub metric: String,
    pub text: String,
    pub value: f32,
    /// Usual range p10..p90 over the learned maps.
    pub usual: [f32; 2],
    /// How far outside the usual range, in range widths (0 = inside).
    pub off: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AspectScore {
    pub aspect: String,
    pub score: u32,
    pub metrics: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ScoreReport {
    pub map: String,
    pub overall: u32,
    pub aspects: Vec<AspectScore>,
    /// Worst first.
    pub findings: Vec<Finding>,
}

/// Distance outside [p10, p90] in units of the range width (with a floor so constant ranges do not explode).
pub fn off_range(v: f32, r: &Range) -> f32 {
    let width = (r.p90 - r.p10).max(0.1 * r.p50.abs()).max(0.02);
    if v > r.p90 {
        (v - r.p90) / width
    } else if v < r.p10 {
        (r.p10 - v) / width
    } else {
        0.0
    }
}

pub fn metric_score(off: f32) -> f32 {
    100.0 * (-off * off).exp()
}

/// Aspect score from the deviations of its numbers: 100 when all lie in the usual range; one number one range width
/// outside gives about 70, two widths about 25.
pub fn aspect_score(offs: &[f32]) -> f32 {
    100.0 * (-0.35 * offs.iter().map(|o| o * o).sum::<f32>()).exp()
}

fn fmt(v: f32) -> String {
    if v.abs() >= 100.0 {
        format!("{:.0}", v)
    } else if v.abs() >= 10.0 {
        format!("{:.1}", v)
    } else {
        format!("{:.2}", v)
    }
}

pub fn score_map(p: &MapProfile, m: &MergedProfile) -> ScoreReport {
    let f: BTreeMap<String, f64> = flatten(&clean_json(p)).into_iter().collect();
    let mut per: BTreeMap<&str, Vec<f32>> = BTreeMap::new();
    let mut findings = Vec::new();
    for mt in METRICS {
        let (Some(r), Some(v)) = (m.ranges.get(mt.path), metric_value(&f, mt.path)) else { continue };
        let off = off_range(v, r);
        per.entry(mt.aspect).or_default().push(off);
        if off >= 0.25 {
            findings.push(Finding {
                aspect: mt.aspect.into(),
                metric: mt.label.into(),
                text: format!("{}: {} (usual {}..{})", if v > r.p90 { mt.high } else { mt.low }, fmt(v), fmt(r.p10), fmt(r.p90)),
                value: round(v, 3),
                usual: [r.p10, r.p90],
                off: round(off, 2),
            });
        }
    }
    findings.sort_by(|a, b| b.off.partial_cmp(&a.off).unwrap());
    let aspects: Vec<AspectScore> = ASPECTS.iter().filter_map(|a| per.get(a).map(|v| AspectScore { aspect: a.to_string(), score: aspect_score(v).round() as u32, metrics: v.len() as u32 })).collect();
    let overall = if aspects.is_empty() { 0 } else { (aspects.iter().map(|a| a.score as f32).sum::<f32>() / aspects.len() as f32).round() as u32 };
    ScoreReport { map: p.map.clone(), overall, aspects, findings }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AreaScore {
    pub score: u32,
    /// Closest template groups: (id, name, similarity 0-100).
    pub groups: Vec<(u32, String, u32)>,
    pub findings: Vec<String>,
}

/// Area against the template groups: similarity to the nearest group and the features that differ most from it.
pub fn score_area(f: &[f32], m: &MergedProfile) -> AreaScore {
    let mut gs: Vec<(usize, f32)> = m.groups.iter().enumerate().map(|(i, g)| (i, areas::distance(f, &g.centre, &m.feature_scale))).collect();
    gs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
    let mut findings = Vec::new();
    if let Some((g, _)) = nearest_group(m, f) {
        let c = &m.groups[g].centre;
        let mut diffs: Vec<(f32, usize)> = (0..areas::NF).map(|k| ((f[k] - c[k]) / m.feature_scale[k], k)).collect();
        diffs.sort_by(|a, b| b.0.abs().partial_cmp(&a.0.abs()).unwrap());
        for (d, k) in diffs.into_iter().take(4).filter(|(d, _)| d.abs() >= 1.0) {
            findings.push(format!("{} {} than in '{}' ({} vs {})", areas::FEATURES[k], if d > 0.0 { "higher" } else { "lower" }, m.groups[g].name, fmt(f[k]), fmt(c[k])));
        }
    }
    AreaScore { score: gs.first().map_or(0, |g| areas::similarity(g.1) as u32), groups: gs.iter().take(3).map(|(i, d)| (m.groups[*i].id, m.groups[*i].name.clone(), areas::similarity(*d) as u32)).collect(), findings }
}
