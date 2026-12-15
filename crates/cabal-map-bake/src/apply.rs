//! Applying a bake to the colour maps: scope selection, the two modes and the undo-friendly commit.
use crate::light::{bake, BakeParams, Control, HeightField, LightLayer, Scene, TexelRect, TEXEL, TEXELS};
use crate::model::{Instance, Models};
use cabal_map::dxt;
use cabal_map::edit::{Editor, Rect, Report};
use cabal_map::mcl::{Mcl, A_DIM};
use cabal_map::place::{client_height, place_point};
use cabal_map::{Error, Result};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Every placed model of the map that can cast a shadow (entities, stepables, NPCs). Models load on worker threads.
pub fn instances(mcl: &Mcl, models: &dyn Models) -> Vec<Instance> {
    let mut placed: Vec<(i32, [f32; 3], [f32; 4], [f32; 3])> = Vec::new();
    placed.extend(mcl.entities.iter().map(|e| (e.stuff, e.pos, e.rot, e.scale)));
    placed.extend(mcl.stepables.iter().map(|e| (e.stuff, e.pos, e.rot, e.scale)));
    placed.extend(mcl.npcs.iter().map(|e| (e.stuff, e.pos, e.rot, e.scale)));
    let mut names: HashMap<i32, String> = HashMap::new();
    for p in &placed {
        names.entry(p.0).or_insert_with(|| mcl.stuff_name(p.0));
    }
    let list: Vec<(i32, String)> = names.into_iter().collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let loaded: HashMap<i32, Option<Arc<crate::model::Caster>>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..8.min(list.len().max(1)))
            .map(|_| {
                s.spawn(|| {
                    let mut out = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= list.len() {
                            break;
                        }
                        out.push((list[i].0, models.caster(&list[i].1)));
                    }
                    out
                })
            })
            .collect();
        hs.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    placed
        .into_iter()
        .filter_map(|(stuff, pos, rot, scale)| {
            let caster = loaded.get(&stuff)?.clone()?;
            Some(Instance { caster, pos, rot, scale, ground: client_height(mcl, pos[0], pos[2]) })
        })
        .collect()
}

/// World AABB of an instance.
fn instance_box(i: &Instance) -> ([f32; 3], [f32; 3]) {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for t in &i.caster.tris {
        for p in &t.p {
            let w = place_point(i.pos, i.rot, i.scale, i.ground, *p);
            for k in 0..3 {
                lo[k] = lo[k].min(w[k]);
                hi[k] = hi[k].max(w[k]);
            }
        }
    }
    (lo, hi)
}

/// Texels an instance can darken: its footprint swept along the shadow direction.
fn shadow_zone(i: &Instance, p: &BakeParams) -> TexelRect {
    let (lo, hi) = instance_box(i);
    let l = crate::light::norm(p.sun);
    let hz = (l[0] * l[0] + l[2] * l[2]).sqrt();
    let height = (hi[1] - i.ground).max(0.0);
    // light travels along `sun`; the shadow of a point at height h lands h * hz / |y| further along it
    let len = if l[1] < -0.01 { (height * hz / -l[1]).min(p.max_shadow) } else { p.max_shadow };
    let d = if hz > 1e-6 { [l[0] / hz * len, l[2] / hz * len] } else { [0.0, 0.0] };
    let (a, b) = ([lo[0], lo[2]], [hi[0], hi[2]]);
    TexelRect::from_world([a[0].min(a[0] + d[0]), a[1].min(a[1] + d[1])], [b[0].max(b[0] + d[0]), b[1].max(b[1] + d[1])])
}

#[derive(Clone, Debug)]
pub enum Scope {
    Whole,
    /// Cell rectangle (inclusive).
    Cells(Rect),
    /// Around these entities of the current map (their shadow zones).
    Entities(Vec<usize>),
    /// Wherever the current map differs from the "before" state: moved / added / removed models and edited terrain.
    Changes,
}

