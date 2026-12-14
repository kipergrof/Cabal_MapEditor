//! Proposes blocked cells (attribute bit 0x01) from the real model geometry of the placed entities.
//!
//! Every entity's `.ebm` triangles are placed with `cabal_map::place` (the viewport's transform) and sampled densely;
//! each 100-unit cell is split into 8x8 bins and a bin is occupied when a sample lies inside the height band above
//! the terrain at that sample. A cell is proposed when its occupied-bin fraction reaches `min_cover`. Sampling the
//! surface (not its projected area) keeps thin vertical walls, whose projection is a line, from vanishing.
use cabal_ebm::{AlphaMode, Ebm, StuffKind};
use cabal_map::edit::{Editor, Rect, Report};
use cabal_map::mcl::{Mcl, ATTR_BLOCKED, A_DIM, CELL};
use cabal_map::place::{client_height, place_point};
use cabal_map::{Error, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const BINS: usize = 8;
const BIN_SIZE: f32 = CELL / BINS as f32;
/// Sample spacing on the surface; below the bin size so no bin of a surface is missed.
const STEP: f32 = 5.0;
const MAX_SUBDIV: usize = 600;

#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    /// Band above the terrain (world units) in which geometry blocks. Overhead arches and flat decals fall outside.
    pub band_lo: f32,
    pub band_hi: f32,
    /// Fraction of the 8x8 bins of a cell that must be occupied.
    pub min_cover: f32,
    /// Uncovered pockets of at most this many cells that are fully enclosed by covered cells are blocked too (the
    /// inside of a building or of a rock mass whose surface is above the band). 0 = off.
    pub fill_max: u32,
    /// Skip alpha-blended models (`SS_ALPHA`). Off by default: trees and rocks are often flagged blended for their
    /// foliage cards yet have solid trunks.
    pub skip_blend: bool,
    /// Skip additive / colour-blended models (light cones, glows, fx meshes). Off by default: calibration against
    /// the shipped maps shows many of them are solid scenery.
    pub skip_additive: bool,
    /// Skip colour-keyed / alpha-tested models (leaf cards, fences drawn as cut-outs).
    pub skip_alpha_test: bool,
    /// Case-insensitive model path patterns (`*` wildcard, otherwise substring). Empty include = everything.
    pub include: Vec<String>,
    /// Defaults skip grass meshes (`grass`, Korean `pul`): walkable tufts that hand-made maps leave open.
    pub exclude: Vec<String>,
}

impl Default for Params {
    fn default() -> Params {
        Params { band_lo: 20.0, band_hi: 400.0, min_cover: 0.10, fill_max: 30, skip_blend: false, skip_additive: false, skip_alpha_test: false, include: Vec::new(), exclude: vec!["grass".into(), "n_pul".into()] }
    }
}

impl Params {
    pub fn validate(&self) -> Result<()> {
        if !(self.band_lo.is_finite() && self.band_hi.is_finite() && self.band_lo < self.band_hi) {
            return Err(Error::new("band must satisfy band_lo < band_hi (finite world units)"));
        }
        if !(self.min_cover > 0.0 && self.min_cover <= 1.0) {
            return Err(Error::new("min_cover must be in (0, 1]"));
        }
        Ok(())
    }

    fn name_allowed(&self, name: &str) -> bool {
        let n = name.to_lowercase();
        (self.include.is_empty() || self.include.iter().any(|p| glob(p, &n))) && !self.exclude.iter().any(|p| glob(p, &n))
    }
}

