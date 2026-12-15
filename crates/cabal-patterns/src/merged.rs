//! The merged profile of a set of maps: ranges of every scored number, template groups, model rules and negative
//! patterns. Excluded maps (user list, empty maps, duplicates) do not enter it.
use crate::areas::{self, Window, NF};
use crate::cache::{matches, read_grid, CacheEntry, RefGrid};
use crate::extract::N;
use crate::grid::{pct, round};
use crate::profile::{clean_json, flatten, MapProfile, SCHEMA};
use crate::score::METRICS;
use crate::terrain::Landform;
use crate::walknet::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Range {
    pub p10: f32,
    pub p50: f32,
    pub p90: f32,
    pub min: f32,
    pub max: f32,
    pub n: u32,
}

impl Range {
    pub fn of(v: &[f32]) -> Range {
        Range { p10: round(pct(v, 10.0), 3), p50: round(pct(v, 50.0), 3), p90: round(pct(v, 90.0), 3), min: round(v.iter().copied().fold(f32::MAX, f32::min), 3), max: round(v.iter().copied().fold(f32::MIN, f32::max), 3), n: v.len() as u32 }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Example {
    pub map: String,
    /// Cell rectangle [x0, z0, x1, z1] (inclusive).
    pub rect: [u16; 4],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Group {
    pub id: u32,
    /// Built from the measured traits, e.g. "corridors between cliffs, dense objects".
    pub name: String,
    /// Share of all learned windows.
    pub share: f32,
    /// In how many maps it occurs.
    pub maps: u32,
    /// Centroid in plain units (feature name -> value).
    pub traits: BTreeMap<String, f32>,
    pub centre: Vec<f32>,
    pub examples: Vec<Example>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ModelRule {
    pub model: String,
    pub count: u32,
    pub maps: u32,
    /// Scale p10 / p50 / p90 (count-weighted over maps), share on walkable cells, slope under it p90 (deg).
    pub scale: [f32; 3],
    pub on_walkable: f32,
    pub slope_p90: f32,
    pub landform: Landform,
    /// Plain-language rule when the data is one-sided enough, e.g. "never on walkable cells".
    pub rule: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Exclusion {
    pub map: String,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MergedProfile {
    pub schema: String,
    pub maps: Vec<String>,
    pub excluded: Vec<Exclusion>,
    /// Scored numbers over the learned maps (metric path -> range).
    pub ranges: BTreeMap<String, Range>,
    /// Share of maps of each terrain kind.
    pub kinds: BTreeMap<String, u32>,
    pub groups: Vec<Group>,
    /// Per-feature scale for area distances (see areas::FEATURES).
    pub feature_scale: Vec<f32>,
    pub model_rules: Vec<ModelRule>,
    /// Model pairs never placed within 500 units in any learned map where both are common: (a, b, total expected).
    pub never_together: Vec<(String, String, f32)>,
    /// Model pairs placed together far above chance in several maps: (a, b, maps, mean lift).
    pub together: Vec<(String, String, u32, f32)>,
    /// Model themes, roles and colours (issue #35); free-form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<serde_json::Value>,
}

/// Why a map should not be learned from, if anything.
pub fn auto_exclusion(p: &MapProfile) -> Option<String> {
    if p.walk.walkable_share > 0.95 && p.objects.models < 20 {
        return Some("no structure (whole map walkable, almost no objects): empty or test map".into());
    }
    if p.walk.walkable_share < 0.002 {
        return Some("no walkable cells".into());
    }
    None
}

/// Near-identical maps: >= 90 % of the walkable cells shared (intersection / union) and cell heights differ by < 30 units on average.
pub fn same_map(a: &RefGrid, b: &RefGrid) -> bool {
    // overlap of the walkable cells (intersection / union): plain cell agreement is high for any two mostly blocked maps
    let (both, any) = a.walk.iter().zip(&b.walk).fold((0usize, 0usize), |(i, u), (x, y)| (i + (*x && *y) as usize, u + (*x || *y) as usize));
    if any == 0 || (both as f32) < 0.9 * any as f32 {
        return false;
    }
    let dh = a.hc.iter().zip(&b.hc).map(|(x, y)| (x - y).abs()).sum::<f32>() / (N * N) as f32;
    dh < 30.0
}

fn kmeans(pts: &[Vec<f32>], k: usize, seed: u64) -> (Vec<Vec<f32>>, Vec<usize>, f32) {
    let mut rng = Rng(seed);
    let d2 = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>();
    let mut c: Vec<Vec<f32>> = vec![pts[rng.below(pts.len())].clone()];
    while c.len() < k {
        let w: Vec<f32> = pts.iter().map(|p| c.iter().map(|q| d2(p, q)).fold(f32::MAX, f32::min)).collect();
        let tot: f32 = w.iter().sum();
        let mut r = rng.f() * tot;
        let mut pick = 0;
        for (i, v) in w.iter().enumerate() {
            r -= v;
            if r <= 0.0 {
                pick = i;
                break;
            }
        }
        c.push(pts[pick].clone());
    }
    let mut asg = vec![0usize; pts.len()];
    for _ in 0..40 {
        let mut changed = false;
        for (i, p) in pts.iter().enumerate() {
            let best = (0..k).min_by(|a, b| d2(p, &c[*a]).partial_cmp(&d2(p, &c[*b])).unwrap()).unwrap();
            if best != asg[i] {
                asg[i] = best;
                changed = true;
            }
        }
        for (j, cj) in c.iter_mut().enumerate() {
            let mem: Vec<&Vec<f32>> = pts.iter().zip(&asg).filter(|(_, a)| **a == j).map(|(p, _)| p).collect();
            if mem.is_empty() {
                continue;
            }
            for f in 0..cj.len() {
                cj[f] = mem.iter().map(|p| p[f]).sum::<f32>() / mem.len() as f32;
            }
        }
        if !changed {
            break;
        }
    }
    let inertia = pts.iter().zip(&asg).map(|(p, a)| d2(p, &c[*a])).sum();
    (c, asg, inertia)
}

/// Silhouette on a sample (higher = better separated groups).
fn silhouette(pts: &[Vec<f32>], asg: &[usize], k: usize) -> f32 {
    let d = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>().sqrt();
    let step = (pts.len() / 600).max(1);
    let idx: Vec<usize> = (0..pts.len()).step_by(step).collect();
    let mut s = 0f32;
    for &i in &idx {
        let mut sum = vec![0f32; k];
        let mut cnt = vec![0usize; k];
        for &j in &idx {
            if j != i {
                sum[asg[j]] += d(&pts[i], &pts[j]);
                cnt[asg[j]] += 1;
            }
        }
        let a = if cnt[asg[i]] > 0 { sum[asg[i]] / cnt[asg[i]] as f32 } else { 0.0 };
        let b = (0..k).filter(|c| *c != asg[i] && cnt[*c] > 0).map(|c| sum[c] / cnt[c] as f32).fold(f32::MAX, f32::min);
        if b < f32::MAX {
            s += (b - a) / a.max(b).max(1e-6);
        }
    }
    s / idx.len().max(1) as f32
}

/// Group name from the measured centre (natural units).
pub fn name_group(c: &[f32], median_density: f32) -> String {
    let mut parts = Vec::new();
    let walk = c[0];
    let lf_names = ["plain", "hill", "valley", "plateau", "cliff", "ridge", "rim mountains", "basin"];
    let (lk, lv) = (9..17).map(|k| (k, c[k])).fold((9, -1.0), |a, b| if b.1 > a.1 { b } else { a });
    if c[24] > 0.5 {
        parts.push("void".to_string());
    } else if walk < 0.08 {
        parts.push(format!("blocked {}", if c[7] + c[6] > 0.4 { "steep ground".to_string() } else { lf_names[lk - 9].to_string() }));
    } else {
        let structure = if c[1] > 0.5 * walk && c[3] >= 3.5 {
            "open area"
        } else if c[2] > 0.35 * walk {
            "corridors"
        } else {
            "paths"
        };
        let amount = if walk > 0.7 { "wide " } else if walk < 0.3 { "narrow " } else { "" };
        let setting = if c[21] > 0.15 {
            " by water".to_string()
        } else if c[7] + c[6] > 0.3 {
            " between steep slopes".to_string()
        } else if lv > 0.35 && lk != 9 {
            format!(" in {}", lf_names[lk - 9])
        } else if c[4] > 0.8 {
            " on flat ground".to_string()
        } else {
            String::new()
        };
        parts.push(format!("{amount}{structure}{setting}"));
    }
    let dens = (2f32.powf(c[19]) - 1.0).max(0.0);
    if dens > 1.8 * median_density {
        parts.push("dense objects".into());
    } else if dens < 0.4 * median_density {
        parts.push("few objects".into());
    }
    if c[20] > 0.4 {
        parts.push("built in kits".into());
    }
    parts.join(", ")
}

/// Groups that got the same rule-based name are told apart by the feature where they differ most (in units of the
/// spread of that feature across the groups).
fn disambiguate(groups: &mut [Group]) {
    let names: Vec<String> = groups.iter().map(|g| g.name.clone()).collect();
    let nf = groups.first().map_or(0, |g| g.centre.len());
    let spread: Vec<f32> = (0..nf)
        .map(|k| {
            let v: Vec<f32> = groups.iter().map(|g| g.centre[k]).collect();
            let m = v.iter().sum::<f32>() / v.len() as f32;
            (v.iter().map(|x| (x - m) * (x - m)).sum::<f32>() / v.len() as f32).sqrt().max(1e-3)
        })
        .collect();
    for i in 0..groups.len() {
        let twins: Vec<usize> = (0..groups.len()).filter(|&j| j != i && names[j] == names[i]).collect();
        if twins.is_empty() {
            continue;
        }
        let mean = |k: usize| twins.iter().map(|&j| groups[j].centre[k]).sum::<f32>() / twins.len() as f32;
        let (k, d) = (0..nf).map(|k| (k, (groups[i].centre[k] - mean(k)) / spread[k])).fold((0, 0.0f32), |a, b| if b.1.abs() > a.1.abs() { b } else { a });
        let what = crate::areas::FEATURES[k].split(" [").next().unwrap_or("");
        groups[i].name = format!("{}, {} {}", names[i], if d > 0.0 { "more" } else { "less" }, what);
    }
}

pub struct MergeInput<'a> {
    pub entries: &'a [CacheEntry],
    /// Grid per entry (same order), for duplicate detection; `None` skips it.
    pub grids: Vec<Option<RefGrid>>,
    pub exclude: &'a [String],
    /// Cluster the template groups (skipped for quick scoring-only merges).
    pub templates: bool,
}

pub fn merge(inp: &MergeInput) -> MergedProfile {
    let mut excluded = Vec::new();
    let mut keep: Vec<usize> = Vec::new();
    for (i, e) in inp.entries.iter().enumerate() {
        let name = &e.profile.map;
        if let Some(p) = inp.exclude.iter().find(|p| matches(name, p)) {
            excluded.push(Exclusion { map: name.clone(), reason: format!("excluded by the user ({p})") });
            continue;
        }
        if let Some(r) = auto_exclusion(&e.profile) {
            excluded.push(Exclusion { map: name.clone(), reason: r });
            continue;
        }
        if let Some(&j) = keep.iter().find(|&&j| matches!((&inp.grids.get(i), &inp.grids.get(j)), (Some(Some(a)), Some(Some(b))) if same_map(a, b))) {
            excluded.push(Exclusion { map: name.clone(), reason: format!("near-identical to {}", inp.entries[j].profile.map) });
            continue;
        }
        keep.push(i);
    }
    let learn: Vec<&CacheEntry> = keep.iter().map(|&i| &inp.entries[i]).collect();
    // ranges of the scored metrics
    let flat: Vec<BTreeMap<String, f64>> = learn.iter().map(|e| flatten(&clean_json(&e.profile)).into_iter().collect()).collect();
    let mut ranges = BTreeMap::new();
    for m in METRICS {
        let v: Vec<f32> = flat.iter().filter_map(|f| crate::score::metric_value(f, m.path)).collect();
        if !v.is_empty() {
            ranges.insert(m.path.to_string(), Range::of(&v));
        }
    }
    let mut kinds = BTreeMap::new();
    for e in &learn {
        *kinds.entry(e.profile.terrain.kind.clone()).or_insert(0u32) += 1;
    }
    // template groups
    let wins: Vec<(&str, &Window)> = learn.iter().flat_map(|e| e.windows.iter().map(move |w| (e.profile.map.as_str(), w))).collect();
    let feats: Vec<&[f32]> = wins.iter().map(|(_, w)| w.f.as_slice()).collect();
    let scale = if feats.is_empty() { vec![1.0; NF] } else { areas::scales(&feats) };
    let pts: Vec<Vec<f32>> = feats.iter().map(|f| f.iter().zip(&scale).map(|(v, s)| (v / s).clamp(-50.0, 50.0)).collect()).collect();
    let mut groups = Vec::new();
    if inp.templates && pts.len() >= 40 {
        let mut best: Option<(f32, Vec<Vec<f32>>, Vec<usize>, usize)> = None;
        for k in [6usize, 8, 10, 12, 14] {
            let (c, a, _) = kmeans(&pts, k, 0x1234 + k as u64);
            let s = silhouette(&pts, &a, k);
            if best.as_ref().map_or(true, |b| s > b.0) {
                best = Some((s, c, a, k));
            }
        }
        let (_, cs, asg, k) = best.unwrap();
        // median density of windows with some walkable ground (blocked filler would pull it to zero)
        let dens: Vec<f32> = feats.iter().filter(|f| f[0] >= 0.05).map(|f| (2f32.powf(f[19]) - 1.0).max(0.0)).collect();
        let med = pct(&dens, 50.0).max(0.1);
        for j in 0..k {
            let mem: Vec<usize> = (0..pts.len()).filter(|&i| asg[i] == j).collect();
            if mem.is_empty() {
                continue;
            }
            let centre: Vec<f32> = cs[j].iter().zip(&scale).map(|(v, s)| v * s).collect();
            let mut by_dist: Vec<(f32, usize)> = mem.iter().map(|&i| (pts[i].iter().zip(&cs[j]).map(|(a, b)| (a - b) * (a - b)).sum::<f32>(), i)).collect();
            by_dist.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
            let mut examples = Vec::new();
            let mut used_maps: Vec<&str> = Vec::new();
            for (_, i) in &by_dist {
                let (m, w) = wins[*i];
                if used_maps.contains(&m) {
                    continue;
                }
                used_maps.push(m);
                examples.push(Example { map: m.to_string(), rect: [w.x, w.z, w.x + w.size - 1, w.z + w.size - 1] });
                if examples.len() >= 5 {
                    break;
                }
            }
            let mut maps: Vec<&str> = mem.iter().map(|&i| wins[i].0).collect();
            maps.sort_unstable();
            maps.dedup();
            let traits = traits_of(&centre);
            groups.push(Group { id: 0, name: name_group(&centre, med), share: round(mem.len() as f32 / pts.len() as f32, 3), maps: maps.len() as u32, traits, centre: centre.iter().map(|v| round(*v, 3)).collect(), examples });
        }
        groups.sort_by(|a, b| b.share.partial_cmp(&a.share).unwrap());
        for (i, g) in groups.iter_mut().enumerate() {
            g.id = i as u32 + 1;
        }
        disambiguate(&mut groups);
    }
    // model rules from the per-map top models
    let mut mr: BTreeMap<String, Vec<(&crate::objects::ModelUse, &str)>> = BTreeMap::new();
    for e in &learn {
        for u in &e.profile.objects.top_models {
            mr.entry(u.model.clone()).or_default().push((u, &e.profile.map));
        }
    }
    let mut model_rules: Vec<ModelRule> = mr
        .into_iter()
        .map(|(model, v)| {
            let count: u32 = v.iter().map(|(u, _)| u.count).sum();
            let w = |f: &dyn Fn(&crate::objects::ModelUse) -> f32| v.iter().map(|(u, _)| f(u) * u.count as f32).sum::<f32>() / count.max(1) as f32;
            let on_walk = w(&|u| u.on_walkable);
            let slope = v.iter().map(|(u, _)| u.slope_deg[1]).fold(0.0, f32::max);
            let mut lf: BTreeMap<Landform, u32> = BTreeMap::new();
            for (u, _) in &v {
                *lf.entry(u.landform.0).or_default() += u.count;
            }
            let landform = lf.into_iter().max_by_key(|e| e.1).map(|e| e.0).unwrap_or(Landform::Plain);
            let rule = if count >= 50 && on_walk <= 0.02 {
                Some(format!("never on walkable cells ({:.0} % of {count})", on_walk * 100.0))
            } else if count >= 50 && on_walk >= 0.95 {
                Some(format!("always on walkable cells ({:.0} % of {count})", on_walk * 100.0))
            } else {
                None
            };
            ModelRule { model, count, maps: v.len() as u32, scale: [round(w(&|u| u.scale[0]), 2), round(w(&|u| u.scale[1]), 2), round(w(&|u| u.scale[2]), 2)], on_walkable: round(on_walk, 3), slope_p90: round(slope, 1), landform, rule }
        })
        .collect();
    model_rules.sort_by(|a, b| b.count.cmp(&a.count).then(a.model.cmp(&b.model)));
    model_rules.truncate(60);
    // negative and positive pairs
    let mut apart: BTreeMap<(String, String), (u32, f32)> = BTreeMap::new();
    let mut seen_together: BTreeMap<(String, String), (u32, f32)> = BTreeMap::new();
    for e in &learn {
        for (a, b, x) in &e.profile.objects.apart {
            let en = apart.entry((a.clone(), b.clone())).or_default();
            en.0 += 1;
            en.1 += x;
        }
        for (a, b, l) in &e.profile.objects.together {
            let en = seen_together.entry((a.clone(), b.clone())).or_default();
            en.0 += 1;
            en.1 += l;
        }
    }
    let mut never_together: Vec<(String, String, f32)> = apart.into_iter().filter(|(k, (_, x))| *x >= 20.0 && !seen_together.contains_key(k)).map(|((a, b), (_, x))| (a, b, round(x, 0))).collect();
    never_together.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
    never_together.truncate(20);
    let mut together: Vec<(String, String, u32, f32)> = seen_together.into_iter().map(|((a, b), (n, l))| (a, b, n, round(l / n as f32, 1))).collect();
    together.sort_by(|a, b| b.2.cmp(&a.2).then(b.3.partial_cmp(&a.3).unwrap()));
    together.truncate(20);
    MergedProfile {
        schema: SCHEMA.into(),
        maps: learn.iter().map(|e| e.profile.map.clone()).collect(),
        excluded,
        ranges,
        kinds,
        groups,
        feature_scale: scale.iter().map(|v| round(*v, 4)).collect(),
        model_rules,
        never_together,
        together,
        style: None,
    }
}

pub fn traits_of(c: &[f32]) -> BTreeMap<String, f32> {
    let mut t = BTreeMap::new();
    for (k, name) in areas::FEATURES.iter().enumerate() {
        let v = if k == 19 { (2f32.powf(c[k]) - 1.0).max(0.0) } else { c[k] };
        let name = if k == 19 { "models per 100 cells" } else { name };
        if v.abs() >= 0.005 {
            t.insert(name.to_string(), round(v, 2));
        }
    }
    t
}

/// Template group of a feature vector: (group index, distance).
pub fn nearest_group(m: &MergedProfile, f: &[f32]) -> Option<(usize, f32)> {
    m.groups.iter().enumerate().map(|(i, g)| (i, areas::distance(f, &g.centre, &m.feature_scale))).min_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
}

/// Template share of one map under the merged groups.
pub fn template_shares(m: &MergedProfile, windows: &[Window]) -> Vec<(u32, String, f32)> {
    let mut c = vec![0usize; m.groups.len()];
    for w in windows {
        if let Some((g, _)) = nearest_group(m, &w.f) {
            c[g] += 1;
        }
    }
    let n = windows.len().max(1) as f32;
    let mut v: Vec<(u32, String, f32)> = m.groups.iter().zip(&c).filter(|(_, k)| **k > 0).map(|(g, k)| (g.id, g.name.clone(), round(*k as f32 / n, 3))).collect();
    v.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap());
    v
}

/// Reads the grids of scanned maps from the cache folder.
pub fn grids_for(cache: &std::path::Path, paths: &[std::path::PathBuf]) -> Vec<Option<RefGrid>> {
    paths.iter().map(|p| read_grid(&crate::cache::grid_path(cache, p))).collect()
}