fn key(stuff: i32, pos: [f32; 3], rot: [f32; 4], scale: [f32; 3]) -> [u32; 11] {
    let b = |f: f32| f.to_bits();
    [stuff as u32, b(pos[0]), b(pos[1]), b(pos[2]), b(rot[0]), b(rot[1]), b(rot[2]), b(rot[3]), b(scale[0]), b(scale[1]), b(scale[2])]
}

/// Models present in exactly one of the two maps (multiset difference), as `(map has it, index in that list)`.
fn changed_models(before: &Mcl, after: &Mcl) -> (Vec<usize>, Vec<usize>) {
    let list = |m: &Mcl| -> Vec<[u32; 11]> {
        m.entities.iter().map(|e| key(e.stuff, e.pos, e.rot, e.scale)).chain(m.stepables.iter().map(|e| key(e.stuff, e.pos, e.rot, e.scale))).chain(m.npcs.iter().map(|e| key(e.stuff, e.pos, e.rot, e.scale))).collect()
    };
    let (kb, ka) = (list(before), list(after));
    let mut count: HashMap<[u32; 11], i32> = HashMap::new();
    for k in &kb {
        *count.entry(*k).or_default() += 1;
    }
    let mut added = Vec::new();
    for (i, k) in ka.iter().enumerate() {
        match count.get_mut(k) {
            Some(c) if *c > 0 => *c -= 1,
            _ => added.push(i),
        }
    }
    let mut left: HashMap<[u32; 11], i32> = HashMap::new();
    for k in &ka {
        *left.entry(*k).or_default() += 1;
    }
    let mut removed = Vec::new();
    for (i, k) in kb.iter().enumerate() {
        match left.get_mut(k) {
            Some(c) if *c > 0 => *c -= 1,
            _ => removed.push(i),
        }
    }
    (removed, added)
}

fn placed_at(m: &Mcl, i: usize) -> (i32, [f32; 3], [f32; 4], [f32; 3]) {
    let (ne, ns) = (m.entities.len(), m.stepables.len());
    if i < ne {
        let e = &m.entities[i];
        (e.stuff, e.pos, e.rot, e.scale)
    } else if i < ne + ns {
        let e = &m.stepables[i - ne];
        (e.stuff, e.pos, e.rot, e.scale)
    } else {
        let e = &m.npcs[i - ne - ns];
        (e.stuff, e.pos, e.rot, e.scale)
    }
}

fn zone_of(m: &Mcl, i: usize, models: &dyn Models, p: &BakeParams) -> Option<TexelRect> {
    let (stuff, pos, rot, scale) = placed_at(m, i);
    let caster = models.caster(&m.stuff_name(stuff))?;
    Some(shadow_zone(&Instance { caster, pos, rot, scale, ground: client_height(m, pos[0], pos[2]) }, p))
}

/// Texel rectangle a scope covers (grown by the blur radius). `None` = nothing to do.
pub fn scope_rect(scope: &Scope, before: &Mcl, after: &Mcl, models: &dyn Models, p: &BakeParams) -> Option<TexelRect> {
    let grow = p.softness.ceil() as usize + 2;
    let r = match scope {
        Scope::Whole => TexelRect::WHOLE,
        Scope::Cells(r) => TexelRect::from_cells(r.x0, r.z0, r.x1, r.z1),
        Scope::Entities(ids) => {
            let mut z = TexelRect { x0: 0, z0: 0, x1: 0, z1: 0 };
            for &i in ids {
                if i < after.entities.len() {
                    if let Some(r) = zone_of(after, i, models, p) {
                        z = z.union(&r);
                    }
                }
            }
            z
        }
        Scope::Changes => {
            let (removed, added) = changed_models(before, after);
            let mut z = TexelRect { x0: 0, z0: 0, x1: 0, z1: 0 };
            for i in removed {
                if let Some(r) = zone_of(before, i, models, p) {
                    z = z.union(&r);
                }
            }
            for i in added {
                if let Some(r) = zone_of(after, i, models, p) {
                    z = z.union(&r);
                }
            }
            // edited heights: the changed grid points reach a cell in every direction, plus the shadows they cast
            let mut cells: Option<(i32, i32, i32, i32)> = None;
            for x in 0..257usize {
                for zc in 0..257usize {
                    if before.hget(x, zc) != after.hget(x, zc) {
                        let (x, zc) = (x as i32, zc as i32);
                        let c = cells.get_or_insert((x, zc, x, zc));
                        *c = (c.0.min(x), c.1.min(zc), c.2.max(x), c.3.max(zc));
                    }
                }
            }
            if let Some((x0, z0, x1, z1)) = cells {
                let t = TexelRect::from_cells(x0 - 1, z0 - 1, x1, z1);
                z = z.union(&t);
                // terrain shadows lengthen the area along the sun direction
                let l = crate::light::norm(p.sun);
                let hz = (l[0] * l[0] + l[2] * l[2]).sqrt();
                let len = if hz > 1e-6 { p.max_shadow.min(4000.0) } else { 0.0 };
                let d = if hz > 1e-6 { [l[0] / hz * len, l[2] / hz * len] } else { [0.0; 2] };
                let (a, b) = ([t.x0 as f32 * TEXEL, t.z0 as f32 * TEXEL], [t.x1 as f32 * TEXEL, t.z1 as f32 * TEXEL]);
                z = z.union(&TexelRect::from_world([a[0].min(a[0] + d[0]), a[1].min(a[1] + d[1])], [b[0].max(b[0] + d[0]), b[1].max(b[1] + d[1])]));
            }
            z
        }
    };
    if r.is_empty() {
        return None;
    }
    let r = r.grow(grow).intersect(&TexelRect::WHOLE);
    (!r.is_empty()).then_some(r)
}

