//! `map_critique`: learns per model how the real maps place it (in chains or alone, yaw on a 90-degree grid, scale
//! range, which models stand around it) and checks every object of the open map against those habits. A map is
//! never judged by habits learned from itself (it is left out of the learning set when its name matches).
use super::{tool, Out, Sessions, ToolResult, A};
use cabal_map::mcl::{decode_cp949, Mcl, ATTR_BLOCKED, CELL};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

pub const OWNS: [&str; 1] = ["map_critique"];
pub const READ_ONLY: [&str; 1] = ["map_critique"];

/// Neighbourhood for the context of an object (units): about the reach of a point of interest.
pub const NEAR: f32 = 800.0;
/// Yaw tolerance (deg) for "in line" and "on the 90-degree grid".
const YAW_TOL: f32 = 4.0;
/// A neighbour of the same model counts as the next piece of a chain within this many piece lengths.
const CHAIN_REACH: f32 = 1.4;
/// Habits need this many real instances before they judge anything.
pub const MIN_REAL: u32 = 12;
/// Co-occurring models kept per model (its usual company).
const COMPANY: usize = 30;
/// Factor outside the real p10..p90 scale before a scale is wrong (scales differ between maps).
const SCALE_SLACK: f32 = 1.5;

/// One placed object, reduced to what the habits look at.
#[derive(Clone, Debug)]
pub struct Obj {
    pub model: String,
    pub x: f32,
    pub z: f32,
    pub yaw: f32,
    pub scale: f32,
    /// Largest horizontal extent of the scaled bounds (units).
    pub extent: f32,
    pub walkable: bool,
}

pub fn norm(name: &str) -> String {
    let mut s = name.to_lowercase().replace('/', "\\");
    // paths written through an extra escaping layer carry doubled separators
    while s.contains("\\\\") {
        s = s.replace("\\\\", "\\");
    }
    s
}

/// Objects of a map (models only: effects, billboards and water meshes are skipped).
pub fn objects(m: &Mcl) -> Vec<Obj> {
    let names: Vec<String> = m.stuffs.iter().map(|s| norm(&decode_cp949(&s.name))).collect();
    let mut out = Vec::new();
    for e in &m.entities {
        let Some(i) = usize::try_from(e.stuff).ok().filter(|&i| i < names.len()) else { continue };
        if !names[i].ends_with(".ebm") {
            continue;
        }
        let s = &m.stuffs[i];
        let sc = e.scale[0].abs().max(e.scale[2].abs());
        let ext = ((s.vmax[0] - s.vmin[0]).abs().max((s.vmax[2] - s.vmin[2]).abs()) * sc).clamp(1.0, 5000.0);
        let cx = (e.pos[0] / CELL).floor() as i64 - m.index_x as i64 * 256;
        let cz = (e.pos[2] / CELL).floor() as i64 - m.index_z as i64 * 256;
        let walkable = (0..256).contains(&cx) && (0..256).contains(&cz) && m.attr[cx as usize * 256 + cz as usize] & ATTR_BLOCKED == 0;
        let yaw = (2.0 * e.rot[1].atan2(e.rot[3])).to_degrees().rem_euclid(360.0);
        out.push(Obj { model: names[i].clone(), x: e.pos[0], z: e.pos[2], yaw, scale: sc, extent: ext, walkable });
    }
    out
}

struct Grid {
    cells: HashMap<(i32, i32), Vec<usize>>,
}

impl Grid {
    fn new(o: &[Obj]) -> Grid {
        let mut cells: HashMap<(i32, i32), Vec<usize>> = HashMap::new();
        for (i, p) in o.iter().enumerate() {
            cells.entry(((p.x / NEAR).floor() as i32, (p.z / NEAR).floor() as i32)).or_default().push(i);
        }
        Grid { cells }
    }
    fn near(&self, x: f32, z: f32, mut f: impl FnMut(usize)) {
        let (gx, gz) = ((x / NEAR).floor() as i32, (z / NEAR).floor() as i32);
        for dx in -1..=1 {
            for dz in -1..=1 {
                if let Some(v) = self.cells.get(&(gx + dx, gz + dz)) {
                    v.iter().for_each(|&j| f(j));
                }
            }
        }
    }
}

fn yaw_diff(a: f32, b: f32) -> f32 {
    // a piece turned by 180 deg still lines up
    let d = ((a - b + 180.0).rem_euclid(360.0) - 180.0).abs();
    d.min((d - 180.0).abs())
}

fn on_grid(yaw: f32) -> bool {
    let r = yaw.rem_euclid(90.0);
    r.min(90.0 - r) < YAW_TOL
}

