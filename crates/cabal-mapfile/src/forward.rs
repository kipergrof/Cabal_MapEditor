//! Forward model: the editor's `.map -> .mcl` export rules for the COPY / invertible parts, used to validate the
//! reverse conversion (never to write shippable `.mcl` files; the stepable raise of Heightmap2 and the D3DX mesh
//! optimiser order are not reproduced).
use crate::companion::*;
use crate::convert::*;
use crate::io::Result;
use crate::map::*;
use cabal_map::dxt::{self, Image};
use cabal_map::mcl::{Mcl, Npc, Placed};

#[derive(Default)]
pub struct ForwardAux<'a> {
    /// Heightmap2 used for the object y rule (`y = PosY - (H2 - H1)`); None = same as the map heights
    pub heights2: Option<&'a [f32]>,
    pub ms: Option<&'a MsFile>,
    pub msr: Option<&'a MsrFile>,
    /// attribute override (`.m`), the editor loads it over the `.map` attribute
    pub m: Option<&'a MFile>,
}

pub struct Forward {
    pub attr: Vec<u32>,
    pub sound_map: Vec<u8>,
    /// tile layers after the optimise step (what the meshes contain), `[x*256+z]`, 0 = no face
    pub mesh1: Vec<u8>,
    pub mesh2: Vec<u8>,
    /// Mesh1 vertex alpha, -1 = no Mesh1 vertex here
    pub mesh1_alpha: Vec<i16>,
    /// vertices that exist in Mesh1/Mesh2 (adjacent to a face)
    pub vert_any: Vec<bool>,
    pub heights: Vec<f32>,
    pub npcs: Vec<Npc>,
    pub stepables: Vec<Placed>,
    pub entities: Vec<Placed>,
    pub n_warps: usize,
    pub mobs: Vec<i32>,
    pub amb_map: Vec<u8>,
    pub amb_sets: Vec<Vec<(Vec<u8>, f32)>>,
    /// merged colour per block: floor(colour * light / 255), `[block][row*256+col]`
    pub colour: Vec<Vec<[u8; 3]>>,
    pub coord_size: Vec<u8>,
    pub stuff_names: Vec<Vec<u8>>,
}

fn clampd(h: &[f32]) -> Vec<f32> {
    h.iter().map(|&v| v.max(-200.0)).collect()
}

