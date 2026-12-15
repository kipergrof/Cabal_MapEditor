//! Scan of a map folder with a local cache (keyed by path, file size and modification time) and a bounded thread pool.
use crate::areas::Window;
use crate::extract::{MapData, N};
use crate::profile::{analyse, Analysis, MapProfile, Source, SCHEMA};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

pub const DEFAULT_THREADS: usize = 4;

/// `CABAL_PATTERNS_CACHE`, else `%LOCALAPPDATA%\cabal-map-editor\patterns` (or the platform equivalent).
pub fn default_cache_dir() -> PathBuf {
    if let Some(p) = std::env::var_os("CABAL_PATTERNS_CACHE") {
        return PathBuf::from(p);
    }
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).or_else(dirs::data_local_dir).unwrap_or_else(std::env::temp_dir).join("cabal-map-editor").join("patterns")
}

/// User exclusion list: `%APPDATA%\cabal-map-editor\patterns-exclude.txt`, one map name or `*` pattern per line.
pub fn exclude_file() -> PathBuf {
    std::env::var_os("APPDATA").map(PathBuf::from).or_else(dirs::config_dir).unwrap_or_else(std::env::temp_dir).join("cabal-map-editor").join("patterns-exclude.txt")
}

pub fn read_excludes() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_to_string(exclude_file()).unwrap_or_default().lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
    if let Ok(e) = std::env::var("CABAL_PATTERNS_EXCLUDE") {
        v.extend(e.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
    }
    v
}

/// Case-insensitive match of a map name (file stem) against a name or `*` pattern.
pub fn matches(name: &str, pat: &str) -> bool {
    let (n, p) = (name.to_lowercase(), pat.to_lowercase().trim_end_matches(".mcl").to_string());
    let parts: Vec<&str> = p.split('*').collect();
    if parts.len() == 1 {
        return n == p;
    }
    let mut rest = n.as_str();
    for (k, part) in parts.iter().enumerate() {
        if k == 0 {
            if !rest.starts_with(part) {
                return false;
            }
            rest = &rest[part.len()..];
        } else if k == parts.len() - 1 {
            return rest.ends_with(part);
        } else if let Some(i) = rest.find(part) {
            rest = &rest[i + part.len()..];
        } else {
            return false;
        }
    }
    true
}

#[derive(Clone, Debug, Default)]
pub struct ScanOptions {
    pub threads: usize,
    pub cache_dir: Option<PathBuf>,
    pub server_dir: Option<PathBuf>,
    /// Recompute even when a valid cache entry exists.
    pub force: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CacheEntry {
    pub schema: String,
    pub profile: MapProfile,
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug)]
pub struct ScanEntry {
    pub name: String,
    pub path: PathBuf,
    pub cached: bool,
    pub millis: u64,
    pub error: Option<String>,
    pub entry: Option<CacheEntry>,
}

#[derive(Clone, Debug)]
pub struct ScanReport {
    pub entries: Vec<ScanEntry>,
    pub millis: u64,
    pub threads: usize,
    pub cache_dir: PathBuf,
}

impl ScanReport {
    pub fn text(&self) -> String {
        let fresh: Vec<&ScanEntry> = self.entries.iter().filter(|e| !e.cached && e.error.is_none()).collect();
        let cached = self.entries.iter().filter(|e| e.cached).count();
        let errors: Vec<String> = self.entries.iter().filter_map(|e| e.error.as_ref().map(|x| format!("{}: {}", e.name, x))).collect();
        let sum: u64 = fresh.iter().map(|e| e.millis).sum();
        let slow = fresh.iter().max_by_key(|e| e.millis);
        let mut s = format!(
            "{} maps in {:.1} s with {} threads: {} analysed ({:.1} s of work, slowest {}), {} from cache ({})",
            self.entries.len(),
            self.millis as f64 / 1000.0,
            self.threads,
            fresh.len(),
            sum as f64 / 1000.0,
            slow.map(|e| format!("{} {} ms", e.name, e.millis)).unwrap_or_else(|| "-".into()),
            cached,
            self.cache_dir.display()
        );
        for e in errors {
            s += &format!("\n  error {e}");
        }
        s
    }
}

fn source_of(p: &Path) -> Option<Source> {
    let md = std::fs::metadata(p).ok()?;
    let modified = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    Some(Source { path: p.to_string_lossy().into_owned(), size: md.len(), modified })
}

fn key_of(p: &Path) -> String {
    let full = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase().replace('\\', "/");
    let h = md5::compute(full.as_bytes());
    let stem: String = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default().chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
    format!("{}-{:02x}{:02x}{:02x}{:02x}", stem, h.0[0], h.0[1], h.0[2], h.0[3])
}

