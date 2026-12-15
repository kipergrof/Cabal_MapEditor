//! `map_generation_brief`: how the real maps of a style are built, as rules with measured numbers plus a ready
//! layout plan, settings and palettes, so an AI that generates a map over MCP follows the layout of the learned maps
//! (a closed border, regions split by thin winding ridges, broken-up floors) instead of noise.
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::mcl::{decode_cp949, Mcl, ATTR_BLOCKED, CELL};
use cabal_patterns::api::Library;
use cabal_patterns::merged::MergedProfile;
use cabal_terraingen::plan::RidgeSpec;
use cabal_terraingen::{OpenArea, PathSpec, Plan, Region, Shape};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use super::critique::{self, Habit};

pub const OWNS: [&str; 1] = ["map_generation_brief"];
pub const READ_ONLY: [&str; 1] = ["map_generation_brief"];

/// Strip between two regions (cells); real maps split regions with 6..10-cell ridges.
pub const RIDGE: f32 = 8.0;
/// Blocked core of a ridge (cells) and its crest height (units).
pub const RIDGE_CORE: f32 = 5.0;
pub const RIDGE_HEIGHT: f32 = 450.0;
/// Passage cut through a ridge (cells).
pub const GAP: f32 = 7.0;
/// Models whose instances stand on walkable cells at least this often do not block in the learned maps.
pub const NON_BLOCKING: f32 = 0.2;
/// Solid models per floor clump.
const CLUMP_MODELS: f32 = 6.0;