pub fn map_to_mcl_sections(map: &MapFile, aux: &ForwardAux) -> Result<Forward> {
    let c = &map.cells[0];
    let n_tex = map.textures.len();
    let heights = clampd(&c.height);
    let attr = aux.m.and_then(|m| m.cells.first()).map(|m| m.attribute.clone()).unwrap_or_else(|| c.attribute.clone());
    let (m1, m2) = optimise_tiles(&c.tile1, &c.tile2, &c.alpha, n_tex);
    let sel = sound_texture(&m1, &m2, &c.alpha);
    let sound_map: Vec<u8> = sel.iter().map(|&t| map.textures.get(t as usize).map_or(0, |t| t.sound_type as u8)).collect();
    let mut mesh1_alpha = vec![-1i16; HEIGHT_N];
    let mut vert_any = vec![false; HEIGHT_N];
    for x in 0..CELL_DIM {
        for z in 0..CELL_DIM {
            let k = x * CELL_DIM + z;
            for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let v = (x + dx) * HEIGHT_DIM + z + dz;
                if m1[k] != 0 {
                    mesh1_alpha[v] = c.alpha[v] as i16;
                    vert_any[v] = true;
                }
                if m2[k] != 0 {
                    vert_any[v] = true;
                }
            }
        }
    }

    let h2 = aux.heights2.unwrap_or(&heights);
    let fstep = |x: i32, z: i32, water: bool| -> f32 {
        if water {
            return 0.0;
        }
        let (px, pz) = ((x as f32).rem_euclid(25600.0), (z as f32).rem_euclid(25600.0));
        height_single(h2, px, pz) - height_single(&heights, px, pz)
    };
    let (mut npcs, mut stepables, mut entities, mut n_warps) = (Vec::new(), Vec::new(), Vec::new(), 0);
    for (i, o) in map.objects.iter().enumerate() {
        let t = map.type_of(i);
        let ty = t.map_or(0, |t| t.types);
        let name = map.stuffs.get(o.stuff_index as usize).cloned().unwrap_or_default();
        let y = o.pos[1] as f32 - fstep(o.pos[0], o.pos[2], is_water_stuff(&name));
        let pos = [o.pos[0] as f32, y, o.pos[2] as f32];
        let rot = quat_from_rot_deg(o.rot);
        let scale = [o.scale[0] as f32 / 100.0, o.scale[1] as f32 / 100.0, o.scale[2] as f32 / 100.0];
        let placed = Placed { pos, rot, scale, stuff: o.stuff_index, flag: None };
        if ty & GT_NPC != 0 {
            let t = t.unwrap();
            npcs.push(Npc { name: o.name.clone(), pos, rot, scale, stuff: o.stuff_index, npc_type: t.npc_type, tag: (t.id & 0xFFFF) as i32, npc_id: (t.id >> 16) as i32 });
        }
        if ty & GT_STEPABLE != 0 {
            stepables.push(placed.clone());
        }
        if ty & GT_WARP != 0 {
            n_warps += 1;
        }
        if ty & (GT_NPC | GT_STEPABLE | GT_WARP) == 0 {
            entities.push(placed);
        }
    }

    let colour: Vec<Vec<[u8; 3]>> = (0..64)
        .map(|b| {
            let (cm, lm) = (&c.colormap[b * BLOCK_N..(b + 1) * BLOCK_N], &c.lightmap[b * BLOCK_N..(b + 1) * BLOCK_N]);
            cm.iter()
                .zip(lm)
                .map(|(&c, &l)| {
                    let ch = |s: u32| (((c >> s) & 0xFF) * ((l >> s) & 0xFF) / 255) as u8;
                    [ch(16), ch(8), ch(0)]
                })
                .collect()
        })
        .collect();

    Ok(Forward {
        attr,
        sound_map,
        mesh1: m1,
        mesh2: m2,
        mesh1_alpha,
        vert_any,
        heights,
        npcs,
        stepables,
        entities,
        n_warps,
        mobs: aux.msr.map(|m| m.mobs.iter().map(|g| g.code).collect()).unwrap_or_default(),
        amb_map: aux.ms.and_then(|m| m.amb_maps.first().cloned()).unwrap_or_else(|| vec![0; CELLS_SIZE]),
        amb_sets: aux.ms.map(|m| m.sets.iter().map(|s| s.sounds.clone()).collect()).unwrap_or_default(),
        colour,
        coord_size: map.textures.iter().map(|t| t.coord_size).collect(),
        stuff_names: map.stuffs.clone(),
    })
}

/// Terrain meshes of the forward model, generated by `cabal_map::terrain_mesh` (the vertex/face order of the original
/// pipeline is not reproduced, see there). Heights are Heightmap1, i.e. the mesh Y of the shipped files.
pub fn terrain_blocks(fwd: &Forward, index: (i32, i32)) -> Vec<cabal_map::mcl::TerrainBlock> {
    let layers = cabal_map::terrain_mesh::TerrainLayers {
        tile1: fwd.mesh1.clone(),
        tile2: fwd.mesh2.clone(),
        alpha: fwd.mesh1_alpha.iter().map(|&a| a.max(0) as u8).collect(),
        coord_size: fwd.coord_size.clone(),
    };
    cabal_map::terrain_mesh::build_blocks(&layers, &fwd.heights, index)
}

#[derive(Clone, Debug)]
pub struct Metric {
    pub name: String,
    pub ok: u64,
    pub total: u64,
    pub note: String,
}
impl Metric {
    pub fn perfect(&self) -> bool {
        self.ok == self.total
    }
}

#[derive(Clone, Debug, Default)]
pub struct Comparison {
    pub metrics: Vec<Metric>,
}
impl Comparison {
    fn add(&mut self, name: &str, ok: u64, total: u64, note: impl Into<String>) {
        self.metrics.push(Metric { name: name.into(), ok, total, note: note.into() });
    }
    pub fn get(&self, name: &str) -> Option<&Metric> {
        self.metrics.iter().find(|m| m.name == name)
    }
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for m in &self.metrics {
            let pct = if m.total == 0 { 100.0 } else { m.ok as f64 * 100.0 / m.total as f64 };
            s += &format!("{:<34} {:>9}/{:<9} {:>7.3}%  {}\n", m.name, m.ok, m.total, pct, m.note);
        }
        s
    }
}

