//! The pipeline: synthesis -> erosion -> blend into the untouched terrain -> plan -> walkability and connectivity ->
//! textures -> write the map (both height layers, meshes, attributes, objects).
use crate::grid::*;
use crate::layout::{self, Marks, PathRun};
use crate::noise::{smoothstep, Rng};
use crate::plan::{OpenArea, Plan, Region, Shape};
use crate::settings::{Objects, Settings};
use crate::textures::{self, PaintIn, Roles};
use crate::walkmask;
use crate::{erosion, landform};
use cabal_map::edit::Rect;
use cabal_map::mcl::{Mcl, ATTR_BLOCKED, BLOCK_CELLS, CELL};
use cabal_map::place::{client_height, client_height_with, rotate};
use cabal_map::surface::Surface;
use cabal_map::terrain_mesh::{build_block, extract_layers};
use cabal_map::walk::find_path;
use serde::Serialize;
use std::time::Instant;

#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub seed: u64,
    pub preset: String,
    /// Milliseconds per stage and in total.
    pub ms: Vec<(String, u64)>,
    pub total_ms: u64,
    /// Cell rectangle that changed (x0, z0, x1, z1), `None` = nothing.
    pub changed_rect: Option<[i32; 4]>,
    pub region_cells: usize,
    pub base_height: f32,
    pub height_range: [f32; 2],
    pub walkable_cells: usize,
    pub walkable_share: f32,
    /// Rise of walkable generated cells: p50, p90, p99, max.
    pub walk_rise: [f32; 4],
    /// Steepest cell on a path's flat part and inside an open area (units per cell).
    pub max_path_rise: f32,
    pub max_open_rise: f32,
    /// Share of generated cells by rise: < 10, 10..50, 50..150, >= 150 (compare `survey`).
    pub rise_share: [f32; 4],
    /// Required points (cells) and whether every one is reachable from the first.
    pub anchors: Vec<[i32; 2]>,
    pub connected: bool,
    pub corridors: usize,
    /// No walkable generated cell on the map's outer ring.
    pub border_closed: bool,
    pub roles: Roles,
    pub cells_retextured: usize,
    /// Generated cells that carry a blended detail texture.
    pub cells_blended: usize,
    pub blocks_rebuilt: usize,
    pub objects_on_changed_ground: usize,
    pub notes: Vec<String>,
}

pub struct Output {
    pub mcl: Mcl,
    pub report: Report,
    /// Vertex weights: 1 = fully generated, 0 = untouched (region edge blend, keep areas).
    pub weights: Vec<f32>,
}

/// Cells under stepable objects (houses, bridges): their bounding boxes plus one cell.
fn stepable_cells(m: &Mcl) -> Vec<bool> {
    let mut out = vec![false; C * C];
    for e in &m.stepables {
        let Some(s) = usize::try_from(e.stuff).ok().and_then(|i| m.stuffs.get(i)) else { continue };
        let (mut lo, mut hi) = ([f32::MAX; 2], [f32::MIN; 2]);
        for k in 0..8 {
            let v = [if k & 1 == 0 { s.vmin[0] } else { s.vmax[0] } * e.scale[0], if k & 2 == 0 { s.vmin[1] } else { s.vmax[1] } * e.scale[1], if k & 4 == 0 { s.vmin[2] } else { s.vmax[2] } * e.scale[2]];
            let r = rotate(e.rot, v);
            for (a, b) in [(0, 0), (1, 2)] {
                lo[a] = lo[a].min(r[b] + e.pos[b]);
                hi[a] = hi[a].max(r[b] + e.pos[b]);
            }
        }
        let x0 = ((lo[0] / CELL).floor() as i32 - 1).max(0);
        let x1 = ((hi[0] / CELL).floor() as i32 + 1).min(255);
        let z0 = ((lo[1] / CELL).floor() as i32 - 1).max(0);
        let z1 = ((hi[1] / CELL).floor() as i32 + 1).min(255);
        for x in x0..=x1 {
            for z in z0..=z1 {
                out[ci(x as usize, z as usize)] = true;
            }
        }
    }
    out
}

fn shape_cells(s: &Shape) -> Vec<bool> {
    Region::Mask { shapes: vec![s.clone()], cells: Vec::new() }.cells()
}

