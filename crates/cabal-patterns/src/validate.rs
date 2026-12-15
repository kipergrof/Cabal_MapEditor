//! Honest check of profile and score: every learned map is left out in turn, the profile is learned from the others,
//! and the left-out map is scored against shuffled versions of itself and against noise maps. A second test learns one
//! profile per style and checks that a map scores higher against its own style than against the others.
use crate::api::Library;
use crate::cache::{analyse_file, CacheEntry};
use crate::extract::MapData;
use crate::merged::{merge, MergeInput, MergedProfile};
use crate::profile::{analyse, MapProfile};
use crate::score::score_map;
use crate::synth;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

pub struct Options {
    pub threads: usize,
    pub server_dir: Option<PathBuf>,
    /// map name -> style label; maps without one use their terrain kind.
    pub styles: BTreeMap<String, String>,
    /// Noise maps to compare with.
    pub noise_maps: usize,
}

#[derive(Default)]
struct Row {
    map: String,
    style: String,
    real: u32,
    blocks: u32,
    objects: u32,
    noise: Vec<u32>,
    aspects_real: Vec<(String, u32)>,
    aspects_blocks: Vec<(String, u32)>,
    aspects_objects: Vec<(String, u32)>,
    own: Option<u32>,
    other: Option<u32>,
}

fn quick_merge(entries: &[CacheEntry]) -> MergedProfile {
    merge(&MergeInput { entries, grids: vec![None; entries.len()], exclude: &[], templates: false })
}

/// Probability that a random real score beats a random comparison score (ties count half).
pub fn auc(real: &[u32], other: &[u32]) -> f32 {
    let mut s = 0f32;
    for r in real {
        for o in other {
            s += if r > o { 1.0 } else if r == o { 0.5 } else { 0.0 };
        }
    }
    s / (real.len() * other.len()).max(1) as f32
}

fn aspects(p: &MapProfile, m: &MergedProfile) -> Vec<(String, u32)> {
    score_map(p, m).aspects.into_iter().map(|a| (a.aspect, a.score)).collect()
}

