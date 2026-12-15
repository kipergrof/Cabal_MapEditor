//! Themes: kinds of places the maps are built from. Areas (32x32-cell blocks of one map) are grouped by the models they
//! share, the folder words of those models, their role mix and their ground colour (average-linkage clustering).
//! A model belongs to the themes of the areas that use it (several themes are possible); models no map uses get the
//! themes of their nearest used neighbours (same folder, shared textures, name words, colour) with lower confidence.
use crate::color::{delta_e, Lab};
use crate::roles::{tokens, Role};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Weights of the area similarity: shared models, shared folder words, role mix, ground colour.
const W_MODELS: f32 = 0.40;
const W_FOLDER: f32 = 0.25;
const W_ROLES: f32 = 0.20;
const W_GROUND: f32 = 0.15;
/// Average-linkage cut: areas join a group while their mean similarity is at least this.
pub const JOIN: f32 = 0.30;
/// Minimum instances for an area to seed the grouping.
const MIN_AREA_INST: u32 = 6;
const MIN_THEME_AREAS: usize = 3;

/// Folder and file words that say nothing about a place.
const GENERIC: &[&str] = &["object", "obj", "world", "etc", "new", "ebm", "ebs", "billboard", "ex", "test", "set", "type", "up", "down", "bk", "aa", "ab", "ba", "bb", "copy", "the", "and", "deco", "level", "building", "wall", "floor", "badak", "stuff"];

/// Romanised Korean and short forms seen in the folder and file names, shown in English in theme names.
const READABLE: &[(&str, &str)] = &[("pul", "grass"), ("ston", "stone"), ("stonss", "stones"), ("indun", "dungeon"), ("namu", "tree"), ("gidung", "pillar"), ("bawi", "rock"), ("ptex", "port"), ("por", "port")];

fn readable(t: &str) -> String {
    READABLE.iter().find(|r| r.0 == t).map_or(t.to_string(), |r| r.1.to_string())
}

fn place_words(t: &str) -> bool {
    t.len() >= 3 && !GENERIC.contains(&t) && !t.chars().all(|c| "abcdefx".contains(c) && t.len() <= 3)
}

/// One model as the grouping sees it.
#[derive(Clone, Debug, Default)]
pub struct ModelIn {
    pub folder: String,
    pub role: Option<Role>,
    pub mean: Option<Lab>,
    pub textures: Vec<String>,
    pub name_words: Vec<String>,
    pub folder_words: Vec<String>,
    /// Excluded from areas (effects, collision geometry, unreadable).
    pub skip: bool,
}

impl ModelIn {
    pub fn new(rel: &str, role: Option<Role>, mean: Option<Lab>, textures: &[String], skip: bool) -> ModelIn {
        let lower = rel.to_lowercase();
        let cut = lower.rfind('\\').map_or(0, |i| i);
        let folder = lower[..cut].to_string();
        let mut folder_words: Vec<String> = tokens(&folder).into_iter().filter(|t| place_words(t)).collect();
        folder_words.dedup();
        let mut name_words: Vec<String> = tokens(&lower[cut..]).into_iter().filter(|t| place_words(t)).collect();
        name_words.dedup();
        ModelIn { folder, role, mean, textures: textures.to_vec(), name_words, folder_words, skip }
    }
}

