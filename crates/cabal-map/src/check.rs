//! Structured map check: every finding has a severity, a stable code, a message and an optional location.
//! Errors mean the file would not load or would corrupt; warnings are risks; infos are observations.
//! Thresholds (the `*_` consts) were calibrated so that the original maps of two client generations stay quiet.
use crate::dxt;
use crate::edit::Rect;
use crate::mcl::*;
use crate::tmap::Tmap;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Location {
    Cells(Rect),
    Entity(usize),
    Npc(usize),
    Warp(usize),
    /// Index into the model (stuff) table.
    Model(usize),
    Block(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub location: Option<Location>,
}

impl std::fmt::Display for Finding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self.severity {
            Severity::Error => "ERROR",
            Severity::Warning => "WARN",
            Severity::Info => "INFO",
        };
        write!(f, "{}: {}", s, self.message)
    }
}

/// Quick fix that the editor can apply for the findings of a code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fix {
    DeleteEntities,
    PruneModels,
    SnapToGround,
}

impl Fix {
    pub fn label(self) -> &'static str {
        match self {
            Fix::DeleteEntities => "Delete these entities",
            Fix::PruneModels => "Remove unused models",
            Fix::SnapToGround => "Snap to ground",
        }
    }
}

/// Code, default severity, one-line description, quick fix. The single source for docs, tests and the UI.
pub const CODES: &[(&str, Severity, &str, Option<Fix>)] = &[
    ("grid-size", Severity::Error, "a grid or table has the wrong number of entries", None),
    ("terrain-count", Severity::Warning, "terrain count is not 1 (the client asserts 1)", None),
    ("height-nonfinite", Severity::Error, "NaN or infinite height values", None),
    ("mesh-inconsistent", Severity::Error, "terrain mesh vertex/index/face counts disagree", None),
    ("mesh-index-range", Severity::Error, "terrain mesh index points past the vertex list", None),
    ("texture-ref-missing", Severity::Error, "terrain faces use a texture that does not exist", None),
    ("texture-list-gap", Severity::Warning, "terrain faces use textures missing from the block's texture list", None),
    ("stuff-ref-invalid", Severity::Error, "entity, stepable or NPC references a model outside the table", None),
    ("position-nonfinite", Severity::Error, "entity or stepable position is NaN or infinite", None),
    ("entity-outside-map", Severity::Info, "entity lies outside the 256x256-cell map", Some(Fix::DeleteEntities)),
    ("entity-floating", Severity::Warning, "entity hovers far above the terrain", Some(Fix::SnapToGround)),
    ("entity-buried", Severity::Warning, "entity lies completely below the terrain", Some(Fix::SnapToGround)),
    ("entity-duplicate", Severity::Warning, "same model with the same position, rotation and scale as an earlier entity", Some(Fix::DeleteEntities)),
    ("model-unused", Severity::Info, "model table entry that nothing uses", Some(Fix::PruneModels)),
    ("model-missing", Severity::Warning, "model file not found in the Data folder", None),
    ("model-broken", Severity::Warning, "model file fails to parse", None),
    ("npc-outside-map", Severity::Warning, "NPC lies outside the map", None),
    ("npc-on-blocked", Severity::Info, "NPC is walled in: the 5x5 cells around it are all blocked", None),
    ("warp-outside-map", Severity::Warning, "warp rectangle is inverted or leaves the map", None),
    ("warp-on-blocked", Severity::Info, "every cell of a warp rectangle is blocked", None),
    ("walk-island", Severity::Info, "small walkable area that cannot be reached from the main area", None),
    ("walk-steep", Severity::Info, "walkable cells on extremely steep terrain", None),
    ("server-spawn-outside-map", Severity::Warning, "server spawn rectangle reaches outside the map (needs loaded server data)", None),
    ("server-spawn-blocked", Severity::Warning, "server spawn reference cell is blocked (needs loaded server data)", None),
    ("tmap-mismatch", Severity::Warning, "blocked bit differs between the map and the server tile map", None),
    ("colormap-size", Severity::Warning, "colour map is not 256x256 DXT1 (32896 bytes)", None),
    ("colormap-decode", Severity::Warning, "colour map does not decode", None),
    ("texture-decode", Severity::Warning, "terrain texture does not decode", None),
    ("client-block-changed", Severity::Warning, "bytes [40,552) changed: the client's xdata.enc checksum must be regenerated", None),
];