fn names_eq(mcl: &Mcl, mi: i32, fwd: &[Vec<u8>], fi: i32) -> bool {
    let a = mcl.stuffs.get(mi as usize).map(|s| s.name.to_ascii_lowercase());
    let b = fwd.get(fi as usize).map(|s| s.to_ascii_lowercase());
    a.is_some() && a == b
}

fn qdiff(a: [f32; 4], b: [f32; 4]) -> f32 {
    let d: f32 = (0..4).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max);
    let n: f32 = (0..4).map(|i| (a[i] + b[i]).abs()).fold(0.0, f32::max);
    d.min(n)
}

/// Pair up records of one class: records are keyed by (stuff name, x, z); returns (matched pairs, unmatched in a, unmatched in b).
fn pair_placed<'a>(a: &'a [Placed], an: &dyn Fn(&Placed) -> Vec<u8>, b: &'a [Placed], bn: &dyn Fn(&Placed) -> Vec<u8>) -> (Vec<(&'a Placed, &'a Placed)>, usize, usize) {
    let mut used = vec![false; b.len()];
    let mut pairs = Vec::new();
    let mut unmatched_a = 0;
    for x in a {
        let nm = an(x).to_ascii_lowercase();
        let hit = b.iter().enumerate().position(|(i, y)| !used[i] && (x.pos[0] - y.pos[0]).abs() < 0.6 && (x.pos[2] - y.pos[2]).abs() < 0.6 && bn(y).to_ascii_lowercase() == nm);
        match hit {
            Some(i) => {
                used[i] = true;
                pairs.push((x, &b[i]));
            }
            None => unmatched_a += 1,
        }
    }
    (pairs, unmatched_a, used.iter().filter(|&&u| !u).count())
}