struct Rng(u64);
impl Rng {
    fn f(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

/// Layout of a new map: regions inside the rim band, ridges between them, passages, all regions connected.
pub struct Layout {
    pub plan: Plan,
    pub centres: Vec<[f32; 2]>,
    /// Region boxes (cells x0, z0, x1, z1) and the linked region pairs: the skeleton of the design plan.
    pub boxes: Vec<[i32; 4]>,
    pub links: Vec<(usize, usize)>,
}

/// Catmull-Rom through `ctl`, a point every ~3 cells.
fn smooth(ctl: &[[f32; 2]]) -> Vec<[f32; 2]> {
    if ctl.len() < 3 {
        return ctl.to_vec();
    }
    let mut out = Vec::new();
    for i in 0..ctl.len() - 1 {
        let (p0, p1, p2, p3) = (ctl[i.saturating_sub(1)], ctl[i], ctl[i + 1], ctl[(i + 2).min(ctl.len() - 1)]);
        let len = ((p2[0] - p1[0]).powi(2) + (p2[1] - p1[1]).powi(2)).sqrt();
        let n = (len / 3.0).ceil().max(1.0) as usize;
        for j in 0..n {
            let t = j as f32 / n as f32;
            let (t2, t3) = (t * t, t * t * t);
            let f = |a: f32, b: f32, c: f32, d: f32| 0.5 * (2.0 * b + (c - a) * t + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2 + (3.0 * b - a - 3.0 * c + d) * t3);
            out.push([f(p0[0], p1[0], p2[0], p3[0]), f(p0[1], p1[1], p2[1], p3[1])]);
        }
    }
    out.push(*ctl.last().unwrap());
    out
}

/// Winding line from `a` to `b`: a control point every ~30 cells pushed sideways by up to `amp` cells, smoothed.
/// Real ridges bow in wide curves, not in small zigzags.
fn wind(a: [f32; 2], b: [f32; 2], amp: f32, rng: &mut Rng) -> Vec<[f32; 2]> {
    let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
    let len = (dx * dx + dz * dz).sqrt().max(1e-3);
    let (nx, nz) = (-dz / len, dx / len);
    let n = (len / 30.0).ceil().max(2.0) as usize;
    let ctl: Vec<[f32; 2]> = (0..=n)
        .map(|i| {
            let t = i as f32 / n as f32;
            let o = if i == 0 || i == n { 0.0 } else { (rng.f() - 0.5) * 2.0 * amp };
            [a[0] + dx * t + nx * o, a[1] + dz * t + nz * o]
        })
        .collect();
    smooth(&ctl)
}

/// x of a mostly vertical polyline at height z (linear between its points).
fn x_at(line: &[[f32; 2]], z: f32) -> f32 {
    for w in line.windows(2) {
        let (a, b) = (w[0], w[1]);
        if (a[1] <= z && z <= b[1]) || (b[1] <= z && z <= a[1]) {
            let t = if (b[1] - a[1]).abs() < 1e-4 { 0.0 } else { (z - a[1]) / (b[1] - a[1]) };
            return a[0] + (b[0] - a[0]) * t;
        }
    }
    line[0][0]
}

fn line_len(p: &[[f32; 2]]) -> f32 {
    p.windows(2).map(|w| ((w[1][0] - w[0][0]).powi(2) + (w[1][1] - w[0][1]).powi(2)).sqrt()).sum()
}

/// `regions` regions on a jittered grid inside `rim` cells; winding ridges on the shared borders of neighbours
/// (column borders run rim to rim, row borders between the two bowed column ridges), spurs into most regions, a
/// flattened plaza at each region centre; neighbours linked by a spanning tree plus about a third of the remaining
/// links, each link a path that cuts a passage through the ridge.
pub fn layout(seed: u64, regions: usize, rim: f32) -> Layout {
    let n = regions.clamp(2, 12);
    let cols = (n as f32).sqrt().ceil() as usize;
    let rows = n.div_ceil(cols);
    let (lo, hi) = (rim, 256.0 - rim);
    let mut rng = Rng(seed ^ 0x9e37_79b9_7f4a_7c15);
    let split = |cnt: usize, rng: &mut Rng| -> Vec<f32> {
        let step = (hi - lo) / cnt as f32;
        (0..=cnt).map(|i| if i == 0 || i == cnt { lo + step * i as f32 } else { lo + step * (i as f32 + (rng.f() - 0.5) * 0.35) }).collect()
    };
    let xs = split(cols, &mut rng);
    let mut areas = Vec::new();
    let mut centres = Vec::new();
    let mut boxes: Vec<(usize, [f32; 4])> = Vec::new();
    let mut ridges: Vec<RidgeSpec> = Vec::new();
    let ridge = |pts: Vec<[f32; 2]>| RidgeSpec { points: pts, width: Some(RIDGE_CORE), height: Some(RIDGE_HEIGHT) };
    // column borders run from rim to rim (ending inside the rim band: no gap at the wall), bowing by up to 20 % of a column
    let col_w = (hi - lo) / cols as f32;
    let col_lines: Vec<Vec<[f32; 2]>> = xs[1..cols].iter().map(|&x| wind([x, lo - 3.0], [x, hi + 3.0], col_w * 0.2, &mut rng)).collect();
    for l in &col_lines {
        ridges.push(ridge(l.clone()));
    }
    for c in 0..cols {
        let in_col = if c == cols - 1 { n - areas.len() } else { rows.min(n - areas.len()) };
        if in_col == 0 {
            break;
        }
        // row splits per column: walls are staggered, not one straight grid
        let zs = split(in_col, &mut rng);
        let row_h = (hi - lo) / in_col as f32;
        for &z in &zs[1..in_col] {
            let a = if c == 0 { lo - 3.0 } else { x_at(&col_lines[c - 1], z) - 1.0 };
            let b = if c == cols - 1 { hi + 3.0 } else { x_at(&col_lines[c], z) + 1.0 };
            ridges.push(ridge(wind([a, z], [b, z], row_h * 0.18, &mut rng)));
        }
        // spurs: dead-end walls from a border into the region (the C and J shapes of real maps)
        for r in 0..in_col {
            if rng.f() > 0.6 {
                continue;
            }
            let (x0, x1, z0, z1) = (xs[c], xs[c + 1], zs[r], zs[r + 1]);
            let along = 0.2 + 0.6 * rng.f();
            let (start, dir, size) = match (rng.f() * 4.0) as u32 {
                0 => ([x0 + 2.0, z0 + (z1 - z0) * along], [1.0, 0.0], x1 - x0),
                1 => ([x1 - 2.0, z0 + (z1 - z0) * along], [-1.0, 0.0], x1 - x0),
                2 => ([x0 + (x1 - x0) * along, z0 + 2.0], [0.0, 1.0], z1 - z0),
                _ => ([x0 + (x1 - x0) * along, z1 - 2.0], [0.0, -1.0], z1 - z0),
            };
            let len = size * (0.25 + 0.15 * rng.f());
            let side = (rng.f() - 0.5) * len * 0.8;
            let end = [start[0] + dir[0] * len - dir[1] * side, start[1] + dir[1] * len + dir[0] * side];
            ridges.push(ridge(wind(start, end, len * 0.25, &mut rng)));
        }
        for r in 0..in_col {
            let b = [xs[c] + RIDGE * 0.5, zs[r] + RIDGE * 0.5, xs[c + 1] - RIDGE * 0.5, zs[r + 1] - RIDGE * 0.5];
            // only the point-of-interest plaza is flattened: real floors undulate gently (walkable slope p50 ~4 deg)
            let (cx, cz) = ((b[0] + b[2]) * 0.5, (b[1] + b[3]) * 0.5);
            let r = ((b[2] - b[0]).min(b[3] - b[1]) * 0.15).clamp(5.0, 9.0);
            areas.push(OpenArea { shape: Shape::Circle { cx, cz, r }, height: None, name: format!("region {} plaza", areas.len() + 1) });
            centres.push([cx, cz]);
            boxes.push((c, b));
        }
    }
    // neighbours: same column and touching rows, or next column with overlapping z
    let mut edges: Vec<(usize, usize, f32)> = Vec::new();
    for i in 0..boxes.len() {
        for j in i + 1..boxes.len() {
            let ((ci, a), (cj, b)) = (boxes[i], boxes[j]);
            let touch = if ci == cj { (a[3] - b[1]).abs() < RIDGE + 1.0 || (b[3] - a[1]).abs() < RIDGE + 1.0 } else { cj == ci + 1 && a[1].max(b[1]) + 6.0 < a[3].min(b[3]) };
            if touch {
                let d = ((centres[i][0] - centres[j][0]).powi(2) + (centres[i][1] - centres[j][1]).powi(2)).sqrt();
                edges.push((i, j, d));
            }
        }
    }
    edges.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap());
    let mut parent: Vec<usize> = (0..centres.len()).collect();
    fn find(p: &mut [usize], x: usize) -> usize {
        if p[x] != x {
            let r = find(p, p[x]);
            p[x] = r;
        }
        p[x]
    }
    let mut paths = Vec::new();
    let mut links = Vec::new();
    for &(i, j, _) in &edges {
        let (a, b) = (find(&mut parent, i), find(&mut parent, j));
        if a != b || rng.f() < 0.35 {
            parent[a] = b;
            paths.push(PathSpec { points: vec![centres[i], centres[j]], width: Some(GAP) });
            links.push((i, j));
        }
    }
    let plan = Plan { region: Region::Whole, open_areas: areas, paths, ridges, connect: centres.clone(), keep: Vec::new() };
    let boxes = boxes.iter().map(|(_, b)| [b[0].round() as i32, b[1].round() as i32, b[2].round() as i32, b[3].round() as i32]).collect();
    Layout { plan, centres, boxes, links }
}

/// Closed line along the inner edge of the rim band (cells, corners cut), for map_place_path: the wall row that
/// closes styles without rim mountains.
pub fn rim_line(rim: f32) -> Vec<[f32; 2]> {
    let (a, b, c) = (rim + 1.0, 255.0 - rim, 6.0);
    vec![[a + c, a], [b - c, a], [b, a + c], [b, b - c], [b - c, b], [a + c, b], [a, b - c], [a, a + c], [a + c, a]]
}

/// How the walkable area of the learned maps ends (shares of its border cells, p50) and the rim it implies.
pub struct Border {
    pub objects: f32,
    pub rising: f32,
    pub water: f32,
    pub drop: f32,
    /// Crest height of the rim (units); low when the learned maps close the area with walls, not mountains.
    pub rim_height: f32,
    pub mountains: bool,
}

pub fn border(m: &MergedProfile) -> Border {
    let g = |k: &str| r50(m, &format!("walk.border.{k}"), 0.0);
    let (objects, rising, water, drop) = (g("objects"), g("rising_terrain"), g("water"), g("drop"));
    // edge_rise = mean height of the outer 24-cell band over the walkable median: the crest is about 2.5x that
    let rise = r50(m, "terrain.edge_rise", 300.0);
    let mountains = rising >= 0.08 && rise > 100.0;
    let rim_height = if mountains { (rise * 2.5).clamp(700.0, 2000.0) } else { 150.0 };
    Border { objects, rising, water, drop, rim_height, mountains }
}

/// Settings overrides: no noise landforms, only the plan's plazas, ridges and the rim; floors undulate gently.
pub fn settings_overrides(rim: f32, rim_height: f32) -> Value {
    let zero = json!({"min": 0.0, "max": 0.0});
    json!({
        "relief": {"amplitude": {"min": 60.0, "max": 110.0}, "scale": {"min": 12.0, "max": 18.0}, "floor_spread": {"min": 0.0, "max": 150.0}, "massif_share": zero, "massif_height": zero},
        "hills": {"count": zero}, "valleys": {"count": zero}, "plateaus": {"count": zero}, "cliffs": {"levels": zero}, "ravines": {"count": zero}, "basins": {"count": zero},
        "rim": {"width": {"min": rim, "max": rim + 4.0}, "height": {"min": rim_height, "max": rim_height * 1.3}, "roughness": 0.3},
        "plan_clearance": 1.0
    })
}

/// Learning-set map names per style family (the ingame map families).
pub(crate) fn style_to_maps(style: &str) -> &'static [&'static str] {
    let s = style.to_lowercase();
    if s.contains("desert") || s.contains("canyon") {
        return &["world_02", "world_08"];
    }
    if s.contains("snow") || s.contains("ice") || s.contains("winter") {
        return &["world_01", "world_07"];
    }
    if s.contains("jungle") || s.contains("forest") {
        return &["world_03", "world_09", "world_28", "world_34", "world_35"];
    }
    if s.contains("city") || s.contains("town") || s.contains("port") {
        return &["world_10", "world_14", "world_36", "world_38"];
    }
    if s.contains("dungeon") || s.contains("temple") {
        return &["world_13", "world_19", "world_32"];
    }
    if s.contains("lake") || s.contains("grass") || s.contains("field") {
        return &["world_04", "world_05", "world_06", "world_15", "world_20"];
    }
    &[]
}

