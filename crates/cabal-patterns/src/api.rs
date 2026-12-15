//! Entry points shared by the CLI and the MCP tools: build the learned library from a map folder, describe profiles in
//! text an AI can act on, score, search and draw the template overlay.
use crate::areas;
use crate::cache::{self, CacheEntry, ScanOptions, ScanReport};
use crate::copyguard::{CopyHit, Index};
use crate::extract::N;
use crate::merged::{self, MergedProfile};
use crate::overlay::{self, Canvas};
use crate::profile::{Analysis, MapProfile};
use crate::score::{self, ScoreReport, ASPECTS, METRICS};
use crate::similar::{self, Candidate, Place};
use std::path::{Path, PathBuf};

/// Scanned maps plus the merged profile of the learning set.
pub struct Library {
    pub report: ScanReport,
    pub merged: MergedProfile,
    entries: Vec<(PathBuf, CacheEntry)>,
}

impl Library {
    /// Scans `maps` (cache first) and merges every map that is not excluded.
    pub fn build(maps: &[PathBuf], opts: &ScanOptions, exclude: &[String]) -> Library {
        let report = cache::scan(maps, opts);
        let entries: Vec<(PathBuf, CacheEntry)> = report.entries.iter().filter_map(|e| e.entry.clone().map(|c| (e.path.clone(), c))).collect();
        let grids = merged::grids_for(&report.cache_dir, &entries.iter().map(|e| e.0.clone()).collect::<Vec<_>>());
        let list: Vec<CacheEntry> = entries.iter().map(|e| e.1.clone()).collect();
        let merged = merged::merge(&merged::MergeInput { entries: &list, grids, exclude, templates: true });
        Library { report, merged, entries }
    }

    /// Entries that entered the merged profile.
    pub fn learned(&self) -> Vec<&(PathBuf, CacheEntry)> {
        self.entries.iter().filter(|(_, e)| self.merged.maps.contains(&e.profile.map)).collect()
    }

    pub fn grids(&self) -> Vec<(String, cache::RefGrid)> {
        self.learned().iter().filter_map(|(p, e)| cache::read_grid(&cache::grid_path(&self.report.cache_dir, p)).map(|g| (e.profile.map.clone(), g))).collect()
    }

    pub fn copy_index(&self) -> Index {
        Index::build(self.grids())
    }

    /// Most similar learned places to the area `rect` of `an` (inclusive cells).
    pub fn similar(&self, an: &Analysis, rect: [usize; 4], n: usize, skip_self: bool) -> Vec<Place> {
        let f = area_features(an, rect);
        let lay = similar::layout(&an.data.walk, &an.terrain.hc, rect[0], rect[1], rect[2] - rect[0] + 1, rect[3] - rect[1] + 1);
        let grids = self.grids();
        let learned = self.learned();
        let cands: Vec<Candidate> = learned.iter().map(|(_, e)| Candidate { map: &e.profile.map, windows: &e.windows, grid: grids.iter().find(|g| g.0 == e.profile.map).map(|g| &g.1) }).collect();
        let skip = skip_self.then(|| (an.data.name.as_str(), [rect[0] as u16, rect[1] as u16, rect[2] as u16, rect[3] as u16]));
        similar::search(&f, Some(&lay), &cands, &self.merged, n, skip)
    }
}

/// Feature vector of an inclusive cell rectangle.
pub fn area_features(an: &Analysis, r: [usize; 4]) -> Vec<f32> {
    let whs: Vec<f32> = (0..N * N).filter(|&i| an.data.walk[i]).map(|i| an.terrain.hc[i]).collect();
    let wmed = crate::grid::pct(&whs, 50.0);
    areas::features(&an.data, &an.terrain, &an.walk, &an.objs, wmed, r[0], r[1], r[2] + 1, r[3] + 1)
}

/// Parses "x0,z0,x1,z1" (inclusive cells, any order) and clamps it to the map.
pub fn parse_rect(s: &str) -> Result<[usize; 4], String> {
    let v: Vec<i64> = s.split(',').map(|t| t.trim().parse::<i64>().map_err(|_| format!("bad rect '{s}': use x0,z0,x1,z1"))).collect::<Result<_, _>>()?;
    if v.len() != 4 {
        return Err(format!("bad rect '{s}': use x0,z0,x1,z1"));
    }
    let c = |x: i64| x.clamp(0, N as i64 - 1) as usize;
    let r = [c(v[0].min(v[2])), c(v[1].min(v[3])), c(v[0].max(v[2])), c(v[1].max(v[3]))];
    if r[2] - r[0] < 7 || r[3] - r[1] < 7 {
        return Err("the area must be at least 8x8 cells".into());
    }
    Ok(r)
}

fn rng3(r: &merged::Range) -> String {
    let f = |v: f32| if v.abs() >= 100.0 { format!("{:.0}", v) } else if v.abs() >= 10.0 { format!("{:.1}", v) } else { format!("{:.2}", v) };
    format!("{}..{} (median {})", f(r.p10), f(r.p90), f(r.p50))
}

