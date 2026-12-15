//! Facts of every indexed model, with a cache next to the model index: unchanged files (same size and mtime) are reused,
//! the rest is analysed on a bounded worker pool.
use crate::model::{analyse, ModelFacts, TexMemo};
use cabal_ebm::index::{fnv64, Index};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Bump when the analysis changes so old caches are rebuilt.
pub const FACTS_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScanStats {
    pub models: usize,
    pub reused: usize,
    pub analysed: usize,
    /// Models that could not be read (index error, parse error or no geometry).
    pub skipped: usize,
    pub texture_decodes: usize,
    pub texture_reuses: usize,
    pub threads: usize,
    pub ms: u128,
}

#[derive(Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    data_dir: String,
    facts: Vec<ModelFacts>,
}

/// File name of the facts cache of a Data folder, keyed like `index_cache_name`.
pub fn facts_cache_name(data_dir: &Path) -> String {
    format!("style-facts-{:016x}.json", fnv64(&[&data_dir.to_string_lossy().to_lowercase()]))
}

pub fn load_cache(data_dir: &Path, file: &Path) -> Option<Vec<ModelFacts>> {
    let c: CacheFile = serde_json::from_slice(&std::fs::read(file).ok()?).ok()?;
    (c.version == FACTS_VERSION && c.data_dir == data_dir.to_string_lossy().to_lowercase()).then_some(c.facts)
}

fn save_cache(data_dir: &Path, file: &Path, facts: &[ModelFacts]) -> std::io::Result<()> {
    #[derive(Serialize)]
    struct Out<'a> {
        version: u32,
        data_dir: String,
        facts: &'a [ModelFacts],
    }
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(&Out { version: FACTS_VERSION, data_dir: data_dir.to_string_lossy().to_lowercase(), facts })?)?;
    std::fs::rename(&tmp, file)
}

pub fn worker_count() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8)
}

/// Facts in index order (one per entry). `progress` counts finished models. Never writes below the Data folder.
pub fn scan(idx: &Index, cache_file: Option<&Path>, progress: Option<&AtomicUsize>) -> (Vec<ModelFacts>, ScanStats) {
    let t0 = std::time::Instant::now();
    let old: HashMap<String, ModelFacts> = cache_file.and_then(|f| load_cache(&idx.data_dir, f)).map(|v| v.into_iter().map(|f| (f.rel.to_lowercase(), f)).collect()).unwrap_or_default();
    let mut out: Vec<Option<ModelFacts>> = vec![None; idx.entries.len()];
    let mut todo = Vec::new();
    for (i, e) in idx.entries.iter().enumerate() {
        match old.get(&e.lower) {
            Some(f) if f.size == e.size && f.mtime == e.mtime => out[i] = Some(f.clone()),
            _ => todo.push(i),
        }
    }
    let mut st = ScanStats { models: idx.entries.len(), reused: idx.entries.len() - todo.len(), analysed: todo.len(), threads: worker_count(), ..Default::default() };
    if let Some(p) = progress {
        p.store(st.reused, Ordering::Relaxed);
    }
    let memo = TexMemo::default();
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(todo.len()));
    std::thread::scope(|s| {
        for _ in 0..st.threads {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                let Some(&i) = todo.get(k) else { return };
                let e = &idx.entries[i];
                let f = analyse(e, &idx.path_of(e), &memo);
                done.lock().unwrap().push((i, f));
                if let Some(p) = progress {
                    p.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    for (i, f) in done.into_inner().unwrap() {
        out[i] = Some(f);
    }
    let facts: Vec<ModelFacts> = out.into_iter().map(|f| f.unwrap_or_default()).collect();
    st.skipped = facts.iter().filter(|f| f.err.is_some()).count();
    st.texture_decodes = memo.decodes.load(Ordering::Relaxed);
    st.texture_reuses = memo.hits.load(Ordering::Relaxed);
    let removed = old.len() + todo.len() > facts.len();
    if let Some(f) = cache_file {
        if !todo.is_empty() || removed || !f.is_file() {
            let _ = save_cache(&idx.data_dir, f, &facts);
        }
    }
    st.ms = t0.elapsed().as_millis();
    (facts, st)
}