fn r50(m: &MergedProfile, k: &str, d: f32) -> f32 {
    m.ranges.get(k).map_or(d, |r| r.p50)
}

fn band(m: &MergedProfile, b: &str) -> f32 {
    r50(m, &format!("objects.density_by_band.{b}"), 0.0)
}

/// Models of a real map with their use: (path as the table stores it, instances, share on walkable cells).
/// Effects, billboards and water meshes are left out; models with fewer than 3 instances too.
pub fn donor_models(path: &Path) -> Result<Vec<(String, u32, f32)>, String> {
    let m = Mcl::load(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut acc = vec![(0u32, 0u32); m.stuffs.len()];
    for e in &m.entities {
        let Some(a) = usize::try_from(e.stuff).ok().and_then(|i| acc.get_mut(i)) else { continue };
        let cx = (e.pos[0] / CELL).floor() as i64 - m.index_x as i64 * 256;
        let cz = (e.pos[2] / CELL).floor() as i64 - m.index_z as i64 * 256;
        a.0 += 1;
        if (0..256).contains(&cx) && (0..256).contains(&cz) && m.attr[cx as usize * 256 + cz as usize] & ATTR_BLOCKED == 0 {
            a.1 += 1;
        }
    }
    let mut out: Vec<(String, u32, f32)> = m
        .stuffs
        .iter()
        .zip(&acc)
        .map(|(s, &(n, w))| (decode_cp949(&s.name), n, w as f32 / n.max(1) as f32))
        .filter(|(name, n, _)| *n >= 3 && name.to_lowercase().ends_with(".ebm"))
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    Ok(out)
}

/// (map, model, example cell, height in units)
type LandmarkRef = (String, String, [u32; 2], f32);
/// (map, pieces, example cell, instances)
type KitRef = (String, Vec<String>, [u32; 2], u32);

/// Landmarks (rare, tall models) and kits (repeated rigid groups) of the learned maps, with an example cell each.
fn pois(lib: &Library) -> (Vec<LandmarkRef>, Vec<KitRef>) {
    let mut lm = Vec::new();
    let mut kits = Vec::new();
    for (_, e) in lib.learned() {
        let o = &e.profile.objects;
        for l in &o.landmarks {
            if !lm.iter().any(|x: &LandmarkRef| x.1 == l.model) {
                lm.push((e.profile.map.clone(), l.model.clone(), l.cell, l.height));
            }
        }
        for k in &o.kits {
            kits.push((e.profile.map.clone(), k.pieces.iter().map(|p| format!("{} x{}", p.0, p.1)).collect(), k.example, k.instances));
        }
    }
    lm.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap());
    kits.sort_by_key(|k| std::cmp::Reverse(k.3));
    (lm, kits)
}

