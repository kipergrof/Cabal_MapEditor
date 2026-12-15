//! The style database of one Data folder: model facts, roles, map use, themes and colour schemes, built with caches
//! next to the model index, plus the queries the editor, the CLI and the MCP tools ask.
use crate::color::{self, delta_e, family, hex, lab_of, Accum, Lab, Swatch, Tone};
use crate::model::ModelFacts;
use crate::roles::{classify, Role, RoleGuess, UseStats};
use crate::scan::{self, ScanStats};
use crate::scheme::{map_look, Layer, MapLook, Scheme};
use crate::themes::{self, MapIn, Member, ModelIn, Theme, Themes};
use crate::usage::{file_identity, map_files, stem, MapUse};
use cabal_ebm::index::{fnv64, Index, Kind, SizeClass};
use cabal_map::mcl::Mcl;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Bump when `MapUse` / `MapLook` change.
const MAPS_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BuildStats {
    pub facts: ScanStats,
    pub maps: usize,
    pub maps_reused: usize,
    /// Maps that could not be read (skipped).
    pub maps_skipped: usize,
    pub map_families: usize,
    pub themes: usize,
    pub ms_facts: u128,
    pub ms_maps: u128,
    pub ms_roles_themes: u128,
    pub ms_total: u128,
}

pub struct StyleDb {
    pub data_dir: PathBuf,
    /// Index order, one per model index entry.
    pub facts: Vec<ModelFacts>,
    pub kinds: Vec<Kind>,
    by_lower: HashMap<String, usize>,
    pub roles: Vec<Option<RoleGuess>>,
    pub uses: Vec<UseStats>,
    pub maps: Vec<MapUse>,
    pub looks: Vec<MapLook>,
    /// Representative map of each map's family (copies and variants share one).
    pub family: Vec<usize>,
    pub themes: Themes,
    pub stats: BuildStats,
}

#[derive(Serialize, Deserialize)]
struct MapsCache {
    version: u32,
    data_dir: String,
    maps: Vec<(MapUse, MapLook)>,
}

pub fn maps_cache_name(data_dir: &Path) -> String {
    format!("style-maps-{:016x}.json", fnv64(&[&data_dir.to_string_lossy().to_lowercase()]))
}

/// Map use and look of every `<Data>\Map\*.mcl`, cached by file size and mtime; at most 4 maps at once (each map
/// already decodes its ground textures on several threads).
pub fn scan_maps(data_dir: &Path, cache: Option<&Path>, progress: Option<&AtomicUsize>) -> (Vec<(MapUse, MapLook)>, usize, usize) {
    let old: HashMap<String, (MapUse, MapLook)> = cache
        .and_then(|f| std::fs::read(f).ok())
        .and_then(|b| serde_json::from_slice::<MapsCache>(&b).ok())
        .filter(|c| c.version == MAPS_VERSION && c.data_dir == data_dir.to_string_lossy().to_lowercase())
        .map(|c| c.maps.into_iter().map(|m| (m.0.name.to_lowercase(), m)).collect())
        .unwrap_or_default();
    let files = map_files(data_dir);
    let out: Mutex<Vec<Option<(MapUse, MapLook)>>> = Mutex::new(vec![None; files.len()]);
    let (next, reused, bad) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|s| {
        for _ in 0..scan::worker_count().min(4) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(p) = files.get(i) else { return };
                let (size, mtime) = file_identity(p);
                let name = stem(p);
                let r = match old.get(&name.to_lowercase()) {
                    Some(m) if m.0.size == size && m.0.mtime == mtime => {
                        reused.fetch_add(1, Ordering::Relaxed);
                        Some(m.clone())
                    }
                    _ => match Mcl::load(p) {
                        Ok(mcl) => {
                            let mut u = MapUse::of(&name, &mcl);
                            let mut l = map_look(&mcl, data_dir, &name);
                            (u.size, u.mtime, l.size, l.mtime) = (size, mtime, size, mtime);
                            Some((u, l))
                        }
                        Err(_) => {
                            bad.fetch_add(1, Ordering::Relaxed);
                            None
                        }
                    },
                };
                out.lock().unwrap()[i] = r;
                if let Some(p) = progress {
                    p.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
    });
    let maps: Vec<(MapUse, MapLook)> = out.into_inner().unwrap().into_iter().flatten().collect();
    let reused = reused.into_inner();
    if let Some(f) = cache {
        if reused != maps.len() || old.len() != maps.len() || !f.is_file() {
            #[derive(Serialize)]
            struct Out<'a> {
                version: u32,
                data_dir: String,
                maps: &'a [(MapUse, MapLook)],
            }
            if let Some(d) = f.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let tmp = f.with_extension("tmp");
            if let Ok(b) = serde_json::to_vec(&Out { version: MAPS_VERSION, data_dir: data_dir.to_string_lossy().to_lowercase(), maps: &maps }) {
                if std::fs::write(&tmp, b).is_ok() {
                    let _ = std::fs::rename(&tmp, f);
                }
            }
        }
    }
    (maps, reused, bad.into_inner())
}