/// Pattern anywhere in the text; `*` matches any run of characters. Case-insensitive, `/` equals `\`.
pub fn glob(pat: &str, text: &str) -> bool {
    let norm = |s: &str| s.to_lowercase().replace('/', "\\");
    let (pat, text) = (norm(pat), norm(text));
    let mut pos = 0;
    for part in pat.split('*').filter(|p| !p.is_empty()) {
        match text[pos..].find(part) {
            Some(f) => pos += f + part.len(),
            None => return false,
        }
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Only sets bits; never unblocks.
    AddOnly,
    /// Inside the scope the result equals the proposal (also clears blocked cells that have no geometry).
    Replace,
}

#[derive(Clone, Debug)]
pub enum Scope {
    Map,
    Rect(Rect),
    /// Entity ids; the region is every cell their geometry touches (at any height).
    Entities(Vec<usize>),
}

/// Placed geometry of one model in model space (header scale applied), with its blend class.
pub struct Model {
    pub positions: Vec<[f32; 3]>,
    pub indices: Vec<u32>,
    pub mode: AlphaMode,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Not a solid mesh (billboard, water, fx, ...).
    Kind(String),
    Blend,
    AlphaTest,
    Filtered,
    Load(String),
}

impl Skip {
    pub fn text(&self) -> String {
        match self {
            Skip::Kind(k) => format!("not solid geometry: {k}"),
            Skip::Blend => "blended / additive material".into(),
            Skip::AlphaTest => "alpha-tested material".into(),
            Skip::Filtered => "excluded by include/exclude pattern".into(),
            Skip::Load(r) => format!("not loaded: {r}"),
        }
    }
}

/// Case-insensitive path below `<data>\Object`.
fn model_path(object_dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = object_dir.join(name.replace('\\', "/"));
    if direct.is_file() {
        return Some(direct);
    }
    let mut cur = object_dir.to_path_buf();
    for part in name.split(['\\', '/']).filter(|p| !p.is_empty()) {
        let hit = std::fs::read_dir(&cur).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?;
        cur = hit.path();
    }
    cur.is_file().then_some(cur)
}

fn load_model(data_dir: Option<&Path>, name: &str) -> std::result::Result<Model, Skip> {
    let kind = StuffKind::from_path(name);
    if !matches!(kind, StuffKind::Mesh | StuffKind::Unknown) {
        return Err(Skip::Kind(format!("{kind:?}").to_lowercase()));
    }
    let dir = data_dir.ok_or_else(|| Skip::Load("no Data folder".into()))?;
    let path = model_path(&dir.join("Object"), name).ok_or_else(|| Skip::Load("file not found".into()))?;
    let ebm = match Ebm::load(&path) {
        Ok(e) => e,
        Err(cabal_ebm::Error::Unsupported(k)) => return Err(Skip::Kind(format!("{k:?}").to_lowercase())),
        Err(e) => return Err(Skip::Load(e.to_string())),
    };
    let (mut positions, mut indices) = (Vec::new(), Vec::new());
    for m in ebm.static_meshes() {
        let base = positions.len() as u32;
        positions.extend_from_slice(&m.positions);
        indices.extend(m.indices.iter().map(|i| i + base));
    }
    if indices.is_empty() {
        return Err(Skip::Load("no static geometry".into()));
    }
    Ok(Model { positions, indices, mode: ebm.alpha_mode() })
}

/// Parsed models by lower-case stuff name; loads on demand, in parallel for a whole map.
pub struct ModelStore {
    data_dir: Option<PathBuf>,
    models: HashMap<String, std::result::Result<Arc<Model>, Skip>>,
}

impl ModelStore {
    pub fn new(data_dir: Option<PathBuf>) -> ModelStore {
        ModelStore { data_dir, models: HashMap::new() }
    }

    pub fn data_dir(&self) -> Option<&Path> {
        self.data_dir.as_deref()
    }

    pub fn set_data_dir(&mut self, d: Option<PathBuf>) {
        if d != self.data_dir {
            self.data_dir = d;
            self.models.clear();
        }
    }

    pub fn get(&self, name: &str) -> Option<&std::result::Result<Arc<Model>, Skip>> {
        self.models.get(&name.to_lowercase())
    }

    /// Loads every listed name that is not cached yet.
    pub fn preload(&mut self, names: &[String]) {
        let todo: Vec<String> = {
            let mut v: Vec<String> = names.iter().filter(|n| !self.models.contains_key(&n.to_lowercase())).cloned().collect();
            v.sort_by_key(|n| n.to_lowercase());
            v.dedup_by_key(|n| n.to_lowercase());
            v
        };
        if todo.is_empty() {
            return;
        }
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
        let next = std::sync::atomic::AtomicUsize::new(0);
        let out = std::sync::Mutex::new(Vec::new());
        let dd = self.data_dir.clone();
        std::thread::scope(|s| {
            for _ in 0..workers {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(name) = todo.get(i) else { return };
                    let r = load_model(dd.as_deref(), name).map(Arc::new);
                    out.lock().unwrap().push((name.to_lowercase(), r));
                });
            }
        });
        self.models.extend(out.into_inner().unwrap());
    }
}

/// Per-cell result of one entity: `(cell index cx*256+cz, occupied-bin mask)`; mask 0 = touched only outside the band.
pub type CellMasks = Vec<(u32, u64)>;