/// A bake that was committed: what the colour maps in `rect` now contain light-wise.
#[derive(Clone)]
pub struct Applied {
    pub rect: TexelRect,
    pub map: Arc<Mcl>,
    pub params: BakeParams,
}

/// Bake history of one document; lets "relight" know which light the colour maps currently carry.
#[derive(Default)]
pub struct BakeHistory {
    /// `(editor undo depth after the commit, record)`.
    pub records: Vec<(usize, Applied)>,
}

impl BakeHistory {
    /// Forgets records whose commit was undone.
    pub fn prune(&mut self, undo_depth: usize) {
        self.records.retain(|(d, _)| *d <= undo_depth);
    }
    pub fn clear(&mut self) {
        self.records.clear();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Multiply the current colour by new light / old light.
    Relight,
    /// Colour = unlit colour x new light (needs `Job::unlit`).
    Full,
}

/// Unlit colour of the whole map on the 2048 x 2048 texel grid (RGB, row = Z).
#[derive(Clone)]
pub struct UnlitMap {
    pub rgb: Vec<u8>,
}

impl UnlitMap {
    pub fn new(rgb: Vec<u8>) -> Result<UnlitMap> {
        if rgb.len() != TEXELS * TEXELS * 3 {
            return Err(Error::new(format!("unlit map must be {0}x{0} RGB", TEXELS)));
        }
        Ok(UnlitMap { rgb })
    }
    pub fn load_png(path: &std::path::Path) -> Result<UnlitMap> {
        let mut r = png::Decoder::new(std::fs::File::open(path)?).read_info().map_err(|e| Error::new(e.to_string()))?;
        let mut buf = vec![0; r.output_buffer_size()];
        let info = r.next_frame(&mut buf).map_err(|e| Error::new(e.to_string()))?;
        if (info.width as usize, info.height as usize) != (TEXELS, TEXELS) {
            return Err(Error::new(format!("{}: unlit PNG must be {0}x{0}", path.display()).replace("{0}", &TEXELS.to_string())));
        }
        let ch = info.color_type.samples();
        if info.bit_depth != png::BitDepth::Eight || ch < 3 {
            return Err(Error::new("unlit PNG must be 8-bit RGB or RGBA"));
        }
        let rgb = buf.chunks_exact(ch).take(TEXELS * TEXELS).flat_map(|p| [p[0], p[1], p[2]]).collect();
        UnlitMap::new(rgb)
    }
    pub fn save_png(&self, path: &std::path::Path) -> Result<()> {
        write_png(path, TEXELS, TEXELS, &self.rgb)
    }
}

pub fn write_png(path: &std::path::Path, w: usize, h: usize, rgb: &[u8]) -> Result<()> {
    Ok(std::fs::write(path, png_bytes(w, h, rgb)?)?)
}

pub fn png_bytes(w: usize, h: usize, rgb: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, w as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().map_err(|e| Error::new(e.to_string()))?.write_image_data(rgb).map_err(|e| Error::new(e.to_string()))?;
    Ok(out)
}

#[derive(Clone, Debug, PartialEq)]
pub struct RelightLimits {
    /// Largest brightening factor (a texel in deep shadow cannot be recovered beyond what the DXT data holds).
    pub max_gain: f32,
    /// Texels whose brightest channel is below this are not brightened (the colour is lost in the old shadow).
    pub dark_guard: u8,
    /// Light changes below this (0..255 scale) leave the texel untouched.
    pub min_change: f32,
}

impl Default for RelightLimits {
    fn default() -> Self {
        RelightLimits { max_gain: 8.0, dark_guard: 8, min_change: 1.0 }
    }
}

pub struct Job<'a> {
    pub mode: Mode,
    pub scope: Scope,
    pub params: BakeParams,
    /// State the colour maps were last lit for (default: the map at load time, `Editor::original`).
    pub before: &'a Mcl,
    /// Whether the colour maps of the "before" state already contain object shadows (false for original maps).
    pub before_objects: bool,
    pub history: &'a [(usize, Applied)],
    pub unlit: Option<&'a UnlitMap>,
    pub limits: RelightLimits,
}

