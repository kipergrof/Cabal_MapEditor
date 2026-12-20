//! Model loading for the 3D viewport: `.ebm` meshes and `.ebs` billboards through `cabal-ebm`, decoded on a small
//! background thread pool (the UI thread never touches the disk), plus the LRU bookkeeping for the GPU budget.
//! Stuff names look like `Object\snow\n_y04.EBM`; the file is `<Data>\Object\<name>` (case-insensitive).
use cabal_ebm::{AlphaMode, Billboard, Ebm, Error, StuffKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

/// One mip chain level 0..n (RGBA8, row 0 on top), generated on the worker thread.
pub struct CpuTexture {
    pub w: u32,
    pub h: u32,
    pub mips: Vec<Vec<u8>>,
}

/// Index range of the model's index buffer that shares one material.
pub struct CpuPart {
    pub first_index: u32,
    pub index_count: u32,
    pub texture: Option<usize>,
    pub mode: AlphaMode,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ModelKind {
    Mesh,
    /// Quads that the client turns to face the camera (cylinder / sphere style).
    BillboardFacing,
    Billboard,
    /// Static stand-in of an effect / glass object (`fx_models`).
    Effect,
}

/// Triangle soup kept for picking after the GPU copy exists.
pub struct PickMesh {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
}

pub struct CpuModel {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub parts: Vec<CpuPart>,
    pub textures: Vec<CpuTexture>,
    pub kind: ModelKind,
    pub pick: Arc<PickMesh>,
    /// Estimated GPU bytes (vertices, indices, textures with mips).
    pub bytes: usize,
    /// Skeletal / rigid animation of the first clip (`None` for static models and merged effects).
    pub anim: Option<Arc<AnimData>>,
}

/// Animation of one model plus the vertex data that does not change while it plays.
pub struct AnimData {
    pub animator: cabal_ebm::Animator,
    pub uvs: Vec<[f32; 2]>,
    /// Bind pose (what the model looks like with animation off), model scale applied.
    pub rest_pos: Vec<[f32; 3]>,
    pub rest_nrm: Vec<[f32; 3]>,
}

impl CpuModel {
    pub fn has_blend(&self) -> bool {
        self.parts.iter().any(|p| is_blend(p.mode))
    }
}

pub fn is_blend(m: AlphaMode) -> bool {
    matches!(m, AlphaMode::Blend | AlphaMode::Additive | AlphaMode::BlendColor)
}

#[derive(Clone, Debug, PartialEq)]
pub struct LoadError {
    pub reason: String,
    /// A stuff kind that is not geometry (water, fx, particles, ...): hidden by default, not an error.
    pub unsupported_kind: bool,
}

/// Resolves a stuff name below `<data dir>\\Object` (the client loads `Data\\Object\\` + name). Backslashes become separators; Windows file systems are case-insensitive,
/// elsewhere a case-insensitive directory walk is used.
pub fn model_path(data_dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = data_dir.join(name.replace('\\', "/"));
    if direct.is_file() {
        return Some(direct);
    }
    let mut cur = data_dir.to_path_buf();
    for part in name.split(['\\', '/']).filter(|p| !p.is_empty()) {
        let hit = std::fs::read_dir(&cur).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?;
        cur = hit.path();
    }
    cur.is_file().then_some(cur)
}

/// Cache key of a stuff name: lower case, backslashes.
pub fn key_of(name: &str) -> String {
    name.to_lowercase().replace('/', "\\")
}

pub fn kind_label(k: StuffKind) -> &'static str {
    match k {
        StuffKind::Mesh => "mesh",
        StuffKind::Billboard => "billboard",
        StuffKind::Character => "character",
        StuffKind::Water => "water (.ewt)",
        StuffKind::Particle => "particles (.eps)",
        StuffKind::Band => "band (.ebd)",
        StuffKind::Group => "group (.egs)",
        StuffKind::Fx => "fx (.efx)",
        StuffKind::Flock => "flock (.efk)",
        StuffKind::Lightmap => "lightmap (.els)",
        StuffKind::Lightning => "lightning (.elt)",
        StuffKind::Distort => "distortion (.edt)",
        StuffKind::Glass => "glass (.gls)",
        StuffKind::MeshFx => "mesh fx (.mfx)",
        StuffKind::Unknown => "unknown",
    }
}

/// Box-filtered mip chain down to 1x1 (non power of two sizes round down like D3DX).
pub fn build_mips(w: u32, h: u32, rgba: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![rgba.to_vec()];
    let (mut cw, mut ch) = (w as usize, h as usize);
    while cw > 1 || ch > 1 {
        let (nw, nh) = ((cw / 2).max(1), (ch / 2).max(1));
        let src = out.last().unwrap();
        let mut dst = vec![0u8; nw * nh * 4];
        for y in 0..nh {
            for x in 0..nw {
                let (x0, y0) = ((x * 2).min(cw - 1), (y * 2).min(ch - 1));
                let (x1, y1) = ((x0 + 1).min(cw - 1), (y0 + 1).min(ch - 1));
                for c in 0..4 {
                    let s = src[(y0 * cw + x0) * 4 + c] as u32 + src[(y0 * cw + x1) * 4 + c] as u32 + src[(y1 * cw + x0) * 4 + c] as u32 + src[(y1 * cw + x1) * 4 + c] as u32;
                    dst[(y * nw + x) * 4 + c] = ((s + 2) / 4) as u8;
                }
            }
        }
        out.push(dst);
        cw = nw;
        ch = nh;
    }
    out
}

pub(crate) fn cpu_texture(t: &cabal_ebm::TextureRgba) -> CpuTexture {
    CpuTexture { w: t.width, h: t.height, mips: build_mips(t.width, t.height, &t.rgba) }
}

pub(crate) fn finish(positions: Vec<[f32; 3]>, normals: Vec<[f32; 3]>, uvs: Vec<[f32; 2]>, indices: Vec<u32>, parts: Vec<CpuPart>, textures: Vec<CpuTexture>, kind: ModelKind) -> CpuModel {
    let tex_bytes: usize = textures.iter().map(|t| t.mips.iter().map(|m| m.len()).sum::<usize>()).sum();
    let bytes = positions.len() * 32 + indices.len() * 4 + tex_bytes;
    let pick = Arc::new(PickMesh { positions: positions.clone(), indices: indices.clone() });
    CpuModel { positions, normals, uvs, indices, parts, textures, kind, pick, bytes, anim: None }
}

/// Decodes one model file. Pure function (no GPU); runs on the worker threads.
pub fn load_model(data_dir: Option<&Path>, name: &str) -> Result<CpuModel, LoadError> {
    let fail = |s: String| LoadError { reason: s, unsupported_kind: false };
    let kind = StuffKind::from_path(name);
    if cabal_ebm::fx::is_effect_kind(kind) {
        let dir = data_dir.ok_or_else(|| fail("no Data directory known (File > Set model Data dir)".into()))?;
        return crate::fx_models::load_effect(dir, name, kind);
    }
    if !matches!(kind, StuffKind::Mesh | StuffKind::Billboard | StuffKind::Unknown) {
        return Err(LoadError { reason: format!("not geometry: {}", kind_label(kind)), unsupported_kind: true });
    }
    let dir = data_dir.ok_or_else(|| fail("no Data directory known (File > Set model Data dir)".into()))?;
    let path = model_path(&dir.join("Object"), name).ok_or_else(|| fail(format!("file not found under {}\\Object", dir.display())))?;
    load_path(&path, kind)
}

/// Decodes a `.ebm` / `.ebs` file that is already located.
pub(crate) fn load_path(path: &Path, kind: StuffKind) -> Result<CpuModel, LoadError> {
    let fail = |s: String| LoadError { reason: s, unsupported_kind: false };
    let path = path.to_path_buf();
    if kind == StuffKind::Billboard {
        let b = Billboard::load(&path).map_err(|e| fail(e.to_string()))?;
        let mesh = b.mesh();
        let tex: Vec<CpuTexture> = b.texture.iter().map(cpu_texture).collect();
        let n = mesh.indices.len() as u32;
        let part = CpuPart { first_index: 0, index_count: n, texture: (!tex.is_empty()).then_some(0), mode: b.alpha_mode() };
        let kind = if b.faces_camera() { ModelKind::BillboardFacing } else { ModelKind::Billboard };
        return Ok(finish(mesh.positions, mesh.normals, mesh.uvs, mesh.indices, vec![part], tex, kind));
    }
    let ebm = match Ebm::load(&path) {
        Ok(e) => e,
        Err(Error::Unsupported(StuffKind::Billboard)) => {
            let b = Billboard::load(&path).map_err(|e| fail(e.to_string()))?;
            let mesh = b.mesh();
            let tex: Vec<CpuTexture> = b.texture.iter().map(cpu_texture).collect();
            let n = mesh.indices.len() as u32;
            let part = CpuPart { first_index: 0, index_count: n, texture: (!tex.is_empty()).then_some(0), mode: b.alpha_mode() };
            return Ok(finish(mesh.positions, mesh.normals, mesh.uvs, mesh.indices, vec![part], tex, ModelKind::Billboard));
        }
        Err(Error::Unsupported(k)) => return Err(LoadError { reason: format!("not geometry: {}", kind_label(k)), unsupported_kind: true }),
        Err(e) => return Err(fail(e.to_string())),
    };
    let meshes = ebm.static_meshes();
    if meshes.is_empty() {
        return Err(fail("no static geometry (dummy / skeleton only)".into()));
    }
    let materials = ebm.materials();
    let textures: Vec<CpuTexture> = ebm.textures().iter().map(cpu_texture).collect();
    let mode = ebm.alpha_mode();
    // one index range per material so a draw call = one texture
    let nmat = materials.len();
    let mut per_mat: Vec<Vec<u32>> = vec![Vec::new(); nmat + 1];
    let (mut positions, mut normals, mut uvs) = (Vec::new(), Vec::new(), Vec::new());
    for m in &meshes {
        let base = positions.len() as u32;
        positions.extend_from_slice(&m.positions);
        normals.extend_from_slice(&m.normals);
        uvs.extend_from_slice(&m.uvs);
        per_mat[m.material.unwrap_or(nmat)].extend(m.indices.iter().map(|i| i + base));
    }
    let (mut indices, mut parts) = (Vec::new(), Vec::new());
    for (mi, list) in per_mat.into_iter().enumerate() {
        if list.is_empty() {
            continue;
        }
        let tex = materials.get(mi).and_then(|m| m.texture).filter(|t| *t < textures.len());
        parts.push(CpuPart { first_index: indices.len() as u32, index_count: list.len() as u32, texture: tex, mode });
        indices.extend(list);
    }
    // vertex order of the animator equals the concatenation above (same drawable-node filter as `static_meshes`)
    let anim = cabal_ebm::Animator::new(&ebm).filter(|a| a.vertex_count() == positions.len()).map(|animator| Arc::new(AnimData { animator, uvs: uvs.clone(), rest_pos: positions.clone(), rest_nrm: normals.clone() }));
    let mut m = finish(positions, normals, uvs, indices, parts, textures, ModelKind::Mesh);
    m.anim = anim;
    Ok(m)
}

struct Req {
    key: String,
    name: String,
}

pub struct Done {
    pub key: String,
    pub result: Result<CpuModel, LoadError>,
}

/// Background loader: `request` queues a file (at most `max_in_flight` outstanding), `poll` returns finished loads.
pub struct ModelCache {
    data_dir: Option<PathBuf>,
    tx: Sender<Req>,
    rx: Receiver<Done>,
    pub in_flight: usize,
    pub max_in_flight: usize,
    pub loaded: usize,
}

pub const MAX_WORKERS: usize = 8;

impl ModelCache {
    pub fn new(data_dir: Option<PathBuf>) -> ModelCache {
        let (tx, rx_req) = channel::<Req>();
        let (tx_done, rx) = channel::<Done>();
        let rx_req = Arc::new(Mutex::new(rx_req));
        for _ in 0..MAX_WORKERS {
            let (rx_req, tx_done, dd) = (rx_req.clone(), tx_done.clone(), data_dir.clone());
            std::thread::spawn(move || loop {
                let req = match rx_req.lock().map(|r| r.recv()) {
                    Ok(Ok(r)) => r,
                    _ => return,
                };
                let result = load_model(dd.as_deref(), &req.name);
                if tx_done.send(Done { key: req.key, result }).is_err() {
                    return;
                }
            });
        }
        ModelCache { data_dir, tx, rx, in_flight: 0, max_in_flight: 4, loaded: 0 }
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    /// False when the in-flight cap is reached (the caller retries next frame).
    pub fn request(&mut self, key: &str, name: &str) -> bool {
        if self.in_flight >= self.max_in_flight.clamp(1, MAX_WORKERS) {
            return false;
        }
        self.in_flight += 1;
        let _ = self.tx.send(Req { key: key.to_string(), name: name.to_string() });
        true
    }

    pub fn poll(&mut self, limit: usize) -> Vec<Done> {
        let mut out = Vec::new();
        while out.len() < limit {
            match self.rx.try_recv() {
                Ok(d) => {
                    self.in_flight = self.in_flight.saturating_sub(1);
                    self.loaded += 1;
                    out.push(d);
                }
                Err(_) => break,
            }
        }
        out
    }
}

/// Byte budget with least-recently-used eviction. `touch` marks use in the current frame; `evict` never returns keys
/// touched in `frame` or later.
#[derive(Default)]
pub struct Lru {
    pub budget: usize,
    pub used: usize,
    entries: HashMap<String, (usize, u64)>,
}

impl Lru {
    pub fn new(budget: usize) -> Lru {
        Lru { budget, used: 0, entries: HashMap::new() }
    }
    pub fn insert(&mut self, key: &str, bytes: usize, frame: u64) {
        if let Some((old, _)) = self.entries.insert(key.to_string(), (bytes, frame)) {
            self.used -= old;
        }
        self.used += bytes;
    }
    pub fn touch(&mut self, key: &str, frame: u64) {
        if let Some(e) = self.entries.get_mut(key) {
            e.1 = frame;
        }
    }
    pub fn remove(&mut self, key: &str) {
        if let Some((b, _)) = self.entries.remove(key) {
            self.used -= b;
        }
    }
    pub fn clear(&mut self) {
        self.entries.clear();
        self.used = 0;
    }
    /// The models in view may exceed the budget up to twice its size; from there on nothing more is loaded.
    pub fn full(&self) -> bool {
        self.used >= self.budget.saturating_mul(2)
    }
    /// Keys to drop (oldest first) until `used <= budget`, skipping entries used in `frame` or later.
    pub fn evict(&mut self, frame: u64) -> Vec<String> {
        if self.used <= self.budget {
            return Vec::new();
        }
        let mut order: Vec<(u64, String)> = self.entries.iter().filter(|(_, v)| v.1 < frame).map(|(k, v)| (v.1, k.clone())).collect();
        order.sort();
        let mut out = Vec::new();
        for (_, k) in order {
            if self.used <= self.budget {
                break;
            }
            self.remove(&k);
            out.push(k);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_data_dir() -> PathBuf {
        let d = std::env::temp_dir().join(format!("cabal_models_test_{}", std::process::id()));
        cabal_ebm::testdata::write_tiny_objects(&d);
        d
    }

    #[test]
    fn mip_chain_sizes() {
        let m = build_mips(8, 4, &vec![200u8; 8 * 4 * 4]);
        let sizes: Vec<usize> = m.iter().map(|v| v.len() / 4).collect();
        assert_eq!(sizes, vec![32, 8, 2, 1]);
        assert!(m.iter().all(|l| l.iter().all(|b| *b == 200)));
    }

    #[test]
    fn lru_evicts_oldest_but_not_current_frame() {
        let mut l = Lru::new(100);
        l.insert("a", 60, 1);
        l.insert("b", 60, 2);
        l.insert("c", 60, 5);
        let gone = l.evict(5);
        assert_eq!(gone, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(l.used, 60);
        l.insert("d", 90, 5);
        assert!(l.evict(5).is_empty(), "entries of the current frame stay even when over budget");
        l.touch("c", 7);
        assert_eq!(l.evict(8), vec!["d".to_string()], "oldest first, stops once under budget");
    }

    #[test]
    fn lru_full_only_at_twice_the_budget() {
        let mut l = Lru::new(100);
        l.insert("a", 150, 1);
        assert!(!l.full());
        l.insert("b", 50, 1);
        assert!(l.full());
        l.remove("b");
        assert!(!l.full());
    }

    #[test]
    fn unsupported_kinds_and_missing_files_report_reasons() {
        let e = load_model(None, "Object\\x\\water.ewt").err().unwrap();
        assert!(e.unsupported_kind && e.reason.contains("water"), "{e:?}");
        let e = load_model(None, "Object\\x\\a.EBM").err().unwrap();
        assert!(!e.unsupported_kind && e.reason.contains("Data"), "{e:?}");
        let e = load_model(Some(Path::new("Z:\\nope")), "Object\\x\\a.EBM").err().unwrap();
        assert!(e.reason.contains("not found"), "{e:?}");
    }

    #[test]
    fn background_loader_returns_models_and_errors() {
        let d = synthetic_data_dir();
        let mut c = ModelCache::new(Some(d.clone()));
        let mut names: Vec<String> = vec!["Object\\test\\house.EBM".into(), "Object\\test\\tree.EBM".into(), "Billboard\\grass.ebs".into()];
        names.push("Object\\missing\\none.EBM".into());
        for n in &names {
            assert!(c.request(&key_of(n), n));
        }
        let mut got: HashMap<String, Result<CpuModel, LoadError>> = HashMap::new();
        let t0 = std::time::Instant::now();
        while got.len() < names.len() && t0.elapsed().as_secs() < 20 {
            for d in c.poll(8) {
                got.insert(d.key, d.result);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(got.len(), names.len());
        assert_eq!(c.in_flight, 0);
        for n in &names[..names.len() - 1] {
            let m = got[&key_of(n)].as_ref().unwrap_or_else(|e| panic!("{n}: {e:?}"));
            assert!(!m.indices.is_empty() && m.indices.len() % 3 == 0 && m.bytes > 0);
            assert!(m.parts.iter().all(|p| p.first_index + p.index_count <= m.indices.len() as u32));
        }
        assert!(got[&key_of(names.last().unwrap())].is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn request_cap_is_enforced() {
        let mut c = ModelCache::new(None);
        c.max_in_flight = 2;
        assert!(c.request("a", "Object\\a.EBM"));
        assert!(c.request("b", "Object\\b.EBM"));
        assert!(!c.request("c", "Object\\c.EBM"));
        let t0 = std::time::Instant::now();
        let mut n = 0;
        while n < 2 && t0.elapsed().as_secs() < 5 {
            n += c.poll(8).len();
        }
        assert_eq!(n, 2);
        assert!(c.request("c", "Object\\c.EBM"));
    }
}