/// Required points: connect points, one cell per open area, both ends of every path.
pub fn anchors_of(plan: &Plan) -> Vec<[i32; 2]> {
    let mut a: Vec<[i32; 2]> = Vec::new();
    let cell = |p: (f32, f32)| [(p.0.floor() as i32).clamp(0, 255), (p.1.floor() as i32).clamp(0, 255)];
    for p in &plan.connect {
        a.push(cell((p[0], p[1])));
    }
    for o in &plan.open_areas {
        a.push(cell(o.shape.anchor()));
    }
    for p in &plan.paths {
        a.push(cell((p.points[0][0], p.points[0][1])));
        let l = p.points[p.points.len() - 1];
        a.push(cell((l[0], l[1])));
    }
    a
}

pub fn generate(src: &Mcl, plan: &Plan, s: &Settings, seed: u64) -> Result<Output, String> {
    generate_with(src, plan, s, seed, None)
}

/// `texture_stats`: a map with the same texture table whose texture use picks the role textures (for a new map that
/// borrowed a donor's table and has no texture use of its own yet).
pub fn generate_with(src: &Mcl, plan: &Plan, s: &Settings, seed: u64, texture_stats: Option<&Mcl>) -> Result<Output, String> {
    plan.validate()?;
    s.validate()?;
    if src.height.len() != N * N || src.attr.len() != C * C || src.blocks.len() != 64 {
        return Err("map grids have an unexpected size".into());
    }
    let t_all = Instant::now();
    let mut t = Instant::now();
    let mut rep = Report { seed, preset: s.preset.clone(), ..Default::default() };
    let lap = |rep: &mut Report, name: &str, t: &mut Instant| {
        rep.ms.push((name.to_string(), t.elapsed().as_millis() as u64));
        *t = Instant::now();
    };
    let old_vis = Surface::of(src).h;
    let old_walk: Vec<bool> = src.attr.iter().map(|a| a & ATTR_BLOCKED == 0).collect();

    // region, keep areas, vertex weights
    let region = plan.region.cells();
    let mut keep = vec![false; C * C];
    for k in &plan.keep {
        for (i, b) in shape_cells(k).into_iter().enumerate() {
            keep[i] |= b;
        }
    }
    if s.protect_stepables {
        for (i, b) in stepable_cells(src).into_iter().enumerate() {
            keep[i] |= b;
        }
    }
    let owned: Vec<bool> = (0..C * C).map(|k| region[k] && !keep[k]).collect();
    rep.region_cells = owned.iter().filter(|&&b| b).count();
    if rep.region_cells == 0 {
        return Err("the region has no cell to generate (empty or entirely kept)".into());
    }
    // a vertex moves only when all its cells are owned, so untouched cells keep all four corners
    let in_v: Vec<bool> = (0..N * N)
        .map(|k| {
            let (x, z) = (k / N, k % N);
            [(x.wrapping_sub(1), z.wrapping_sub(1)), (x, z.wrapping_sub(1)), (x.wrapping_sub(1), z), (x, z)].iter().filter(|&&(a, b)| a < C && b < C).all(|&(a, b)| owned[ci(a, b)])
        })
        .collect();
    let out_v: Vec<bool> = in_v.iter().map(|b| !b).collect();
    let d_out = distance(&out_v, N);
    let w: Vec<f32> = (0..N * N).map(|k| if !in_v[k] { 0.0 } else if s.edge_blend <= 0.0 || d_out[k] == f32::MAX { 1.0 } else { smoothstep(0.0, s.edge_blend, d_out[k]) }).collect();
    let in_count = in_v.iter().filter(|&&b| b).count().max(1);
    let base = s.base_height.unwrap_or_else(|| (0..N * N).filter(|&k| in_v[k]).map(|k| old_vis[k] as f64).sum::<f64>() as f32 / in_count as f32);
    rep.base_height = base;

    // plan elements: connect points become small open areas so they are gentle and walkable
    let mut areas: Vec<OpenArea> = plan.open_areas.clone();
    for (i, p) in plan.connect.iter().enumerate() {
        areas.push(OpenArea { shape: Shape::Circle { cx: p[0], cz: p[1], r: 2.5 }, height: None, name: format!("point {i}") });
    }
    let mut rng = Rng::stream(seed, 50);
    let mut runs: Vec<PathRun> = plan.paths.iter().map(|p| PathRun { points: p.points.clone(), width: p.width.unwrap_or_else(|| s.walk.path_width.lerp(rng.f())), textured: true }).collect();
    let mut plan_v = vec![false; N * N];
    for a in &areas {
        for k in 0..N * N {
            if a.shape.sdf((k / N) as f32, (k % N) as f32) <= 0.5 {
                plan_v[k] = true;
            }
        }
    }
    for r in &runs {
        for k in 0..N * N {
            let p = [(k / N) as f32, (k % N) as f32];
            if r.points.windows(2).any(|q| crate::plan::seg_dist(p, q[0], q[1]).0 <= r.width * 0.5 + 0.5) {
                plan_v[k] = true;
            }
        }
    }
    let plan_dist = distance(&plan_v, N);
    let atten: Vec<f32> = plan_dist.iter().map(|&x| if s.plan_clearance <= 0.0 || x == f32::MAX { 1.0 } else { smoothstep(0.0, s.plan_clearance * 2.0, x) }).collect();
    // rim edge: map border vertices of the region (and region edges when asked)
    let mut rim_seed = vec![false; N * N];
    for k in 0..N * N {
        let (x, z) = (k / N, k % N);
        let on_border = x == 0 || z == 0 || x == N - 1 || z == N - 1;
        if on_border && in_v[k] {
            rim_seed[k] = true;
        }
        if s.rim.on_region_edge && !in_v[k] {
            let (cx, cz) = (x.min(C - 1), z.min(C - 1));
            if !region[ci(cx, cz)] && !keep[ci(cx, cz)] {
                rim_seed[k] = true;
            }
        }
    }
    let rim_dist = distance(&rim_seed, N);
    lap(&mut rep, "setup", &mut t);

    let plan_floors = !plan.open_areas.is_empty() || !plan.paths.is_empty();
    let ctx = landform::Context { seed, s, region_v: &in_v, region_c: &owned, atten: &atten, rim_dist: &rim_dist, plan_dist: &plan_dist, plan_floors };
    let syn = landform::synthesize(&ctx);
    rep.notes.extend(syn.notes.iter().cloned());
    let mut gen: Vec<f32> = (0..N * N).map(|k| if in_v[k] { base + syn.h[k] } else { old_vis[k] }).collect();
    lap(&mut rep, "synthesis", &mut t);
    erosion::thermal(&mut gen, &in_v, &s.erosion);
    erosion::hydraulic(&mut gen, &in_v, &s.erosion, seed);
    // the game's maps are sculpted with soft brushes: raised ground is smoothed most, floors a little
    let sm = gauss(&gen, N, 2);
    for k in 0..N * N {
        if in_v[k] {
            gen[k] += (sm[k] - gen[k]) * (0.2 + 0.55 * syn.rim[k]);
        }
    }
    lap(&mut rep, "erosion", &mut t);
    let mut h: Vec<f32> = (0..N * N).map(|k| old_vis[k] + (gen[k] - old_vis[k]) * w[k]).collect();

    // plan
    let m = layout::modulation(&w);
    let mut marks = Marks::new();
    layout::open_areas(&mut h, &areas, &m, (s.plan_clearance * 0.75).max(3.0), s.walk.open_rise, &mut marks);
    // ridges before paths: a path crossing a ridge grades a passage through it
    let ridge = layout::ridges(&mut h, &plan.ridges, &m, seed);
    // a ridge core beats an open area (no holes where a wall bows into a floor); paths, marked next, beat both
    for (k, kind) in marks.kind.iter_mut().enumerate() {
        let (x, z) = (k / C, k % C);
        let r = (ridge[vi(x, z)] + ridge[vi(x + 1, z)] + ridge[vi(x, z + 1)] + ridge[vi(x + 1, z + 1)]) * 0.25;
        if r >= 0.45 && *kind == layout::OPEN {
            *kind = layout::NONE;
        }
    }
    let blocked_land: Vec<f32> = syn.rim.iter().zip(&ridge).map(|(a, b)| a.max(*b)).collect();
    layout::paths(&mut h, &runs, &m, s.walk.path_rise, &mut marks);
    lap(&mut rep, "plan", &mut t);

    // walkability + connectivity repair
    let anchors = anchors_of(plan);
    let mut forced: Vec<bool> = (0..C * C).map(|k| owned[k] && marks.kind[k] != layout::NONE).collect();
    for a in &anchors {
        let k = ci(a[0] as usize, a[1] as usize);
        if owned[k] {
            forced[k] = true;
        } else if !old_walk[k] {
            rep.notes.push(format!("required point ({},{}) is outside the generated region on a blocked cell", a[0], a[1]));
        }
    }
    let mut walk = vec![false; C * C];
    let mut corridors = 0;
    for round in 0..4 {
        walk = walkmask::walkable(&walkmask::Inputs { h: &h, owned: &owned, old_walk: &old_walk, rim: &blocked_land, ravine: &syn.ravine, forced: &forced, walk: &s.walk, plan_only: plan_floors });
        if anchors.len() < 2 {
            break;
        }
        let (lab, _) = components(&walk);
        let main = lab[ci(anchors[0][0] as usize, anchors[0][1] as usize)];
        let lost: Vec<[i32; 2]> = anchors.iter().copied().filter(|a| lab[ci(a[0] as usize, a[1] as usize)] != main || main == 0).collect();
        if lost.is_empty() || round == 3 {
            break;
        }
        let forbidden: Vec<bool> = (0..C * C).map(|k| (!owned[k] && !walk[k]) || (owned[k] && walkmask::in_border(k / C, k % C, s.walk.border))).collect();
        let mut new_runs = Vec::new();
        let mut joined: Vec<usize> = anchors.iter().filter(|a| lab[ci(a[0] as usize, a[1] as usize)] == main && main != 0).map(|a| ci(a[0] as usize, a[1] as usize)).collect();
        if joined.is_empty() {
            joined.push(ci(anchors[0][0] as usize, anchors[0][1] as usize));
        }
        for a in lost {
            let goal = ci(a[0] as usize, a[1] as usize);
            if joined.contains(&goal) {
                continue;
            }
            match walkmask::route(&h, &walk, &blocked_land, &syn.ravine, &forbidden, &joined, goal) {
                Some(cells) => {
                    if cells.len() >= 2 {
                        new_runs.push(PathRun { points: walkmask::smooth_route(&cells), width: s.walk.path_width.min, textured: true });
                    }
                    for &c in &cells {
                        if owned[c] {
                            forced[c] = true;
                        }
                    }
                    joined.extend(cells);
                    corridors += 1;
                }
                None => rep.notes.push(format!("no possible route to ({},{})", a[0], a[1])),
            }
        }
        if !new_runs.is_empty() {
            let mut cm = Marks::new();
            layout::paths(&mut h, &new_runs, &m, s.walk.path_rise, &mut cm);
            for k in 0..C * C {
                if cm.kind[k] != layout::NONE && owned[k] {
                    forced[k] = true;
                    marks.kind[k] = cm.kind[k];
                }
                marks.path_core[k] |= cm.path_core[k];
            }
            for k in 0..N * N {
                marks.path_w[k] = marks.path_w[k].max(cm.path_w[k]);
            }
            runs.extend(new_runs);
        }
    }
    rep.corridors = corridors;
    lap(&mut rep, "walkability", &mut t);

    // attributes: only the blocked bit of owned cells changes
    let mut attr = src.attr.clone();
    for k in 0..C * C {
        if owned[k] {
            attr[k] = if walk[k] { attr[k] & !ATTR_BLOCKED } else { attr[k] | ATTR_BLOCKED };
        }
    }
    rep.anchors = anchors.clone();
    rep.connected = anchors.len() < 2 || anchors.iter().skip(1).all(|a| find_path(&attr, (anchors[0][0], anchors[0][1]), (a[0], a[1])).is_ok());
    if !rep.connected {
        rep.notes.push("some required points are not reachable from the first one".into());
    }
    rep.border_closed = (0..C * C).all(|k| !owned[k] || !walkmask::in_border(k / C, k % C, 1) || attr[k] & ATTR_BLOCKED != 0);

    // textures
    let mut ex = extract_layers(src);
    let mut paint_owned = owned.clone();
    for &b in &ex.bad_blocks {
        let (bx, bz) = (b / 8, b % 8);
        for cx in bx * BLOCK_CELLS..(bx + 1) * BLOCK_CELLS {
            for cz in bz * BLOCK_CELLS..(bz + 1) * BLOCK_CELLS {
                paint_owned[ci(cx, cz)] = false;
            }
        }
    }
    if !ex.bad_blocks.is_empty() {
        rep.notes.push(format!("blocks {:?} have faces outside the cell grid: heights follow, textures are left alone", ex.bad_blocks));
    }
    let old_layers = ex.layers.clone();
    if s.textures.enabled {
        let roles = match texture_stats {
            Some(d) => {
                if d.textures != src.textures {
                    return Err("the texture statistics map has a different texture table".into());
                }
                textures::assign_roles(d, &Surface::of(d).h, &extract_layers(d).layers, &s.textures)?
            }
            None => textures::assign_roles(src, &old_vis, &old_layers, &s.textures)?,
        };
        let pin = PaintIn { h: &h, walk: &walk, owned: &paint_owned, path_w: &marks.path_w, base, cliff_rise: s.walk.cliff_rise, seed };
        let role = textures::classify(&pin, &s.textures, &roles);
        rep.cells_retextured = textures::paint(&mut ex.layers, &role, &roles, &s.textures, &paint_owned, seed);
        rep.roles = roles;
        rep.cells_blended = (0..C * C).filter(|&k| paint_owned[k] && ex.layers.tile1[k] != 0).count();
    }
    lap(&mut rep, "textures", &mut t);

    // write: visual layer into meshes, step layer keeps its raise over the visual layer
    let mut out = src.clone();
    let changed_v: Vec<bool> = (0..N * N).map(|k| h[k] != old_vis[k]).collect();
    for k in 0..N * N {
        if changed_v[k] {
            out.height[k] = h[k] + (src.height[k] - old_vis[k]);
        }
    }
    out.attr = attr;
    let mut lo = [i32::MAX; 2];
    let mut hi = [i32::MIN; 2];
    for b in 0..64 {
        let (bx, bz) = (b / 8, b % 8);
        let mut touched = false;
        for x in bx * BLOCK_CELLS..=(bx + 1) * BLOCK_CELLS {
            for z in bz * BLOCK_CELLS..=(bz + 1) * BLOCK_CELLS {
                touched |= changed_v[vi(x, z)];
            }
        }
        for cx in bx * BLOCK_CELLS..(bx + 1) * BLOCK_CELLS {
            for cz in bz * BLOCK_CELLS..(bz + 1) * BLOCK_CELLS {
                let k = ci(cx, cz);
                touched |= ex.layers.tile1[k] != old_layers.tile1[k] || ex.layers.tile2[k] != old_layers.tile2[k];
            }
        }
        // a corner alpha belongs to the cells on both sides of a block edge
        for x in bx * BLOCK_CELLS..=(bx + 1) * BLOCK_CELLS {
            for z in bz * BLOCK_CELLS..=(bz + 1) * BLOCK_CELLS {
                touched |= ex.layers.alpha[vi(x, z)] != old_layers.alpha[vi(x, z)];
            }
        }
        if !touched {
            continue;
        }
        rep.blocks_rebuilt += 1;
        if ex.bad_blocks.contains(&b) {
            let blk = &mut out.blocks[b];
            for mesh in [&mut blk.mesh1, &mut blk.mesh2] {
                if !mesh.exists() {
                    continue;
                }
                for i in 0..mesh.num_verts() {
                    let p = mesh.vert_pos(i);
                    let (fx, fz) = (p[0] / CELL - (src.index_x * 256) as f32, p[2] / CELL - (src.index_z * 256) as f32);
                    let (gx, gz) = (fx.round(), fz.round());
                    if (fx - gx).abs() < 1e-3 && (fz - gz).abs() < 1e-3 && (0.0..=256.0).contains(&gx) && (0.0..=256.0).contains(&gz) {
                        let k = vi(gx as usize, gz as usize);
                        if changed_v[k] {
                            mesh.set_vert_y(i, h[k]);
                        }
                    }
                }
            }
        } else {
            out.blocks[b] = build_block(&ex.layers, &h, (src.index_x, src.index_z), bx, bz);
        }
    }
    for k in 0..C * C {
        let changed = [vi(k / C, k % C), vi(k / C + 1, k % C), vi(k / C, k % C + 1), vi(k / C + 1, k % C + 1)].iter().any(|&v| changed_v[v]) || out.attr[k] != src.attr[k] || ex.layers.tile1[k] != old_layers.tile1[k] || ex.layers.tile2[k] != old_layers.tile2[k];
        if changed {
            let (x, z) = ((k / C) as i32, (k % C) as i32);
            lo = [lo[0].min(x), lo[1].min(z)];
            hi = [hi[0].max(x), hi[1].max(z)];
        }
    }
    rep.changed_rect = (lo[0] <= hi[0]).then_some([lo[0], lo[1], hi[0], hi[1]]);

    // objects: their Y is relative to the step layer, so they follow the ground unless asked to stay put
    let mut moved = 0;
    let follow = s.objects == Objects::FollowGround;
    let new_step = out.height.clone();
    let mut fix = |pos: &mut [f32; 3]| {
        let d = client_height_with(|x, z| new_step[vi(x, z)], pos[0], pos[2]) - client_height(src, pos[0], pos[2]);
        if d.abs() > 0.5 {
            moved += 1;
            if !follow {
                pos[1] -= d;
            }
        }
    };
    for e in out.entities.iter_mut() {
        fix(&mut e.pos);
    }
    for n in out.npcs.iter_mut() {
        fix(&mut n.pos);
    }
    for e in out.stepables.iter_mut() {
        fix(&mut e.pos);
    }
    rep.objects_on_changed_ground = moved;
    lap(&mut rep, "write", &mut t);

    // report numbers
    let rise = rises(&h);
    let gen_cells: Vec<usize> = (0..C * C).filter(|&k| owned[k]).collect();
    let mut wr: Vec<f32> = gen_cells.iter().filter(|&&k| walk[k]).map(|&k| rise[k]).collect();
    rep.walkable_cells = wr.len();
    rep.walkable_share = wr.len() as f32 / gen_cells.len().max(1) as f32;
    let mx = wr.iter().copied().fold(0.0, f32::max);
    rep.walk_rise = [percentile(&mut wr, 0.5), percentile(&mut wr, 0.9), percentile(&mut wr, 0.99), mx];
    let mut sh = [0usize; 4];
    for &k in &gen_cells {
        let r = rise[k];
        sh[if r < 10.0 { 0 } else if r < 50.0 { 1 } else if r < 150.0 { 2 } else { 3 }] += 1;
    }
    rep.rise_share = sh.map(|n| n as f32 / gen_cells.len().max(1) as f32);
    rep.max_path_rise = (0..C * C).filter(|&k| marks.path_core[k] && owned[k]).map(|k| rise[k]).fold(0.0, f32::max);
    rep.max_open_rise = (0..C * C).filter(|&k| marks.kind[k] == layout::OPEN && owned[k] && !walkmask::in_border(k / C, k % C, s.walk.border)).map(|k| rise[k]).fold(0.0, f32::max);
    let (mut hl, mut hh) = (f32::MAX, f32::MIN);
    for k in 0..N * N {
        if in_v[k] {
            hl = hl.min(h[k]);
            hh = hh.max(h[k]);
        }
    }
    rep.height_range = [hl, hh];
    rep.notes.extend(marks.notes);
    rep.total_ms = t_all.elapsed().as_millis() as u64;
    Ok(Output { mcl: out, report: rep, weights: w })
}

/// Bounding rectangle of a report's changed cells grown by `grow` cells (for shading and previews).
pub fn grown_rect(rep: &Report, grow: i32) -> Option<Rect> {
    rep.changed_rect.map(|r| Rect::new((r[0] - grow).max(0), (r[1] - grow).max(0), (r[2] + grow).min(255), (r[3] + grow).min(255)))
}