pub fn run(lib: &Library, o: &Options) -> String {
    let learned: Vec<(PathBuf, CacheEntry)> = lib.learned().into_iter().cloned().collect();
    let noise: Vec<MapProfile> = (0..o.noise_maps).map(|k| analyse(synth::noise_map(1000 + k as u64), None).profile).collect();
    let style_of = |e: &CacheEntry| o.styles.get(&e.profile.map).cloned().unwrap_or_else(|| e.profile.terrain.kind.clone());
    let next = AtomicUsize::new(0);
    let rows: Mutex<Vec<Row>> = Mutex::new(Vec::new());
    let threads = o.threads.max(1).min(learned.len().max(1));
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::SeqCst);
                let Some((path, e)) = learned.get(k) else { break };
                let others: Vec<CacheEntry> = learned.iter().enumerate().filter(|(i, _)| *i != k).map(|(_, x)| x.1.clone()).collect();
                let m = quick_merge(&others);
                let style = style_of(e);
                let same: Vec<CacheEntry> = learned.iter().enumerate().filter(|(i, x)| *i != k && style_of(&x.1) == style).map(|(_, x)| x.1.clone()).collect();
                let diff: Vec<CacheEntry> = learned.iter().filter(|x| style_of(&x.1) != style).map(|x| x.1.clone()).collect();
                let Ok(an) = analyse_file(path, o.server_dir.as_deref()) else { continue };
                let d: &MapData = &an.data;
                let pb = analyse(synth::shuffle_blocks(d, 7), None).profile;
                let po = analyse(synth::shuffle_objects(d, 7), None).profile;
                let row = Row {
                    map: e.profile.map.clone(),
                    style: style.clone(),
                    real: score_map(&e.profile, &m).overall,
                    blocks: score_map(&pb, &m).overall,
                    objects: score_map(&po, &m).overall,
                    noise: noise.iter().map(|n| score_map(n, &m).overall).collect(),
                    aspects_real: aspects(&e.profile, &m),
                    aspects_blocks: aspects(&pb, &m),
                    aspects_objects: aspects(&po, &m),
                    own: (same.len() >= 3).then(|| score_map(&e.profile, &quick_merge(&same)).overall),
                    other: (diff.len() >= 3).then(|| score_map(&e.profile, &quick_merge(&diff)).overall),
                };
                rows.lock().unwrap().push(row);
            });
        }
    });
    let mut rows = rows.into_inner().unwrap();
    rows.sort_by(|a, b| a.map.cmp(&b.map));
    let real: Vec<u32> = rows.iter().map(|r| r.real).collect();
    let blocks: Vec<u32> = rows.iter().map(|r| r.blocks).collect();
    let objects: Vec<u32> = rows.iter().map(|r| r.objects).collect();
    let noise: Vec<u32> = rows.iter().flat_map(|r| r.noise.clone()).collect();
    let mean = |v: &[u32]| v.iter().sum::<u32>() as f32 / v.len().max(1) as f32;
    let mut s = format!("Leave-one-out over {} learned maps ({} noise maps):\n", rows.len(), o.noise_maps);
    s += &format!("  mean overall score: real {:.1}, blocks shuffled {:.1}, objects shuffled {:.1}, noise {:.1}\n", mean(&real), mean(&blocks), mean(&objects), mean(&noise));
    s += &format!("  AUC real > blocks shuffled {:.2}, real > objects shuffled {:.2}, real > noise {:.2}\n", auc(&real, &blocks), auc(&real, &objects), auc(&real, &noise));
    let pair_win = |a: &[u32], b: &[u32]| a.iter().zip(b).filter(|(x, y)| x > y).count();
    s += &format!("  same map, real beats its shuffled version: blocks {}/{}, objects {}/{}\n", pair_win(&real, &blocks), rows.len(), pair_win(&real, &objects), rows.len());
    s += "  per aspect, mean (real / blocks shuffled / objects shuffled) and paired wins of real over shuffled:\n";
    for asp in crate::score::ASPECTS {
        let g = |f: &dyn Fn(&Row) -> &Vec<(String, u32)>| -> Vec<u32> { rows.iter().map(|r| f(r).iter().find(|x| x.0 == asp).map_or(0, |x| x.1)).collect() };
        let (a, b, c) = (g(&|r| &r.aspects_real), g(&|r| &r.aspects_blocks), g(&|r| &r.aspects_objects));
        s += &format!("    {:20} {:5.1} / {:5.1} / {:5.1}   wins {}/{} and {}/{}\n", asp, mean(&a), mean(&b), mean(&c), pair_win(&a, &b), rows.len(), pair_win(&a, &c), rows.len());
    }
    let styled: Vec<&Row> = rows.iter().filter(|r| r.own.is_some() && r.other.is_some()).collect();
    if !styled.is_empty() {
        let wins = styled.iter().filter(|r| r.own > r.other).count();
        let ties = styled.iter().filter(|r| r.own == r.other).count();
        let md = styled.iter().map(|r| r.own.unwrap() as f32 - r.other.unwrap() as f32).sum::<f32>() / styled.len() as f32;
        s += &format!("Style test ({} maps with >= 3 maps in their own and in the other styles): own style scores higher for {}, equal for {}, mean difference {:+.1}\n", styled.len(), wins, ties, md);
        let mut by: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for r in &styled {
            let e = by.entry(r.style.as_str()).or_default();
            e.1 += 1;
            if r.own > r.other {
                e.0 += 1;
            }
        }
        s += &format!("  per style (wins/maps): {}\n", by.iter().map(|(k, v)| format!("{k} {}/{}", v.0, v.1)).collect::<Vec<_>>().join(", "));
    }
    s += "Per map: style real blocks objects noise(mean) own-style other-style\n";
    for r in &rows {
        s += &format!("  {:22} {:10} {:3} {:3} {:3} {:5.1} {:>4} {:>4}\n", r.map, r.style, r.real, r.blocks, r.objects, mean(&r.noise), r.own.map_or("-".into(), |v| v.to_string()), r.other.map_or("-".into(), |v| v.to_string()));
    }
    s
}