fn mean_of(p: &[Swatch]) -> Option<Lab> {
    let w: f32 = p.iter().map(|s| s.share).sum();
    (w > 0.0).then(|| [0, 1, 2].map(|i| p.iter().map(|s| s.lab[i] * s.share).sum::<f32>() / w))
}

/// Progress of a build, for a status line.
#[derive(Default)]
pub struct Progress {
    pub facts: AtomicUsize,
    pub maps: AtomicUsize,
}

impl StyleDb {
    /// Everything for the index's Data folder. `cache_dir` holds the facts and maps caches (never the Data folder).
    pub fn build(idx: &Index, cache_dir: Option<&Path>, progress: Option<&Progress>) -> StyleDb {
        let t0 = std::time::Instant::now();
        let fc = cache_dir.map(|d| d.join(scan::facts_cache_name(&idx.data_dir)));
        let (facts, fst) = scan::scan(idx, fc.as_deref(), progress.map(|p| &p.facts));
        let ms_facts = t0.elapsed().as_millis();
        let t1 = std::time::Instant::now();
        let mc = cache_dir.map(|d| d.join(maps_cache_name(&idx.data_dir)));
        let (maps, reused, bad) = scan_maps(&idx.data_dir, mc.as_deref(), progress.map(|p| &p.maps));
        let ms_maps = t1.elapsed().as_millis();
        let (maps, looks): (Vec<MapUse>, Vec<MapLook>) = maps.into_iter().unzip();
        let mut db = StyleDb::assemble(idx, facts, maps, looks);
        db.stats.facts = fst;
        db.stats.maps_reused = reused;
        db.stats.maps_skipped = bad;
        db.stats.ms_facts = ms_facts;
        db.stats.ms_maps = ms_maps;
        db.stats.ms_total = t0.elapsed().as_millis();
        db
    }

    /// Roles and themes from already gathered facts and maps (also the entry point of tests).
    pub fn assemble(idx: &Index, facts: Vec<ModelFacts>, maps: Vec<MapUse>, looks: Vec<MapLook>) -> StyleDb {
        let t = std::time::Instant::now();
        let by_lower: HashMap<String, usize> = idx.entries.iter().enumerate().map(|(i, e)| (e.lower.clone(), i)).collect();
        let mut uses = vec![UseStats::default(); facts.len()];
        for m in &maps {
            let ids: Vec<Option<usize>> = m.models.iter().map(|n| by_lower.get(n).copied()).collect();
            let mut seen = vec![false; facts.len()];
            for i in &m.inst {
                if let Some(Some(k)) = ids.get(i.model as usize) {
                    uses[*k].instances += 1;
                    uses[*k].stepable += u32::from(i.step);
                    if !seen[*k] {
                        seen[*k] = true;
                        uses[*k].maps += 1;
                    }
                }
            }
        }
        let roles: Vec<Option<RoleGuess>> = facts.iter().zip(&uses).map(|(f, u)| f.ok().then(|| classify(f, *u))).collect();
        let mut db = StyleDb {
            data_dir: idx.data_dir.clone(),
            kinds: idx.entries.iter().map(|e| e.kind).collect(),
            facts,
            by_lower,
            roles,
            uses,
            maps,
            looks,
            family: Vec::new(),
            themes: Themes::default(),
            stats: BuildStats::default(),
        };
        let (models, map_in) = db.theme_input();
        db.family = themes::families(&map_in);
        let reps: Vec<usize> = (0..map_in.len()).filter(|&i| db.family[i] == i).collect();
        let ext: Vec<f32> = db.facts.iter().map(|f| f.extent()[0].max(f.extent()[2])).collect();
        db.themes = themes::build(&models, &map_in, &reps, &ext);
        // copies of a map use the themes of their representative's areas
        for (i, &r) in db.family.iter().enumerate() {
            if r != i {
                for a in 0..64u8 {
                    if let Some(t) = db.themes.area_theme.get(&(r, a)).copied() {
                        db.themes.area_theme.insert((i, a), t);
                    }
                }
            }
        }
        db.stats.maps = db.maps.len();
        db.stats.map_families = reps.len();
        db.stats.themes = db.themes.themes.len();
        db.stats.ms_roles_themes = t.elapsed().as_millis();
        db
    }