/// Samples the placed triangles of one entity into per-cell bin masks.
pub fn raster_entity(mcl: &Mcl, e: &cabal_map::mcl::Placed, model: &Model, lo: f32, hi: f32) -> CellMasks {
    let ground = client_height(mcl, e.pos[0], e.pos[2]);
    let world: Vec<[f32; 3]> = model.positions.iter().map(|&p| place_point(e.pos, e.rot, e.scale, ground, p)).collect();
    let mut cells: HashMap<u32, u64> = HashMap::new();
    let limit = CELL * A_DIM as f32;
    for t in model.indices.chunks_exact(3) {
        let (a, b, c) = (world[t[0] as usize], world[t[1] as usize], world[t[2] as usize]);
        let len = |p: [f32; 3], q: [f32; 3]| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
        let longest = len(a, b).max(len(b, c)).max(len(a, c));
        if !longest.is_finite() {
            continue;
        }
        let n = ((longest / STEP).ceil() as usize).clamp(1, MAX_SUBDIV);
        for i in 0..=n {
            for j in 0..=(n - i) {
                let (u, v) = (i as f32 / n as f32, j as f32 / n as f32);
                let p = [a[0] + (b[0] - a[0]) * u + (c[0] - a[0]) * v, a[1] + (b[1] - a[1]) * u + (c[1] - a[1]) * v, a[2] + (b[2] - a[2]) * u + (c[2] - a[2]) * v];
                if !(p[0] >= 0.0 && p[2] >= 0.0 && p[0] < limit && p[2] < limit) {
                    continue;
                }
                let (cx, cz) = ((p[0] / CELL) as usize, (p[2] / CELL) as usize);
                let slot = cells.entry((cx * A_DIM + cz) as u32).or_insert(0);
                let rel = p[1] - client_height(mcl, p[0], p[2]);
                if rel >= lo && rel <= hi {
                    let (bx, bz) = ((((p[0] - cx as f32 * CELL) / BIN_SIZE) as usize).min(BINS - 1), (((p[2] - cz as f32 * CELL) / BIN_SIZE) as usize).min(BINS - 1));
                    *slot |= 1u64 << (bx * BINS + bz);
                }
            }
        }
    }
    cells.into_iter().collect()
}

fn classify(params: &Params, name: &str, m: &std::result::Result<Arc<Model>, Skip>) -> std::result::Result<Arc<Model>, Skip> {
    let model = m.clone()?;
    if !params.name_allowed(name) {
        return Err(Skip::Filtered);
    }
    match model.mode {
        AlphaMode::Blend if params.skip_blend => Err(Skip::Blend),
        AlphaMode::Additive | AlphaMode::BlendColor if params.skip_additive => Err(Skip::Blend),
        AlphaMode::AlphaTest if params.skip_alpha_test => Err(Skip::AlphaTest),
        _ => Ok(model),
    }
}

/// Rough world cell box of an entity's model (cheap pre-filter for rect scopes).
fn entity_cell_box(e: &cabal_map::mcl::Placed, model: &Model) -> (i32, i32, i32, i32) {
    let r = model.positions.iter().map(|p| (p[0] * e.scale[0]).hypot(p[2] * e.scale[2]).max((p[1] * e.scale[1]).abs())).fold(0.0f32, f32::max);
    let (x0, x1) = (((e.pos[0] - r) / CELL).floor() as i32, ((e.pos[0] + r) / CELL).floor() as i32);
    let (z0, z1) = (((e.pos[2] - r) / CELL).floor() as i32, ((e.pos[2] + r) / CELL).floor() as i32);
    (x0, z0, x1, z1)
}

/// Aggregated raster of a set of entities: per-cell occupied bins and touched cells.
pub struct Raster {
    pub mask: Vec<u64>,
    pub touched: Vec<bool>,
    pub skipped: Vec<(String, String, usize)>,
    pub entities_used: usize,
}

/// Margin (cells) around a rect scope in which entities still take part, so walls just outside count.
pub const WINDOW_MARGIN: i32 = 24;