/// Result of the (slow, side-effect free) bake; `commit` writes it into an editor.
pub struct Prepared {
    pub mode: Mode,
    pub rect: TexelRect,
    pub new: LightLayer,
    pub old: Option<LightLayer>,
    pub params: BakeParams,
    pub limits: RelightLimits,
    pub unlit_region: Option<Vec<u8>>,
    pub tri_count: usize,
    pub instance_count: usize,
    pub seconds: f32,
}

fn bake_state(m: &Mcl, models: &dyn Models, p: &BakeParams, rect: TexelRect, ctl: &Control) -> Option<(LightLayer, usize, usize)> {
    // light falls on the visible ground, not on the raised step layer inside stepable footprints
    let surface = cabal_map::surface::Surface::of(m);
    let hf = HeightField::new(&surface.h);
    let inst = if p.object_shadows { instances(m, models) } else { Vec::new() };
    let scene = Scene::build(&hf, &inst, &rect, p);
    let layer = bake(&hf, &scene, p, rect, ctl)?;
    Some((layer, scene.tri_count, scene.instance_count))
}

/// Computes the new light (and the old one for relight). `None` when cancelled or nothing is in scope.
pub fn prepare(job: &Job, after: &Mcl, models: &dyn Models, ctl: &Control) -> Result<Option<Prepared>> {
    let t0 = std::time::Instant::now();
    let rect = match scope_rect(&job.scope, job.before, after, models, &job.params) {
        Some(r) => r,
        None => return Ok(None),
    };
    if job.mode == Mode::Full && job.unlit.is_none() {
        return Err(Error::new("full bake needs an unlit colour map (a .map sample or an unlit PNG sidecar)"));
    }
    let Some((new, tri_count, instance_count)) = bake_state(after, models, &job.params, rect, ctl) else { return Ok(None) };
    let mut old = None;
    if job.mode == Mode::Relight {
        let mut base_p = job.params.clone();
        base_p.object_shadows = job.before_objects && job.params.object_shadows;
        let Some((mut o, _, _)) = bake_state(job.before, models, &base_p, rect, ctl) else { return Ok(None) };
        for (_, rec) in job.history {
            let r = rec.rect.intersect(&rect);
            if r.is_empty() {
                continue;
            }
            let Some((part, _, _)) = bake_state(&rec.map, models, &rec.params, r, ctl) else { return Ok(None) };
            for z in r.z0..r.z1 {
                for x in r.x0..r.x1 {
                    o.v[(z - rect.z0) * rect.w() + (x - rect.x0)] = part.get(x, z);
                }
            }
        }
        old = Some(o);
    }
    let unlit_region = job.unlit.map(|u| {
        let mut v = Vec::with_capacity(rect.w() * rect.h() * 3);
        for z in rect.z0..rect.z1 {
            v.extend_from_slice(&u.rgb[(z * TEXELS + rect.x0) * 3..(z * TEXELS + rect.x1) * 3]);
        }
        v
    });
    Ok(Some(Prepared { mode: job.mode.clone(), rect, new, old, params: job.params.clone(), limits: job.limits.clone(), unlit_region, tri_count, instance_count, seconds: t0.elapsed().as_secs_f32() }))
}