    /// Grouping input: one `ModelIn` per model, one `MapIn` per map (instances by index model and area).
    pub fn theme_input(&self) -> (Vec<ModelIn>, Vec<MapIn>) {
        let models: Vec<ModelIn> = self
            .facts
            .iter()
            .zip(&self.roles)
            .map(|(f, r)| {
                let role = r.as_ref().map(|g| g.role);
                let skip = !f.ok() || matches!(role, Some(Role::Effect | Role::CollisionOnly));
                ModelIn::new(&f.rel, role, mean_of(&f.palette), &f.textures, skip)
            })
            .collect();
        let maps = self
            .maps
            .iter()
            .zip(&self.looks)
            .map(|(m, l)| {
                let ids: Vec<Option<usize>> = m.models.iter().map(|n| self.by_lower.get(n).copied()).collect();
                let mut c: BTreeMap<(u32, u8), u32> = BTreeMap::new();
                for i in &m.inst {
                    if let (Some(Some(k)), Some(a)) = (ids.get(i.model as usize), MapUse::area_of(i)) {
                        *c.entry((*k as u32, a as u8)).or_default() += 1;
                    }
                }
                MapIn { name: m.name.clone(), counts: c.into_iter().map(|((m, a), n)| (m, a, n)).collect(), ground: (0..64).map(|a| l.ground.get(a).map(|g| g.0.clone()).unwrap_or_default()).collect() }
            })
            .collect();
        (models, maps)
    }

    pub fn find(&self, rel: &str) -> Option<usize> {
        self.by_lower.get(&rel.replace('/', "\\").to_lowercase()).copied()
    }

