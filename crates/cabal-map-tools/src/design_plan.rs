//! `map_design_plan`: the AI's plan for a map before it builds: a core idea, named regions with a theme and a
//! landmark, and passages between them. Level design practice (plan first: idea, named areas, connections, one
//! landmark each) and plan-then-build pipelines (Word2World) both start here. The editor validates the plan against
//! the map (overlaps, connectivity, walkable routes) and reports per region what has been built so far; the critique
//! and the region overlay read it. Stored with the session and as `<workspace>/plans/<map>.plan.json`.
use super::{tool, Out, Session, Sessions, ToolResult, A};
use cabal_map::mcl::{decode_cp949, Mcl, ATTR_BLOCKED, CELL};
use cabal_map::walk::find_path;
use cabal_terraingen::Shape;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;

pub const OWNS: [&str; 1] = ["map_design_plan"];
// the plan changes no map data
pub const READ_ONLY: [&str; 1] = ["map_design_plan"];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlanRegion {
    pub name: String,
    /// What the region is about: "oil field", "bone graveyard", "oasis camp".
    pub theme: String,
    /// Cells: {"rect": {x0,z0,x1,z1}}, {"circle": {cx,cz,r}} or {"polygon": {points}}.
    pub shape: Shape,
    /// The one model the region is recognised by (its focal point).
    #[serde(default)]
    pub landmark: Option<String>,
    #[serde(default)]
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Passage {
    pub from: String,
    pub to: String,
}

#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DesignPlan {
    /// The core idea of the map in one sentence.
    pub concept: String,
    pub regions: Vec<PlanRegion>,
    pub passages: Vec<Passage>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RegionStatus {
    pub name: String,
    pub theme: String,
    pub cells: usize,
    pub walkable_share: f32,
    pub objects: usize,
    pub distinct_models: usize,
    /// Model folders of the objects inside with their counts (a mix of many folders = a mix of themes).
    pub folders: Vec<(String, usize)>,
    pub landmark_placed: Option<bool>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub problems: Vec<String>,
    pub regions: Vec<RegionStatus>,
    /// Share of the map's walkable cells inside some region.
    pub walkable_covered: f32,
}

fn in_map(s: &Shape) -> bool {
    match s {
        Shape::Circle { cx, cz, r } => cx.is_finite() && cz.is_finite() && *r > 0.0 && (0.0..=256.0).contains(cx) && (0.0..=256.0).contains(cz),
        Shape::Rect { x0, z0, x1, z1 } => x0 <= x1 && z0 <= z1 && *x0 >= 0 && *z0 >= 0 && *x1 <= 255 && *z1 <= 255,
        Shape::Polygon { points } => points.len() >= 3 && points.iter().all(|p| p[0].is_finite() && p[1].is_finite() && (0.0..=256.0).contains(&p[0]) && (0.0..=256.0).contains(&p[1])),
    }
}

/// Cells of a shape (cx * 256 + cz).
pub fn cells(s: &Shape) -> Vec<usize> {
    let (x0, z0, x1, z1) = match s {
        Shape::Circle { cx, cz, r } => ((cx - r).floor(), (cz - r).floor(), (cx + r).ceil(), (cz + r).ceil()),
        Shape::Rect { x0, z0, x1, z1 } => (*x0 as f32, *z0 as f32, *x1 as f32, *z1 as f32),
        Shape::Polygon { points } => (
            points.iter().map(|p| p[0]).fold(f32::MAX, f32::min).floor(),
            points.iter().map(|p| p[1]).fold(f32::MAX, f32::min).floor(),
            points.iter().map(|p| p[0]).fold(f32::MIN, f32::max).ceil(),
            points.iter().map(|p| p[1]).fold(f32::MIN, f32::max).ceil(),
        ),
    };
    let mut v = Vec::new();
    for cx in (x0.max(0.0) as usize)..=(x1.min(255.0) as usize) {
        for cz in (z0.max(0.0) as usize)..=(z1.min(255.0) as usize) {
            if s.contains_cell(cx, cz) {
                v.push(cx * 256 + cz);
            }
        }
    }
    v
}

/// Walkable cell of the region closest to its centre (route checks start there).
fn hub(m: &Mcl, cs: &[usize]) -> Option<(i32, i32)> {
    let n = cs.len().max(1) as f32;
    let (mx, mz) = (cs.iter().map(|&k| (k / 256) as f32).sum::<f32>() / n, cs.iter().map(|&k| (k % 256) as f32).sum::<f32>() / n);
    cs.iter().filter(|&&k| m.attr[k] & ATTR_BLOCKED == 0).min_by(|&&a, &&b| {
        let d = |k: usize| ((k / 256) as f32 - mx).powi(2) + ((k % 256) as f32 - mz).powi(2);
        d(a).partial_cmp(&d(b)).unwrap()
    }).map(|&k| ((k / 256) as i32, (k % 256) as i32))
}

fn folder(model: &str) -> String {
    let parts: Vec<&str> = model.split(['\\', '/']).collect();
    // object\desert\x.ebm -> desert; boss\boss_por\x.ebm -> boss_por
    let p = if parts.len() >= 2 { parts[parts.len() - 2] } else { "" };
    p.to_lowercase()
}

pub fn check(plan: &DesignPlan, m: &Mcl) -> Check {
    let mut problems = Vec::new();
    if plan.concept.trim().is_empty() {
        problems.push("no concept: write the core idea of the map in one sentence first".into());
    }
    if plan.regions.len() < 2 {
        problems.push("fewer than 2 regions: split the map into named regions".into());
    }
    let mut names = HashSet::new();
    for r in &plan.regions {
        if r.name.trim().is_empty() {
            problems.push("a region has no name".into());
        } else if !names.insert(r.name.to_lowercase()) {
            problems.push(format!("region name '{}' is used twice", r.name));
        }
        if r.theme.trim().is_empty() {
            problems.push(format!("region '{}' has no theme (what is it about?)", r.name));
        }
        if r.landmark.as_deref().unwrap_or("").trim().is_empty() {
            problems.push(format!("region '{}' has no landmark (the one model it is recognised by)", r.name));
        }
        if !in_map(&r.shape) {
            problems.push(format!("region '{}': shape is invalid or outside the map", r.name));
        }
    }
    let masks: Vec<Vec<usize>> = plan.regions.iter().map(|r| if in_map(&r.shape) { cells(&r.shape) } else { Vec::new() }).collect();
    for (r, c) in plan.regions.iter().zip(&masks) {
        if !c.is_empty() && c.len() < 100 {
            problems.push(format!("region '{}' is only {} cells: too small to be a region (a point of interest belongs inside a region)", r.name, c.len()));
        }
    }
    for i in 0..masks.len() {
        let a: HashSet<usize> = masks[i].iter().copied().collect();
        for j in i + 1..masks.len() {
            let n = masks[j].iter().filter(|k| a.contains(k)).count();
            let small = masks[i].len().min(masks[j].len()).max(1);
            if n * 10 > small {
                problems.push(format!("regions '{}' and '{}' overlap by {n} cells", plan.regions[i].name, plan.regions[j].name));
            }
        }
    }
    // passages: known names, a connected graph, and a walkable route on the map
    let idx: HashMap<String, usize> = plan.regions.iter().enumerate().map(|(i, r)| (r.name.to_lowercase(), i)).collect();
    let mut parent: Vec<usize> = (0..plan.regions.len()).collect();
    fn find(p: &mut [usize], x: usize) -> usize {
        if p[x] != x {
            let r = find(p, p[x]);
            p[x] = r;
        }
        p[x]
    }
    for p in &plan.passages {
        match (idx.get(&p.from.to_lowercase()), idx.get(&p.to.to_lowercase())) {
            (Some(&a), Some(&b)) => {
                let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                parent[ra] = rb;
                match (hub(m, &masks[a]), hub(m, &masks[b])) {
                    (Some(ha), Some(hb)) => {
                        if find_path(&m.attr, ha, hb).is_err() {
                            problems.push(format!("passage '{}' -> '{}': no walkable route on the map yet (cut a passage through the ridge)", p.from, p.to));
                        }
                    }
                    _ => problems.push(format!("passage '{}' -> '{}': a region has no walkable cell", p.from, p.to)),
                }
            }
            _ => problems.push(format!("passage '{}' -> '{}': unknown region name", p.from, p.to)),
        }
    }
    if plan.regions.len() >= 2 {
        let roots: HashSet<usize> = (0..plan.regions.len()).map(|i| find(&mut parent, i)).collect();
        if roots.len() > 1 {
            problems.push(format!("the passages leave the regions in {} separate groups: every region must be reachable", roots.len()));
        }
    }
    // status per region: what has been built inside
    let names_of: Vec<String> = m.stuffs.iter().map(|s| decode_cp949(&s.name).to_lowercase().replace('/', "\\")).collect();
    let mut owner = vec![usize::MAX; 65536];
    for (i, c) in masks.iter().enumerate() {
        for &k in c {
            if owner[k] == usize::MAX {
                owner[k] = i;
            }
        }
    }
    let mut objs: Vec<Vec<String>> = vec![Vec::new(); plan.regions.len()];
    for e in &m.entities {
        let (cx, cz) = ((e.pos[0] / CELL).floor() as i64 - m.index_x as i64 * 256, (e.pos[2] / CELL).floor() as i64 - m.index_z as i64 * 256);
        if !(0..256).contains(&cx) || !(0..256).contains(&cz) {
            continue;
        }
        let o = owner[cx as usize * 256 + cz as usize];
        if o != usize::MAX {
            if let Some(n) = usize::try_from(e.stuff).ok().and_then(|i| names_of.get(i)) {
                objs[o].push(n.clone());
            }
        }
    }
    let regions = plan
        .regions
        .iter()
        .zip(&masks)
        .zip(&objs)
        .map(|((r, c), o)| {
            let mut f: BTreeMap<String, usize> = BTreeMap::new();
            for n in o {
                *f.entry(folder(n)).or_default() += 1;
            }
            let mut folders: Vec<(String, usize)> = f.into_iter().collect();
            folders.sort_by_key(|f| std::cmp::Reverse(f.1));
            let distinct: HashSet<&String> = o.iter().collect();
            let lm = r.landmark.as_ref().filter(|l| !l.trim().is_empty()).map(|l| {
                let want = l.to_lowercase().replace('/', "\\");
                o.iter().any(|n| n == &want || n.ends_with(&format!("\\{want}")) || want.ends_with(&format!("\\{n}")))
            });
            RegionStatus {
                name: r.name.clone(),
                theme: r.theme.clone(),
                cells: c.len(),
                walkable_share: c.iter().filter(|&&k| m.attr[k] & ATTR_BLOCKED == 0).count() as f32 / c.len().max(1) as f32,
                objects: o.len(),
                distinct_models: distinct.len(),
                folders,
                landmark_placed: lm,
            }
        })
        .collect();
    let walk: Vec<usize> = (0..65536).filter(|&k| m.attr[k] & ATTR_BLOCKED == 0).collect();
    let covered = walk.iter().filter(|&&k| owner[k] != usize::MAX).count() as f32 / walk.len().max(1) as f32;
    Check { problems, regions, walkable_covered: covered }
}

pub fn text(plan: &DesignPlan, c: &Check) -> String {
    let mut s = format!("design plan: \"{}\", {} regions, {} passages; {:.0}% of the walkable ground lies in a region\n", plan.concept, plan.regions.len(), plan.passages.len(), c.walkable_covered * 100.0);
    if c.problems.is_empty() {
        s += "no problems\n";
    } else {
        s += &format!("{} problem(s):\n", c.problems.len());
        for p in &c.problems {
            s += &format!("  - {p}\n");
        }
    }
    for r in &c.regions {
        let lm = match r.landmark_placed {
            Some(true) => "landmark placed",
            Some(false) => "landmark NOT placed yet",
            None => "no landmark",
        };
        s += &format!(
            "  [{}] {}: {} cells, {:.0}% walkable, {} objects of {} models, {lm}; model folders: {}\n",
            r.name,
            r.theme,
            r.cells,
            r.walkable_share * 100.0,
            r.objects,
            r.distinct_models,
            r.folders.iter().take(5).map(|f| format!("{} {}", f.0, f.1)).collect::<Vec<_>>().join(", ")
        );
    }
    s
}

/// File name stem of the plan: the map's stem with only safe characters (a new map's source is "<new map>").
fn plan_stem(sess_source: &std::path::Path) -> String {
    let stem = sess_source.file_stem().map(|x| x.to_string_lossy().to_string()).unwrap_or_default();
    let s: String = stem.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect();
    let s = s.trim_matches(|c| c == '_' || c == '.').to_string();
    if s.is_empty() { "map".into() } else { s }
}

fn plan_path_in(workspace: &std::path::Path, sess_source: &std::path::Path) -> PathBuf {
    workspace.join("plans").join(format!("{}.plan.json", plan_stem(sess_source)))
}

fn plan_path(s: &Sessions, sess_source: &std::path::Path) -> PathBuf {
    plan_path_in(&s.cfg.workspace, sess_source)
}

/// The plan of a session: in memory, else from the sidecar file of the map in `workspace`.
pub fn plan_for(workspace: &std::path::Path, sess: &Session) -> Option<DesignPlan> {
    sess.plan.clone().or_else(|| std::fs::read_to_string(plan_path_in(workspace, &sess.source)).ok().and_then(|t| serde_json::from_str(&t).ok()))
}

pub fn plan_of(s: &Sessions, sess: &Session) -> Option<DesignPlan> {
    plan_for(&s.cfg.workspace, sess)
}

pub(crate) fn call(s: &mut Sessions, _name: &str, a: &A) -> ToolResult {
    let action = a.str("action").unwrap_or(if a.0.get("plan").is_some() { "set" } else { "get" });
    let id = match a.str("map") {
        Some(m) => m.to_string(),
        None => s.last.clone().ok_or("no map open: call map_open first")?,
    };
    let source = s.sessions.get(&id).ok_or_else(|| format!("unknown map session '{id}'"))?.source.clone();
    let path = plan_path(s, &source);
    match action {
        "set" => {
            let plan: DesignPlan = serde_json::from_value(a.0.get("plan").cloned().ok_or("action set needs 'plan'")?).map_err(|e| format!("plan: {e}"))?;
            let sess = s.sessions.get_mut(&id).unwrap();
            let c = check(&plan, &sess.ed.mcl);
            sess.plan = Some(plan.clone());
            if let Some(d) = path.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            std::fs::write(&path, serde_json::to_string_pretty(&plan).unwrap()).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(vec![Out::Text(format!("plan stored ({})\n{}", path.display(), text(&plan, &c))), Out::Structured(json!({"check": c}))])
        }
        "get" => {
            let sess = s.sessions.get(&id).unwrap();
            let plan = plan_of(s, sess).ok_or("no design plan for this map yet: call map_design_plan with action=set and a plan (concept, regions with name/theme/shape/landmark, passages)")?;
            let c = check(&plan, &sess.ed.mcl);
            Ok(vec![Out::Text(text(&plan, &c)), Out::Structured(json!({"plan": plan, "check": c}))])
        }
        "clear" => {
            s.sessions.get_mut(&id).unwrap().plan = None;
            let _ = std::fs::remove_file(&path);
            Ok(vec![Out::Text("design plan removed".into())])
        }
        x => Err(format!("unknown action '{x}' (set, get, clear)")),
    }
}

pub fn tool_defs() -> Vec<Value> {
    let shape = json!({"description": "cells: {\"rect\": {x0,z0,x1,z1}} (inclusive), {\"circle\": {cx,cz,r}} or {\"polygon\": {points: [[x,z],...]}}"});
    vec![tool(
        "map_design_plan",
        "The design plan of the open map: write it BEFORE building (level design practice and plan-then-build AI pipelines both start here). \
         A concept (the core idea in one sentence), named regions each with a theme (what it is about: 'oil field', 'oasis camp', 'bone graveyard'), \
         a shape in cells and a landmark model (the one thing it is recognised by), and passages between regions. action=set stores and checks it \
         (overlaps, regions too small, missing theme/landmark, passages that leave regions unreachable or have no walkable route on the map yet); \
         action=get re-checks it against the current map and reports per region what has been built (objects, model folders = theme mix, landmark \
         placed or not). map_generation_brief returns region boxes to start from; map_critique and the map_view 'plan' overlay read the plan.",
        json!({
            "action": {"type": "string", "enum": ["set", "get", "clear"], "description": "default: set when 'plan' is given, else get"},
            "plan": {"type": "object", "properties": {
                "concept": {"type": "string"},
                "regions": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "theme": {"type": "string"}, "shape": shape, "landmark": {"type": "string", "description": "model path"}, "notes": {"type": "string"}}, "required": ["name", "theme", "shape"]}},
                "passages": {"type": "array", "items": {"type": "object", "properties": {"from": {"type": "string"}, "to": {"type": "string"}}, "required": ["from", "to"]}}
            }}
        }),
        &[],
        true,
    )]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region(name: &str, theme: &str, r: [i32; 4]) -> PlanRegion {
        PlanRegion { name: name.into(), theme: theme.into(), shape: Shape::Rect { x0: r[0], z0: r[1], x1: r[2], z1: r[3] }, landmark: Some("Object\\test\\house.EBM".into()), notes: String::new() }
    }

    #[test]
    fn a_good_plan_passes_and_reports_what_is_built() {
        let m = cabal_map::testdata::tiny_mcl();
        let plan = DesignPlan { concept: "two camps".into(), regions: vec![region("north", "camp", [10, 10, 100, 100]), region("south", "ruin", [120, 120, 240, 240])], passages: vec![Passage { from: "north".into(), to: "south".into() }] };
        let c = check(&plan, &m);
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert_eq!(c.regions.len(), 2);
        assert!(c.regions[0].cells == 91 * 91);
    }

    #[test]
    fn plan_file_name_is_safe() {
        assert_eq!(plan_stem(std::path::Path::new("<new map>")), "new_map");
        assert_eq!(plan_stem(std::path::Path::new("C:/maps/world_02.mcl")), "world_02");
        assert_eq!(plan_stem(std::path::Path::new("")), "map");
    }

    #[test]
    fn problems_are_named() {
        let m = cabal_map::testdata::tiny_mcl();
        let mut a = region("a", "", [10, 10, 100, 100]);
        a.landmark = None;
        let plan = DesignPlan {
            concept: String::new(),
            regions: vec![a, region("b", "x", [50, 50, 150, 150]), region("c", "y", [200, 200, 204, 204]), region("b", "z", [0, 200, 30, 250]), region("d", "w", [250, 10, 300, 40])],
            passages: vec![Passage { from: "a".into(), to: "nowhere".into() }],
        };
        let p = check(&plan, &m).problems.join("\n");
        for want in ["no concept", "has no theme", "no landmark", "overlap", "too small", "used twice", "unknown region", "separate groups", "outside the map"] {
            assert!(p.contains(want), "missing '{want}' in:\n{p}");
        }
    }
}