/// What the habits look at for one object of a map.
struct Look {
    chained: bool,
    grid: bool,
    /// Other models within `NEAR`.
    company: Vec<usize>,
}

fn look(o: &[Obj], g: &Grid, i: usize) -> Look {
    let p = &o[i];
    let (mut chained, mut company) = (false, Vec::new());
    let mut seen: HashSet<&str> = HashSet::new();
    g.near(p.x, p.z, |j| {
        if j == i {
            return;
        }
        let q = &o[j];
        let d = (q.x - p.x).hypot(q.z - p.z);
        if q.model == p.model {
            if d <= p.extent.max(q.extent) * CHAIN_REACH && yaw_diff(p.yaw, q.yaw) < YAW_TOL {
                chained = true;
            }
        } else if d <= NEAR && seen.insert(q.model.as_str()) {
            company.push(j);
        }
    });
    Look { chained, grid: on_grid(p.yaw), company }
}

/// How the real maps place one model.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Habit {
    pub count: u32,
    pub maps: u32,
    pub chained: f32,
    pub grid: f32,
    pub on_walkable: f32,
    /// Share with fewer than 2 other models within `NEAR`.
    pub alone: f32,
    /// Scale p10 / p90.
    pub scale: [f32; 2],
    /// The models found around it most often (its usual company).
    pub company: Vec<String>,
}

#[derive(Default)]
struct Acc {
    count: u32,
    maps: HashSet<String>,
    chained: u32,
    grid: u32,
    walk: u32,
    alone: u32,
    scales: Vec<f32>,
    company: HashMap<String, u32>,
}

/// Habits of every model from a set of real maps: (map name, objects).
pub fn learn(maps: &[(String, Vec<Obj>)]) -> BTreeMap<String, Habit> {
    let mut acc: HashMap<String, Acc> = HashMap::new();
    for (name, o) in maps {
        let g = Grid::new(o);
        for i in 0..o.len() {
            let l = look(o, &g, i);
            let a = acc.entry(o[i].model.clone()).or_default();
            a.count += 1;
            a.maps.insert(name.clone());
            a.chained += l.chained as u32;
            a.grid += l.grid as u32;
            a.walk += o[i].walkable as u32;
            a.alone += (l.company.len() < 2) as u32;
            a.scales.push(o[i].scale);
            for j in l.company {
                *a.company.entry(o[j].model.clone()).or_default() += 1;
            }
        }
    }
    acc.into_iter()
        .map(|(m, mut a)| {
            a.scales.sort_by(|x, y| x.partial_cmp(y).unwrap());
            let q = |f: f32| a.scales[((a.scales.len() - 1) as f32 * f) as usize];
            let mut comp: Vec<(String, u32)> = a.company.into_iter().collect();
            comp.sort_by(|x, y| y.1.cmp(&x.1).then(x.0.cmp(&y.0)));
            let n = a.count.max(1) as f32;
            let h = Habit {
                count: a.count,
                maps: a.maps.len() as u32,
                chained: a.chained as f32 / n,
                grid: a.grid as f32 / n,
                on_walkable: a.walk as f32 / n,
                alone: a.alone as f32 / n,
                scale: [q(0.1), q(0.9)],
                company: comp.into_iter().take(COMPANY).map(|c| c.0).collect(),
            };
            (m, h)
        })
        .collect()
}

/// The ways an object can break its model's habits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    /// The real maps place it as a piece of a chain (walls, fences); here it stands without a lined-up neighbour piece.
    NotChained,
    /// The real maps turn it on a 90-degree grid; here it is turned freely.
    OffGrid,
    /// Scaled outside what the real maps use.
    Scale,
    /// Its neighbours are models it never stands with on the real maps: out of theme.
    OutOfContext,
    /// The real maps never place it alone; here nothing stands around it.
    Alone,
}

