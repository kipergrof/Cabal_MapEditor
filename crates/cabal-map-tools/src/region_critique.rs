//! Region part of `map_critique`: every region of the design plan against real areas of the same size (how many
//! different models, how dense) and against its own main models (objects that never stand with them on the real maps
//! are foreign to the theme), plus whether its landmark stands. Findings name the region and the models, so the AI
//! gets outside feedback it can act on instead of judging its own work.
use super::critique::{Habit, Obj};
use super::design_plan::{cells, DesignPlan};
use cabal_map::mcl::CELL;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Real areas of one size: distinct models and objects per 100 cells, p10 / p50 / p90 over windows with objects.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct AreaStats {
    pub side: usize,
    pub distinct: [f32; 3],
    pub per100: [f32; 3],
}

fn pct(v: &mut [f32], f: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f32 * f).round() as usize]
}

/// Windows of `side` cells (stride side/2) over the real maps; windows with fewer than 5 objects are mountains or
/// void and do not count.
pub fn area_stats(real: &[(String, Vec<Obj>)], side: usize) -> AreaStats {
    let side = side.clamp(8, 256);
    let stride = (side / 2).max(4);
    let (mut d, mut p) = (Vec::new(), Vec::new());
    for (_, o) in real {
        let mut x0 = 0;
        while x0 + side <= 256 {
            let mut z0 = 0;
            while z0 + side <= 256 {
                let (lo_x, hi_x, lo_z, hi_z) = (x0 as f32 * CELL, (x0 + side) as f32 * CELL, z0 as f32 * CELL, (z0 + side) as f32 * CELL);
                let mut n = 0;
                let mut set: HashSet<&str> = HashSet::new();
                for q in o {
                    if q.x >= lo_x && q.x < hi_x && q.z >= lo_z && q.z < hi_z {
                        n += 1;
                        set.insert(q.model.as_str());
                    }
                }
                if n >= 5 {
                    d.push(set.len() as f32);
                    p.push(n as f32 * 100.0 / (side * side) as f32);
                }
                z0 += stride;
            }
            x0 += stride;
        }
    }
    AreaStats { side, distinct: [pct(&mut d, 0.1), pct(&mut d, 0.5), pct(&mut d, 0.9)], per100: [pct(&mut p, 0.1), pct(&mut p, 0.5), pct(&mut p, 0.9)] }
}

#[derive(Clone, Debug, Serialize)]
pub struct RegionFinding {
    pub name: String,
    pub theme: String,
    pub cells: usize,
    pub objects: usize,
    pub distinct: usize,
    pub per100: f32,
    pub real: AreaStats,
    /// The region's most used models (what it reads as).
    pub main: Vec<String>,
    /// Models that never stand with the main models on the real maps, with counts.
    pub foreign: Vec<(String, usize)>,
    pub foreign_objects: usize,
    pub landmark_placed: Option<bool>,
    pub problems: Vec<String>,
}

fn short(m: &str) -> &str {
    m.rsplit(['\\', '/']).next().unwrap_or(m)
}