pub fn fix_of(code: &str) -> Option<Fix> {
    CODES.iter().find(|c| c.0 == code).and_then(|c| c.3)
}

/// Result of looking at one model file on disk.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelStatus {
    Ok,
    Missing,
    Broken(String),
    /// Not a geometry kind (water, fx, ...) or not worth checking.
    Skipped,
}

#[derive(Default)]
pub struct CheckOptions<'a> {
    pub tmap: Option<&'a Tmap>,
    /// Bytes of the file as opened; the client block [40,552) is compared with the current state.
    pub original: Option<&'a [u8]>,
    /// Looks at a model by its stuff name; `None` skips the file checks (no Data folder known).
    pub probe: Option<&'a dyn Fn(&str) -> ModelStatus>,
    /// Further findings computed by the caller from the same map (server data checks).
    pub extra: Option<&'a dyn Fn(&Mcl) -> Vec<Finding>>,
}

/// Entities whose lowest point is higher than this above the terrain (world units; 1 cell = 100).
pub const FLOAT_ABOVE: f32 = 5000.0;
/// Entities whose highest point is deeper than this below the terrain.
pub const BURIED_BELOW: f32 = 3000.0;
/// Positions closer than this count as the same spot (duplicate check).
pub const DUPLICATE_EPS: f32 = 1.0;
/// Walkable regions up to this many cells (and not the largest) are reported as unreachable islands.
pub const ISLAND_MAX_CELLS: usize = 400;
/// Smaller regions are noise (stray cells, pockets behind objects) and are not reported.
pub const ISLAND_MIN_CELLS: usize = 16;
/// Height difference over one 100-unit cell above which a walkable cell is "extremely steep" (about 76 degrees).
pub const STEEP_DELTA: f32 = 400.0;

fn push(v: &mut Vec<Finding>, severity: Severity, code: &'static str, location: Option<Location>, message: String) {
    v.push(Finding { severity, code, location, message });
}

fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
    [v[0] + w * t[0] + (y * t[2] - z * t[1]), v[1] + w * t[1] + (z * t[0] - x * t[2]), v[2] + w * t[2] + (x * t[1] - y * t[0])]
}

/// Terrain height as the client interpolates it (triangle split along the (x,z)-(x+1,z+1) diagonal).
pub fn ground_at(m: &Mcl, x: f32, z: f32) -> f32 {
    let (fx, fz) = ((x / CELL).clamp(0.0, 255.999), (z / CELL).clamp(0.0, 255.999));
    let (ix, iz) = (fx as usize, fz as usize);
    let (ax, az) = (fx - ix as f32, fz - iz as f32);
    let (h1, h2, h3, h4) = (m.hget(ix, iz), m.hget(ix + 1, iz), m.hget(ix, iz + 1), m.hget(ix + 1, iz + 1));
    if ax > az {
        h2 + (1.0 - ax) * (h1 - h2) + az * (h4 - h2)
    } else {
        h3 + ax * (h4 - h3) + (1.0 - az) * (h1 - h3)
    }
}

/// (lowest, highest) Y of the rotated, scaled model box relative to the terrain under the entity (entity Y is relative).
pub fn rel_y_extent(m: &Mcl, e: &Placed) -> Option<(f32, f32)> {
    let s = usize::try_from(e.stuff).ok().and_then(|i| m.stuffs.get(i))?;
    let (mut lo, mut hi) = (f32::MAX, f32::MIN);
    for k in 0..8 {
        let p = [
            if k & 1 == 0 { s.vmin[0] } else { s.vmax[0] } * e.scale[0],
            if k & 2 == 0 { s.vmin[1] } else { s.vmax[1] } * e.scale[1],
            if k & 4 == 0 { s.vmin[2] } else { s.vmax[2] } * e.scale[2],
        ];
        let y = rotate(e.rot, p)[1] + e.pos[1];
        lo = lo.min(y);
        hi = hi.max(y);
    }
    (lo.is_finite() && hi.is_finite()).then_some((lo, hi))
}

