//! Shadow-casting geometry of one model file and the instances that place it in a map.
use cabal_ebm::{AlphaMode, Ebm, StuffKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Alpha channel of a texture, used by alpha-tested foliage.
pub struct AlphaTex {
    pub w: u32,
    pub h: u32,
    pub a: Vec<u8>,
}

impl AlphaTex {
    /// Texture alpha at wrapped (u, v) in [0, 1] units, nearest filtering.
    pub fn sample(&self, u: f32, v: f32) -> u8 {
        let (fu, fv) = (u - u.floor(), v - v.floor());
        let x = ((fu * self.w as f32) as u32).min(self.w - 1);
        let y = ((fv * self.h as f32) as u32).min(self.h - 1);
        self.a[(y * self.w + x) as usize]
    }
}

pub struct ModelTri {
    pub p: [[f32; 3]; 3],
    /// Alpha-tested: (texture index, uv per corner).
    pub alpha: Option<(u32, [[f32; 2]; 3])>,
}

/// Triangles of one model in model space (header scale applied), without non-solid parts.
pub struct Caster {
    pub tris: Vec<ModelTri>,
    pub textures: Vec<AlphaTex>,
    /// The model's own `CASTSHADOW` style bit.
    pub cast_flag: bool,
}

/// Placed instance: world = rotate(rot, local * scale) + pos + (0, ground, 0).
#[derive(Clone)]
pub struct Instance {
    pub caster: Arc<Caster>,
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 3],
    pub ground: f32,
}

/// Source of casters by stuff name.
pub trait Models: Sync {
    fn caster(&self, stuff: &str) -> Option<Arc<Caster>>;
}

/// Resolves a stuff name below the client `Data` folder (`Data\<name>`, else `Data\Object\<name>`), case-insensitive.
pub fn resolve(data_dir: &Path, name: &str) -> Option<PathBuf> {
    for base in [data_dir.to_path_buf(), data_dir.join("Object")] {
        let direct = base.join(name.replace('\\', "/"));
        if direct.is_file() {
            return Some(direct);
        }
        let mut cur = base;
        let mut ok = true;
        for part in name.split(['\\', '/']).filter(|p| !p.is_empty()) {
            match std::fs::read_dir(&cur).ok().and_then(|d| d.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))) {
                Some(hit) => cur = hit.path(),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && cur.is_file() {
            return Some(cur);
        }
    }
    None
}

/// Loads casters from a client `Data` folder, cached by lower-case name.
pub struct DirModels {
    dir: PathBuf,
    cache: Mutex<HashMap<String, Option<Arc<Caster>>>>,
}

impl DirModels {
    pub fn new(data_dir: impl Into<PathBuf>) -> DirModels {
        DirModels { dir: data_dir.into(), cache: Mutex::new(HashMap::new()) }
    }
}

impl Models for DirModels {
    fn caster(&self, stuff: &str) -> Option<Arc<Caster>> {
        let key = stuff.to_lowercase().replace('/', "\\");
        if let Some(c) = self.cache.lock().unwrap().get(&key) {
            return c.clone();
        }
        let c = load_caster(&self.dir, stuff).map(Arc::new);
        self.cache.lock().unwrap().insert(key, c.clone());
        c
    }
}

/// Meshes only; billboards, water, effects and blended / additive parts do not cast.
pub fn load_caster(data_dir: &Path, name: &str) -> Option<Caster> {
    if StuffKind::from_path(name) != StuffKind::Mesh {
        return None;
    }
    let ebm = Ebm::load(resolve(data_dir, name)?).ok()?;
    let mode = ebm.alpha_mode();
    if matches!(mode, AlphaMode::Blend | AlphaMode::Additive | AlphaMode::BlendColor) {
        return None;
    }
    let cast_flag = ebm.styles() & cabal_ebm::ss::CASTSHADOW != 0;
    let (mut textures, mut tex_of): (Vec<AlphaTex>, HashMap<usize, u32>) = (Vec::new(), HashMap::new());
    let mut tris = Vec::new();
    let mats = ebm.materials();
    let decoded = if mode == AlphaMode::AlphaTest { ebm.textures() } else { Vec::new() };
    for m in ebm.static_meshes() {
        let slot = if mode == AlphaMode::AlphaTest { m.material.and_then(|i| mats.get(i)).and_then(|mt| mt.texture).filter(|t| *t < decoded.len()) } else { None };
        let tex = slot.map(|s| {
            *tex_of.entry(s).or_insert_with(|| {
                let t = &decoded[s];
                textures.push(AlphaTex { w: t.width, h: t.height, a: t.rgba.chunks_exact(4).map(|p| p[3]).collect() });
                textures.len() as u32 - 1
            })
        });
        for t in m.indices.chunks_exact(3) {
            let ix = [t[0] as usize, t[1] as usize, t[2] as usize];
            if ix.iter().any(|&i| i >= m.positions.len()) {
                continue;
            }
            let p = [m.positions[ix[0]], m.positions[ix[1]], m.positions[ix[2]]];
            let alpha = tex.map(|ti| (ti, [m.uvs[ix[0]], m.uvs[ix[1]], m.uvs[ix[2]]]));
            tris.push(ModelTri { p, alpha });
        }
    }
    (!tris.is_empty()).then_some(Caster { tris, textures, cast_flag })
}

/// In-memory model set (tests, tools that already hold geometry).
#[derive(Default)]
pub struct StaticModels(pub HashMap<String, Arc<Caster>>);

impl StaticModels {
    pub fn insert(&mut self, name: &str, c: Caster) {
        self.0.insert(name.to_lowercase().replace('/', "\\"), Arc::new(c));
    }
}

impl Models for StaticModels {
    fn caster(&self, stuff: &str) -> Option<Arc<Caster>> {
        self.0.get(&stuff.to_lowercase().replace('/', "\\")).cloned()
    }
}

/// Axis-aligned box with its base centred on the origin (12 triangles).
pub fn box_caster(w: f32, h: f32, d: f32) -> Caster {
    let (x, z) = (w / 2.0, d / 2.0);
    let v = [[-x, 0.0, -z], [x, 0.0, -z], [x, 0.0, z], [-x, 0.0, z], [-x, h, -z], [x, h, -z], [x, h, z], [-x, h, z]];
    let faces = [[0, 1, 2], [0, 2, 3], [4, 6, 5], [4, 7, 6], [0, 5, 1], [0, 4, 5], [1, 6, 2], [1, 5, 6], [2, 7, 3], [2, 6, 7], [3, 4, 0], [3, 7, 4]];
    Caster { tris: faces.iter().map(|f| ModelTri { p: [v[f[0]], v[f[1]], v[f[2]]], alpha: None }).collect(), textures: Vec::new(), cast_flag: true }
}