pub fn regions(plan: &DesignPlan, o: &[Obj], habits: &BTreeMap<String, Habit>, real: &[(String, Vec<Obj>)], index: (i32, i32)) -> Vec<RegionFinding> {
    let mut stats_by_side: HashMap<usize, AreaStats> = HashMap::new();
    let mut out = Vec::new();
    for r in &plan.regions {
        let cs = cells(&r.shape);
        if cs.is_empty() {
            continue;
        }
        let set: HashSet<usize> = cs.iter().copied().collect();
        let inside: Vec<&Obj> = o
            .iter()
            .filter(|q| {
                let (cx, cz) = ((q.x / CELL).floor() as i64 - index.0 as i64 * 256, (q.z / CELL).floor() as i64 - index.1 as i64 * 256);
                (0..256).contains(&cx) && (0..256).contains(&cz) && set.contains(&(cx as usize * 256 + cz as usize))
            })
            .collect();
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        for q in &inside {
            *count.entry(q.model.as_str()).or_default() += 1;
        }
        // compare with real areas of the same size (rounded to 8 cells so regions share the scan)
        let side = (((cs.len() as f32).sqrt() / 8.0).round() as usize * 8).clamp(16, 128);
        let real_stats = *stats_by_side.entry(side).or_insert_with(|| area_stats(real, side));
        let per100 = inside.len() as f32 * 100.0 / cs.len() as f32;
        let mut by: Vec<(&str, usize)> = count.iter().map(|(k, v)| (*k, *v)).collect();
        by.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
        // main models: the most used one, then (by use) the models that stand with it on the real maps, up to 5;
        // a big intruder does not become part of the theme just because it is common in the region
        let together = |a: &str, b: &str| habits.get(a).is_some_and(|h| h.company.iter().any(|c| c == b)) || habits.get(b).is_some_and(|h| h.company.iter().any(|c| c == a));
        let mut main: Vec<&str> = Vec::new();
        for (m, _) in by.iter().filter(|(m, _)| habits.contains_key(*m)) {
            if main.len() >= 5 {
                break;
            }
            if main.is_empty() || main.iter().any(|k| together(k, m)) {
                main.push(m);
            }
        }
        let main_set: HashSet<&str> = main.iter().copied().collect();
        // foreign: known on two maps or more, never in the company of a main model and no main model in its company
        let mut foreign: Vec<(String, usize)> = Vec::new();
        for (m, n) in &by {
            if main_set.contains(m) {
                continue;
            }
            let Some(h) = habits.get(*m).filter(|h| h.maps >= 2) else { continue };
            let with_main = h.company.iter().any(|c| main_set.contains(c.as_str())) || main.iter().any(|mm| habits.get(*mm).is_some_and(|hm| hm.company.iter().any(|c| c == m)));
            if !with_main {
                foreign.push((m.to_string(), *n));
            }
        }
        let foreign_objects: usize = foreign.iter().map(|f| f.1).sum();
        let landmark_placed = r.landmark.as_ref().filter(|l| !l.trim().is_empty()).map(|l| {
            let want = l.to_lowercase().replace('/', "\\");
            count.keys().any(|n| *n == want || n.ends_with(&format!("\\{want}")) || want.ends_with(&format!("\\{n}")))
        });
        let mut problems = Vec::new();
        if count.len() as f32 > real_stats.distinct[2] && real_stats.distinct[2] > 0.0 {
            problems.push(format!("mixes {} different models; real areas of this size use {:.0} (at most {:.0}): keep the theme's models, drop the others", count.len(), real_stats.distinct[1], real_stats.distinct[2]));
        }
        if per100 < real_stats.per100[0] {
            problems.push(format!("nearly empty: {per100:.1} objects per 100 cells (real {:.1}..{:.1})", real_stats.per100[0], real_stats.per100[2]));
        } else if per100 > real_stats.per100[2] {
            problems.push(format!("over-cluttered: {per100:.1} objects per 100 cells (real {:.1}..{:.1})", real_stats.per100[0], real_stats.per100[2]));
        }
        if !inside.is_empty() && foreign_objects * 100 > inside.len() * 15 {
            problems.push(format!(
                "{foreign_objects} of {} objects are foreign to the region's main models ({}): {}",
                inside.len(),
                main.iter().map(|m| short(m)).collect::<Vec<_>>().join(", "),
                foreign.iter().take(4).map(|f| format!("{} x{}", short(&f.0), f.1)).collect::<Vec<_>>().join(", ")
            ));
        }
        if landmark_placed == Some(false) {
            problems.push(format!("its landmark {} is not placed yet", short(r.landmark.as_deref().unwrap_or(""))));
        }
        // the theme must show: a theme word that is part of real model names (bone, oil, skull...) needs such objects here
        for w in r.theme.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 3) {
            let known: Vec<&String> = habits.keys().filter(|k| short(k).contains(w)).collect();
            // three models at least: a word that is in one stray file name (field -> f_fieldhouse01) is no theme word
            if known.len() >= 3 && !count.keys().any(|m| short(m).contains(w)) {
                problems.push(format!("nothing in it says '{w}' although {} real models do (e.g. {}): map_examples keywords [\"{w}\"]", known.len(), known.iter().take(3).map(|k| short(k)).collect::<Vec<_>>().join(", ")));
            }
        }
        out.push(RegionFinding {
            name: r.name.clone(),
            theme: r.theme.clone(),
            cells: cs.len(),
            objects: inside.len(),
            distinct: count.len(),
            per100,
            real: real_stats,
            main: main.iter().map(|m| m.to_string()).collect(),
            foreign,
            foreign_objects,
            landmark_placed,
            problems,
        });
    }
    // regions with different themes must not look alike: two of their three main models shared
    for i in 0..out.len() {
        for j in 0..out.len() {
            if i == j || out[i].theme.eq_ignore_ascii_case(&out[j].theme) {
                continue;
            }
            let a: HashSet<&String> = out[i].main.iter().take(3).collect();
            let shared: Vec<String> = out[j].main.iter().take(3).filter(|m| a.contains(m)).map(|m| short(m).to_string()).collect();
            if shared.len() >= 2 {
                let msg = format!("looks like '{}' ({} both): give each region its own models (map_examples for its theme)", out[j].name, shared.join(", "));
                out[i].problems.push(msg);
            }
        }
    }
    out
}