fn inside(x: f32, z: f32) -> bool {
    Mcl::block_of_pos(x, z).is_some()
}

fn cell_of(v: f32) -> i32 {
    (v / CELL).floor() as i32
}

fn bbox_rect(cells: &[(usize, usize)]) -> Rect {
    let (mut x0, mut z0, mut x1, mut z1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for &(x, z) in cells {
        x0 = x0.min(x as i32);
        z0 = z0.min(z as i32);
        x1 = x1.max(x as i32);
        z1 = z1.max(z as i32);
    }
    Rect::new(x0, z0, x1, z1)
}

/// 8-connected components of the cells for which `pick` is true: (cells of each component), in discovery order.
fn components(pick: impl Fn(usize, usize) -> bool) -> Vec<Vec<(usize, usize)>> {
    let mut seen = vec![false; A_DIM * A_DIM];
    let mut out = Vec::new();
    for sx in 0..A_DIM {
        for sz in 0..A_DIM {
            if seen[sx * A_DIM + sz] || !pick(sx, sz) {
                continue;
            }
            let mut comp = Vec::new();
            let mut stack = vec![(sx, sz)];
            seen[sx * A_DIM + sz] = true;
            while let Some((x, z)) = stack.pop() {
                comp.push((x, z));
                for dx in -1i32..=1 {
                    for dz in -1i32..=1 {
                        let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                        if nx < 0 || nz < 0 || nx >= A_DIM as i32 || nz >= A_DIM as i32 {
                            continue;
                        }
                        let (nx, nz) = (nx as usize, nz as usize);
                        if !seen[nx * A_DIM + nz] && pick(nx, nz) {
                            seen[nx * A_DIM + nz] = true;
                            stack.push((nx, nz));
                        }
                    }
                }
            }
            out.push(comp);
        }
    }
    out
}

pub fn check(mcl: &Mcl, opts: &CheckOptions) -> Vec<Finding> {
    let mut v = Vec::new();
    structure(mcl, &mut v);
    terrain_meshes(mcl, &mut v);
    payloads(mcl, &mut v);
    placements(mcl, opts, &mut v);
    models(mcl, opts, &mut v);
    // grid-based checks need correctly sized grids
    if mcl.attr.len() == A_DIM * A_DIM && mcl.height.len() == H_DIM * H_DIM {
        walkability(mcl, &mut v);
        if let Some(t) = opts.tmap {
            tmap_mismatch(mcl, t, &mut v);
        }
    }
    if let Some(x) = opts.extra {
        v.extend(x(mcl));
    }
    if let Some(orig) = opts.original {
        if client_block_md5(orig) != client_block_md5(&mcl.to_bytes("validate.mcl")) {
            push(&mut v, Severity::Warning, "client-block-changed", None, "bytes [40,552) changed against the original: regenerate the checksum of this block that the client verifies (xdata.enc), or the client rejects the map".into());
        }
    }
    v
}

fn structure(mcl: &Mcl, v: &mut Vec<Finding>) {
    let sizes = [("height", mcl.height.len(), H_DIM * H_DIM), ("attr", mcl.attr.len(), A_DIM * A_DIM), ("colour maps", mcl.color_maps.len(), BLOCKS), ("terrain blocks", mcl.blocks.len(), BLOCKS), ("sound map", mcl.sound_map.len(), A_DIM * A_DIM), ("ambience map", mcl.ambience_map.len(), A_DIM * A_DIM)];
    for (n, got, want) in sizes {
        if got != want {
            push(v, Severity::Error, "grid-size", None, format!("{} has {} entries, expected {}", n, got, want));
        }
    }
    if mcl.terrain_count != 1 {
        push(v, Severity::Warning, "terrain-count", None, format!("terrain count {} (client asserts 1)", mcl.terrain_count));
    }
    let nan = mcl.height.iter().filter(|h| !h.is_finite()).count();
    if nan > 0 {
        let first = mcl.height.iter().position(|h| !h.is_finite()).unwrap_or(0);
        let (cx, cz) = ((first / H_DIM).min(255) as i32, (first % H_DIM).min(255) as i32);
        push(v, Severity::Error, "height-nonfinite", Some(Location::Cells(Rect::new(cx, cz, cx, cz))), format!("{} non-finite height values (first at vertex {},{})", nan, first / H_DIM, first % H_DIM));
    }
    for (what, list) in [("entity", &mcl.entities), ("stepable", &mcl.stepables)] {
        let bad = list.iter().filter(|e| e.stuff < 0 || e.stuff as usize >= mcl.stuffs.len()).count();
        if bad > 0 {
            let first = list.iter().position(|e| e.stuff < 0 || e.stuff as usize >= mcl.stuffs.len());
            let loc = if what == "entity" { first.map(Location::Entity) } else { None };
            push(v, Severity::Error, "stuff-ref-invalid", loc, format!("{} {}(s) reference a stuff index outside the table ({} entries)", bad, what, mcl.stuffs.len()));
        }
        let off = list.iter().filter(|e| !e.pos.iter().all(|p| p.is_finite())).count();
        if off > 0 {
            let first = list.iter().position(|e| !e.pos.iter().all(|p| p.is_finite()));
            let loc = if what == "entity" { first.map(Location::Entity) } else { None };
            push(v, Severity::Error, "position-nonfinite", loc, format!("{} {}(s) have non-finite positions", off, what));
        }
    }
    let bad = mcl.npcs.iter().position(|n| n.stuff >= mcl.stuffs.len() as i32);
    if let Some(i) = bad {
        let n = mcl.npcs.iter().filter(|n| n.stuff >= mcl.stuffs.len() as i32).count();
        push(v, Severity::Error, "stuff-ref-invalid", Some(Location::Npc(i)), format!("{} NPC(s) reference a stuff index outside the table", n));
    }
}

fn terrain_meshes(mcl: &Mcl, v: &mut Vec<Finding>) {
    let nt = mcl.textures.len() as i64;
    for (j, b) in mcl.blocks.iter().enumerate() {
        for (name, m) in [("mesh1", &b.mesh1), ("mesh2", &b.mesh2)] {
            if !m.exists() {
                continue;
            }
            let loc = Some(Location::Block(j));
            let nv = m.num_verts();
            if m.verts.len() % m.stride() != 0 || m.indices.len() != 3 * m.num_faces() {
                push(v, Severity::Error, "mesh-inconsistent", loc, format!("block {} {}: vertex/index/face counts inconsistent", j, name));
                continue;
            }
            if let Some(bad) = m.indices.iter().find(|i| **i as usize >= nv) {
                push(v, Severity::Error, "mesh-index-range", loc.clone(), format!("block {} {}: index {} >= {} vertices", j, name, bad, nv));
            }
            if m.face_attr.iter().any(|a| *a as i64 >= nt) {
                push(v, Severity::Error, "texture-ref-missing", loc.clone(), format!("block {} {}: face texture id out of range (textures: {})", j, name, nt));
            }
            if m.tex_index.iter().any(|t| *t < 0 || *t as i64 >= nt) {
                push(v, Severity::Error, "texture-ref-missing", loc.clone(), format!("block {} {}: texIdx entry out of range", j, name));
            }
            let listed: std::collections::HashSet<i32> = m.tex_index.iter().copied().collect();
            if m.face_attr.iter().any(|a| !listed.contains(&(*a as i32))) {
                push(v, Severity::Warning, "texture-list-gap", loc, format!("block {} {}: faces use textures missing from texIdx", j, name));
            }
        }
    }
}

fn payloads(mcl: &Mcl, v: &mut Vec<Finding>) {
    for (j, c) in mcl.color_maps.iter().enumerate() {
        if c.len() != 32896 {
            push(v, Severity::Warning, "colormap-size", Some(Location::Block(j)), format!("colour map of block {} is not 256x256 DXT1 (32896 B, has {})", j, c.len()));
        } else if let Err(e) = dxt::decode_dxt1(c) {
            push(v, Severity::Warning, "colormap-decode", Some(Location::Block(j)), format!("colour map of block {} does not decode: {}", j, e));
        }
    }
    for (i, t) in mcl.textures.iter().enumerate() {
        // an empty blob is the NULL texture slot
        if t.is_empty() {
            continue;
        }
        match dxt::dds_info(t) {
            None => push(v, Severity::Warning, "texture-decode", None, format!("texture {} is not a DDS file ({} bytes)", i, t.len())),
            Some((_, _, cc)) if &cc == b"DXT1" => {
                if let Err(e) = dxt::decode_dxt1(t) {
                    push(v, Severity::Warning, "texture-decode", None, format!("texture {} does not decode: {}", i, e));
                }
            }
            _ => {}
        }
    }
}

fn placements(mcl: &Mcl, _opts: &CheckOptions, v: &mut Vec<Finding>) {
    let mut seen: HashMap<(i32, [i64; 3], [i64; 4], [i64; 3]), usize> = HashMap::new();
    for (id, e) in mcl.entities.iter().enumerate() {
        let name = mcl.stuff_name(e.stuff);
        if !e.pos.iter().all(|p| p.is_finite()) {
            continue;
        }
        if !inside(e.pos[0], e.pos[2]) {
            push(v, Severity::Info, "entity-outside-map", Some(Location::Entity(id)), format!("entity {} ({}) at ({:.0},{:.0}) lies outside the 256x256-cell map", id, name, e.pos[0], e.pos[2]));
            continue;
        }
        let q = |x: f32| (x / DUPLICATE_EPS).round() as i64;
        let qr = |x: f32| (x * 1000.0).round() as i64;
        let key = (e.stuff, [q(e.pos[0]), q(e.pos[1]), q(e.pos[2])], [qr(e.rot[0]), qr(e.rot[1]), qr(e.rot[2]), qr(e.rot[3])], [qr(e.scale[0]), qr(e.scale[1]), qr(e.scale[2])]);
        match seen.entry(key) {
            std::collections::hash_map::Entry::Occupied(o) => {
                push(v, Severity::Warning, "entity-duplicate", Some(Location::Entity(id)), format!("entity {} ({}) duplicates entity {} at ({:.0},{:.0},{:.0})", id, name, o.get(), e.pos[0], e.pos[1], e.pos[2]));
            }
            std::collections::hash_map::Entry::Vacant(s) => {
                s.insert(id);
            }
        }
        if mcl.height.len() != H_DIM * H_DIM {
            continue;
        }
        if let Some((lo, hi)) = rel_y_extent(mcl, e) {
            if lo > FLOAT_ABOVE {
                push(v, Severity::Warning, "entity-floating", Some(Location::Entity(id)), format!("entity {} ({}) floats {:.0} units above the terrain", id, name, lo));
            } else if hi < -BURIED_BELOW {
                push(v, Severity::Warning, "entity-buried", Some(Location::Entity(id)), format!("entity {} ({}) lies {:.0} units below the terrain", id, name, -hi));
            }
        }
    }
    for (i, n) in mcl.npcs.iter().enumerate() {
        if !n.pos.iter().all(|p| p.is_finite()) || !inside(n.pos[0], n.pos[2]) {
            push(v, Severity::Warning, "npc-outside-map", Some(Location::Npc(i)), format!("NPC {} '{}' at ({:.0},{:.0}) lies outside the map", i, decode_cp949(&n.name), n.pos[0], n.pos[2]));
        } else if mcl.attr.len() == A_DIM * A_DIM {
            let (cx, cz) = (cell_of(n.pos[0]), cell_of(n.pos[2]));
            let blocked = |x: i32, z: i32| x < 0 || z < 0 || x >= A_DIM as i32 || z >= A_DIM as i32 || mcl.aget(x as usize, z as usize) & ATTR_BLOCKED != 0;
            // a lone blocked cell under an NPC is normal (its own model blocks it); a fully blocked area is not
            if (-2..=2).all(|dx| (-2..=2).all(|dz| blocked(cx + dx, cz + dz))) {
                push(v, Severity::Info, "npc-on-blocked", Some(Location::Npc(i)), format!("NPC {} '{}' is walled in at cell ({},{})", i, decode_cp949(&n.name), cx, cz));
            }
        }
    }
    // warp rectangles are in world units (the viewports draw them that way)
    let world = CELL * A_DIM as f32;
    for (i, w) in mcl.warps.iter().enumerate() {
        let [l, t, r, b] = w.rect;
        let ok = |c: i32| c >= 0 && (c as f32) < world;
        if !(ok(l) && ok(r) && ok(t) && ok(b) && l <= r && t <= b) {
            push(v, Severity::Warning, "warp-outside-map", Some(Location::Warp(i)), format!("warp {} rectangle ({},{})-({},{}) is inverted or leaves the map", i, l, t, r, b));
        } else if mcl.attr.len() == A_DIM * A_DIM {
            let (cx0, cz0, cx1, cz1) = (l / CELL as i32, t / CELL as i32, r / CELL as i32, b / CELL as i32);
            if (cx0..=cx1).all(|x| (cz0..=cz1).all(|z| mcl.aget(x as usize, z as usize) & ATTR_BLOCKED != 0)) {
                push(v, Severity::Info, "warp-on-blocked", Some(Location::Warp(i)), format!("warp {} rectangle ({},{})-({},{}) is entirely on blocked cells", i, l, t, r, b));
            }
        }
    }
}

fn models(mcl: &Mcl, opts: &CheckOptions, v: &mut Vec<Finding>) {
    let mut used = vec![false; mcl.stuffs.len()];
    for s in mcl.entities.iter().map(|e| e.stuff).chain(mcl.stepables.iter().map(|e| e.stuff)).chain(mcl.npcs.iter().map(|n| n.stuff)) {
        if let Some(u) = usize::try_from(s).ok().and_then(|i| used.get_mut(i)) {
            *u = true;
        }
    }
    for (i, s) in mcl.stuffs.iter().enumerate() {
        let name = decode_cp949(&s.name);
        if !used[i] {
            push(v, Severity::Info, "model-unused", Some(Location::Model(i)), format!("model {} ({}) is not used by anything", i, name));
        }
        if let Some(p) = opts.probe {
            match p(&name) {
                ModelStatus::Missing => push(v, Severity::Warning, "model-missing", Some(Location::Model(i)), format!("model {} ({}) was not found in the Data folder", i, name)),
                ModelStatus::Broken(e) => push(v, Severity::Warning, "model-broken", Some(Location::Model(i)), format!("model {} ({}) fails to parse: {}", i, name, e)),
                ModelStatus::Ok | ModelStatus::Skipped => {}
            }
        }
    }
}

fn walkability(mcl: &Mcl, v: &mut Vec<Finding>) {
    let walkable = |x: usize, z: usize| mcl.aget(x, z) & ATTR_BLOCKED == 0;
    let mut comps = components(walkable);
    comps.sort_by_key(|c| std::cmp::Reverse(c.len()));
    if comps.len() > 1 {
        let (n, main) = (comps.len(), comps[0].len());
        for (k, c) in comps.iter().enumerate().skip(1) {
            if c.len() < ISLAND_MIN_CELLS || c.len() > ISLAND_MAX_CELLS {
                continue;
            }
            let r = bbox_rect(c);
            push(v, Severity::Info, "walk-island", Some(Location::Cells(r)), format!("walkable island of {} cells at ({},{})-({},{}) is cut off from the main area ({} cells); {} walkable regions in total (#{})", c.len(), r.x0, r.z0, r.x1, r.z1, main, n, k + 1));
        }
    }
    let steep = |x: usize, z: usize| {
        if !walkable(x, z) {
            return false;
        }
        let h = [mcl.hget(x, z), mcl.hget(x + 1, z), mcl.hget(x, z + 1), mcl.hget(x + 1, z + 1)];
        let (lo, hi) = h.iter().fold((f32::MAX, f32::MIN), |a, b| (a.0.min(*b), a.1.max(*b)));
        hi - lo >= STEEP_DELTA
    };
    for c in components(steep) {
        let r = bbox_rect(&c);
        push(v, Severity::Info, "walk-steep", Some(Location::Cells(r)), format!("{} walkable cell(s) on extremely steep terrain at ({},{})-({},{})", c.len(), r.x0, r.z0, r.x1, r.z1));
    }
}

fn tmap_mismatch(mcl: &Mcl, t: &Tmap, v: &mut Vec<Finding>) {
    let mut per_block: Vec<Vec<(usize, usize)>> = vec![Vec::new(); BLOCKS];
    for (cx, cz) in t.diff_blocked(&mcl.attr) {
        per_block[cx / BLOCK_CELLS * 8 + cz / BLOCK_CELLS].push((cx, cz));
    }
    for (b, cells) in per_block.iter().enumerate().filter(|c| !c.1.is_empty()) {
        let r = bbox_rect(cells);
        push(v, Severity::Warning, "tmap-mismatch", Some(Location::Cells(r)), format!("tmap and attr disagree on {} cells in block {} within ({},{})-({},{}); export a synced tmap", cells.len(), b, r.x0, r.z0, r.x1, r.z1));
    }
}

/// Lines for the text interfaces: runs of more than 5 findings with the same code are cut after 5 entries.
pub fn text_lines(findings: &[Finding]) -> Vec<String> {
    const KEEP: usize = 5;
    let mut out = Vec::new();
    let mut shown: HashMap<&str, usize> = HashMap::new();
    let mut total: HashMap<&str, usize> = HashMap::new();
    for f in findings {
        *total.entry(f.code).or_default() += 1;
    }
    for f in findings {
        let n = shown.entry(f.code).or_default();
        *n += 1;
        if *n <= KEEP {
            out.push(f.to_string());
        } else if *n == KEEP + 1 {
            out.push(format!("      ... and {} more {}", total[f.code] - KEEP, f.code));
        }
    }
    out
}

pub fn count(findings: &[Finding], sev: Severity) -> usize {
    findings.iter().filter(|f| f.severity == sev).count()
}

/// Cell rectangle to look at for a finding (entities and NPCs get a window around them).
pub fn focus_rect(mcl: &Mcl, loc: &Location) -> Option<Rect> {
    let around = |x: f32, z: f32| {
        let (cx, cz) = (cell_of(x).clamp(0, 255), cell_of(z).clamp(0, 255));
        Rect::new((cx - 12).max(0), (cz - 12).max(0), (cx + 12).min(255), (cz + 12).min(255))
    };
    match loc {
        Location::Cells(r) => Some(Rect::new((r.x0 - 8).max(0), (r.z0 - 8).max(0), (r.x1 + 8).min(255), (r.z1 + 8).min(255))),
        Location::Entity(i) => mcl.entities.get(*i).filter(|e| e.pos[0].is_finite() && e.pos[2].is_finite()).map(|e| around(e.pos[0], e.pos[2])),
        Location::Npc(i) => mcl.npcs.get(*i).filter(|n| n.pos[0].is_finite() && n.pos[2].is_finite()).map(|n| around(n.pos[0], n.pos[2])),
        Location::Warp(i) => mcl.warps.get(*i).map(|w| {
            let c = |v: i32| (v / CELL as i32).clamp(0, 255);
            Rect::new((c(w.rect[0]) - 8).max(0), (c(w.rect[1]) - 8).max(0), (c(w.rect[2]) + 8).min(255), (c(w.rect[3]) + 8).min(255))
        }),
        Location::Block(b) => Rect::block(*b).ok(),
        Location::Model(i) => {
            let id = mcl.entities.iter().position(|e| e.stuff == *i as i32)?;
            focus_rect(mcl, &Location::Entity(id))
        }
    }
}