impl Raster {
    /// Covered cells (`min_cover` reached) plus enclosed pockets up to `fill_max` cells.
    pub fn proposal(&self, p: &Params) -> Vec<bool> {
        let n = A_DIM;
        let mut cov: Vec<bool> = (0..n * n).map(|c| self.cover(c) >= p.min_cover).collect();
        if p.fill_max == 0 {
            return cov;
        }
        let mut seen = vec![false; n * n];
        let mut stack = Vec::new();
        for start in 0..n * n {
            if cov[start] || seen[start] {
                continue;
            }
            let (mut comp, mut border) = (Vec::new(), false);
            seen[start] = true;
            stack.push(start);
            while let Some(c) = stack.pop() {
                comp.push(c);
                let (x, z) = (c / n, c % n);
                border |= x == 0 || z == 0 || x == n - 1 || z == n - 1;
                for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                    if nx < 0 || nz < 0 || nx >= n as i32 || nz >= n as i32 {
                        continue;
                    }
                    let k = nx as usize * n + nz as usize;
                    if !cov[k] && !seen[k] {
                        seen[k] = true;
                        stack.push(k);
                    }
                }
            }
            if !border && comp.len() <= p.fill_max as usize {
                for c in comp {
                    cov[c] = true;
                }
            }
        }
        cov
    }

    fn new() -> Raster {
        Raster { mask: vec![0; A_DIM * A_DIM], touched: vec![false; A_DIM * A_DIM], skipped: Vec::new(), entities_used: 0 }
    }
    pub fn cover(&self, cell: usize) -> f32 {
        self.mask[cell].count_ones() as f32 / (BINS * BINS) as f32
    }
}

/// Rasterises `ids` (all entities when `None`) that pass the filters; `window` limits to entities whose model box
/// overlaps a cell rect. Loads missing models first.
pub fn raster(mcl: &Mcl, store: &mut ModelStore, params: &Params, ids: Option<&[usize]>, window: Option<Rect>) -> Raster {
    let id_list: Vec<usize> = match ids {
        Some(v) => v.iter().copied().filter(|&i| i < mcl.entities.len()).collect(),
        None => (0..mcl.entities.len()).collect(),
    };
    let names: Vec<String> = {
        let mut seen = vec![false; mcl.stuffs.len()];
        for &i in &id_list {
            if let Some(s) = usize::try_from(mcl.entities[i].stuff).ok().filter(|s| *s < seen.len()) {
                seen[s] = true;
            }
        }
        seen.iter().enumerate().filter(|(_, s)| **s).map(|(i, _)| mcl.stuff_name(i as i32)).collect()
    };
    store.preload(&names);
    let mut out = Raster::new();
    let mut skip_count: HashMap<String, (String, usize)> = HashMap::new();
    let mut work: Vec<(usize, Arc<Model>)> = Vec::new();
    for &i in &id_list {
        let e = &mcl.entities[i];
        let name = mcl.stuff_name(e.stuff);
        let Some(res) = store.get(&name) else { continue };
        match classify(params, &name, res) {
            Ok(m) => {
                if let Some(w) = window {
                    let (x0, z0, x1, z1) = entity_cell_box(e, &m);
                    if x1 < w.x0 - WINDOW_MARGIN || x0 > w.x1 + WINDOW_MARGIN || z1 < w.z0 - WINDOW_MARGIN || z0 > w.z1 + WINDOW_MARGIN {
                        continue;
                    }
                }
                work.push((i, m));
            }
            Err(s) => {
                let en = skip_count.entry(s.text()).or_insert((name.clone(), 0));
                en.1 += 1;
            }
        }
    }
    out.entities_used = work.len();
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8);
    let next = std::sync::atomic::AtomicUsize::new(0);
    let parts = std::sync::Mutex::new(Vec::<Raster>::new());
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                let mut local = Raster::new();
                loop {
                    let k = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((i, m)) = work.get(k) else { break };
                    for (cell, mask) in raster_entity(mcl, &mcl.entities[*i], m, params.band_lo, params.band_hi) {
                        local.mask[cell as usize] |= mask;
                        local.touched[cell as usize] = true;
                    }
                }
                parts.lock().unwrap().push(local);
            });
        }
    });
    for p in parts.into_inner().unwrap() {
        for c in 0..A_DIM * A_DIM {
            out.mask[c] |= p.mask[c];
            out.touched[c] |= p.touched[c];
        }
    }
    out.skipped = skip_count.into_iter().map(|(k, (ex, n))| (k, ex, n)).collect();
    out.skipped.sort_by(|a, b| b.2.cmp(&a.2));
    out
}