/// Text form of the merged profile: numbers with units and p10..p90 ranges. `detail` adds every metric, group traits,
/// model rules and pair rules.
pub fn merged_text(m: &MergedProfile, detail: bool) -> String {
    let mut s = format!("Style profile ({}) learned from {} maps: {}\n", m.schema, m.maps.len(), m.maps.join(", "));
    if !m.excluded.is_empty() {
        s += &format!("Not learned: {}\n", m.excluded.iter().map(|e| format!("{} ({})", e.map, e.reason)).collect::<Vec<_>>().join("; "));
    }
    s += &format!("Terrain kinds: {}\n", m.kinds.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "));
    s += "Usual ranges over the maps (p10..p90; 1 cell = 100 units):\n";
    for a in ASPECTS {
        let lines: Vec<String> = METRICS.iter().filter(|mt| mt.aspect == a).filter_map(|mt| m.ranges.get(mt.path).map(|r| format!("  {}: {}", mt.label, rng3(r)))).collect();
        let take = if detail { lines.len() } else { 5.min(lines.len()) };
        s += &format!("[{a}]\n{}\n", lines[..take].join("\n"));
    }
    if !m.groups.is_empty() {
        s += "Area templates (32x32-cell windows; share of all windows):\n";
        for g in m.groups.iter().take(if detail { 99 } else { 6 }) {
            s += &format!("  #{} {} - {:.0} %, in {} maps, e.g. {} [{},{},{},{}]\n", g.id, g.name, g.share * 100.0, g.maps, g.examples[0].map, g.examples[0].rect[0], g.examples[0].rect[1], g.examples[0].rect[2], g.examples[0].rect[3]);
            if detail {
                s += &format!("     {}\n", g.traits.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "));
            }
        }
    }
    if detail {
        s += "Model rules (most used models):\n";
        for r in m.model_rules.iter().take(25) {
            s += &format!("  {} x{} in {} maps, scale {}..{}, on walkable {:.0} %, slope p90 {} deg, mostly {}{}\n", r.model, r.count, r.maps, r.scale[0], r.scale[2], r.on_walkable * 100.0, r.slope_p90, r.landform.name(), r.rule.as_ref().map(|x| format!(" - {x}")).unwrap_or_default());
        }
        if !m.together.is_empty() {
            s += "Placed together (within 500 units, lift = times more often than chance):\n";
            for (a, b, n, l) in m.together.iter().take(12) {
                s += &format!("  {a} + {b}: {n} maps, lift {l}\n");
            }
        }
        if !m.never_together.is_empty() {
            s += "Never together although both are common (expected count under chance):\n";
            for (a, b, x) in m.never_together.iter().take(12) {
                s += &format!("  {a} / {b}: 0 seen, {x} expected\n");
            }
        }
    } else {
        s += "(detail: every metric, template traits, model rules, pair rules)\n";
    }
    s
}

/// Short text of one map profile.
pub fn map_text(p: &MapProfile, m: Option<&MergedProfile>) -> String {
    let t = &p.terrain;
    let w = &p.walk;
    let o = &p.objects;
    let lf: Vec<String> = t.landforms.iter().filter(|(_, v)| v.share >= 0.03).map(|(k, v)| format!("{} {:.0} %", k.name(), v.share * 100.0)).collect();
    let mut s = format!(
        "{} ({}): {} terrain, heights {}..{} units, walkable slope p50 {} / p90 {} deg\n  landforms: {}\n  walkable {:.0} % in {} parts; {} open areas (median {} cells), corridors {} cells wide, {} loops, {} dead ends, winding {}\n  border: {}\n  ground: {} textures, slope explains {:.0} %, blends {} cells wide\n  objects: {} models ({} per 100 cells), spacing {} units, evenness {}, same-model neighbour {:.0} % (shuffled {:.0} %), in kits {:.0} %\n",
        p.map,
        p.schema,
        t.kind,
        t.height[0],
        t.height[2],
        t.walk_slope_deg[1],
        t.walk_slope_deg[2],
        lf.join(", "),
        w.walkable_share * 100.0,
        w.components,
        w.open_areas,
        w.open_area_cells[1],
        w.corridor_width[1],
        w.loops,
        w.dead_ends,
        w.winding[0],
        w.border.iter().filter(|b| b.1 >= 0.05).map(|b| format!("{} {:.0} %", b.0, b.1 * 100.0)).collect::<Vec<_>>().join(", "),
        p.ground.textures_used,
        p.ground.follows_slope * 100.0,
        p.ground.transition_cells[1],
        o.models,
        o.per_100_cells,
        o.spacing[1],
        o.evenness,
        o.same_model_neighbour * 100.0,
        o.same_model_shuffled * 100.0,
        o.in_kits * 100.0
    );
    if let Some(sp) = &p.spawns {
        s += &format!("  spawns: {} ({:.0} % in open areas, median {} cells from an NPC, level vs distance {})\n", sp.spawns, sp.in_open_area * 100.0, sp.to_npc[1], sp.level_vs_distance.map_or("-".into(), |v| v.to_string()));
    }
    if let Some(m) = m {
        let r = score::score_map(p, m);
        s += &format!("  score against the style profile: {} ({})\n", r.overall, r.aspects.iter().map(|a| format!("{} {}", a.aspect, a.score)).collect::<Vec<_>>().join(", "));
    }
    s
}

pub fn score_text(r: &ScoreReport, copies: &[CopyHit], max_findings: usize) -> String {
    let mut s = format!("{}: score {} / 100 ({})\n", r.map, r.overall, r.aspects.iter().map(|a| format!("{} {}", a.aspect, a.score)).collect::<Vec<_>>().join(", "));
    if r.findings.is_empty() {
        s += "  every measured number lies in the usual range\n";
    }
    for f in r.findings.iter().take(max_findings) {
        s += &format!("  - [{}] {}\n", f.aspect, f.text);
    }
    if r.findings.len() > max_findings {
        s += &format!("  ({} more)\n", r.findings.len() - max_findings);
    }
    if copies.is_empty() {
        s += "  copy guard: no area nearly identical to a learned map\n";
    } else {
        for c in copies {
            s += &format!(
                "  copy guard: cells [{},{},{},{}] match {} [{},{},{},{}] (transform {}, walk agree {:.0} %, height diff {} units)\n",
                c.rect[0], c.rect[1], c.rect[2], c.rect[3], c.map, c.source_rect[0], c.source_rect[1], c.source_rect[2], c.source_rect[3], c.transform, c.walk_agree * 100.0, c.height_diff
            );
        }
    }
    s
}

/// Template group of each 32x32 window (16-cell steps) drawn over the hill shade, with a legend.
pub fn templates_overlay(an: &Analysis, m: &MergedProfile) -> Canvas {
    let sh = overlay::shade(&an.terrain);
    let mut c = Canvas::new();
    let mut grp = vec![0u32; N * N];
    // each cell takes the group of the window whose centre is nearest
    for w in &an.windows {
        if let Some((g, _)) = merged::nearest_group(m, &w.f) {
            let (x0, z0) = (w.x as usize + 8, w.z as usize + 8);
            for x in x0..(x0 + 16).min(N) {
                for z in z0..(z0 + 16).min(N) {
                    grp[x * N + z] = m.groups[g].id;
                }
            }
        }
    }
    for x in 0..N {
        for z in 0..N {
            let i = x * N + z;
            let base = if grp[i] == 0 { [40, 40, 40] } else { overlay::hue(grp[i] * 3 + 1) };
            let k = if an.data.walk[i] { sh[i].max(0.9) } else { sh[i] * 0.6 };
            c.cell(x, z, [(base[0] as f32 * k).min(255.0) as u8, (base[1] as f32 * k).min(255.0) as u8, (base[2] as f32 * k).min(255.0) as u8]);
        }
    }
    let used: std::collections::BTreeSet<u32> = grp.iter().copied().filter(|g| *g > 0).collect();
    let names: Vec<(String, [u8; 3])> = m.groups.iter().filter(|g| used.contains(&g.id)).map(|g| (format!("{} {}", g.id, g.name.replace(',', "")), overlay::hue(g.id * 3 + 1))).collect();
    let refs: Vec<(&str, [u8; 3])> = names.iter().map(|(n, c)| (n.as_str(), *c)).collect();
    overlay::legend(&mut c, &refs);
    c
}

/// Writes the three overlays of a map; returns the file paths.
pub fn write_overlays(an: &Analysis, m: Option<&MergedProfile>, dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    let mut out = Vec::new();
    let mut put = |name: &str, c: Canvas| -> Result<(), String> {
        let p = dir.join(format!("{}_{}.png", an.data.name, name));
        std::fs::write(&p, c.png()).map_err(|e| format!("{}: {}", p.display(), e))?;
        out.push(p);
        Ok(())
    };
    put("landforms", overlay::landforms(&an.data, &an.terrain))?;
    put("regions", overlay::regions(&an.data, &an.terrain, &an.walk))?;
    if let Some(m) = m {
        put("templates", templates_overlay(an, m))?;
    }
    Ok(out)
}

/// Library of a client `Data` folder (or any folder of `.mcl` files) with the user's exclusion list plus `extra`.
/// `only` (name or `*` patterns) restricts the set before scanning.
pub fn library_for(dir: &Path, server_dir: Option<PathBuf>, threads: usize, extra_exclude: &[String], only: &[String], force: bool) -> Result<Library, String> {
    let maps: Vec<PathBuf> = cache::list_maps(dir).into_iter().filter(|p| only.is_empty() || only.iter().any(|o| cache::matches(&cache::map_name(p), o))).collect();
    if maps.is_empty() {
        return Err(format!("no .mcl maps in {} (give the client Data folder or a folder of maps)", dir.display()));
    }
    let mut ex = cache::read_excludes();
    ex.extend(extra_exclude.iter().cloned());
    Ok(Library::build(&maps, &ScanOptions { threads, cache_dir: None, server_dir, force }, &ex))
}