impl Issue {
    pub fn text(self) -> &'static str {
        match self {
            Issue::NotChained => "not part of a chain (the real maps line it up with the next piece: build walls/fences with map_place_path or copy a kit)",
            Issue::OffGrid => "turned freely (the real maps turn it on a 90-degree grid)",
            Issue::Scale => "scaled outside the real range",
            Issue::OutOfContext => "out of theme: the models around it never stand with it on the real maps",
            Issue::Alone => "stands alone (the real maps always group it with other models)",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ModelFinding {
    pub model: String,
    pub issue: Issue,
    pub count: u32,
    pub of: u32,
    /// What the real maps do (the share behind the rule).
    pub real: String,
    /// Example cells.
    pub cells: Vec<[i32; 2]>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Critique {
    pub objects: usize,
    /// Objects of models the real maps know well enough to judge.
    pub judged: usize,
    /// Judged objects with at least one finding.
    pub flagged: usize,
    pub unknown_models: Vec<(String, u32)>,
    pub findings: Vec<ModelFinding>,
    /// 32x32-cell windows with the most out-of-theme objects: (x0, z0, out-of-theme, objects).
    pub areas: Vec<([i32; 2], u32, u32)>,
}

impl Critique {
    pub fn share(&self) -> f32 {
        self.flagged as f32 / self.judged.max(1) as f32
    }
}

/// Objects with an issue and up to 5 example cells.
type Hits = (u32, Vec<[i32; 2]>);

pub fn critique(o: &[Obj], habits: &BTreeMap<String, Habit>, index: (i32, i32)) -> Critique {
    let g = Grid::new(o);
    let mut per: BTreeMap<(String, Issue), Hits> = BTreeMap::new();
    let mut of: HashMap<&str, u32> = HashMap::new();
    let mut unknown: HashMap<String, u32> = HashMap::new();
    let mut areas: HashMap<(i32, i32), (u32, u32)> = HashMap::new();
    let (mut judged, mut flagged) = (0, 0);
    for i in 0..o.len() {
        let p = &o[i];
        let Some(h) = habits.get(&p.model).filter(|h| h.count >= MIN_REAL) else {
            *unknown.entry(p.model.clone()).or_default() += 1;
            continue;
        };
        judged += 1;
        *of.entry(p.model.as_str()).or_default() += 1;
        let l = look(o, &g, i);
        let cell = [(p.x / CELL).floor() as i32 - index.0 * 256, (p.z / CELL).floor() as i32 - index.1 * 256];
        let mut issues = Vec::new();
        if h.chained >= 0.5 && !l.chained {
            issues.push(Issue::NotChained);
        }
        if h.grid >= 0.6 && !l.grid {
            issues.push(Issue::OffGrid);
        }
        // scale and company vary from map to map: judged only from habits seen on two maps or more, with slack
        if h.maps >= 2 && (p.scale < h.scale[0] / SCALE_SLACK || p.scale > h.scale[1] * SCALE_SLACK) {
            issues.push(Issue::Scale);
        }
        if l.company.len() >= 2 {
            let usual: HashSet<&str> = h.company.iter().map(|s| s.as_str()).collect();
            let fit = l.company.iter().filter(|&&j| usual.contains(o[j].model.as_str())).count() as f32 / l.company.len() as f32;
            if h.maps >= 2 && fit < 0.15 {
                issues.push(Issue::OutOfContext);
            }
        } else if h.alone < 0.2 {
            issues.push(Issue::Alone);
        }
        let w = areas.entry((cell[0].div_euclid(32), cell[1].div_euclid(32))).or_default();
        w.1 += 1;
        if issues.contains(&Issue::OutOfContext) {
            w.0 += 1;
        }
        if !issues.is_empty() {
            flagged += 1;
        }
        for is in issues {
            let e = per.entry((p.model.clone(), is)).or_default();
            e.0 += 1;
            if e.1.len() < 5 {
                e.1.push(cell);
            }
        }
    }
    let mut findings: Vec<ModelFinding> = per
        .into_iter()
        .map(|((model, issue), (count, cells))| {
            let h = &habits[&model];
            let real = match issue {
                Issue::NotChained => format!("{:.0}% chained", h.chained * 100.0),
                Issue::OffGrid => format!("{:.0}% on the grid", h.grid * 100.0),
                Issue::Scale => format!("scale {:.2}..{:.2}", h.scale[0], h.scale[1]),
                Issue::OutOfContext => format!("usually with {}", h.company.iter().take(4).map(|c| c.rsplit('\\').next().unwrap_or(c)).collect::<Vec<_>>().join(", ")),
                Issue::Alone => format!("alone {:.0}%", h.alone * 100.0),
            };
            ModelFinding { of: of.get(model.as_str()).copied().unwrap_or(0), model, issue, count, real, cells }
        })
        .collect();
    findings.sort_by(|a, b| b.count.cmp(&a.count).then(a.model.cmp(&b.model)));
    let mut unknown: Vec<(String, u32)> = unknown.into_iter().collect();
    unknown.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut areas: Vec<([i32; 2], u32, u32)> = areas.into_iter().filter(|a| a.1 .0 > 0).map(|((x, z), (bad, n))| ([x * 32, z * 32], bad, n)).collect();
    areas.sort_by_key(|a| std::cmp::Reverse(a.1));
    areas.truncate(6);
    Critique { objects: o.len(), judged, flagged, unknown_models: unknown, findings, areas }
}

pub fn text(c: &Critique, learned: &[String], top: usize) -> String {
    let mut s = format!(
        "critique against the placement habits of {} real map(s) ({}): {} objects, {} judged, {} ({:.0}%) break a habit of their model\n",
        learned.len(),
        learned.join(", "),
        c.objects,
        c.judged,
        c.flagged,
        c.share() * 100.0
    );
    let mut by: BTreeMap<Issue, u32> = BTreeMap::new();
    for f in &c.findings {
        *by.entry(f.issue).or_default() += f.count;
    }
    s += &format!("by kind: {}\n", by.iter().map(|(k, v)| format!("{k:?} {v}")).collect::<Vec<_>>().join(", "));
    for f in c.findings.iter().take(top) {
        let short = f.model.rsplit('\\').next().unwrap_or(&f.model);
        s += &format!("  - {short}: {} of {} {} (real maps: {}), e.g. cells {}\n", f.count, f.of, f.issue.text(), f.real, f.cells.iter().map(|c| format!("[{},{}]", c[0], c[1])).collect::<Vec<_>>().join(" "));
    }
    if !c.areas.is_empty() {
        s += &format!("areas mixing themes (32x32 cells from [x0,z0]: out-of-theme / objects): {}\n", c.areas.iter().map(|a| format!("[{},{}] {}/{}", a.0[0], a.0[1], a.1, a.2)).collect::<Vec<_>>().join(", "));
    }
    if !c.unknown_models.is_empty() {
        let n: u32 = c.unknown_models.iter().map(|u| u.1).sum();
        s += &format!("not judged ({n} objects; models too rare in the real maps): {}\n", c.unknown_models.iter().take(8).map(|u| format!("{} x{}", u.0.rsplit('\\').next().unwrap_or(&u.0), u.1)).collect::<Vec<_>>().join(", "));
    }
    s
}

pub(crate) type Learned = Arc<Vec<(String, Vec<Obj>)>>;

fn cache() -> &'static Mutex<HashMap<String, Learned>> {
    static C: OnceLock<Mutex<HashMap<String, Learned>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Objects of the real maps of the learning set (loaded once per set).
pub(crate) fn real_maps(paths: &[(String, PathBuf)]) -> Result<Learned, String> {
    let key = paths.iter().map(|p| p.1.display().to_string()).collect::<Vec<_>>().join("|");
    if let Some(l) = cache().lock().unwrap().get(&key) {
        return Ok(l.clone());
    }
    let mut v = Vec::new();
    for (name, p) in paths {
        let m = Mcl::load(p).map_err(|e| format!("{}: {e}", p.display()))?;
        v.push((name.clone(), objects(&m)));
    }
    let l = Arc::new(v);
    cache().lock().unwrap().insert(key, l.clone());
    Ok(l)
}

/// Habits learned from the real maps of a patterns library, optionally leaving maps out by name.
pub fn habits_of(lib: &cabal_patterns::api::Library, leave_out: &str) -> Result<BTreeMap<String, Habit>, String> {
    let paths: Vec<(String, PathBuf)> = lib.learned().iter().map(|(p, e)| (e.profile.map.clone(), p.clone())).filter(|(n, p)| leave_out.is_empty() || (n.to_lowercase() != leave_out && stem(p) != leave_out)).collect();
    Ok(learn(&real_maps(&paths)?))
}

/// Models that the real maps build with (chains, grid-turned pieces): they belong to kits and paths, never to a scatter.
pub fn is_built(h: &Habit) -> bool {
    // a little below the critique's own thresholds, so a borderline piece is built rather than scattered
    h.count >= MIN_REAL && (h.chained >= 0.4 || h.grid >= 0.5)
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default()
}

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    let lib = super::patterns_tool::library_pub(s, a)?;
    let id = match a.str("map") {
        Some(m) => m.to_string(),
        None => s.last.clone().ok_or("no map open: call map_open first")?,
    };
    let sess = s.sessions.get(&id).ok_or_else(|| format!("unknown map session '{id}'"))?;
    let me = stem(&sess.source);
    let paths: Vec<(String, PathBuf)> = lib.learned().iter().map(|(p, e)| (e.profile.map.clone(), p.clone())).filter(|(n, p)| n.to_lowercase() != me && stem(p) != me).collect();
    if paths.is_empty() {
        return Err("no real map left to learn from (the learning set holds only the open map)".into());
    }
    let real = real_maps(&paths)?;
    let habits = learn(&real);
    let o = objects(&sess.ed.mcl);
    let c = critique(&o, &habits, (sess.ed.mcl.index_x, sess.ed.mcl.index_z));
    let names: Vec<String> = paths.iter().map(|p| p.0.clone()).collect();
    let mut t = text(&c, &names, a.u("top")?.unwrap_or(15));
    // regions of the design plan, when the AI wrote one
    let regions = super::design_plan::plan_of(s, sess).map(|plan| super::region_critique::regions(&plan, &o, &habits, &real, (sess.ed.mcl.index_x, sess.ed.mcl.index_z)));
    match &regions {
        Some(r) => t += &super::region_critique::text(r),
        None => t += "no design plan: write one with map_design_plan to get findings per region and theme\n",
    }
    let mut out = vec![Out::Text(t)];
    if a.bool("json", false) {
        out.push(Out::Structured(json!({"critique": c, "flagged_share": c.share(), "regions": regions})));
    }
    Ok(out)
}

pub fn tool_defs() -> Vec<Value> {
    vec![tool(
        "map_critique",
        "Check every object of the open map against how the real maps place its model, learned per model: in chains or alone (walls, fences), \
         yaw on a 90-degree grid or free, scale range, which models usually stand around it (theme). Returns the share of objects that break a \
         habit, findings per model with example cells, and the areas that mix themes. Run it after generating or decorating a map and fix the \
         top findings; a real map scores low (a few %). The open map is never part of its own learning set. Learning set as in patterns_style \
         (maps_dir, only, exclude); learn from many maps of the style for stable habits.",
        json!({
            "maps_dir": {"type": "string", "description": "learning set: client Data folder or a folder of .mcl maps (default: the configured Data folder)"},
            "only": {"type": "array", "items": {"type": "string"}},
            "exclude": {"type": "array", "items": {"type": "string"}},
            "refresh": {"type": "boolean"},
            "top": {"type": "integer", "minimum": 1, "maximum": 100, "description": "findings listed (default 15)"},
            "json": {"type": "boolean"}
        }),
        &[],
        true,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(model: &str, x: f32, z: f32, yaw: f32) -> Obj {
        Obj { model: model.into(), x, z, yaw, scale: 1.0, extent: 200.0, walkable: true }
    }

    /// A walled yard: wall pieces end to end on the grid, a well and palms inside.
    fn yard(ox: f32, oz: f32, wobble: f32) -> Vec<Obj> {
        let mut v = Vec::new();
        for k in 0..8 {
            v.push(obj("wall", ox + k as f32 * 200.0, oz, 90.0 + wobble * k as f32));
        }
        v.push(obj("well", ox + 700.0, oz + 300.0, 0.0));
        v.push(obj("palm", ox + 500.0, oz + 250.0, 37.0));
        v.push(obj("palm", ox + 900.0, oz + 350.0, 133.0));
        v
    }

    /// Two real maps (scale and company are judged only from habits seen on two maps), enough yards for MIN_REAL.
    fn real() -> BTreeMap<String, Habit> {
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for i in 0..MIN_REAL {
            let v = if i % 2 == 0 { &mut a } else { &mut b };
            v.extend(yard(i as f32 * 3000.0, 1000.0, 0.0));
        }
        learn(&[("a".into(), a), ("b".into(), b)])
    }

    #[test]
    fn habits_learn_chains_grid_and_company() {
        let h = real();
        assert!(h["wall"].chained > 0.9 && h["wall"].grid > 0.9, "{:?}", h["wall"]);
        assert!(h["palm"].grid < 0.5);
        assert!(h["well"].company.iter().any(|c| c == "palm"));
    }

    #[test]
    fn real_like_map_is_clean_and_scattered_walls_are_flagged() {
        let h = real();
        let mut good = Vec::new();
        for i in 0..2 {
            good.extend(yard(i as f32 * 4000.0, 9000.0, 0.0));
        }
        let c = critique(&good, &h, (0, 0));
        assert_eq!(c.flagged, 0, "{:?}", c.findings);
        // the same models scattered: walls apart and turned freely, a well among strangers
        let mut bad: Vec<Obj> = (0..8).map(|k| obj("wall", k as f32 * 900.0, 20000.0, k as f32 * 23.0)).collect();
        bad.push(obj("well", 3000.0, 15000.0, 0.0));
        bad.push(obj("rock", 3200.0, 15100.0, 0.0));
        bad.push(obj("bone", 3100.0, 14800.0, 0.0));
        let c = critique(&bad, &h, (0, 0));
        let kinds: HashSet<Issue> = c.findings.iter().map(|f| f.issue).collect();
        assert!(kinds.contains(&Issue::NotChained) && kinds.contains(&Issue::OffGrid) && kinds.contains(&Issue::OutOfContext), "{:?}", c.findings);
        assert!(c.share() > 0.8);
    }
}