/// One map: (model, area, count) after duplicates are folded.
#[derive(Clone, Debug, Default)]
pub struct MapIn {
    pub name: String,
    /// (model index, area 0..63) -> instances.
    pub counts: Vec<(u32, u8, u32)>,
    /// Ground palette per area (empty = no textured ground).
    pub ground: Vec<Vec<crate::color::Swatch>>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Theme {
    pub id: u32,
    pub name: String,
    /// Evidence words: setting words, place type, ground colour, main roles.
    pub tags: Vec<String>,
    pub maps: Vec<String>,
    pub areas: u32,
    pub models: u32,
    /// Instance share per role name.
    pub roles: Vec<(String, f32)>,
    pub ground: Option<Lab>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Member {
    pub theme: u32,
    pub confidence: f32,
    /// True when the model is in no map and got the theme from similar models.
    pub inferred: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Themes {
    pub themes: Vec<Theme>,
    /// Per model, best first.
    pub member: Vec<Vec<Member>>,
    /// (map index, area) -> theme of every area with at least one instance.
    pub area_theme: HashMap<(usize, u8), u32>,
}

type Sparse = Vec<(u32, f32)>;

pub fn palette_mean(p: &[crate::color::Swatch]) -> Option<Lab> {
    let w: f32 = p.iter().map(|s| s.share).sum();
    (w > 0.0).then(|| [0, 1, 2].map(|i| p.iter().map(|s| s.lab[i] * s.share).sum::<f32>() / w))
}

fn normalise(v: &mut Sparse) {
    v.sort_by_key(|e| e.0);
    let n = v.iter().map(|e| e.1 * e.1).sum::<f32>().sqrt();
    if n > 0.0 {
        for e in v.iter_mut() {
            e.1 /= n;
        }
    }
}

fn dot(a: &Sparse, b: &Sparse) -> f32 {
    let (mut i, mut j, mut s) = (0, 0, 0.0);
    while i < a.len() && j < b.len() {
        match a[i].0.cmp(&b[j].0) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                s += a[i].1 * b[j].1;
                i += 1;
                j += 1;
            }
        }
    }
    s
}

#[derive(Clone)]
struct AreaVec {
    models: Sparse,
    folders: Sparse,
    roles: Sparse,
    ground: Option<Lab>,
}

fn sim(a: &AreaVec, b: &AreaVec) -> f32 {
    let g = match (a.ground, b.ground) {
        (Some(x), Some(y)) => (-(delta_e(x, y) / 0.12).powi(2)).exp(),
        _ => 0.5,
    };
    W_MODELS * dot(&a.models, &b.models) + W_FOLDER * dot(&a.folders, &b.folders) + W_ROLES * dot(&a.roles, &b.roles) + W_GROUND * g
}

struct Areas {
    keys: Vec<(usize, u8)>,
    vecs: Vec<AreaVec>,
    inst: Vec<u32>,
    /// raw role instance counts and mean model extent per area (place type)
    mix: Vec<[f32; 12]>,
    ext: Vec<f32>,
}

fn build_areas(models: &[ModelIn], maps: &[MapIn], use_maps: &[usize], extents: &[f32], vocab: &mut HashMap<String, u32>) -> Areas {
    let mut raw: BTreeMap<(usize, u8), BTreeMap<u32, u32>> = BTreeMap::new();
    for &mi in use_maps {
        for &(m, a, c) in &maps[mi].counts {
            if models.get(m as usize).is_some_and(|x| !x.skip) {
                *raw.entry((mi, a)).or_default().entry(m).or_default() += c;
            }
        }
    }
    let n = raw.len().max(1) as f32;
    let mut df: HashMap<u32, u32> = HashMap::new();
    for v in raw.values() {
        for m in v.keys() {
            *df.entry(*m).or_default() += 1;
        }
    }
    let mut out = Areas { keys: Vec::new(), vecs: Vec::new(), inst: Vec::new(), mix: Vec::new(), ext: Vec::new() };
    for ((mi, a), v) in raw {
        let mut mv: Sparse = Vec::new();
        let mut fv: HashMap<u32, f32> = HashMap::new();
        let mut rv = [0f32; 12];
        let mut total = 0;
        let mut ext = 0f32;
        for (m, c) in &v {
            total += c;
            ext += extents.get(*m as usize).copied().unwrap_or(0.0) * *c as f32;
            let w = (1.0 + *c as f32).ln();
            mv.push((*m, w * (n / df[m] as f32).ln().max(0.05)));
            let md = &models[*m as usize];
            for t in &md.folder_words {
                let id = vocab.len() as u32;
                let id = *vocab.entry(t.clone()).or_insert(id);
                *fv.entry(id).or_default() += w;
            }
            if let Some(r) = md.role {
                rv[r as usize] += *c as f32;
            }
        }
        out.mix.push(rv);
        out.ext.push(ext / total.max(1) as f32);
        let mut fv: Sparse = fv.into_iter().collect();
        let mut rv: Sparse = rv.iter().enumerate().filter(|e| *e.1 > 0.0).map(|(i, w)| (i as u32, *w)).collect();
        normalise(&mut mv);
        normalise(&mut fv);
        normalise(&mut rv);
        out.keys.push((mi, a));
        out.vecs.push(AreaVec { models: mv, folders: fv, roles: rv, ground: maps[mi].ground.get(a as usize).and_then(|p| palette_mean(p)) });
        out.inst.push(total);
    }
    out
}

/// Average-linkage clustering with the nearest-neighbour chain; returns the cluster of each item.
pub fn average_linkage(n: usize, s: impl Fn(usize, usize) -> f32 + Sync, join: f32) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    // full similarity matrix (n stays in the low thousands)
    let mut d = vec![0f32; n * n];
    std::thread::scope(|sc| {
        let rows = n.div_ceil(crate::scan::worker_count()).max(1);
        for (ci, chunk) in d.chunks_mut(rows * n).enumerate() {
            let s = &s;
            sc.spawn(move || {
                for (k, row) in chunk.chunks_mut(n).enumerate() {
                    let i = ci * rows + k;
                    for (j, v) in row.iter_mut().enumerate() {
                        *v = if i == j { f32::NEG_INFINITY } else { s(i, j) };
                    }
                }
            });
        }
    });
    let mut size = vec![1usize; n];
    let mut active = vec![true; n];
    let mut parent: Vec<usize> = (0..n).collect();
    let mut chain: Vec<usize> = Vec::new();
    let mut left = n;
    while left > 1 {
        if chain.is_empty() {
            chain.push((0..n).find(|&i| active[i]).unwrap());
        }
        let a = *chain.last().unwrap();
        let mut best = (usize::MAX, f32::NEG_INFINITY);
        for j in 0..n {
            if active[j] && j != a && d[a * n + j] > best.1 {
                best = (j, d[a * n + j]);
            }
        }
        if best.0 == usize::MAX {
            break;
        }
        if chain.len() >= 2 && chain[chain.len() - 2] == best.0 || (chain.len() >= 2 && d[a * n + chain[chain.len() - 2]] >= best.1) {
            let b = chain[chain.len() - 2];
            chain.truncate(chain.len() - 2);
            if d[a * n + b] < join {
                // nothing left above the cut for this pair: the remaining merges are all below it
                active[a] = false;
                left -= 1;
                continue;
            }
            // merge a into b (Lance-Williams update for the average)
            let (na, nb) = (size[a] as f32, size[b] as f32);
            for k in 0..n {
                if active[k] && k != a && k != b {
                    let v = (na * d[a * n + k] + nb * d[b * n + k]) / (na + nb);
                    d[b * n + k] = v;
                    d[k * n + b] = v;
                }
            }
            size[b] += size[a];
            active[a] = false;
            parent[a] = b;
            left -= 1;
        } else {
            chain.push(best.0);
        }
    }
    (0..n)
        .map(|mut i| {
            while parent[i] != i {
                i = parent[i];
            }
            i
        })
        .collect()
}