pub struct Brief {
    pub text: String,
    pub data: Value,
}

/// Scale per model from its habit (p10..p90 on the real maps); `scale_max` (p90 of all models) when it has none.
fn palette(ms: &[&(String, u32, f32)], habits: &BTreeMap<String, Habit>, scale_max: f32) -> Value {
    // weight ~ sqrt(instances): common models dominate without drowning the rare ones (real maps use ~150 models)
    Value::Array(
        ms.iter()
            .map(|(m, n, _)| {
                let sc = habits.get(&critique::norm(m)).filter(|h| h.count >= critique::MIN_REAL).map_or([1.0, scale_max], |h| h.scale);
                json!({"model": m, "weight": ((*n as f32).sqrt() * 10.0).round() / 10.0, "scale": sc})
            })
            .collect(),
    )
}

pub fn brief(lib: &Library, habits: &BTreeMap<String, Habit>, style: &str, donor: Option<&Path>, seed: u64, regions: Option<usize>) -> Result<Brief, String> {
    let m = &lib.merged;
    let walk_share = r50(m, "walk.walkable_share", 0.5);
    // the rim band: distance from the map edge to the first walkable cell
    let rim = r50(m, "walk.edge_distance.0", 8.0).clamp(6.0, 14.0);
    let bd = border(m);
    let rim_height = bd.rim_height;
    let n_regions = regions.unwrap_or(if walk_share > 0.45 { 6 } else { 8 });
    let lay = layout(seed, n_regions, rim);
    let settings = settings_overrides(rim, rim_height);
    let plan = serde_json::to_value(&lay.plan).map_err(|e| e.to_string())?;
    let models = match donor {
        Some(d) => donor_models(d)?,
        None => Vec::new(),
    };
    // pieces the real maps build with (chains, grid-turned) go to kits and paths, never to a scatter
    let built = |x: &&(String, u32, f32)| habits.get(&critique::norm(&x.0)).is_some_and(critique::is_built);
    let built_models: Vec<&(String, u32, f32)> = models.iter().filter(built).collect();
    let cover: Vec<&(String, u32, f32)> = models.iter().filter(|x| x.2 >= NON_BLOCKING && !built(x)).take(30).collect();
    let solid: Vec<&(String, u32, f32)> = models.iter().filter(|x| x.2 < NON_BLOCKING && !built(x)).take(30).collect();
    let (landmarks, kits) = pois(lib);
    let landmarks: Vec<_> = landmarks.into_iter().take(10).collect();
    let kits: Vec<_> = kits.into_iter().take(8).collect();

    // densities: the profile gives objects per 100 cells of a band; map_scatter over the whole map spreads its density
    // over all 65536 cells, so a band density is scaled by the band's share of the map
    let ridge_len: f32 = lay.plan.ridges.iter().map(|r| line_len(&r.points)).sum();
    let foot_cells = (2.0 * ridge_len + 4.0 * (256.0 - 2.0 * rim)) * 2.0;
    let foot_density = band(m, "wall_foot") * foot_cells / 65536.0;
    let clearance = r50(m, "walk.clearance.1", 3.0);
    let patch = r50(m, "walk.open_area_cells.1", 300.0);
    // one clump per clear patch over the walkable ~75 % of the map
    let clump_spacing = patch.sqrt().clamp(8.0, 30.0) * 100.0;
    let clump_density = 0.75 * 100.0 * CLUMP_MODELS / patch.max(50.0);
    let cover_density = band(m, "path_centre").max(0.5);
    let poi_density = band(m, "path_edge").max(2.0);
    let scale_max = r50(m, "objects.scale.2", 1.5).clamp(1.0, 3.0);

    let mut s = String::new();
    s += &format!("# Map generation brief, style '{}' (learned from {} maps: {})\n\n", if style.is_empty() { "all" } else { style }, m.maps.len(), m.maps.join(", "));
    s += "## How real maps of this style are built (follow these rules)\n";
    s += &format!("1. Layout first, never noise. The map is CLOSED all around (see 'Map border'). Inside lie a few large regions; thin winding ridges split them, some ridges end halfway as spurs; passages through the ridges connect the regions. Rim band: {rim:.0} cells from the edge to the first walkable cell.\n");
    s += &format!("2. Walkable share {:.0}% (p10..p90 {:.0}..{:.0}%); the largest connected part holds {:.0}% of it: ONE connected walkable area, not islands.\n",
        walk_share * 100.0, m.ranges.get("walk.walkable_share").map_or(0.0, |r| r.p10 * 100.0), m.ranges.get("walk.walkable_share").map_or(0.0, |r| r.p90 * 100.0), r50(m, "walk.largest_share", 0.95) * 100.0);
    s += &format!("3. Passages and chokepoints are {:.0}..{:.0} cells wide; every region is reachable.\n", r50(m, "walk.choke_width.1", 3.0), r50(m, "walk.corridor_width.1", 3.0).max(GAP));
    s += &format!("4. Floors are NOT empty and NOT flat: they undulate gently (walkable slope p50 {:.1} deg) and small blocking clumps (rock groups, thickets) break them up, so a walkable cell is about {clearance:.1} cells from the nearest obstacle and clear patches are about {patch:.0} cells.\n", r50(m, "terrain.walk_slope_deg.1", 3.0));
    s += &format!("5. Objects per 100 cells by band: path centre {:.1}, path edge {:.1}, wall foot {:.1}, walls {:.1}, deep in blocked ground {:.1}. Clumped, not even.\n", band(m, "path_centre"), band(m, "path_edge"), band(m, "wall_foot"), band(m, "wall"), band(m, "deep"));
    s += &format!("6. Real maps use about {:.0} different models: use the whole palettes below, not a handful.\n", r50(m, "objects.distinct_models", 100.0));
    s += "7. Every region has one point of interest (camp, ruin, pond, bone field, village, bridge); landmarks are rare and tall, at most 3 per map.\n";
    s += "8. Only solid models block cells (rocks, walls, buildings, trunks). Ground cover never blocks.\n\n";

    s += &format!("## Terrain: map_generate_terrain with this plan and these settings (seed {seed}, {} regions)\n", lay.centres.len());
    s += "Pass both unchanged unless the user asks for a specific layout (plan.ridges = walls, paths = passages through them, open_areas = plazas, connect = points that must be reachable).\n";
    s += &format!("plan = {plan}\n");
    s += &format!("settings = {settings}\n");
    s += "Check: report connected = true, walkable share in the range above, map_validate without large 'cut off' islands, map_view overlays=blocked shows a closed rim and winding ridges.\n\n";

    let rl = rim_line(rim);
    s += "## Map border (every real map is closed all around; how depends on the style)\n";
    s += &format!("The walkable area of the learned maps ends at: objects {:.0}%, rising terrain {:.0}%, water {:.0}%, drop {:.0}%, the rest blocked flat ground.\n", bd.objects * 100.0, bd.rising * 100.0, bd.water * 100.0, bd.drop * 100.0);
    if bd.mountains {
        s += &format!("- Rim: mountains with a crest of about {rim_height:.0} units (in the settings above). The solid objects along the mountain foot come from the ridge-foot scatter below (it covers the rim foot too).\n");
    } else {
        s += &format!("- Rim: no mountains in this style (low 150-unit rim in the settings); close the map with a continuous wall row: map_place_path points={} width=1.5 blocked=true spacing=1.5..3 with the wall/building models of the style (models_find_style role=wall). No gap.\n", serde_json::to_string(&rl).unwrap_or_default());
    }
    if bd.water >= 0.05 {
        s += "- Part of the border may be water: lower a stretch of the rim foot below the water level (map_set_water) instead of objects there.\n";
    }
    s += "\n";

    // design plan skeleton: the AI names the regions, gives each a theme and a landmark, then stores it
    let skeleton = json!({
        "concept": "",
        "regions": lay.boxes.iter().enumerate().map(|(i, b)| json!({"name": format!("region {}", i + 1), "theme": "", "landmark": "", "shape": {"rect": {"x0": b[0], "z0": b[1], "x1": b[2], "z1": b[3]}}})).collect::<Vec<_>>(),
        "passages": lay.links.iter().map(|&(a, b)| json!({"from": format!("region {}", a + 1), "to": format!("region {}", b + 1)})).collect::<Vec<_>>(),
    });
    s += "## Design plan FIRST (map_design_plan action=set)\n";
    s += "Before placing anything: one sentence of concept, then name every region and give it a theme (what it is about: oil field, oasis camp, bone graveyard, ruined village...) and a landmark model; neighbouring regions should differ. Fill in this skeleton (the boxes follow the terrain plan) and store it; map_design_plan action=get then tells per region what is built and what is missing:\n";
    s += &format!("plan = {skeleton}\n\n");

    s += "## Points of interest (one per region, on the region plaza)\n";
    s += "Build each one with map_place_group: an anchor model at the region centre and the other models by relation (around, along, against, front, near), clear=true on cluttered ground. Never type coordinates object by object: studies on AI scene layout found that no better than random placement. Pick the models from a kit below (they really stand together) and give every region its own theme. For each region theme call map_examples (keywords from the theme, style) and rebuild the real composition it returns.\n";
    s += &format!("Region centres (cells): {}\n", lay.centres.iter().map(|c| format!("[{:.0},{:.0}]", c[0], c[1])).collect::<Vec<_>>().join(" "));
    if !kits.is_empty() {
        s += "Kits of the learned maps (copy: map_open the source map, prefab_save rect = example cell +-6, prefab_place at a region centre; use each kit once):\n";
        for (map, pieces, ex, n) in &kits {
            s += &format!("  - {map} [{},{}], {n} instances: {}\n", ex[0], ex[1], pieces.join(", "));
        }
    }
    if !landmarks.is_empty() {
        s += "Landmarks (rare, tall; 1-3 per map, next to a passage or a plaza):\n";
        for (map, model, c, h) in &landmarks {
            s += &format!("  - {model} ({h:.0} units, e.g. {map} [{},{}])\n", c[0], c[1]);
        }
    }
    s += "\n";

    s += "## Objects (map_scatter, in this order, every call with additive:true)\n";
    s += "additive:true: the passes share models; without it a later pass counts the earlier objects toward its density and places nothing.\n";
    if models.is_empty() {
        s += "No donor map given: pass donor_map (a real map of the style) to get the palettes; or models_find_style.\n";
    } else {
        s += &format!("Palettes from the donor map ({} models; weight ~ sqrt of its uses there):\n", models.len());
        s += &format!("  ground_cover (on walkable cells >= {:.0}% of the time, never blocks) = {}\n", NON_BLOCKING * 100.0, palette(&cover, habits, scale_max));
        s += &format!("  solid (blocks) = {}\n", palette(&solid, habits, scale_max));
        if !built_models.is_empty() {
            s += &format!("  built pieces, NEVER in a scatter (the real maps put them in chains or turn them on a 90-degree grid: walls, fences, buildings; use kits or map_place_path with align): {}\n", built_models.iter().map(|x| x.0.as_str()).collect::<Vec<_>>().join(", "));
        }
    }
    s += &format!("1. Floor clumps: region cells [0,0,255,255], palette solid, masks {{skip_blocked:true}}, cluster {{spacing:{clump_spacing:.0}, radius:250}}, density {clump_density:.2}.\n");
    s += &format!("2. Ridge and rim feet: region cells [0,0,255,255], palette solid, masks {{skip_walkable:true, path_distance:[0,200]}}, density {foot_density:.2} (= {:.1} per 100 cells of the foot band, ~{foot_cells:.0} cells).\n", band(m, "wall_foot"));
    s += &format!("3. Around each point of interest: circle radius 1100 units at the region centre, palette ground_cover + a few solid, masks {{skip_blocked:true}}, density {poi_density:.1}.\n");
    s += &format!("4. Ground cover: region cells [0,0,255,255], palette ground_cover, masks {{skip_blocked:true}}, cluster {{spacing:800, radius:300}}, density {cover_density:.1}.\n");
    let apart: Vec<_> = m.never_together.iter().take(6).collect();
    if !apart.is_empty() {
        s += &format!("Never together (keep them in separate calls / places): {}\n", apart.iter().map(|(a, b, _)| format!("{a} / {b}")).collect::<Vec<_>>().join("; "));
    }
    s += "5. map_autofill_blocked exclude = the ground_cover models: turns the solid models into blocked cells, never the grass.\n\n";

    s += "## Workflow\n";
    s += &format!("1. map_new donor={}\n", donor.map_or("<a real map of the style>".to_string(), |d| d.display().to_string()));
    s += "2. map_design_plan action=set (concept, named and themed regions, landmarks, passages)\n";
    s += "3. map_generate_terrain (any preset, e.g. desert-canyon: the settings override the landforms) with plan, settings, texture_stats_from = the donor\n";
    s += "4. map_validate + map_view overlays=blocked,plan (numbered region boxes)\n";
    s += "5. border (styles without mountains), points of interest (map_place_group), then the four scatter passes, then map_autofill_blocked\n";
    s += "6. map_bake_shadows; map_save\n";
    s += "7. review loop per region, at most 5-10 rounds, undo a round that made the findings worse: map_view rect=<region> overlays=facing,plan ground=true, and when attached to the editor map_camera on the point of interest (pitch -15..-35, blocked=false) + map_view screenshot=true; fix what looks wrong, then map_critique again. Judge geometry by the tools (overlaps, alignment, routes), mood and composition by the images.\n";
    s += &format!("8. map_design_plan action=get (every region themed and with its landmark), map_critique (every object against the placement habits of the real maps) and patterns_score: read the findings, not the number. Learned from {} map(s), every range is narrow (a single map gives p10 = p90) and even a real map of the style scores low; fix the findings that point the same way several times.\n", m.maps.len());

    let data = json!({
        "learned_maps": m.maps,
        "rim_cells": rim,
        "rim_height": rim_height,
        "walkable_share": walk_share,
        "plan": plan,
        "settings": settings,
        "region_centres": lay.centres,
        "design_plan_skeleton": skeleton,
        "border": {"objects": bd.objects, "rising_terrain": bd.rising, "water": bd.water, "drop": bd.drop, "mountains": bd.mountains, "rim_line": rl},
        "palettes": {"ground_cover": palette(&cover, habits, scale_max), "solid": palette(&solid, habits, scale_max)},
        "built_models": built_models.iter().map(|x| x.0.clone()).collect::<Vec<_>>(),
        "scatter": {
            "floor_clumps": {"density": clump_density, "cluster": {"spacing": clump_spacing, "radius": 250.0}},
            "feet": {"density": foot_density, "path_distance": [0.0, 200.0]},
            "poi": {"density": poi_density, "radius": 1100.0},
            "cover": {"density": cover_density, "cluster": {"spacing": 800.0, "radius": 300.0}}
        },
        "targets": {"clearance": clearance, "patch_cells": patch},
        "landmarks": landmarks.iter().map(|l| json!({"map": l.0, "model": l.1, "cell": l.2, "height": l.3})).collect::<Vec<_>>(),
        "kits": kits.iter().map(|k| json!({"map": k.0, "pieces": k.1, "example": k.2, "instances": k.3})).collect::<Vec<_>>(),
    });
    Ok(Brief { text: s, data })
}

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    use super::patterns_tool;
    let style = a.str("style").unwrap_or("").to_string();
    let auto_only = style_to_maps(&style);
    let lib = if !auto_only.is_empty() && a.0.get("only").is_none() {
        let mut args2 = a.0.clone();
        if let Some(obj) = args2.as_object_mut() {
            obj.insert("only".into(), json!(auto_only));
        }
        patterns_tool::library_pub(s, &super::A(&args2))?
    } else {
        patterns_tool::library_pub(s, a)?
    };
    // donor: given, else the first map of the style found in the maps folder
    let maps_dir: Option<PathBuf> = a.str("maps_dir").map(PathBuf::from).or_else(|| s.cfg.data_dir.as_ref().map(|d| d.join("Map")));
    let donor: Option<PathBuf> = a.str("donor_map").map(PathBuf::from).or_else(|| {
        let dir = maps_dir.as_ref()?;
        auto_only.iter().map(|n| dir.join(format!("{n}.mcl"))).find(|p| p.is_file())
    });
    let seed = a.u("seed")?.unwrap_or(1) as u64;
    let regions = a.u("regions")?;
    let habits = critique::habits_of(&lib, "")?;
    let b = brief(&lib, &habits, &style, donor.as_deref(), seed, regions)?;
    let mut out = vec![Out::Text(b.text)];
    if a.bool("json", false) {
        out.push(Out::Structured(b.data));
    }
    Ok(out)
}