/// Compare the forward model of a converted `.map` against the original `.mcl` sections.
pub fn compare_with_mcl(fwd: &Forward, mcl: &Mcl) -> Comparison {
    let mut c = Comparison::default();
    let ex = extract_terrain(mcl);
    let eq = |a: &[u32], b: &[u32]| a.iter().zip(b).filter(|(x, y)| x == y).count() as u64;
    c.add("attributes", eq(&fwd.attr, &mcl.attr), CELLS_SIZE as u64, "");
    let snd = fwd.sound_map.iter().zip(&mcl.sound_map).filter(|(a, b)| a == b).count();
    c.add("sound map", snd as u64, CELLS_SIZE as u64, "");
    let f1 = fwd.mesh1.iter().zip(&ex.t1).filter(|(a, b)| a == b).count();
    let f2 = fwd.mesh2.iter().zip(&ex.t2).filter(|(a, b)| a == b).count();
    c.add("Mesh1 cell textures", f1 as u64, CELLS_SIZE as u64, format!("{} cells with a face", ex.t1.iter().filter(|&&v| v != 0).count()));
    c.add("Mesh2 cell textures", f2 as u64, CELLS_SIZE as u64, format!("{} cells with a face", ex.t2.iter().filter(|&&v| v != 0).count()));
    let (mut a_ok, mut a_tot) = (0u64, 0u64);
    for (k, &a) in ex.alpha.iter().enumerate() {
        if a >= 0 {
            a_tot += 1;
            a_ok += (fwd.mesh1_alpha[k] == a) as u64;
        }
    }
    c.add("Mesh1 vertex alpha", a_ok, a_tot, "diffuse byte of every Mesh1 vertex");
    let vset = ex.height_y.iter().zip(&fwd.vert_any).filter(|(y, _)| !y.is_nan()).count() as u64;
    let vok = ex.height_y.iter().zip(&fwd.vert_any).filter(|(y, a)| !y.is_nan() && **a).count() as u64;
    c.add("mesh vertex set", vok, vset, "vertices the forward model creates vs .mcl");
    let (mut yok, mut ytot) = (0u64, 0u64);
    for (k, &y) in ex.height_y.iter().enumerate() {
        if !y.is_nan() {
            ytot += 1;
            yok += (y == fwd.heights[k]) as u64;
        }
    }
    c.add("mesh vertex Y == Heightmap1", yok, ytot, "");
    let h2_ge = mcl.height.iter().zip(&fwd.heights).filter(|(a, b)| a >= b).count();
    let h2_eq = mcl.height.iter().zip(&fwd.heights).filter(|(a, b)| a == b).count();
    c.add("Heightmap2 >= Heightmap1", h2_ge as u64, HEIGHT_N as u64, format!("{} identical, rest = stepable footprints", h2_eq));
    let (mut cs_ok, mut cs_tot) = (0u64, 0u64);
    for (t, v) in ex.cs_votes.iter().enumerate().take(fwd.coord_size.len()) {
        if v[0] + v[1] > 0 {
            cs_tot += 1;
            cs_ok += (fwd.coord_size[t] == if v[0] >= v[1] { 1 } else { 2 }) as u64;
        }
    }
    c.add("texture CoordSize vs UV", cs_ok, cs_tot, "");

    // objects
    c.add("NPC count", fwd.npcs.len() as u64, mcl.npcs.len() as u64, "(dropped special shop NPC shows as the difference)");
    let fnpc: Vec<Placed> = fwd.npcs.iter().map(|n| Placed { pos: n.pos, rot: n.rot, scale: n.scale, stuff: n.stuff, flag: None }).collect();
    let mnpc: Vec<Placed> = mcl.npcs.iter().map(|n| Placed { pos: n.pos, rot: n.rot, scale: n.scale, stuff: n.stuff, flag: None }).collect();
    let fname = |p: &Placed| fwd.stuff_names.get(p.stuff as usize).cloned().unwrap_or_default();
    let mname = |p: &Placed| mcl.stuffs.get(p.stuff as usize).map(|s| s.name.clone()).unwrap_or_default();
    for (label, a, b) in [("NPC", &fnpc, &mnpc), ("stepable", &fwd.stepables, &mcl.stepables), ("entity", &fwd.entities, &mcl.entities)] {
        let (pairs, ua, ub) = pair_placed(a, &fname, b, &mname);
        let n = pairs.len() as u64;
        let (mut dy, mut dq, mut ds) = (0f32, 0f32, 0f32);
        let (mut y_ok, mut q_ok, mut s_ok) = (0u64, 0u64, 0u64);
        for (x, y) in &pairs {
            let e = (x.pos[1] - y.pos[1]).abs();
            dy = dy.max(e);
            y_ok += (e < 0.01) as u64;
            let q = qdiff(x.rot, y.rot);
            dq = dq.max(q);
            q_ok += (q < 1e-3) as u64;
            let s = (0..3).map(|i| (x.scale[i] - y.scale[i]).abs()).fold(0.0, f32::max);
            ds = ds.max(s);
            s_ok += (s < 1e-3) as u64;
        }
        c.add(&format!("{label} records paired"), n, a.len().max(b.len()) as u64, format!("unmatched: converted {ua}, original {ub}"));
        c.add(&format!("{label} y"), y_ok, n, format!("max dev {dy:.4}"));
        c.add(&format!("{label} rotation (+-q)"), q_ok, n, format!("max dev {dq:.5}"));
        c.add(&format!("{label} scale"), s_ok, n, format!("max dev {ds:.5}"));
    }
    let id_ok = fwd.npcs.iter().filter(|n| mcl.npcs.iter().any(|m| m.npc_id == n.npc_id && m.tag == n.tag && m.npc_type == n.npc_type && m.name == n.name)).count();
    c.add("NPC type/id/tag/name", id_ok as u64, fwd.npcs.len() as u64, "present in the original");
    c.add("warp objects", fwd.n_warps as u64, mcl.warps.len() as u64, "");
    let stuff_names_ok = fwd.stuff_names.iter().filter(|n| mcl.stuffs.iter().any(|s| s.name.eq_ignore_ascii_case(n))).count();
    c.add("stuff names", stuff_names_ok as u64, fwd.stuff_names.len() as u64, format!("original has {}", mcl.stuffs.len()));
    let _ = names_eq;

    // companions
    c.add("mob codes", (fwd.mobs == mcl.mobs) as u64, 1, format!("{} vs {}", fwd.mobs.len(), mcl.mobs.len()));
    let amb = fwd.amb_map.iter().zip(&mcl.ambience_map).filter(|(a, b)| a == b).count();
    c.add("ambience map", amb as u64, CELLS_SIZE as u64, "");
    c.add("ambience sets", (fwd.amb_sets == mcl.ambience_sets) as u64, 1, format!("{} vs {}", fwd.amb_sets.len(), mcl.ambience_sets.len()));

    // colour
    let (mut sum, mut n) = (0u64, 0u64);
    let (mut sum_dxt, mut n_dxt) = (0u64, 0u64);
    for b in 0..64 {
        let Ok(dec) = dxt::decode_dxt1(&mcl.color_maps[b]) else { continue };
        let mut img = Image::new(256, 256);
        for (k, px) in fwd.colour[b].iter().enumerate() {
            img.set(k % 256, k / 256, *px);
        }
        for (a, b2) in img.rgb.iter().zip(&dec.rgb) {
            sum += (*a as i32 - *b2 as i32).unsigned_abs() as u64;
            n += 1;
        }
        // DXT1 noise floor: re-encode our merged image and compare the decode with the original decode
        let enc = dxt::encode_dxt1(&img, &mcl.color_maps[b]);
        if let Ok(rt) = dxt::decode_dxt1(&enc) {
            for (a, b2) in rt.rgb.iter().zip(&dec.rgb) {
                sum_dxt += (*a as i32 - *b2 as i32).unsigned_abs() as u64;
                n_dxt += 1;
            }
        }
    }
    let mae = sum as f64 / n.max(1) as f64;
    let mae_dxt = sum_dxt as f64 / n_dxt.max(1) as f64;
    c.add("colour merge MAE (0-255)", (mae < 6.0) as u64, 1, format!("merged vs decoded DXT1 {mae:.3}; after our DXT1 re-encode {mae_dxt:.3}"));
    c
}