#[derive(Clone, Debug, Default)]
pub struct Stats {
    pub texels: usize,
    pub changed_texels: usize,
    pub blocks_touched: usize,
    pub dxt_blocks_reencoded: usize,
    pub mean_light_before: f32,
    pub mean_light_after: f32,
    pub darker: usize,
    pub brighter: usize,
    pub guarded: usize,
    pub clamped: usize,
}

impl Prepared {
    /// Per texel new colour (None = leave) for the texel at (x, z); also feeds the stats.
    fn texel(&self, x: usize, z: usize, cur: [u8; 3], st: &mut Stats) -> Option<[u8; 3]> {
        let i = (z - self.rect.z0) * self.rect.w() + (x - self.rect.x0);
        let n = self.new.v[i].round();
        match self.mode {
            Mode::Full => {
                let u = &self.unlit_region.as_ref().unwrap()[i * 3..i * 3 + 3];
                let out = [0, 1, 2].map(|k| (u[k] as f32 * n / 255.0).floor() as u8);
                (out != cur).then_some(out)
            }
            Mode::Relight => {
                let o = self.old.as_ref().unwrap().v[i].round();
                st.mean_light_before += o;
                if (n - o).abs() < self.limits.min_change {
                    return None;
                }
                let raw = n / o.max(1.0);
                let f = raw.min(self.limits.max_gain);
                if raw > self.limits.max_gain {
                    st.clamped += 1;
                }
                if f > 1.0 && cur.iter().all(|&c| c < self.limits.dark_guard) {
                    st.guarded += 1;
                    return None;
                }
                let out = cur.map(|c| (c as f32 * f).round().clamp(0.0, 255.0) as u8);
                (out != cur).then_some(out)
            }
        }
    }

    /// Writes the result into the colour maps of `mcl`; returns changed texel count. Only touched DXT blocks re-encode.
    pub fn apply_to(&self, mcl: &mut Mcl) -> Result<Stats> {
        let mut st = Stats { texels: self.rect.w() * self.rect.h(), ..Default::default() };
        st.mean_light_after = self.new.v.iter().sum::<f32>() / self.new.v.len().max(1) as f32;
        let mut blocks: HashMap<usize, Vec<(usize, usize)>> = HashMap::new();
        for bx in self.rect.x0 / 256..=(self.rect.x1 - 1) / 256 {
            for bz in self.rect.z0 / 256..=(self.rect.z1 - 1) / 256 {
                blocks.insert(bx * 8 + bz, Vec::new());
            }
        }
        let keys: Vec<usize> = blocks.keys().copied().collect();
        for j in keys {
            let (bx, bz) = (j / 8, j % 8);
            let mut img = dxt::decode_dxt1(&mcl.color_maps[j]).map_err(|e| Error::new(format!("colour map of block {j}: {e}")))?;
            let (x0, x1) = (self.rect.x0.max(bx * 256), self.rect.x1.min(bx * 256 + 256));
            let (z0, z1) = (self.rect.z0.max(bz * 256), self.rect.z1.min(bz * 256 + 256));
            let mut dirty: Vec<(usize, usize)> = Vec::new();
            for z in z0..z1 {
                for x in x0..x1 {
                    let (px, pz) = (x - bx * 256, z - bz * 256);
                    let cur = img.get(px, pz);
                    if let Some(c) = self.texel(x, z, cur, &mut st) {
                        let n = self.new.v[(z - self.rect.z0) * self.rect.w() + (x - self.rect.x0)];
                        let o = self.old.as_ref().map(|o| o.v[(z - self.rect.z0) * self.rect.w() + (x - self.rect.x0)]).unwrap_or(n);
                        if n < o {
                            st.darker += 1;
                        } else {
                            st.brighter += 1;
                        }
                        img.set(px, pz, c);
                        st.changed_texels += 1;
                        dirty.push((px / 4, pz / 4));
                    }
                }
            }
            if dirty.is_empty() {
                continue;
            }
            dirty.sort_unstable();
            dirty.dedup();
            st.blocks_touched += 1;
            st.dxt_blocks_reencoded += dirty.len();
            for (cx, cz) in dirty {
                dxt::encode_region(&mut mcl.color_maps[j], &img, cx * 4, cz * 4, cx * 4 + 4, cz * 4 + 4);
            }
        }
        let n = st.texels.max(1) as f32;
        st.mean_light_before = match &self.old {
            Some(o) => o.v.iter().sum::<f32>() / o.v.len().max(1) as f32,
            None => st.mean_light_before / n,
        };
        Ok(st)
    }

