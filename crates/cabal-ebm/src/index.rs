//! Model index over `<Data>\Object`: one record per `.ebm` / `.ebs` (kind, triangles, header bounds), a text cache so
//! later scans only re-parse changed files, and the pure search / filter logic used by the editor and the MCP tools.
//! Paths are relative to `<Data>\Object` with backslashes: the form of the map's model table (`Object\snow\x.EBM`).
use crate::{Billboard, Ebm, Error, StuffKind};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

const CACHE_MAGIC: &str = "CABALIDX2";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Kind {
    Mesh,
    Billboard,
}

/// Longest bounds edge, in world units (a cell is 100).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum SizeClass {
    Small,
    Medium,
    Large,
    Huge,
}

impl SizeClass {
    pub const ALL: [SizeClass; 4] = [SizeClass::Small, SizeClass::Medium, SizeClass::Large, SizeClass::Huge];
    pub fn of(extent: f32) -> SizeClass {
        match extent {
            e if e < 200.0 => SizeClass::Small,
            e if e < 800.0 => SizeClass::Medium,
            e if e < 3000.0 => SizeClass::Large,
            _ => SizeClass::Huge,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            SizeClass::Small => "small (< 200)",
            SizeClass::Medium => "medium (< 800)",
            SizeClass::Large => "large (< 3000)",
            SizeClass::Huge => "huge",
        }
    }
    pub fn parse(s: &str) -> Option<SizeClass> {
        match s.trim().to_ascii_lowercase().as_str() {
            "small" => Some(SizeClass::Small),
            "medium" => Some(SizeClass::Medium),
            "large" => Some(SizeClass::Large),
            "huge" => Some(SizeClass::Huge),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Relative to `<Data>\Object`, original case.
    pub rel: String,
    /// Lower case copy of `rel` (search / dedupe key).
    pub lower: String,
    pub kind: Kind,
    pub size: u64,
    /// Seconds since the epoch.
    pub mtime: u64,
    pub tris: u32,
    /// Header bounds: the values the map's model table stores.
    pub lo: [f32; 3],
    pub hi: [f32; 3],
    /// Why the file cannot be drawn (truncated, no geometry, ...).
    pub err: Option<String>,
}

impl Entry {
    pub fn extent(&self) -> [f32; 3] {
        [(self.hi[0] - self.lo[0]).abs(), (self.hi[1] - self.lo[1]).abs(), (self.hi[2] - self.lo[2]).abs()]
    }
    pub fn size_class(&self) -> SizeClass {
        let e = self.extent();
        SizeClass::of(e[0].max(e[1]).max(e[2]))
    }
    pub fn folder(&self) -> &str {
        self.rel.rfind('\\').map_or("", |i| &self.rel[..i])
    }
    pub fn file_name(&self) -> &str {
        self.rel.rfind('\\').map_or(&self.rel, |i| &self.rel[i + 1..])
    }
}

#[derive(Clone, Debug, Default)]
pub struct Index {
    pub data_dir: PathBuf,
    /// Sorted by `lower`.
    pub entries: Vec<Entry>,
}

#[derive(Clone, Debug, Default)]
pub struct ScanStats {
    pub files: usize,
    pub reused: usize,
    pub parsed: usize,
    pub removed: usize,
    pub ms: u128,
}

impl Index {
    pub fn object_dir(&self) -> PathBuf {
        self.data_dir.join("Object")
    }
    pub fn path_of(&self, e: &Entry) -> PathBuf {
        self.object_dir().join(e.rel.replace('\\', "/"))
    }
    pub fn find(&self, rel: &str) -> Option<&Entry> {
        let k = rel.replace('/', "\\").to_lowercase();
        self.entries.binary_search_by(|e| e.lower.as_str().cmp(k.as_str())).ok().map(|i| &self.entries[i])
    }
    /// Folder path -> number of models at or below it (`""` = everything is not stored; callers use `entries.len()`).
    pub fn folders(&self) -> BTreeMap<String, usize> {
        let mut m = BTreeMap::new();
        for e in &self.entries {
            let mut f = e.folder();
            while !f.is_empty() {
                *m.entry(f.to_string()).or_insert(0) += 1;
                f = f.rfind('\\').map_or("", |i| &f[..i]);
            }
        }
        m
    }
}

/// Stable 64-bit hash (FNV-1a) for cache file names.
pub fn fnv64(parts: &[&str]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for p in parts {
        for b in p.bytes().chain(std::iter::once(0xff)) {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    h
}

/// Name of the index cache file for a Data folder (the caller picks the directory).
pub fn index_cache_name(data_dir: &Path) -> String {
    format!("index-{:016x}.tsv", fnv64(&[&data_dir.to_string_lossy().to_lowercase()]))
}

/// Bump when the thumbnail look changes so old cached PNGs stop matching.
pub const THUMB_VERSION: u32 = 1;

/// Cache key of one model's thumbnail: Data path, relative path, file size and mtime, renderer version.
pub fn thumb_key(data_dir: &Path, e: &Entry) -> String {
    format!("{:016x}", fnv64(&[&data_dir.to_string_lossy().to_lowercase(), &e.lower, &e.size.to_string(), &e.mtime.to_string(), &THUMB_VERSION.to_string()]))
}

// ---- scanning ---------------------------------------------------------------------------------------------------

struct FileInfo {
    rel: String,
    path: PathBuf,
    kind: Kind,
    size: u64,
    mtime: u64,
}

fn walk(dir: &Path, base: &Path, out: &mut Vec<FileInfo>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            walk(&p, base, out);
            continue;
        }
        let kind = match p.extension().and_then(|x| x.to_str()).map(|x| x.to_ascii_lowercase()).as_deref() {
            Some("ebm") => Kind::Mesh,
            Some("ebs") => Kind::Billboard,
            _ => continue,
        };
        let rel = p.strip_prefix(base).unwrap_or(&p).to_string_lossy().replace('/', "\\");
        let mtime = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        out.push(FileInfo { rel, path: p, kind, size: md.len(), mtime });
    }
}

fn header_bounds(b: &[u8]) -> ([f32; 3], [f32; 3]) {
    // common header: sign u8, version u32, type u8, styles u32, then vMin / vMax (3 f32 each)
    if b.len() < 34 {
        return ([0.0; 3], [0.0; 3]);
    }
    let f = |i: usize| f32::from_le_bytes([b[10 + 4 * i], b[11 + 4 * i], b[12 + 4 * i], b[13 + 4 * i]]);
    ([f(0), f(1), f(2)], [f(3), f(4), f(5)])
}

fn analyse(f: &FileInfo) -> Entry {
    let mut e = Entry { lower: f.rel.to_lowercase(), rel: f.rel.clone(), kind: f.kind, size: f.size, mtime: f.mtime, tris: 0, lo: [0.0; 3], hi: [0.0; 3], err: None };
    let bytes = match std::fs::read(&f.path) {
        Ok(b) => b,
        Err(x) => {
            e.err = Some(format!("read: {x}"));
            return e;
        }
    };
    (e.lo, e.hi) = header_bounds(&bytes);
    let billboard = |e: &mut Entry| match Billboard::parse(&bytes) {
        Ok(b) => {
            e.kind = Kind::Billboard;
            e.tris = (b.mesh().indices.len() / 3) as u32;
        }
        Err(x) => e.err = Some(x.to_string()),
    };
    match f.kind {
        Kind::Billboard => billboard(&mut e),
        Kind::Mesh => match Ebm::parse(&bytes) {
            Ok(m) => {
                e.tris = m.static_meshes().iter().map(|s| s.indices.len() / 3).sum::<usize>() as u32;
                if e.tris == 0 {
                    e.err = Some("no static geometry (dummy / skeleton only)".into());
                }
            }
            Err(Error::Unsupported(StuffKind::Billboard)) => billboard(&mut e),
            Err(Error::Unsupported(k)) => e.err = Some(format!("not geometry: {k:?}")),
            Err(x) => e.err = Some(x.to_string()),
        },
    }
    e
}

fn tsv_clean(s: &str) -> String {
    s.replace(['\t', '\n', '\r'], " ")
}

pub fn save_cache(idx: &Index, file: &Path) -> std::io::Result<()> {
    let mut s = format!("{CACHE_MAGIC}\t{}\n", tsv_clean(&idx.data_dir.to_string_lossy().to_lowercase()));
    for e in &idx.entries {
        let k = if e.kind == Kind::Mesh { "m" } else { "b" };
        s += &format!(
            "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
            tsv_clean(&e.rel), k, e.size, e.mtime, e.tris, e.lo[0], e.lo[1], e.lo[2], e.hi[0], e.hi[1], e.hi[2], u8::from(e.err.is_some()), tsv_clean(e.err.as_deref().unwrap_or(""))
        );
    }
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = file.with_extension("tmp");
    std::fs::write(&tmp, s)?;
    std::fs::rename(&tmp, file)
}

pub fn load_cache(data_dir: &Path, file: &Path) -> Option<Index> {
    let text = std::fs::read_to_string(file).ok()?;
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next()?.split('\t').collect();
    if head.len() != 2 || head[0] != CACHE_MAGIC || head[1] != tsv_clean(&data_dir.to_string_lossy().to_lowercase()) {
        return None;
    }
    let mut entries = Vec::new();
    for l in lines {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() != 13 {
            return None;
        }
        let f = |i: usize| c[i].parse::<f32>().ok();
        entries.push(Entry {
            lower: c[0].to_lowercase(),
            rel: c[0].to_string(),
            kind: if c[1] == "b" { Kind::Billboard } else { Kind::Mesh },
            size: c[2].parse().ok()?,
            mtime: c[3].parse().ok()?,
            tris: c[4].parse().ok()?,
            lo: [f(5)?, f(6)?, f(7)?],
            hi: [f(8)?, f(9)?, f(10)?],
            err: (c[11] == "1").then(|| c[12].to_string()),
        });
    }
    entries.sort_by(|a, b| a.lower.cmp(&b.lower));
    Some(Index { data_dir: data_dir.to_path_buf(), entries })
}

/// Walks `<Data>\Object`, reuses cached records whose size and mtime still match, parses the rest on worker threads and
/// rewrites the cache when anything changed. `progress` counts finished files. Never writes below `data_dir`.
pub fn scan(data_dir: &Path, cache_file: Option<&Path>, progress: Option<&AtomicUsize>) -> (Index, ScanStats) {
    let t0 = std::time::Instant::now();
    let obj = data_dir.join("Object");
    let mut files = Vec::new();
    walk(&obj, &obj, &mut files);
    let old: HashMap<String, Entry> = cache_file.and_then(|f| load_cache(data_dir, f)).map(|i| i.entries.into_iter().map(|e| (e.lower.clone(), e)).collect()).unwrap_or_default();
    let mut stats = ScanStats { files: files.len(), ..Default::default() };
    let mut entries: Vec<Entry> = Vec::with_capacity(files.len());
    let mut todo: Vec<FileInfo> = Vec::new();
    for f in files {
        match old.get(&f.rel.to_lowercase()) {
            Some(o) if o.size == f.size && o.mtime == f.mtime => {
                let mut e = o.clone();
                e.rel = f.rel;
                entries.push(e);
                stats.reused += 1;
            }
            _ => todo.push(f),
        }
    }
    if let Some(p) = progress {
        p.store(entries.len(), Ordering::Relaxed);
    }
    stats.parsed = todo.len();
    let kept: HashSet<&String> = entries.iter().map(|e| &e.lower).collect();
    stats.removed = old.keys().filter(|k| !kept.contains(k) && !todo.iter().any(|f| f.rel.to_lowercase() == **k)).count();
    let next = AtomicUsize::new(0);
    let done: std::sync::Mutex<Vec<Entry>> = std::sync::Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 8);
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(f) = todo.get(i) else { return };
                let e = analyse(f);
                done.lock().unwrap().push(e);
                if let Some(p) = progress {
                    p.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    entries.extend(done.into_inner().unwrap());
    entries.sort_by(|a, b| a.lower.cmp(&b.lower));
    let idx = Index { data_dir: data_dir.to_path_buf(), entries };
    if let Some(f) = cache_file {
        if stats.parsed > 0 || stats.removed > 0 || !f.is_file() {
            let _ = save_cache(&idx, f);
        }
    }
    stats.ms = t0.elapsed().as_millis();
    (idx, stats)
}

/// Encodes RGBA8 pixels as a PNG.
pub fn png_rgba(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        if let Ok(mut wr) = enc.write_header() {
            let _ = wr.write_image_data(rgba);
        }
    }
    out
}

// ---- search -------------------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct Query {
    /// Substring of the path (case-insensitive); every whitespace-separated word must match.
    pub text: String,
    /// Folder prefix (relative to `Object`); empty = anywhere.
    pub folder: String,
    pub kind: Option<Kind>,
    pub size: Option<SizeClass>,
    /// Only models whose lower-case path is in the set (favourites, "used in this map").
    pub only: Option<HashSet<String>>,
    pub hide_broken: bool,
}