/// Compare a converted `.map` against the real editor `.map` of the same world (the true pairs).
pub fn compare_with_map(conv: &MapFile, real: &MapFile) -> Comparison {
    let mut c = Comparison::default();
    let (a, b) = (&conv.cells[0], &real.cells[0]);
    let rh = clampd(&b.height);
    let h_eq = a.height.iter().zip(&rh).filter(|(x, y)| x == y).count();
    c.add("heights (vs real Heightmap1)", h_eq as u64, HEIGHT_N as u64, "grid points without any mesh vertex fall back to Heightmap2");
    let eqv = |x: &[u8], y: &[u8]| x.iter().zip(y).filter(|(p, q)| p == q).count() as u64;
    c.add("attributes", a.attribute.iter().zip(&b.attribute).filter(|(x, y)| x == y).count() as u64, CELLS_SIZE as u64, "");
    c.add("tile1 raw", eqv(&a.tile1, &b.tile1), CELLS_SIZE as u64, "pre-optimise values of the real map");
    c.add("tile2 raw", eqv(&a.tile2, &b.tile2), CELLS_SIZE as u64, "");
    let (ra1, ra2) = optimise_tiles(&b.tile1, &b.tile2, &b.alpha, real.textures.len());
    let (ca1, ca2) = optimise_tiles(&a.tile1, &a.tile2, &a.alpha, conv.textures.len());
    c.add("tile1 after optimise", eqv(&ca1, &ra1), CELLS_SIZE as u64, "what the meshes contain");
    c.add("tile2 after optimise", eqv(&ca2, &ra2), CELLS_SIZE as u64, "");
    // texture ids must agree for this to be meaningful (same table order)
    let (mut al_ok, mut al_tot) = (0u64, 0u64);
    let mut al_all = 0u64;
    for x in 0..CELL_DIM {
        for z in 0..CELL_DIM {
            if ra1[x * CELL_DIM + z] != 0 {
                for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let v = (x + dx) * HEIGHT_DIM + z + dz;
                    al_tot += 1;
                    al_ok += (a.alpha[v] == b.alpha[v]) as u64;
                }
            }
        }
    }
    for v in 0..HEIGHT_N {
        al_all += (a.alpha[v] == b.alpha[v]) as u64;
    }
    c.add("alpha at Mesh1 vertices", al_ok, al_tot, "corner-of-tile1-cell counts (vertex counted per cell)");
    c.add("alpha all vertices", al_all, HEIGHT_N as u64, "vertices without Mesh1 are unknown -> 0");
    let n = conv.textures.len().min(real.textures.len());
    let nm = (0..n).filter(|&i| conv.textures[i].filename.eq_ignore_ascii_case(&real.textures[i].filename)).count();
    c.add("texture file names", nm as u64, real.textures.len() as u64, format!("{} vs {} entries", conv.textures.len(), real.textures.len()));
    let cs = (0..n).filter(|&i| conv.textures[i].coord_size == real.textures[i].coord_size).count();
    c.add("texture CoordSize", cs as u64, n as u64, "");
    let st = (0..n).filter(|&i| (conv.textures[i].sound_type & 0xFF) == (real.textures[i].sound_type & 0xFF)).count();
    c.add("texture SoundType (low byte)", st as u64, n as u64, "entry 0 of the real map is uninitialised stack garbage");

    // objects: pair by stuff name + x/z
    let name_of = |m: &MapFile, o: &GameObject| m.stuffs.get(o.stuff_index as usize).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
    let mut used = vec![false; conv.objects.len()];
    let (mut paired, mut pos_ok, mut rot_ok, mut scale_ok, mut type_ok) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let (mut dy_max, mut miss, mut rot_exact) = (0i32, 0u64, 0u64);
    for (ri, ro) in real.objects.iter().enumerate() {
        let rn = name_of(real, ro);
        let hit = conv.objects.iter().enumerate().position(|(i, o)| !used[i] && o.pos[0] == ro.pos[0] && o.pos[2] == ro.pos[2] && name_of(conv, o) == rn);
        let Some(ci) = hit else {
            miss += 1;
            continue;
        };
        used[ci] = true;
        paired += 1;
        let o = &conv.objects[ci];
        let dy = (o.pos[1] - ro.pos[1]).abs();
        dy_max = dy_max.max(dy);
        pos_ok += (dy <= 1) as u64;
        let q = qdiff(quat_from_rot_deg(o.rot), quat_from_rot_deg(ro.rot));
        rot_ok += (q < 1e-3) as u64;
        rot_exact += (o.rot == ro.rot) as u64;
        scale_ok += (o.scale == ro.scale) as u64;
        let (tr, tc) = (real.type_of(ri), conv.type_of(ci));
        type_ok += (tr.map(|t| (t.types & 0xFF, t.npc_type, t.id)) == tc.map(|t| (t.types & 0xFF, t.npc_type, t.id)) || (tr.is_none() && tc.is_none())) as u64;
    }
    c.add("objects paired (name+x/z)", paired, real.objects.len() as u64, format!("{miss} real objects without a partner; converted has {}", conv.objects.len()));
    c.add("object y within 1", pos_ok, paired, format!("max dev {dy_max}"));
    c.add("object rotation (same quaternion)", rot_ok, paired, "ints may differ by 360 multiples");
    c.add("object rotation ints identical", rot_exact, paired, "differences are 360-degree multiples (the .mcl keeps only the quaternion)");
    c.add("object scale", scale_ok, paired, "");
    c.add("object type/npc id", type_ok, paired, "");

    // colour: converted colour map vs real colour*light
    let (mut s, mut cnt) = (0u64, 0u64);
    for k in 0..64 * BLOCK_N {
        let (cc, rc, rl) = (a.colormap[k], b.colormap[k], b.lightmap[k]);
        for sh in [16u32, 8, 0] {
            let want = ((rc >> sh) & 0xFF) * ((rl >> sh) & 0xFF) / 255;
            s += (((cc >> sh) & 0xFF) as i64 - want as i64).unsigned_abs();
            cnt += 1;
        }
    }
    let mae = s as f64 / cnt as f64;
    c.add("colour map vs real colour*light MAE", (mae < 6.0) as u64, 1, format!("{mae:.3} (0-255)"));
    c
}