pub fn tool_defs() -> Vec<Value> {
    vec![tool(
        "map_generation_brief",
        "CALL THIS FIRST whenever you are asked to generate or design a new map or a large area. Returns how the real maps of a style are built \
         (closed border, regions split by thin winding ridges with passages, gently undulating floors broken up by blocking clumps, clustered \
         objects, points of interest, which models block) with numbers measured from the learned maps, plus a ready plan and settings for \
         map_generate_terrain, model palettes from a real map of the style, scatter passes with densities, point-of-interest kits with source \
         cells for prefab_save and the autofill exclude list. style = desert, snow, jungle, city, dungeon, lake (empty = all maps); seed and \
         regions change the layout. json=true also returns everything as structured data.",
        json!({
            "maps_dir": {"type": "string", "description": "learning set folder (default: <configured Data folder>/Map)"},
            "only": {"type": "array", "items": {"type": "string"}, "description": "learning set map names (default: the maps of the style)"},
            "exclude": {"type": "array", "items": {"type": "string"}},
            "refresh": {"type": "boolean"},
            "style": {"type": "string"},
            "donor_map": {"type": "string", "description": "real .mcl of the style: donor for map_new and source of the model palettes (default: the first map of the style in maps_dir)"},
            "seed": {"type": "integer", "minimum": 0},
            "regions": {"type": "integer", "minimum": 2, "maximum": 12, "description": "number of regions (default 6 on open styles, 8 on closed ones)"},
            "json": {"type": "boolean"}
        }),
        &[],
        false,
    )]
}