fn place_type(r: &[f32; 12], big: bool) -> &'static str {
    let g = |x: Role| r[x as usize];
    let built = g(Role::Building) + g(Role::Fence) + g(Role::Light);
    if big && g(Role::Floor) + g(Role::Wall) >= 0.4 {
        "dungeon"
    } else if g(Role::Building) >= 0.12 || built >= 0.2 {
        if g(Role::Tree) + g(Role::Plant) >= 0.35 { "village in greenery" } else { "village" }
    } else if g(Role::Wall) >= 0.2 {
        if g(Role::Rock) >= 0.12 { "ruins" } else { "fortress" }
    } else if g(Role::Tree) + g(Role::Plant) >= 0.4 {
        if g(Role::Tree) >= 0.15 { "forest" } else { "fields" }
    } else if g(Role::Rock) >= 0.25 {
        "rocky land"
    } else if g(Role::Floor) + g(Role::Road) >= 0.3 {
        "platforms"
    } else if g(Role::Prop) >= 0.5 {
        "props"
    } else {
        "mixed"
    }
}

/// Builds the themes from the maps listed in `use_maps` (indices into `maps`; duplicates already removed).
pub fn build(models: &[ModelIn], maps: &[MapIn], use_maps: &[usize], extents: &[f32]) -> Themes {
    let mut vocab = HashMap::new();
    let areas = build_areas(models, maps, use_maps, extents, &mut vocab);
    let seeds: Vec<usize> = (0..areas.keys.len()).filter(|&i| areas.inst[i] >= MIN_AREA_INST).collect();
    let cl = average_linkage(seeds.len(), |i, j| sim(&areas.vecs[seeds[i]], &areas.vecs[seeds[j]]), JOIN);
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (k, c) in cl.iter().enumerate() {
        groups.entry(*c).or_default().push(seeds[k]);
    }
    let area_place = |a: usize| {
        let n = areas.mix[a].iter().sum::<f32>().max(1.0);
        place_type(&areas.mix[a].map(|x| x / n), areas.ext[a] > 2500.0)
    };
    // a setting cluster (e.g. snow) that holds several place types becomes one theme per place type
    let mut kept: Vec<(Vec<usize>, Option<&'static str>)> = Vec::new();
    for g in groups.into_values().filter(|g| g.len() >= MIN_THEME_AREAS) {
        let mut by: BTreeMap<&'static str, Vec<usize>> = BTreeMap::new();
        for &a in &g {
            by.entry(area_place(a)).or_default().push(a);
        }
        let min = MIN_THEME_AREAS.max((g.len() as f32 * 0.15).ceil() as usize);
        let (mut big, rest): (Vec<_>, Vec<_>) = by.into_iter().partition(|(_, v)| v.len() >= min);
        if big.len() < 2 {
            kept.push((g, None));
            continue;
        }
        big.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
        for (_, v) in rest {
            big[0].1.extend(v);
        }
        kept.extend(big.into_iter().map(|(p, v)| (v, Some(p))));
    }
    kept.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    let forced: Vec<Option<&'static str>> = kept.iter().map(|k| k.1).collect();
    let kept: Vec<Vec<usize>> = kept.into_iter().map(|k| k.0).collect();
    // centroids per feature block
    let centroid = |g: &[usize]| -> AreaVec {
        let mut acc: [HashMap<u32, f32>; 3] = Default::default();
        let mut gs = ([0f32; 3], 0f32);
        for &a in g {
            let v = &areas.vecs[a];
            for (blk, src) in [&v.models, &v.folders, &v.roles].into_iter().enumerate() {
                for (k, w) in src {
                    *acc[blk].entry(*k).or_default() += w;
                }
            }
            if let Some(l) = v.ground {
                for i in 0..3 {
                    gs.0[i] += l[i];
                }
                gs.1 += 1.0;
            }
        }
        let mut parts: Vec<Sparse> = acc.into_iter().map(|m| m.into_iter().collect()).collect();
        for p in parts.iter_mut() {
            normalise(p);
        }
        let roles = parts.pop().unwrap();
        let folders = parts.pop().unwrap();
        let models_v = parts.pop().unwrap();
        AreaVec { models: models_v, folders, roles, ground: (gs.1 > 0.0).then(|| gs.0.map(|x| x / gs.1)) }
    };
    let cents: Vec<AreaVec> = kept.iter().map(|g| centroid(g)).collect();
    // every area with instances goes to its nearest theme
    let mut area_theme = HashMap::new();
    let mut theme_areas: Vec<Vec<usize>> = vec![Vec::new(); kept.len()];
    for (i, v) in areas.vecs.iter().enumerate() {
        let best = cents.iter().enumerate().map(|(t, c)| (t, sim(v, c))).max_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((t, s)) = best {
            if s >= JOIN * 0.5 {
                area_theme.insert(areas.keys[i], t as u32);
                theme_areas[t].push(i);
            }
        }
    }
    // model membership from instances
    let mut w: Vec<BTreeMap<u32, f32>> = vec![BTreeMap::new(); models.len()];
    let mut inst_of: Vec<u32> = vec![0; models.len()];
    for &mi in use_maps {
        for &(m, a, c) in &maps[mi].counts {
            if models[m as usize].skip {
                continue;
            }
            inst_of[m as usize] += c;
            if let Some(t) = area_theme.get(&(mi, a)) {
                *w[m as usize].entry(*t).or_default() += c as f32;
            }
        }
    }
    let mut member: Vec<Vec<Member>> = vec![Vec::new(); models.len()];
    for (m, ws) in w.iter().enumerate() {
        let tot: f32 = ws.values().sum();
        if tot <= 0.0 {
            continue;
        }
        let support = ((1.0 + inst_of[m] as f32).ln() / 7f32.ln()).min(1.0);
        let mut v: Vec<Member> = ws.iter().filter(|(_, x)| **x / tot >= 0.2).map(|(t, x)| Member { theme: *t, confidence: x / tot * support, inferred: false }).collect();
        v.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        v.truncate(3);
        member[m] = v;
    }
    infer_unused(models, &mut member);
    // describe the themes
    let mut tok_all: HashMap<String, f32> = HashMap::new();
    let mut tok_theme: Vec<HashMap<String, f32>> = vec![HashMap::new(); kept.len()];
    let mut roles_theme = vec![[0f32; 12]; kept.len()];
    let mut ext_theme = vec![(0f32, 0f32); kept.len()];
    let mut maps_theme: Vec<BTreeMap<String, u32>> = vec![BTreeMap::new(); kept.len()];
    for &mi in use_maps {
        for &(m, a, c) in &maps[mi].counts {
            let md = &models[m as usize];
            if md.skip {
                continue;
            }
            let words: HashSet<&String> = md.folder_words.iter().chain(md.name_words.iter()).collect();
            for t in &words {
                *tok_all.entry((*t).clone()).or_default() += c as f32;
            }
            if let Some(&t) = area_theme.get(&(mi, a)) {
                let t = t as usize;
                for tk in &words {
                    *tok_theme[t].entry((*tk).clone()).or_default() += c as f32;
                }
                if let Some(r) = md.role {
                    roles_theme[t][r as usize] += c as f32;
                }
                let e = extents.get(m as usize).copied().unwrap_or(0.0);
                ext_theme[t].0 += e * c as f32;
                ext_theme[t].1 += c as f32;
                *maps_theme[t].entry(maps[mi].name.clone()).or_default() += c;
            }
        }
    }
    let all_n: f32 = tok_all.values().sum::<f32>().max(1.0);
    let mut ground_acc = vec![crate::color::Accum::default(); kept.len()];
    for (key, t) in &area_theme {
        for s in maps[key.0].ground.get(key.1 as usize).map_or(&[][..], |p| p.as_slice()) {
            ground_acc[*t as usize].add(s.lab, s.share);
        }
    }
    let ground_names: Vec<Option<String>> = ground_acc.iter().map(|a| (!a.is_empty()).then(|| crate::color::families_of(&a.palette(4)))).collect();
    let mut themes = Vec::new();
    for t in 0..kept.len() {
        let n_t: f32 = roles_theme[t].iter().sum::<f32>().max(1.0);
        let mut words: Vec<(String, f32)> = tok_theme[t]
            .iter()
            .filter(|(_, c)| **c / n_t >= 0.12)
            .map(|(k, c)| (k.clone(), (c / n_t) / (tok_all[k] / all_n) * (c / n_t).sqrt()))
            .collect();
        words.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        // a second word only when it carries comparable evidence
        let mut setting: Vec<String> = Vec::new();
        for w in words.iter().take(2) {
            let r = readable(&w.0);
            if (setting.is_empty() || w.1 >= words[0].1 * 0.5) && !setting.contains(&r) {
                setting.push(r);
            }
        }
        let mut rmix = roles_theme[t];
        for r in rmix.iter_mut() {
            *r /= n_t;
        }
        let big = ext_theme[t].1 > 0.0 && ext_theme[t].0 / ext_theme[t].1 > 2500.0;
        let place = forced[t].unwrap_or_else(|| place_type(&rmix, big));
        let ground = cents[t].ground;
        let ground_word = ground_names.get(t).cloned().flatten().map(|g| format!("{g} ground"));
        let mut name = if setting.is_empty() { place.to_string() } else { format!("{} {place}", setting.join(" ")) };
        if themes.iter().any(|x: &Theme| x.name == name) {
            name = format!("{name} ({})", ground_word.clone().unwrap_or_else(|| format!("#{t}")));
        }
        let mut roles: Vec<(String, f32)> = Role::ALL.iter().map(|r| (r.name().to_string(), rmix[*r as usize])).filter(|r| r.1 >= 0.05).collect();
        roles.sort_by(|a, b| b.1.total_cmp(&a.1));
        let mut tags: Vec<String> = setting.clone();
        tags.push(place.to_string());
        tags.extend(ground_word);
        tags.extend(roles.iter().take(3).map(|r| r.0.clone()));
        let mut maps_l: Vec<(String, u32)> = maps_theme[t].iter().map(|(k, v)| (k.clone(), *v)).collect();
        maps_l.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        themes.push(Theme {
            id: t as u32,
            name,
            tags,
            maps: maps_l.into_iter().map(|m| m.0).collect(),
            areas: theme_areas[t].len() as u32,
            models: member.iter().filter(|v| v.iter().any(|m| m.theme == t as u32)).count() as u32,
            roles,
            ground,
        });
    }
    Themes { themes, member, area_theme }
}

/// Unused models: themes of the most similar used models, confidence scaled by the similarity (at most 0.6).
fn infer_unused(models: &[ModelIn], member: &mut [Vec<Member>]) {
    let used: Vec<usize> = (0..models.len()).filter(|&i| !member[i].is_empty()).collect();
    let mut post: HashMap<String, Vec<usize>> = HashMap::new();
    for &u in &used {
        let m = &models[u];
        post.entry(format!("f:{}", m.folder)).or_default().push(u);
        for t in &m.textures {
            post.entry(format!("t:{t}")).or_default().push(u);
        }
        for t in &m.name_words {
            post.entry(format!("n:{t}")).or_default().push(u);
        }
    }
    let jacc = |a: &[String], b: &[String]| -> f32 {
        if a.is_empty() || b.is_empty() {
            return 0.0;
        }
        let i = a.iter().filter(|x| b.contains(x)).count() as f32;
        i / (a.len() + b.len()) as f32 * 2.0
    };
    let todo: Vec<usize> = (0..models.len()).filter(|&i| member[i].is_empty() && !models[i].skip).collect();
    let found: Vec<(usize, Vec<Member>)> = std::thread::scope(|sc| {
        let chunk = todo.len().div_ceil(crate::scan::worker_count()).max(1);
        let hs: Vec<_> = todo
            .chunks(chunk)
            .map(|part| {
                let (post, member, jacc) = (&post, &*member, &jacc);
                sc.spawn(move || {
                    let mut out = Vec::new();
                    for &i in part {
                        let m = &models[i];
                        let mut cand: HashSet<usize> = HashSet::new();
                        let keys = std::iter::once(format!("f:{}", m.folder)).chain(m.textures.iter().map(|t| format!("t:{t}"))).chain(m.name_words.iter().map(|t| format!("n:{t}")));
                        for k in keys {
                            if let Some(v) = post.get(&k) {
                                cand.extend(v.iter().take(3000));
                            }
                        }
                        let mut sc: Vec<(usize, f32)> = cand
                            .into_iter()
                            .map(|u| {
                                let o = &models[u];
                                let colour = match (m.mean, o.mean) {
                                    (Some(a), Some(b)) => (-(delta_e(a, b) / 0.1).powi(2)).exp(),
                                    _ => 0.0,
                                };
                                let s = 0.35 * f32::from(o.folder == m.folder) + 0.35 * jacc(&m.textures, &o.textures) + 0.2 * jacc(&m.name_words, &o.name_words) + 0.1 * colour;
                                (u, s)
                            })
                            .filter(|c| c.1 >= 0.3)
                            .collect();
                        sc.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
                        sc.truncate(6);
                        if sc.is_empty() {
                            continue;
                        }
                        let tot: f32 = sc.iter().map(|c| c.1).sum();
                        let mut acc: BTreeMap<u32, f32> = BTreeMap::new();
                        for (u, s) in &sc {
                            for mm in &member[*u] {
                                *acc.entry(mm.theme).or_default() += s * mm.confidence / tot;
                            }
                        }
                        let top = sc[0].1.min(1.0);
                        let mut v: Vec<Member> = acc.into_iter().filter(|e| e.1 >= 0.1).map(|(t, c)| Member { theme: t, confidence: (c * top * 0.6).min(0.6), inferred: true }).collect();
                        v.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
                        v.truncate(3);
                        out.push((i, v));
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    for (i, v) in found {
        member[i] = v;
    }
}

/// Map families: maps whose model sets overlap by `jaccard >= 0.7` are copies or variants; the first map of a family
/// (by name) represents it. Returns the representative of every map.
pub fn families(maps: &[MapIn]) -> Vec<usize> {
    let sets: Vec<HashSet<u32>> = maps.iter().map(|m| m.counts.iter().map(|c| c.0).collect()).collect();
    let mut rep: Vec<usize> = (0..maps.len()).collect();
    for i in 0..maps.len() {
        if rep[i] != i {
            continue;
        }
        for j in i + 1..maps.len() {
            if rep[j] != j || sets[i].is_empty() || sets[j].is_empty() {
                continue;
            }
            let inter = sets[i].intersection(&sets[j]).count() as f32;
            if inter / (sets[i].len() + sets[j].len()) as f32 * 2.0 >= 0.7 {
                rep[j] = i;
            }
        }
    }
    rep
}

/// Held-out check: models that share an area of a held-out map should share a theme more often than random pairs of
/// the same models. Returns (pairs, agreement in areas, agreement of shuffled pairs).
pub fn holdout_agreement(t: &Themes, maps: &[MapIn], held: &[usize], models: &[ModelIn]) -> (usize, f32, f32) {
    let share = |a: u32, b: u32| -> bool {
        let (ma, mb) = (&t.member[a as usize], &t.member[b as usize]);
        ma.iter().any(|x| mb.iter().any(|y| y.theme == x.theme))
    };
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    let mut pool: Vec<u32> = Vec::new();
    for &mi in held {
        let mut by_area: BTreeMap<u8, Vec<u32>> = BTreeMap::new();
        for &(m, a, _) in &maps[mi].counts {
            if !models[m as usize].skip {
                by_area.entry(a).or_default().push(m);
            }
        }
        for v in by_area.values() {
            for i in 0..v.len() {
                for j in i + 1..v.len().min(i + 12) {
                    pairs.push((v[i], v[j]));
                }
            }
            pool.extend(v.iter().copied());
        }
    }
    if pairs.is_empty() || pool.len() < 2 {
        return (0, 0.0, 0.0);
    }
    let hit = pairs.iter().filter(|p| share(p.0, p.1)).count() as f32 / pairs.len() as f32;
    let mut h = 0x2545F4914F6CDD1Du64;
    let mut rnd = || {
        h ^= h << 13;
        h ^= h >> 7;
        h ^= h << 17;
        (h % pool.len() as u64) as usize
    };
    let n = pairs.len();
    let mut base = 0;
    for _ in 0..n {
        let (a, b) = (pool[rnd()], pool[rnd()]);
        base += usize::from(a != b && share(a, b));
    }
    (n, hit, base as f32 / n as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linkage_groups_blocks_of_a_similarity_matrix() {
        // items 0-3 alike, 4-6 alike, 7 alone
        let g = |i: usize| if i < 4 { 0 } else if i < 7 { 1 } else { 2 };
        let cl = average_linkage(8, |i, j| if g(i) == g(j) { 0.9 } else { 0.05 }, 0.3);
        assert!(cl[0] == cl[1] && cl[1] == cl[2] && cl[2] == cl[3]);
        assert!(cl[4] == cl[5] && cl[5] == cl[6]);
        assert!(cl[0] != cl[4] && cl[7] != cl[0] && cl[7] != cl[4]);
    }

    fn model(rel: &str, role: Role, lab: Lab, tex: &str) -> ModelIn {
        ModelIn::new(rel, Some(role), Some(lab), &[tex.to_string()], false)
    }

    /// Two synthetic settings, each in several maps: snow huts and trees vs desert tents and rocks.
    fn world() -> (Vec<ModelIn>, Vec<MapIn>) {
        let white = [0.95, 0.0, -0.01];
        let sand = [0.75, 0.03, 0.08];
        let models = vec![
            model("Object\\snow\\hut_a.EBM", Role::Building, white, "snowhut.dds"),
            model("Object\\snow\\hut_b.EBM", Role::Building, white, "snowhut.dds"),
            model("Object\\snow\\pine.EBM", Role::Tree, [0.5, -0.05, 0.02], "pine.dds"),
            model("Object\\desert\\tent_a.EBM", Role::Building, sand, "tent.dds"),
            model("Object\\desert\\rock_a.EBM", Role::Rock, sand, "sandrock.dds"),
            model("Object\\desert\\rock_b.EBM", Role::Rock, sand, "sandrock.dds"),
            // never placed: shares the snow folder and texture
            model("Object\\snow\\hut_c.EBM", Role::Building, white, "snowhut.dds"),
        ];
        let mut maps = Vec::new();
        for k in 0..4 {
            let snow = k % 2 == 0;
            let mut counts = Vec::new();
            for a in 0..5u8 {
                let ids: &[u32] = if snow { &[0, 1, 2] } else { &[3, 4, 5] };
                for &m in ids {
                    counts.push((m, a + k as u8 * 8, 3 + a as u32));
                }
            }
            let g = if snow { white } else { sand };
            let sw = crate::color::Swatch { rgb: crate::color::rgb_of_lab(g), lab: g, share: 1.0 };
            maps.push(MapIn { name: format!("m{k}"), counts, ground: vec![vec![sw]; 64] });
        }
        (models, maps)
    }

    #[test]
    fn grouping_separates_settings_and_infers_unused_models() {
        let (models, maps) = world();
        let ext = vec![300.0; models.len()];
        let t = build(&models, &maps, &[0, 1, 2, 3], &ext);
        assert_eq!(t.themes.len(), 2, "{:?}", t.themes);
        let top = |m: usize| t.member[m].first().map(|x| x.theme);
        assert_eq!(top(0), top(2));
        assert_eq!(top(3), top(4));
        assert_ne!(top(0), top(3));
        let snow = &t.themes[top(0).unwrap() as usize];
        assert!(snow.name.contains("snow") && snow.tags.iter().any(|x| x == "village"), "{snow:?}");
        assert!(snow.tags.iter().any(|x| x.contains("white")), "{snow:?}");
        // the unused hut gets the snow theme, flagged as inferred, with lower confidence
        let inf = &t.member[6];
        assert_eq!(inf.first().map(|m| m.theme), top(0));
        assert!(inf[0].inferred && inf[0].confidence < t.member[0][0].confidence);
    }

    #[test]
    fn duplicate_maps_fold_into_one_family_and_holdout_beats_chance() {
        let (models, mut maps) = world();
        maps.push(MapIn { name: "copy".into(), ..maps[0].clone() });
        let fam = families(&maps);
        assert_eq!(fam, vec![0, 1, 0, 1, 0], "maps 2 and 4 are variants of map 0 (same models)");
        let ext = vec![300.0; models.len()];
        let t = build(&models, &maps, &[0, 1], &ext);
        let (n, hit, base) = holdout_agreement(&t, &maps, &[2, 3], &models);
        assert!(n > 0 && hit > base + 0.2, "{hit} vs {base}");
    }
}