/// Map name used everywhere: the file stem.
pub fn map_name(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Loads and analyses one map file (server layer added when `server_dir` has the world).
pub fn analyse_file(p: &Path, server_dir: Option<&Path>) -> Result<Analysis, String> {
    let m = cabal_map::Mcl::load(p).map_err(|e| e.to_string())?;
    let name = map_name(p);
    let mut d = MapData::from_mcl(&name, &m);
    if let (Some(dir), Some(w)) = (server_dir, cabal_server_data::world_from_map_name(&p.to_string_lossy())) {
        d.server = crate::extract::load_server(dir, w);
    }
    Ok(analyse(d, source_of(p)))
}

/// Walk bits and cell heights of a scanned map (copy guard and area refinement).
#[derive(Clone)]
pub struct RefGrid {
    pub walk: Vec<bool>,
    pub hc: Vec<f32>,
}

fn grid_bytes(a: &Analysis) -> Vec<u8> {
    let mut b = Vec::with_capacity(N * N / 8 + N * N * 2);
    for chunk in a.data.walk.chunks(8) {
        b.push(chunk.iter().enumerate().fold(0u8, |acc, (k, w)| acc | ((*w as u8) << k)));
    }
    for h in &a.terrain.hc {
        b.extend(((h.round().clamp(-32768.0, 32767.0)) as i16).to_le_bytes());
    }
    b
}

pub fn read_grid(path: &Path) -> Option<RefGrid> {
    let b = std::fs::read(path).ok()?;
    if b.len() != N * N / 8 + N * N * 2 {
        return None;
    }
    let walk = (0..N * N).map(|i| b[i / 8] >> (i % 8) & 1 == 1).collect();
    let o = N * N / 8;
    let hc = (0..N * N).map(|i| i16::from_le_bytes([b[o + 2 * i], b[o + 2 * i + 1]]) as f32).collect();
    Some(RefGrid { walk, hc })
}

pub fn grid_path(cache: &Path, map: &Path) -> PathBuf {
    cache.join(format!("{}.grid", key_of(map)))
}

fn load_cached(cache: &Path, p: &Path, src: &Source) -> Option<CacheEntry> {
    let j = std::fs::read(cache.join(format!("{}.json", key_of(p)))).ok()?;
    let e: CacheEntry = serde_json::from_slice(&j).ok()?;
    let s = e.profile.source.as_ref()?;
    (e.schema == SCHEMA && s.size == src.size && s.modified == src.modified && grid_path(cache, p).is_file()).then_some(e)
}

fn store(cache: &Path, p: &Path, a: &Analysis) -> CacheEntry {
    let e = CacheEntry { schema: SCHEMA.into(), profile: a.profile.clone(), windows: a.windows.clone() };
    if std::fs::create_dir_all(cache).is_ok() {
        let _ = std::fs::write(cache.join(format!("{}.json", key_of(p))), serde_json::to_vec(&crate::profile::clean_json(&e)).unwrap_or_default());
        let _ = std::fs::write(grid_path(cache, p), grid_bytes(a));
    }
    e
}

/// `.mcl` files of a folder (a `Data` folder is searched in its `Map` subfolder), sorted by name.
pub fn list_maps(dir: &Path) -> Vec<PathBuf> {
    let d = if dir.join("Map").is_dir() { dir.join("Map") } else { dir.to_path_buf() };
    let mut v: Vec<PathBuf> = std::fs::read_dir(&d).map(|r| r.flatten().map(|e| e.path()).filter(|p| p.extension().map_or(false, |e| e.eq_ignore_ascii_case("mcl"))).collect()).unwrap_or_default();
    v.sort();
    v
}

/// Analyses (or loads from the cache) every map, at most `threads` at a time.
pub fn scan(paths: &[PathBuf], o: &ScanOptions) -> ScanReport {
    let t0 = std::time::Instant::now();
    let cache = o.cache_dir.clone().unwrap_or_else(default_cache_dir);
    let threads = if o.threads == 0 { DEFAULT_THREADS } else { o.threads }.min(paths.len().max(1));
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<ScanEntry>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::SeqCst);
                let Some(p) = paths.get(k) else { break };
                let t = std::time::Instant::now();
                let name = map_name(p);
                let e = match source_of(p) {
                    None => ScanEntry { name, path: p.clone(), cached: false, millis: 0, error: Some("cannot read the file".into()), entry: None },
                    Some(src) => match (!o.force).then(|| load_cached(&cache, p, &src)).flatten() {
                        Some(c) => ScanEntry { name, path: p.clone(), cached: true, millis: t.elapsed().as_millis() as u64, error: None, entry: Some(c) },
                        None => match analyse_file(p, o.server_dir.as_deref()) {
                            Ok(a) => {
                                let c = store(&cache, p, &a);
                                ScanEntry { name, path: p.clone(), cached: false, millis: t.elapsed().as_millis() as u64, error: None, entry: Some(c) }
                            }
                            Err(err) => ScanEntry { name, path: p.clone(), cached: false, millis: 0, error: Some(err), entry: None },
                        },
                    },
                };
                out.lock().unwrap().push(e);
            });
        }
    });
    let mut entries = out.into_inner().unwrap();
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    ScanReport { entries, millis: t0.elapsed().as_millis() as u64, threads, cache_dir: cache }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusion_patterns() {
        assert!(matches("world_22", "world_22"));
        assert!(matches("World_22", "world_22.mcl"));
        assert!(matches("world_200", "world_2*"));
        assert!(matches("my_test_map", "*test*"));
        assert!(!matches("world_02", "world_2*"));
        assert!(!matches("world_220", "world_22"));
    }
}