/// Result of a dry run; cell indices are `cx * 256 + cz`.
#[derive(Clone, Debug, Default)]
pub struct Preview {
    pub would_block: Vec<u32>,
    pub would_unblock: Vec<u32>,
    /// Cells of the region the proposal also wants blocked that already are.
    pub already_blocked: usize,
    pub region_cells: usize,
    pub entities_used: usize,
    pub skipped: Vec<(String, String, usize)>,
    pub mode: Option<Mode>,
}

impl Preview {
    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} entities rasterised; region {} cells; would block {} new cells ({} already blocked), would unblock {}",
            self.entities_used, self.region_cells, self.would_block.len(), self.already_blocked, self.would_unblock.len()
        );
        for (why, example, n) in self.skipped.iter().take(6) {
            s += &format!("\n  skipped {n} entities: {why} (e.g. {example})");
        }
        s
    }
}

/// Dry run: what `apply` would change.
pub fn preview(mcl: &Mcl, store: &mut ModelStore, params: &Params, scope: &Scope, mode: Mode) -> Result<Preview> {
    params.validate()?;
    let (ras, region): (Raster, Vec<bool>) = match scope {
        Scope::Map => (raster(mcl, store, params, None, None), vec![true; A_DIM * A_DIM]),
        Scope::Rect(r) => {
            r.check()?;
            let mut reg = vec![false; A_DIM * A_DIM];
            for x in r.x0..=r.x1 {
                for z in r.z0..=r.z1 {
                    reg[x as usize * A_DIM + z as usize] = true;
                }
            }
            (raster(mcl, store, params, None, Some(*r)), reg)
        }
        Scope::Entities(ids) => {
            if let Some(bad) = ids.iter().find(|&&i| i >= mcl.entities.len()) {
                return Err(Error::new(format!("entity id {bad} out of range (0..{})", mcl.entities.len().saturating_sub(1))));
            }
            // region = cells the selection touches; contributions from every entity near it
            let sel = raster(mcl, store, params, Some(ids), None);
            let reg = sel.touched.clone();
            let (mut x0, mut z0, mut x1, mut z1) = (A_DIM as i32, A_DIM as i32, -1, -1);
            for c in (0..A_DIM * A_DIM).filter(|&c| reg[c]) {
                let (x, z) = ((c / A_DIM) as i32, (c % A_DIM) as i32);
                x0 = x0.min(x);
                x1 = x1.max(x);
                z0 = z0.min(z);
                z1 = z1.max(z);
            }
            if x1 < 0 {
                return Ok(Preview { entities_used: sel.entities_used, skipped: sel.skipped, mode: Some(mode), ..Default::default() });
            }
            (raster(mcl, store, params, None, Some(Rect::new(x0, z0, x1, z1))), reg)
        }
    };
    let mut p = Preview { entities_used: ras.entities_used, skipped: ras.skipped.clone(), mode: Some(mode), ..Default::default() };
    let proposal = ras.proposal(params);
    for c in 0..A_DIM * A_DIM {
        if !region[c] {
            continue;
        }
        p.region_cells += 1;
        let blocked = mcl.attr[c] & ATTR_BLOCKED != 0;
        let want = proposal[c];
        match (want, blocked) {
            (true, false) => p.would_block.push(c as u32),
            (true, true) => p.already_blocked += 1,
            (false, true) if mode == Mode::Replace => p.would_unblock.push(c as u32),
            _ => {}
        }
    }
    Ok(p)
}

/// Applies a preview as one undo step.
pub fn apply(ed: &mut Editor, p: &Preview) -> Result<Report> {
    if p.would_block.is_empty() && p.would_unblock.is_empty() {
        return Ok(Report { summary: "autofill: nothing to change".into(), changed: 0 });
    }
    ed.begin_stroke();
    let mut res = Ok(());
    for (cells, on) in [(&p.would_block, true), (&p.would_unblock, false)] {
        for &c in cells {
            let (x, z) = ((c as usize / A_DIM) as i32, (c as usize % A_DIM) as i32);
            if let Err(e) = ed.set_attr_bit(Rect::new(x, z, x, z), ATTR_BLOCKED, on) {
                res = Err(e);
                break;
            }
        }
    }
    ed.end_stroke(res.is_ok());
    res?;
    Ok(Report { summary: format!("autofill: blocked {} cells, unblocked {}", p.would_block.len(), p.would_unblock.len()), changed: p.would_block.len() + p.would_unblock.len() })
}