impl Query {
    pub fn matches(&self, e: &Entry) -> bool {
        if let Some(k) = self.kind {
            if e.kind != k {
                return false;
            }
        }
        if let Some(s) = self.size {
            if e.size_class() != s {
                return false;
            }
        }
        if self.hide_broken && e.err.is_some() {
            return false;
        }
        if !self.folder.is_empty() {
            let f = self.folder.replace('/', "\\").to_lowercase();
            if !(e.lower.starts_with(&f) && e.lower.as_bytes().get(f.len()) == Some(&b'\\')) {
                return false;
            }
        }
        if let Some(set) = &self.only {
            if !set.contains(&e.lower) {
                return false;
            }
        }
        let t = self.text.to_lowercase().replace('/', "\\");
        t.split_whitespace().all(|w| e.lower.contains(w))
    }
}

/// Indices into `idx.entries`, in index order.
pub fn search(idx: &Index, q: &Query) -> Vec<usize> {
    idx.entries.iter().enumerate().filter(|(_, e)| q.matches(e)).map(|(i, _)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdata::{tiny_ebm, tiny_ebs, write_tiny_objects};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cabal_idx_{}_{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn scan_indexes_models_and_billboards() {
        let d = temp("scan");
        write_tiny_objects(&d);
        let (idx, st) = scan(&d, None, None);
        assert_eq!((st.files, st.parsed, st.reused), (3, 3, 0));
        let rels: Vec<&str> = idx.entries.iter().map(|e| e.rel.as_str()).collect();
        assert_eq!(rels, vec!["Billboard\\grass.ebs", "Object\\test\\house.EBM", "Object\\test\\tree.EBM"]);
        let h = idx.find("object/TEST/house.ebm").unwrap();
        assert_eq!((h.kind, h.tris, h.err.is_none()), (Kind::Mesh, 2, true));
        assert_eq!(h.extent(), [100.0, 100.0, 0.0]);
        let g = idx.find("Billboard\\grass.ebs").unwrap();
        assert_eq!(g.kind, Kind::Billboard);
        assert!(g.tris >= 2 && g.err.is_none(), "{g:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn broken_files_get_a_reason() {
        let d = temp("broken");
        write_tiny_objects(&d);
        let p = d.join("Object").join("Object").join("test").join("cut.EBM");
        std::fs::write(&p, &tiny_ebm(0x3ED)[..60]).unwrap();
        let (idx, _) = scan(&d, None, None);
        let e = idx.find("Object\\test\\cut.ebm").unwrap();
        assert!(e.err.as_deref().map_or(false, |s| s.contains("truncated")), "{e:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn cache_reuses_unchanged_files_and_reparses_changed_ones() {
        let d = temp("cache");
        write_tiny_objects(&d);
        let cache_dir = temp("cache_store");
        let cache = cache_dir.join("index.tsv");
        let (a, s1) = scan(&d, Some(&cache), None);
        assert_eq!((s1.parsed, s1.reused), (3, 0));
        assert!(cache.is_file() && !cache.starts_with(&d), "the cache lives outside the Data folder");
        let (b, s2) = scan(&d, Some(&cache), None);
        assert_eq!((s2.parsed, s2.reused), (0, 3));
        assert_eq!(a.entries, b.entries);
        // different size -> only that file is parsed again (a later version has more bytes)
        let house = d.join("Object").join("Object").join("test").join("house.EBM");
        std::fs::write(&house, tiny_ebm(0x3F1)).unwrap();
        let tree = d.join("Object").join("Object").join("test").join("tree.EBM");
        std::fs::remove_file(&tree).unwrap();
        std::fs::write(d.join("Object").join("Billboard").join("new.ebs"), tiny_ebs()).unwrap();
        let (c, s3) = scan(&d, Some(&cache), None);
        assert_eq!((s3.parsed, s3.reused, s3.removed), (2, 1, 1), "{s3:?}");
        assert_eq!(c.entries.len(), 3);
        assert!(c.find("Object\\test\\tree.EBM").is_none());
        // a cache written for another Data folder is ignored
        let other = temp("cache_other");
        write_tiny_objects(&other);
        let (_, s4) = scan(&other, Some(&cache), None);
        assert_eq!(s4.reused, 0);
        let _ = std::fs::remove_dir_all(&cache_dir);
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn thumb_key_follows_file_identity() {
        let d = PathBuf::from("C:\\Data");
        let mut e = Entry { rel: "Object\\a.EBM".into(), lower: "object\\a.ebm".into(), kind: Kind::Mesh, size: 10, mtime: 5, tris: 1, lo: [0.0; 3], hi: [1.0; 3], err: None };
        let k = thumb_key(&d, &e);
        assert_eq!(k, thumb_key(&PathBuf::from("c:\\data"), &e));
        e.mtime = 6;
        assert_ne!(k, thumb_key(&d, &e));
    }

    fn sample_index() -> Index {
        let mk = |rel: &str, kind, hi: f32, err: Option<&str>| Entry { rel: rel.into(), lower: rel.to_lowercase(), kind, size: 1, mtime: 1, tris: 10, lo: [0.0; 3], hi: [hi, 10.0, 10.0], err: err.map(String::from) };
        let mut entries = vec![
            mk("Object\\snow\\n_y04.EBM", Kind::Mesh, 300.0, None),
            mk("Object\\snow\\rock\\big.EBM", Kind::Mesh, 5000.0, None),
            mk("Object\\snowman\\x.EBM", Kind::Mesh, 50.0, None),
            mk("Billboard\\grass.ebs", Kind::Billboard, 100.0, None),
            mk("Object\\snow\\broken.EBM", Kind::Mesh, 100.0, Some("truncated")),
        ];
        entries.sort_by(|a, b| a.lower.cmp(&b.lower));
        Index { data_dir: PathBuf::from("D"), entries }
    }

    #[test]
    fn search_and_filters() {
        let idx = sample_index();
        let names = |q: &Query| search(&idx, q).into_iter().map(|i| idx.entries[i].rel.clone()).collect::<Vec<_>>();
        assert_eq!(names(&Query { text: "N_Y04".into(), ..Default::default() }), vec!["Object\\snow\\n_y04.EBM"]);
        assert_eq!(names(&Query { text: "snow big".into(), ..Default::default() }), vec!["Object\\snow\\rock\\big.EBM"], "all words must match");
        // folder filter respects path boundaries: `snow` does not match `snowman`
        let f = names(&Query { folder: "Object/snow".into(), ..Default::default() });
        assert_eq!(f.len(), 3);
        assert!(f.iter().all(|n| n.starts_with("Object\\snow\\")));
        assert_eq!(names(&Query { kind: Some(Kind::Billboard), ..Default::default() }), vec!["Billboard\\grass.ebs"]);
        assert_eq!(names(&Query { size: Some(SizeClass::Huge), ..Default::default() }), vec!["Object\\snow\\rock\\big.EBM"]);
        assert_eq!(names(&Query { size: Some(SizeClass::Small), kind: Some(Kind::Mesh), ..Default::default() }), vec!["Object\\snow\\broken.EBM", "Object\\snowman\\x.EBM"]);
        let only: HashSet<String> = ["object\\snowman\\x.ebm".to_string()].into();
        assert_eq!(names(&Query { only: Some(only), ..Default::default() }), vec!["Object\\snowman\\x.EBM"]);
        assert_eq!(names(&Query { hide_broken: true, ..Default::default() }).len(), 4);
        let folders = idx.folders();
        assert_eq!(folders["Object\\snow"], 3);
        assert_eq!(folders["Object"], 4);
        assert_eq!(folders["Object\\snow\\rock"], 1);
    }

    #[test]
    fn real_client_index_is_consistent() {
        let Some(data) = cabal_map::testdata::data_dir().filter(|d| d.join("Object").is_dir()) else {
            return cabal_map::testdata::skipped("model index over a real Data folder");
        };
        let cache_dir = temp("real_cache");
        let cache = cache_dir.join("index.tsv");
        let (idx, s1) = scan(&data, Some(&cache), None);
        assert!(idx.entries.len() > 100 && s1.files == idx.entries.len(), "{s1:?}");
        let ok = idx.entries.iter().filter(|e| e.err.is_none()).count();
        assert!(ok * 100 > idx.entries.len() * 95, "{ok} of {} usable", idx.entries.len());
        for e in idx.entries.iter().filter(|e| e.err.is_none()) {
            assert!(e.tris > 0 && e.lo.iter().chain(e.hi.iter()).all(|v| v.is_finite()), "{e:?}");
        }
        // triangle counts agree with a full parse on a spread sample
        let usable: Vec<&Entry> = idx.entries.iter().filter(|e| e.err.is_none() && e.kind == Kind::Mesh).collect();
        for e in usable.iter().step_by((usable.len() / 25).max(1)) {
            let m = Ebm::load(idx.path_of(e)).unwrap();
            assert_eq!(m.static_meshes().iter().map(|s| s.indices.len() / 3).sum::<usize>() as u32, e.tris, "{}", e.rel);
        }
        let (again, s2) = scan(&data, Some(&cache), None);
        assert_eq!((s2.parsed, s2.reused), (0, idx.entries.len()), "second scan comes from the cache");
        assert_eq!(again.entries, idx.entries);
        assert!(cache.starts_with(&cache_dir) && !cache.starts_with(&data));
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    #[test]
    fn size_classes() {
        assert_eq!(SizeClass::of(199.0), SizeClass::Small);
        assert_eq!(SizeClass::of(200.0), SizeClass::Medium);
        assert_eq!(SizeClass::of(2999.0), SizeClass::Large);
        assert_eq!(SizeClass::of(3000.0), SizeClass::Huge);
        assert_eq!(SizeClass::parse(" Large "), Some(SizeClass::Large));
    }
}