    pub fn theme_by_name(&self, q: &str) -> Vec<u32> {
        let words: Vec<String> = q.to_lowercase().split_whitespace().map(String::from).collect();
        self.themes
            .themes
            .iter()
            .filter(|t| {
                let hay = format!("{} {} {}", t.name, t.tags.join(" "), t.id).to_lowercase();
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .map(|t| t.id)
            .collect()
    }

    pub fn members(&self, i: usize) -> &[Member] {
        self.themes.member.get(i).map_or(&[], |v| v.as_slice())
    }

    /// Small serialisable description of a model (also the input of other tools' profiles).
    pub fn describe(&self, i: usize) -> ModelStyle {
        let f = &self.facts[i];
        let r = self.roles[i].as_ref();
        ModelStyle {
            path: f.rel.clone(),
            usable: f.ok(),
            error: f.err.clone(),
            role: r.map(|g| g.role.name().to_string()),
            role_confidence: r.map_or(0.0, |g| g.confidence),
            role_second: r.and_then(|g| g.second.map(|s| s.0.name().to_string())),
            role_why: r.map(|g| g.why.clone()).unwrap_or_default(),
            themes: self.members(i).iter().filter_map(|m| self.themes.themes.get(m.theme as usize).map(|t| ThemeRef { id: t.id, name: t.name.clone(), confidence: m.confidence, inferred: m.inferred })).collect(),
            colours: f.palette.iter().map(|s| ColourShare { hex: hex(s.rgb), name: s.name(), share: s.share }).collect(),
            lightness: f.tone.lightness,
            chroma: f.tone.chroma,
            warmth: f.tone.warmth,
            tone_words: format!("{} {} {}", f.tone.light_word(), f.tone.sat_word(), f.tone.warm_word()),
            size: [0, 1, 2].map(|k| f.extent()[k]),
            triangles: f.tris,
            clear_share: f.clear_share,
            instances: self.uses[i].instances,
            maps: self.uses[i].maps,
        }
    }

    /// Models matching every given filter, best first (`fits` sorts by the fit score, else theme confidence).
    pub fn search(&self, q: &StyleQuery) -> Vec<(usize, f32)> {
        let themes: Option<Vec<u32>> = q.theme.as_ref().filter(|t| !t.trim().is_empty()).map(|t| self.theme_by_name(t));
        let target = q.colour.as_deref().and_then(ColourTarget::parse);
        let mut out = Vec::new();
        for i in 0..self.facts.len() {
            let f = &self.facts[i];
            if !f.ok() || (q.hide_effects && self.roles[i].as_ref().is_some_and(|r| matches!(r.role, Role::Effect | Role::CollisionOnly))) {
                continue;
            }
            if let Some(r) = q.role {
                if self.roles[i].as_ref().map(|g| g.role) != Some(r) {
                    continue;
                }
            }
            if let Some(s) = q.size {
                let e = f.extent();
                if SizeClass::of(e[0].max(e[1]).max(e[2])) != s {
                    continue;
                }
            }
            if let Some(k) = q.kind {
                if self.kinds.get(i) != Some(&k) {
                    continue;
                }
            }
            let mut score = 1.0;
            if let Some(ts) = &themes {
                let best = self.members(i).iter().filter(|m| ts.contains(&m.theme)).map(|m| m.confidence).fold(0.0, f32::max);
                if best <= 0.0 {
                    continue;
                }
                score = best;
            }
            if let Some(t) = &target {
                let m = t.matches(&f.palette);
                if m <= 0.0 {
                    continue;
                }
                score *= m;
            }
            if let Some(p) = &q.fits {
                score = self.fits(i, p).score;
            }
            out.push((i, score));
        }
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        out
    }

    fn map_index(&self, name: &str) -> Option<usize> {
        let n = name.to_lowercase();
        let n = n.trim_end_matches(".mcl");
        let n = n.rsplit(['\\', '/']).next().unwrap_or(n);
        self.maps.iter().position(|m| m.name.to_lowercase() == n)
    }

    /// Profile of a map of the Data folder (by file stem) or a rect of it.
    pub fn profile_of_map(&self, name: &str, rect: Option<[u32; 4]>) -> Option<AreaProfile> {
        let mi = self.map_index(name)?;
        Some(self.profile(&self.maps[mi], Some(&self.looks[mi]), Some(mi), rect))
    }

    /// Profile of any map (e.g. the edited one in memory) or a rect of it; `look` gives ground/sky/fog/light.
    pub fn profile(&self, m: &MapUse, look: Option<&MapLook>, map_index: Option<usize>, rect: Option<[u32; 4]>) -> AreaProfile {
        let inside = |x: f32, z: f32| rect.is_none_or(|r| x >= r[0] as f32 && x < r[2] as f32 + 1.0 && z >= r[1] as f32 && z < r[3] as f32 + 1.0);
        let ids: Vec<Option<usize>> = m.models.iter().map(|n| self.by_lower.get(n).copied()).collect();
        let mut p = AreaProfile { map: m.name.clone(), rect, theme: vec![0.0; self.themes.themes.len()], ..Default::default() };
        let mut ground = Accum::default();
        if let Some(l) = look {
            for (a, (pal, cells)) in l.ground.iter().enumerate() {
                let (x0, z0) = ((a / 8 * 32) as f32, (a % 8 * 32) as f32);
                let overlap = match rect {
                    None => 1.0,
                    Some(r) => {
                        let ox = ((r[2] as f32 + 1.0).min(x0 + 32.0) - (r[0] as f32).max(x0)).max(0.0);
                        let oz = ((r[3] as f32 + 1.0).min(z0 + 32.0) - (r[1] as f32).max(z0)).max(0.0);
                        ox * oz / 1024.0
                    }
                };
                for s in pal {
                    ground.add(s.lab, s.share * *cells as f32 * overlap);
                }
            }
            p.sky = l.sky.clone();
            p.fog = l.fog;
            p.light = l.light;
            p.ambient = l.ambient;
            p.notes = l.notes.clone();
        }
        let mut theme_n = 0f32;
        for (k, i) in m.inst.iter().enumerate() {
            if !inside(i.x, i.z) {
                continue;
            }
            let Some(Some(mi)) = ids.get(i.model as usize) else {
                p.unknown += 1;
                continue;
            };
            let f = &self.facts[*mi];
            p.instances.push((k as u32, *mi as u32));
            *p.models.entry(*mi as u32).or_default() += 1;
            let role = self.roles[*mi].as_ref().map(|g| g.role);
            if matches!(role, Some(Role::Effect | Role::CollisionOnly)) || !f.ok() {
                continue;
            }
            let vis = f.area * i.scale * i.scale * (1.0 - f.clear_share);
            // walkable pieces look like ground; everything else counts as objects
            let into = if matches!(role, Some(Role::Floor | Role::Road)) { &mut ground } else { &mut p.objects };
            for s in &f.palette {
                into.add(s.lab, s.share * vis.sqrt());
            }
            let at = map_index.and_then(|x| MapUse::area_of(i).and_then(|a| self.themes.area_theme.get(&(x, a as u8))));
            match at {
                Some(t) => {
                    p.theme[*t as usize] += 1.0;
                    theme_n += 1.0;
                }
                None => {
                    for mm in self.members(*mi) {
                        p.theme[mm.theme as usize] += mm.confidence;
                        theme_n += mm.confidence;
                    }
                }
            }
        }
        if theme_n > 0.0 {
            for t in p.theme.iter_mut() {
                *t /= theme_n;
            }
        }
        p.ground = ground;
        p
    }

    pub fn scheme(&self, p: &AreaProfile) -> Scheme {
        let mut s = Scheme {
            map: p.map.clone(),
            rect: p.rect,
            ground: Layer::of(&p.ground, 4),
            objects: Layer::of(&p.objects, 6),
            sky: Layer::of_palette(p.sky.clone(), Tone::of(&p.sky.iter().map(|s| (s.lab, s.share)).collect::<Vec<_>>())),
            fog: p.fog,
            light: p.light,
            ambient: p.ambient,
            notes: p.notes.clone(),
            ..Default::default()
        };
        s.describe_words();
        s
    }

    /// How well model `i` fits a map or an area, 0..1, with the reason.
    pub fn fits(&self, i: usize, p: &AreaProfile) -> Fit {
        let f = &self.facts[i];
        let mut parts = Vec::new();
        let tw: f32 = p.theme.iter().sum();
        let theme = if tw > 0.0 {
            let mut best = (0.0f32, None);
            let mut s = 0.0;
            for m in self.members(i) {
                let v = p.theme.get(m.theme as usize).copied().unwrap_or(0.0) * m.confidence.max(0.25);
                s += v;
                if v > best.0 {
                    best = (v, Some(m.theme));
                }
            }
            let s = (s / p.theme.iter().cloned().fold(0.0, f32::max).max(1e-6)).min(1.0);
            match best.1 {
                Some(t) => parts.push(format!("theme '{}' ({:.0} % of the area)", self.themes.themes[t as usize].name, p.theme[t as usize] * 100.0)),
                None if self.members(i).is_empty() => parts.push("no theme known for the model".into()),
                None => parts.push(format!("its theme '{}' is not used here", self.themes.themes[self.members(i)[0].theme as usize].name)),
            }
            Some(s)
        } else {
            None
        };
        let colour = match (p.objects.is_empty(), f.palette.is_empty()) {
            (false, false) => {
                let area_pal = p.objects.palette(6);
                let mut d = 0.0;
                for s in &f.palette {
                    d += s.share * area_pal.iter().map(|a| delta_e(a.lab, s.lab)).fold(f32::MAX, f32::min);
                }
                let c = (-(d / 0.09).powi(2)).exp();
                parts.push(format!("colour distance {d:.2} to the area's objects"));
                Some(c)
            }
            _ => None,
        };
        let used = p.models.get(&(i as u32)).copied().unwrap_or(0);
        if used > 0 {
            parts.push(format!("used {used}x here"));
        }
        let score = match (theme, colour) {
            (Some(t), Some(c)) => 0.6 * t + 0.4 * c,
            (Some(t), None) => t,
            (None, Some(c)) => c,
            (None, None) => 0.5,
        };
        let score = (score + if used > 0 { 0.15 } else { 0.0 }).min(1.0);
        Fit { score, theme: theme.unwrap_or(0.0), colour: colour.unwrap_or(0.0), used, reason: parts.join("; ") }
    }

    /// Placed objects that do not fit their surroundings: each instance is scored against its own area (32x32 cells)
    /// of the map; the model's own instances are left out of the area profile. Lowest first.
    pub fn misfits(&self, m: &MapUse, look: Option<&MapLook>, map_index: Option<usize>, rect: Option<[u32; 4]>, limit: usize) -> Vec<Misfit> {
        let mut by_area: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let ids: Vec<Option<usize>> = m.models.iter().map(|n| self.by_lower.get(n).copied()).collect();
        let inside = |x: f32, z: f32| rect.is_none_or(|r| x >= r[0] as f32 && x < r[2] as f32 + 1.0 && z >= r[1] as f32 && z < r[3] as f32 + 1.0);
        for (k, i) in m.inst.iter().enumerate() {
            if let (Some(a), true) = (MapUse::area_of(i), inside(i.x, i.z)) {
                by_area.entry(a).or_default().push(k);
            }
        }
        let mut out = Vec::new();
        for (a, ks) in by_area {
            let r = [(a / 8 * 32) as u32, (a % 8 * 32) as u32, (a / 8 * 32 + 31) as u32, (a % 8 * 32 + 31) as u32];
            let mut done: HashMap<usize, Fit> = HashMap::new();
            for k in ks {
                let inst = &m.inst[k];
                let Some(Some(mi)) = ids.get(inst.model as usize) else { continue };
                let role = self.roles[*mi].as_ref().map(|g| g.role);
                if !self.facts[*mi].ok() || matches!(role, Some(Role::Effect | Role::CollisionOnly)) {
                    continue;
                }
                let fit = done
                    .entry(*mi)
                    .or_insert_with(|| {
                        // the area without this model
                        let mut without = m.clone();
                        without.inst.retain(|x| ids.get(x.model as usize).copied().flatten() != Some(*mi));
                        let p = self.profile(&without, look, map_index, Some(r));
                        self.fits(*mi, &p)
                    })
                    .clone();
                out.push(Misfit { entity: inst.id, stepable: inst.step, model: self.facts[*mi].rel.clone(), cell: [inst.x as i32, inst.z as i32], score: fit.score, reason: fit.reason });
            }
        }
        out.sort_by(|a, b| a.score.total_cmp(&b.score).then(a.entity.cmp(&b.entity)));
        out.truncate(limit);
        out
    }

    /// Maps grouped by similar colour schemes (ground, objects, sky); groups of at least two maps.
    pub fn scheme_groups(&self) -> Vec<(Vec<String>, Vec<String>)> {
        let reps: Vec<usize> = (0..self.maps.len()).filter(|&i| self.family.get(i) == Some(&i)).collect();
        let schemes: Vec<(usize, Scheme)> = reps.iter().map(|&i| (i, self.scheme(&self.profile(&self.maps[i], Some(&self.looks[i]), Some(i), None)))).filter(|s| s.1.signature().is_some()).collect();
        let sig: Vec<[f32; 9]> = schemes.iter().map(|s| s.1.signature().unwrap()).collect();
        let d = |a: &[f32; 9], b: &[f32; 9]| -> f32 { (0..3).map(|k| delta_e([a[3 * k], a[3 * k + 1], a[3 * k + 2]], [b[3 * k], b[3 * k + 1], b[3 * k + 2]])).sum::<f32>() / 3.0 };
        let cl = themes::average_linkage(sig.len(), |i, j| (-(d(&sig[i], &sig[j]) / 0.08).powi(2)).exp(), 0.5);
        let mut g: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (k, c) in cl.iter().enumerate() {
            g.entry(*c).or_default().push(k);
        }
        let mut out: Vec<(Vec<String>, Vec<String>)> = g
            .into_values()
            .filter(|v| v.len() >= 2)
            .map(|v| {
                let words = schemes[v[0]].1.words.clone();
                let mut names: Vec<String> = v.iter().map(|&k| self.maps[schemes[k].0].name.clone()).collect();
                names.sort();
                (words, names)
            })
            .collect();
        out.sort_by(|a, b| b.1.len().cmp(&a.1.len()));
        out
    }

    /// Top models of a theme by membership confidence.
    pub fn theme_models(&self, t: u32, limit: usize) -> Vec<(usize, f32)> {
        let mut v: Vec<(usize, f32)> = (0..self.facts.len()).filter_map(|i| self.members(i).iter().find(|m| m.theme == t).map(|m| (i, m.confidence))).collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        v.truncate(limit);
        v
    }
}

/// Colour filter: a family name (`white`, `sand`, `blue`, ...) or `#rrggbb`.
pub enum ColourTarget {
    Family(String),
    Exact(Lab),
}

impl ColourTarget {
    pub fn parse(s: &str) -> Option<ColourTarget> {
        let t = s.trim().to_lowercase();
        if let Some(rgb) = color::parse_hex(&t) {
            return Some(ColourTarget::Exact(lab_of(rgb)));
        }
        let t = t.trim_start_matches("light ").trim_start_matches("dark ").to_string();
        let t = if t == "gray" { "grey".to_string() } else { t };
        color::NAMED.iter().any(|n| n.0 == t).then_some(ColourTarget::Family(t))
    }
    /// 0 = no match, else the matching share of the palette (or closeness for `#rrggbb`).
    pub fn matches(&self, p: &[Swatch]) -> f32 {
        match self {
            ColourTarget::Family(n) => {
                let s: f32 = p.iter().filter(|s| family(s.lab) == n).map(|s| s.share).sum();
                if s >= 0.2 { s } else { 0.0 }
            }
            ColourTarget::Exact(l) => {
                let best = p.iter().filter(|s| s.share >= 0.1).map(|s| delta_e(s.lab, *l)).fold(f32::MAX, f32::min);
                if best <= 0.12 { 1.0 - best / 0.12 * 0.9 } else { 0.0 }
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct StyleQuery {
    /// Words that must all occur in a theme's name or tags.
    pub theme: Option<String>,
    pub role: Option<Role>,
    pub colour: Option<String>,
    pub size: Option<SizeClass>,
    pub kind: Option<Kind>,
    pub hide_effects: bool,
    /// Sort by the fit to this area.
    pub fits: Option<AreaProfile>,
}

/// What a map or an area contains, for schemes and fits.
#[derive(Clone, Debug, Default)]
pub struct AreaProfile {
    pub map: String,
    pub rect: Option<[u32; 4]>,
    /// Share per theme id.
    pub theme: Vec<f32>,
    pub objects: Accum,
    pub ground: Accum,
    pub sky: Vec<Swatch>,
    pub fog: Option<[u8; 3]>,
    pub light: Option<[u8; 3]>,
    pub ambient: Option<[u8; 3]>,
    pub notes: Vec<String>,
    /// Model index -> instances in the area.
    pub models: HashMap<u32, u32>,
    /// (instance index in `MapUse::inst`, model index).
    pub instances: Vec<(u32, u32)>,
    /// Instances whose model is not in the index.
    pub unknown: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Fit {
    pub score: f32,
    pub theme: f32,
    pub colour: f32,
    pub used: u32,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Misfit {
    /// Entity id (or stepable id when `stepable`).
    pub entity: u32,
    pub stepable: bool,
    pub model: String,
    pub cell: [i32; 2],
    pub score: f32,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThemeRef {
    pub id: u32,
    pub name: String,
    pub confidence: f32,
    pub inferred: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColourShare {
    pub hex: String,
    pub name: String,
    pub share: f32,
}

/// Serialisable summary of one model: the stable API other crates and tools build on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelStyle {
    pub path: String,
    pub usable: bool,
    pub error: Option<String>,
    pub role: Option<String>,
    pub role_confidence: f32,
    pub role_second: Option<String>,
    pub role_why: Vec<String>,
    pub themes: Vec<ThemeRef>,
    pub colours: Vec<ColourShare>,
    pub lightness: f32,
    pub chroma: f32,
    pub warmth: f32,
    pub tone_words: String,
    /// Bounds size x, y, z in world units.
    pub size: [f32; 3],
    pub triangles: u32,
    pub clear_share: f32,
    pub instances: u32,
    pub maps: u32,
}

impl ModelStyle {
    /// One line: role, themes, colours.
    pub fn short(&self) -> String {
        let role = self.role.as_deref().map_or("?".to_string(), |r| format!("{r} {:.0}%", self.role_confidence * 100.0));
        let th: Vec<String> = self.themes.iter().map(|t| format!("{}{} {:.0}%", t.name, if t.inferred { "*" } else { "" }, t.confidence * 100.0)).collect();
        let col: Vec<String> = self.colours.iter().take(4).map(|c| format!("{} {} {:.0}%", c.name, c.hex, c.share * 100.0)).collect();
        format!("{}  [{role}]  themes: {}  colours: {} ({})", self.path, if th.is_empty() { "-".into() } else { th.join(", ") }, col.join(", "), self.tone_words)
    }
}

impl Theme {
    pub fn short(&self) -> String {
        format!("#{} {}  [{}]  {} areas, {} models, maps {}", self.id, self.name, self.tags.join(", "), self.areas, self.models, self.maps.iter().take(5).cloned().collect::<Vec<_>>().join(" "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cabal_map::testdata;

    /// Real client: every map's models resolve, themes exist and beat chance on held-out maps, queries answer.
    #[test]
    fn real_client_themes_hold_out_and_queries_answer() {
        let Some(dir) = testdata::data_dir().filter(|d| d.join("Object").is_dir()) else { return testdata::skipped("style database") };
        let cache = std::env::temp_dir().join("cabal-style-test");
        std::fs::create_dir_all(&cache).unwrap();
        let (idx, _) = cabal_ebm::index::scan(&dir, Some(&cache.join("index.tsv")), None);
        let db = StyleDb::build(&idx, Some(&cache), None);
        assert!(db.facts.len() > 1000 && db.maps.len() > 5, "{} models, {} maps", db.facts.len(), db.maps.len());
        assert!(db.stats.facts.skipped * 50 < db.facts.len(), "too many unreadable models: {}", db.stats.facts.skipped);
        assert!(db.themes.themes.len() >= 5);
        let with = db.themes.member.iter().filter(|m| !m.is_empty()).count();
        assert!(with * 2 > db.facts.len(), "only {with} models have a theme");
        // held-out agreement over 3 folds of map families
        let (models, maps) = db.theme_input();
        let reps: Vec<usize> = (0..maps.len()).filter(|&i| db.family[i] == i).collect();
        let ext: Vec<f32> = db.facts.iter().map(|f| f.extent()[0].max(f.extent()[2])).collect();
        let (mut hit, mut base) = (0.0, 0.0);
        for k in 0..3 {
            let held: Vec<usize> = reps.iter().enumerate().filter(|(j, _)| j % 3 == k).map(|(_, &r)| r).collect();
            let train: Vec<usize> = reps.iter().copied().filter(|r| !held.contains(r)).collect();
            let t = crate::themes::build(&models, &maps, &train, &ext);
            let (_, h, b) = crate::themes::holdout_agreement(&t, &maps, &held, &models);
            hit += h;
            base += b;
        }
        assert!(hit > base * 1.5, "held-out agreement {hit:.2} vs chance {base:.2}");
        // a used model describes itself, its own map scores it, and misfits run
        let m = &db.maps[0];
        let i = m.models.iter().find_map(|n| db.find(n)).expect("map 0 uses an indexed model");
        let d = db.describe(i);
        assert!(!d.colours.is_empty() && d.role.is_some(), "{d:?}");
        let p = db.profile_of_map(&m.name, None).unwrap();
        let f = db.fits(i, &p);
        assert!(f.used > 0 && f.score > 0.0, "{f:?}");
        assert!(!db.scheme(&p).words.is_empty());
        let _ = db.misfits(m, Some(&db.looks[0]), Some(0), None, 10);
    }
}
