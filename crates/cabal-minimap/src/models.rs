//! Model access for the object pass: static `.ebm` meshes with their textures, loaded from `<Data>/Object`.
use cabal_ebm::{AlphaMode, Ebm, StuffKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

pub struct Texture {
    pub w: usize,
    pub h: usize,
    /// Box-filtered mip chain, RGBA8, `mips[0]` = full size.
    pub mips: Vec<Vec<u8>>,
}

pub struct Part {
    /// Index into `Model::textures`.
    pub texture: Option<usize>,
    pub mode: AlphaMode,
    pub diffuse: [f32; 3],
    pub first: usize,
    pub count: usize,
}

pub struct Model {
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    pub parts: Vec<Part>,
    pub textures: Vec<Texture>,
}

pub trait ModelSource: Sync {
    /// Model for a stuff name (path relative to `Data/Object`), `None` when it has no static geometry or cannot be read.
    fn model(&self, name: &str) -> Option<Arc<Model>>;
}

/// Resolves a name below `dir` case-insensitively (the client's file system is).
pub fn resolve(dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = dir.join(name.replace('\\', "/"));
    if direct.is_file() {
        return Some(direct);
    }
    let mut cur = dir.to_path_buf();
    for part in name.split(['\\', '/']).filter(|p| !p.is_empty()) {
        let hit = std::fs::read_dir(&cur).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?;
        cur = hit.path();
    }
    cur.is_file().then_some(cur)
}

fn mips(w: usize, h: usize, rgba: &[u8]) -> Vec<Vec<u8>> {
    let mut out = vec![rgba.to_vec()];
    let (mut cw, mut ch) = (w, h);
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

pub fn load_file(path: &Path) -> Option<Model> {
    let ebm = Ebm::load(path).ok()?;
    let meshes = ebm.static_meshes();
    if meshes.is_empty() {
        return None;
    }
    let mats = ebm.materials();
    let textures: Vec<Texture> = ebm.textures().iter().map(|t| Texture { w: t.width as usize, h: t.height as usize, mips: mips(t.width as usize, t.height as usize, &t.rgba) }).collect();
    let mut per_mat: Vec<Vec<u32>> = vec![Vec::new(); mats.len() + 1];
    let (mut positions, mut normals, mut uvs) = (Vec::new(), Vec::new(), Vec::new());
    for m in &meshes {
        let base = positions.len() as u32;
        positions.extend_from_slice(&m.positions);
        normals.extend_from_slice(&m.normals);
        uvs.extend_from_slice(&m.uvs);
        per_mat[m.material.unwrap_or(mats.len())].extend(m.indices.iter().map(|i| i + base));
    }
    let mode = ebm.alpha_mode();
    let (mut indices, mut parts) = (Vec::new(), Vec::new());
    for (mi, list) in per_mat.into_iter().enumerate() {
        if list.is_empty() {
            continue;
        }
        let m = mats.get(mi);
        let tex = m.and_then(|m| m.texture).filter(|t| *t < textures.len());
        let d = m.map_or([1.0; 4], |m| m.diffuse);
        parts.push(Part { texture: tex, mode, diffuse: [d[0].min(1.0), d[1].min(1.0), d[2].min(1.0)], first: indices.len(), count: list.len() });
        indices.extend(list);
    }
    Some(Model { positions, normals, uvs, indices, parts, textures })
}

/// Loads every requested name once, on worker threads; unreadable or non-geometry names map to `None`.
pub struct DirModels {
    map: HashMap<String, Option<Arc<Model>>>,
}

pub fn key(name: &str) -> String {
    name.to_lowercase().replace('/', "\\")
}

impl DirModels {
    pub fn load(data_dir: &Path, names: &[String], threads: usize) -> DirModels {
        let mut uniq: Vec<String> = names.iter().map(|n| key(n)).collect();
        uniq.sort();
        uniq.dedup();
        let object_dir = data_dir.join("Object");
        let out: Mutex<HashMap<String, Option<Arc<Model>>>> = Mutex::new(HashMap::new());
        let next = AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..threads.max(1) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(n) = uniq.get(i) else { break };
                    let m = (StuffKind::from_path(n) == StuffKind::Mesh).then(|| resolve(&object_dir, n)).flatten().and_then(|p| load_file(&p)).map(Arc::new);
                    out.lock().unwrap().insert(n.clone(), m);
                });
            }
        });
        DirModels { map: out.into_inner().unwrap() }
    }
    pub fn loaded(&self) -> usize {
        self.map.values().filter(|m| m.is_some()).count()
    }
    pub fn requested(&self) -> usize {
        self.map.len()
    }
}

impl ModelSource for DirModels {
    fn model(&self, name: &str) -> Option<Arc<Model>> {
        self.map.get(&key(name)).cloned().flatten()
    }
}