    /// One undo step. Returns the editor report plus the stats; records the commit in `history` for later relights.
    pub fn commit(&self, ed: &mut Editor, history: &mut BakeHistory) -> Result<(Report, Stats)> {
        let mut stats = Stats::default();
        let snapshot = Arc::new(ed.mcl.clone());
        let rep = ed.modify("shadows baked", |m| {
            stats = self.apply_to(m)?;
            Ok(stats.changed_texels)
        })?;
        if rep.changed > 0 {
            history.prune(ed.undo_depth().0.saturating_sub(1));
            history.records.push((ed.undo_depth().0, Applied { rect: self.rect, map: snapshot, params: self.params.clone() }));
        }
        let summary = format!(
            "{} bake: {} of {} texels changed ({} darker, {} brighter, {} clamped, {} kept in the dark), {} colour-map blocks touched, {} DXT blocks re-encoded, mean light {:.1} -> {:.1}",
            if self.mode == Mode::Full { "full" } else { "relight" },
            stats.changed_texels,
            stats.texels,
            stats.darker,
            stats.brighter,
            stats.clamped,
            stats.guarded,
            stats.blocks_touched,
            stats.dxt_blocks_reencoded,
            stats.mean_light_before,
            stats.mean_light_after
        );
        Ok((Report { summary, changed: rep.changed }, stats))
    }

    /// Dry run on a copy: the stats without touching the editor.
    pub fn dry_run(&self, mcl: &Mcl) -> Result<Stats> {
        let mut c = mcl.clone();
        self.apply_to(&mut c)
    }

    /// RGB preview, at most `max` px on the long side: the new light (grey) or the change old -> new (blue = brighter, red = darker).
    pub fn preview(&self, delta: bool, max: usize) -> (usize, usize, Vec<u8>) {
        let (w, h) = (self.rect.w(), self.rect.h());
        let step = (w.max(h) + max - 1) / max.max(1);
        let step = step.max(1);
        let (ow, oh) = (w / step, h / step);
        let mut out = vec![0u8; ow * oh * 3];
        for y in 0..oh {
            for x in 0..ow {
                let i = y * step * w + x * step;
                let n = self.new.v[i];
                let px = if delta && self.old.is_some() {
                    let d = n - self.old.as_ref().unwrap().v[i];
                    let a = (d.abs() * 4.0).min(255.0) as u8;
                    if d < 0.0 { [255, 255 - a, 255 - a] } else { [255 - a, 255 - a, 255] }
                } else {
                    [n as u8; 3]
                };
                out[(y * ow + x) * 3..(y * ow + x) * 3 + 3].copy_from_slice(&px);
            }
        }
        (ow, oh, out)
    }
}

/// Cells -> inclusive cell rect of the texel rect (for reporting).
pub fn rect_cells(r: &TexelRect) -> Rect {
    Rect::new((r.x0 / 8) as i32, (r.z0 / 8) as i32, ((r.x1 + 7) / 8 - 1) as i32, (((r.z1 + 7) / 8 - 1) as i32).min(A_DIM as i32 - 1))
}