pub fn text(f: &[RegionFinding]) -> String {
    let bad = f.iter().filter(|r| !r.problems.is_empty()).count();
    let mut s = format!("regions of the design plan: {} of {} with findings\n", bad, f.len());
    for r in f {
        s += &format!("  [{}] {}: {} objects of {} models, {:.1} per 100 cells; reads as {}\n", r.name, r.theme, r.objects, r.distinct, r.per100, if r.main.is_empty() { "nothing yet".to_string() } else { r.main.iter().take(3).map(|m| short(m)).collect::<Vec<_>>().join(", ") });
        for p in &r.problems {
            s += &format!("      - {p}\n");
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::critique::learn;
    use crate::design_plan::PlanRegion;
    use cabal_terraingen::Shape;

    fn obj(model: &str, x: f32, z: f32) -> Obj {
        Obj { model: model.into(), x, z, yaw: 0.0, scale: 1.0, extent: 100.0, walkable: true }
    }

    /// Real maps: oil fields (tank + barrels) and bone fields (skulls + bones), never mixed.
    fn real() -> Vec<(String, Vec<Obj>)> {
        let mut maps = Vec::new();
        for m in 0..2 {
            let mut v = Vec::new();
            for i in 0..8 {
                let (ox, oz) = (2000.0 + i as f32 * 2500.0, 3000.0);
                v.push(obj("oiltank", ox, oz));
                for k in 0..4 {
                    v.push(obj("barrel", ox + 300.0 + k as f32 * 150.0, oz + 200.0));
                }
                let oz = 15000.0;
                v.push(obj("skull", ox, oz));
                for k in 0..4 {
                    v.push(obj("bone", ox + 250.0, oz + k as f32 * 150.0));
                }
            }
            maps.push((format!("m{m}"), v));
        }
        maps
    }

    #[test]
    fn foreign_models_and_missing_landmark_are_named() {
        let r = real();
        let habits = learn(&r);
        let region = PlanRegion { name: "Oil Seep".into(), theme: "oil field".into(), shape: Shape::Rect { x0: 10, z0: 10, x1: 49, z1: 49 }, landmark: Some("pump".into()), notes: String::new() };
        let plan = DesignPlan { concept: "x".into(), regions: vec![region], passages: vec![] };
        // the oil field plus bones dropped into it
        let mut o = vec![obj("oiltank", 2500.0, 2500.0)];
        for k in 0..6 {
            o.push(obj("barrel", 2800.0 + k as f32 * 150.0, 2700.0));
        }
        for k in 0..5 {
            o.push(obj("bone", 4000.0, 3000.0 + k as f32 * 150.0));
        }
        let f = regions(&plan, &o, &habits, &r, (0, 0));
        let p = f[0].problems.join("\n");
        assert!(f[0].main.iter().any(|m| m == "barrel"), "{:?}", f[0].main);
        assert!(p.contains("foreign") && p.contains("bone"), "{p}");
        assert!(p.contains("landmark pump is not placed"), "{p}");
        // the clean oil field: no foreign finding
        let clean: Vec<Obj> = o.iter().filter(|q| q.model != "bone").cloned().collect();
        let f = regions(&plan, &clean, &habits, &r, (0, 0));
        assert!(!f[0].problems.iter().any(|p| p.contains("foreign")), "{:?}", f[0].problems);
    }
}
