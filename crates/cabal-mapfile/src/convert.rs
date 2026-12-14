//! `.mcl -> .map` reverse conversion. Rules and evidence: `docs/map-format.md` sections 4 and 7.
use crate::companion::*;
use crate::io::{Error, Reader, Result};
use crate::map::*;
use crate::texture::*;
use cabal_map::dxt::{self, Image};
use cabal_map::mcl::{self, Mcl, Npc, Placed};
use std::collections::BTreeMap;

pub const CELLS: usize = CELL_DIM;

/// Where the editor ground heights (`Heightmap`) come from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HeightSource {
    /// Terrain mesh vertex Y where a vertex exists (the exporter writes Heightmap1 there, verified 100% on the true pairs),
    /// `Heightmap2` for grid points no mesh touches. Undoes the stepable raise, so the object y inverse is exact.
    Mesh,
    /// `Heightmap2` everywhere (stepable raise stays baked into the ground).
    Heightmap2,
}

pub struct Options<'a> {
    /// world number, used for the `w<NN>_` prefix of new texture files
    pub world: u32,
    pub textures: Option<&'a TextureLibrary>,
    pub samples: Option<&'a SampleLookup>,
    /// keep the runtime-only "special shop" NPC (id 50, `Character\wRMS.ebm`) the client files carry
    pub keep_runtime_npc: bool,
    pub heights: HeightSource,
    /// accept a content match when err <= noise * factor + 1 (noise = DXT1 round-trip error of the source), capped at 8
    pub match_threshold: f64,
}

impl<'a> Options<'a> {
    pub fn new(world: u32) -> Self {
        Options { world, textures: None, samples: None, keep_runtime_npc: false, heights: HeightSource::Mesh, match_threshold: 1.6 }
    }
}

#[derive(Clone, Debug)]
pub struct NewTexture {
    /// path relative to `Data\MapTexture`
    pub rel: String,
    /// 24-bit BMP
    pub bmp: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct TexReport {
    pub index: usize,
    pub name: String,
    /// "null" | "matched" | "new" | "missing"
    pub how: &'static str,
    pub score: f64,
    pub second_best: f64,
    pub noise: f64,
    pub duplicates: Vec<String>,
    pub coord_size: u8,
    pub coord_src: &'static str,
    pub sound_type: i32,
    pub sound_src: &'static str,
    pub cells: u32,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub notes: Vec<String>,
    pub warnings: Vec<String>,
    pub textures: Vec<TexReport>,
}

impl Report {
    fn warn(&mut self, s: impl Into<String>) {
        self.warnings.push(s.into());
    }
    fn note(&mut self, s: impl Into<String>) {
        self.notes.push(s.into());
    }
    pub fn to_text(&self) -> String {
        let mut s = String::from("== notes ==\n");
        for n in &self.notes {
            s += &format!("{n}\n");
        }
        s += &format!("\n== warnings ({}) ==\n", self.warnings.len());
        for n in &self.warnings {
            s += &format!("{n}\n");
        }
        s += "\n== textures ==\n";
        for t in &self.textures {
            s += &format!(
                "#{:<3} {:<8} {:<40} err {:>5.2} (2nd {:>6.2}, noise {:>4.2}) coord {} [{}] sound {} [{}] cells {}{}\n",
                t.index,
                t.how,
                t.name,
                t.score,
                t.second_best,
                t.noise,
                t.coord_size,
                t.coord_src,
                t.sound_type,
                t.sound_src,
                t.cells,
                if t.duplicates.is_empty() { String::new() } else { format!(" dup: {}", t.duplicates.join(", ")) }
            );
        }
        s
    }
}

pub struct Conversion {
    pub map: MapFile,
    pub m: MFile,
    pub ms: MsFile,
    pub msr: MsrFile,
    pub new_textures: Vec<NewTexture>,
    pub report: Report,
}

// ---------------------------------------------------------------------------------------------------------------------
// terrain extraction (shared with the validation code)

/// Tile layers and vertex data read back from the `.mcl` terrain meshes.
pub struct Extracted {
    /// cell texture per mesh layer, 0 = no face, index `[x*256+z]`
    pub t1: Vec<u8>,
    pub t2: Vec<u8>,
    /// Mesh1 vertex diffuse byte, -1 = vertex not in Mesh1, index `[x*257+z]`
    pub alpha: Vec<i16>,
    /// mesh vertex Y (Heightmap1), NaN = no vertex, index `[x*257+z]`
    pub height_y: Vec<f32>,
    /// per texture id: faces seen with CoordSize 1 / 2 UVs
    pub cs_votes: Vec<[u32; 2]>,
    pub problems: Vec<String>,
}

fn grid_of(p: [f32; 3], ix: i32, iz: i32) -> Option<(i32, i32)> {
    let (fx, fz) = (p[0] / 100.0, p[2] / 100.0);
    if (fx - fx.round()).abs() > 1e-3 || (fz - fz.round()).abs() > 1e-3 {
        return None;
    }
    Some((fx.round() as i32 - ix * 256, fz.round() as i32 - iz * 256))
}

fn uv_of(m: &mcl::Mesh, v: usize) -> [f32; 2] {
    let o = v * m.stride() + if m.pct { 16 } else { 12 };
    [mcl::f32_at(&m.verts, o), mcl::f32_at(&m.verts, o + 4)]
}

pub fn extract_terrain(mcl: &Mcl) -> Extracted {
    let n_tex = mcl.textures.len().max(1);
    let mut e = Extracted {
        t1: vec![0; CELLS_SIZE],
        t2: vec![0; CELLS_SIZE],
        alpha: vec![-1; HEIGHT_N],
        height_y: vec![f32::NAN; HEIGHT_N],
        cs_votes: vec![[0; 2]; n_tex.max(256)],
        problems: Vec::new(),
    };
    let (mut bad_face, mut conflicts, mut alpha_conf, mut h_conf, mut odd_alpha) = (0, 0, 0, 0, 0);
    for (b, blk) in mcl.blocks.iter().enumerate() {
        let (bi, bj) = ((b / 8) as i32, (b % 8) as i32);
        for (layer, m) in [(1, &blk.mesh1), (2, &blk.mesh2)] {
            if !m.exists() {
                continue;
            }
            let nv = m.num_verts();
            let grid: Vec<Option<(i32, i32)>> = (0..nv).map(|v| grid_of(m.vert_pos(v), mcl.index_x, mcl.index_z)).collect();
            for v in 0..nv {
                let (Some((gx, gz)), y) = (grid[v], m.vert_pos(v)[1]) else { continue };
                if !(0..257).contains(&gx) || !(0..257).contains(&gz) {
                    continue;
                }
                let k = gx as usize * HEIGHT_DIM + gz as usize;
                if !e.height_y[k].is_nan() && e.height_y[k] != y {
                    h_conf += 1;
                }
                e.height_y[k] = y;
                if layer == 1 {
                    let d = &m.verts[v * m.stride() + 12..v * m.stride() + 16];
                    if !(d[0] == d[1] && d[1] == d[2] && d[2] == d[3]) {
                        odd_alpha += 1;
                    }
                    let a = d[0] as i16;
                    if e.alpha[k] >= 0 && e.alpha[k] != a {
                        alpha_conf += 1;
                    }
                    e.alpha[k] = a;
                }
            }
            for f in 0..m.num_faces() {
                let idx = [m.indices[f * 3] as usize, m.indices[f * 3 + 1] as usize, m.indices[f * 3 + 2] as usize];
                let g: Vec<(i32, i32)> = idx.iter().filter_map(|&i| grid.get(i).copied().flatten()).collect();
                if g.len() != 3 {
                    bad_face += 1;
                    continue;
                }
                let (x0, z0) = (g.iter().map(|p| p.0).min().unwrap(), g.iter().map(|p| p.1).min().unwrap());
                let (x1, z1) = (g.iter().map(|p| p.0).max().unwrap(), g.iter().map(|p| p.1).max().unwrap());
                if x1 - x0 != 1 || z1 - z0 != 1 || x0 < 0 || z0 < 0 || x0 > 255 || z0 > 255 {
                    bad_face += 1;
                    continue;
                }
                let tex = m.face_attr[f];
                let tex8 = if tex > 255 { bad_face += 1; continue } else { tex as u8 };
                let cell = x0 as usize * CELL_DIM + z0 as usize;
                let tgt = if layer == 1 { &mut e.t1 } else { &mut e.t2 };
                if tgt[cell] != 0 && tgt[cell] != tex8 {
                    conflicts += 1;
                }
                tgt[cell] = tex8;
                // UV set: CoordSize 1 = (x, 32-y), 2 = (x/2, 32-y/2+0.5); local coordinates inside the 32x32 block
                let (lx, lz) = ((g[0].0 - bi * 32) as f32, (g[0].1 - bj * 32) as f32);
                let uv = uv_of(m, idx[0]);
                let _ = lx;
                if (uv[1] - (32.0 - lz)).abs() < 2e-3 {
                    e.cs_votes[tex as usize][0] += 1;
                } else if (uv[1] - (32.5 - lz / 2.0)).abs() < 2e-3 {
                    e.cs_votes[tex as usize][1] += 1;
                }
            }
        }
    }
    for (n, what) in [
        (bad_face, "faces that are not a grid cell triangle"),
        (conflicts, "cells with conflicting face textures"),
        (alpha_conf, "vertices with conflicting Mesh1 diffuse"),
        (h_conf, "vertices with conflicting Y"),
        (odd_alpha, "Mesh1 vertices whose diffuse bytes differ (alpha = byte 0 used)"),
    ] {
        if n > 0 {
            e.problems.push(format!("{n} {what}"));
        }
    }
    e
}

/// The editor's "optimise" step of `ExportTerrainMesh`: returns the tiles that end up in the meshes.
pub fn optimise_tiles(t1: &[u8], t2: &[u8], alpha: &[u8], n_tex: usize) -> (Vec<u8>, Vec<u8>) {
    let (mut c1, mut c2) = (t1.to_vec(), t2.to_vec());
    for x in 0..CELL_DIM {
        for z in 0..CELL_DIM {
            let k = x * CELL_DIM + z;
            let a = [alpha[x * HEIGHT_DIM + z], alpha[(x + 1) * HEIGHT_DIM + z], alpha[x * HEIGHT_DIM + z + 1], alpha[(x + 1) * HEIGHT_DIM + z + 1]];
            if c1[k] == c2[k] {
                c1[k] = 0;
            }
            if c1[k] != 0 && c2[k] != 0 && a.iter().all(|&v| v < 10) {
                c2[k] = c1[k];
                c1[k] = 0;
            }
            if c1[k] != 0 && a.iter().all(|&v| v > 245) {
                c1[k] = 0;
            }
            if c2[k] == 0 && c1[k] != 0 {
                c2[k] = c1[k];
                c1[k] = 0;
            }
            if c1[k] as usize >= n_tex {
                c1[k] = 0;
            }
            if c2[k] as usize >= n_tex {
                c2[k] = 0;
            }
        }
    }
    (c1, c2)
}

/// Texture whose SoundType lands in the sound map for each cell.
pub fn sound_texture(c1: &[u8], c2: &[u8], alpha: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; CELLS_SIZE];
    for x in 0..CELL_DIM {
        for z in 0..CELL_DIM {
            let k = x * CELL_DIM + z;
            let s = alpha[x * HEIGHT_DIM + z] as u32 + alpha[(x + 1) * HEIGHT_DIM + z] as u32 + alpha[x * HEIGHT_DIM + z + 1] as u32 + alpha[(x + 1) * HEIGHT_DIM + z + 1] as u32;
            out[k] = if c1[k] == 0 || s > 512 { c2[k] } else { c1[k] };
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------------
// geometry helpers shared with the forward model

/// Editor `GetHeightSingle` / `GetMclHeight` triangulation on a 257x257 grid; 0 outside the cell.
pub fn height_single(h: &[f32], x: f32, z: f32) -> f32 {
    let (fx, fz) = (x / 100.0, z / 100.0);
    let (ix, iz) = (fx.floor(), fz.floor());
    if ix < 0.0 || iz < 0.0 || ix > 255.0 || iz > 255.0 {
        return 0.0;
    }
    let (ix, iz) = (ix as usize, iz as usize);
    let (h1, h2, h3, h4) = (h[ix * 257 + iz], h[(ix + 1) * 257 + iz], h[ix * 257 + iz + 1], h[(ix + 1) * 257 + iz + 1]);
    let (fx, fz) = (fx - fx.floor(), fz - fz.floor());
    if fx > fz {
        h2 + (1.0 - fx) * (h1 - h2) + fz * (h4 - h2)
    } else {
        h3 + fx * (h4 - h3) + (1.0 - fz) * (h1 - h3)
    }
}

pub fn is_water_stuff(name: &[u8]) -> bool {
    let n = String::from_utf8_lossy(name).to_ascii_lowercase();
    n.ends_with(".ewt") || n.ends_with(".gls")
}

/// `D3DXQuaternionRotationYawPitchRoll(yaw=rot[1], pitch=rot[0], roll=rot[2])`, degrees in, (x, y, z, w) out.
pub fn quat_from_rot_deg(rot: [i32; 3]) -> [f32; 4] {
    let (p, y, r) = (rot[0] as f64 / 180.0 * std::f64::consts::PI, rot[1] as f64 / 180.0 * std::f64::consts::PI, rot[2] as f64 / 180.0 * std::f64::consts::PI);
    let (sy, cy, sp, cp, sr, cr) = ((y / 2.0).sin(), (y / 2.0).cos(), (p / 2.0).sin(), (p / 2.0).cos(), (r / 2.0).sin(), (r / 2.0).cos());
    [
        (sy * cp * sr + cy * sp * cr) as f32,
        (sy * cp * cr - cy * sp * sr) as f32,
        (cy * cp * sr - sy * sp * cr) as f32,
        (cy * cp * cr + sy * sp * sr) as f32,
    ]
}

/// Inverse of `quat_from_rot_deg`: rotation as (rotX = pitch, rotY = yaw, rotZ = roll) integer degrees, picking the 360 deg
/// branch whose quaternion keeps the sign of `q`.
pub fn rot_deg_from_quat(q: [f32; 4]) -> [i32; 3] {
    let n = (q.iter().map(|v| (*v as f64).powi(2)).sum::<f64>()).sqrt().max(1e-12);
    let (x, y, z, w) = (q[0] as f64 / n, q[1] as f64 / n, q[2] as f64 / n, q[3] as f64 / n);
    let r12 = 2.0 * (y * z - w * x);
    let pitch = (-r12).clamp(-1.0, 1.0).asin();
    let (yaw, roll) = if pitch.cos().abs() > 1e-6 {
        ((2.0 * (x * z + w * y)).atan2(1.0 - 2.0 * (x * x + y * y)), (2.0 * (x * y + w * z)).atan2(1.0 - 2.0 * (x * x + z * z)))
    } else {
        ((-2.0 * (x * z - w * y)).atan2(1.0 - 2.0 * (y * y + z * z)), 0.0)
    };
    let deg = |v: f64| (v * 180.0 / std::f64::consts::PI).round() as i32;
    let mut rot = [deg(pitch), deg(yaw), deg(roll)];
    let q2 = quat_from_rot_deg(rot);
    let dot: f32 = (0..4).map(|i| q2[i] * q[i]).sum();
    if dot < 0.0 {
        rot[1] += 360; // yaw + 360 flips the quaternion sign
    }
    rot
}

fn lib_name(o: &Options, i: usize) -> String {
    o.textures.map(|l| l.sources[i].rel.clone()).unwrap_or_default()
}

fn stuff_stem(name: &[u8]) -> String {
    let s = String::from_utf8_lossy(name).replace('\\', "/");
    let f = s.rsplit('/').next().unwrap_or("").to_string();
    f.rsplit_once('.').map(|x| x.0.to_string()).unwrap_or(f)
}

fn light_from_bytes(b: &[u8]) -> Result<Light> {
    Light::read(&mut Reader::new(b))
}

fn rgb_to_x8r8g8b8(c: [u8; 3]) -> u32 {
    0xFF00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32
}

fn same_placed(a: &Placed, n: &Npc) -> bool {
    a.pos == n.pos && a.rot == n.rot && a.scale == n.scale && a.stuff == n.stuff
}

// ---------------------------------------------------------------------------------------------------------------------

pub fn mcl_to_map(mcl: &Mcl, opts: &Options) -> Result<Conversion> {
    let mut rep = Report::default();
    if mcl.terrain_count != 1 {
        return Err(Error::Invalid(format!("terrain count {} (only 1 supported)", mcl.terrain_count)));
    }
    rep.note(format!("source .mcl version {:#x}, {} textures, {} stuffs, index ({},{})", mcl.header.version, mcl.textures.len(), mcl.stuffs.len(), mcl.index_x, mcl.index_z));
    if let Some(f) = mcl.header.env_flag {
        rep.note(format!("0x3EE env flag {f:#x} has no .map field and is dropped"));
    }

    // --- terrain: tiles, alpha, heights --------------------------------------------------------------------------------
    let ex = extract_terrain(mcl);
    for p in &ex.problems {
        rep.warn(format!("terrain meshes: {p}"));
    }
    let n_tex = mcl.textures.len();
    let alpha: Vec<u8> = ex.alpha.iter().map(|&a| if a < 0 { 0 } else { a as u8 }).collect();
    let unknown_alpha = ex.alpha.iter().filter(|&&a| a < 0).count();
    rep.note(format!("tile1 cells {}, tile2 cells {}, Mesh1 alpha known at {} of {} vertices, others set to 0", ex.t1.iter().filter(|&&v| v != 0).count(), ex.t2.iter().filter(|&&v| v != 0).count(), HEIGHT_N - unknown_alpha, HEIGHT_N));

    let mut height = mcl.height.clone();
    let mut from_mesh = 0usize;
    if opts.heights == HeightSource::Mesh {
        for (k, &y) in ex.height_y.iter().enumerate() {
            if !y.is_nan() {
                if height[k] != y {
                    from_mesh += 1;
                }
                height[k] = y;
            }
        }
        let known = ex.height_y.iter().filter(|y| !y.is_nan()).count();
        rep.note(format!("heights: Heightmap1 from mesh vertex Y at {known} of {HEIGHT_N} grid points ({from_mesh} lower than Heightmap2 = stepable raise undone), Heightmap2 elsewhere"));
    } else {
        rep.note("heights: Heightmap2 everywhere");
    }

    // --- sound map votes -> texture SoundType ------------------------------------------------------------------------
    let (c1, c2) = optimise_tiles(&ex.t1, &ex.t2, &alpha, n_tex);
    let sel = sound_texture(&c1, &c2, &alpha);
    let mut votes: Vec<BTreeMap<u8, u32>> = vec![BTreeMap::new(); n_tex.max(1)];
    for k in 0..CELLS_SIZE {
        if (sel[k] as usize) < votes.len() {
            *votes[sel[k] as usize].entry(mcl.sound_map[k]).or_insert(0) += 1;
        }
    }

    // --- texture table ------------------------------------------------------------------------------------------------
    let mut textures = Vec::new();
    let mut new_textures = Vec::new();
    for (i, blob) in mcl.textures.iter().enumerate() {
        let cells = votes.get(i).map_or(0, |v| v.values().sum());
        let vote = votes.get(i).and_then(|v| v.iter().max_by_key(|(_, &n)| n).map(|(&s, _)| s));
        let mut tr = TexReport { index: i, cells, how: "null", ..Default::default() };
        let (filename, mut sample) = if i == 0 {
            (b"NULL".to_vec(), None)
        } else if blob.is_empty() {
            let name = format!("w{:02}_{:02}.bmp", opts.world, i);
            let img = Image { w: 4, h: 4, rgb: vec![128; 48] };
            new_textures.push(NewTexture { rel: name.clone(), bmp: bmp_bytes(&img) });
            rep.warn(format!("texture {i}: empty in the .mcl (source image was missing at export), 4x4 grey placeholder {name}"));
            tr.how = "missing";
            tr.name = name.clone();
            (name.into_bytes(), None)
        } else {
            match decode_level0(blob) {
                Err(e) => {
                    let name = format!("w{:02}_{:02}.bmp", opts.world, i);
                    new_textures.push(NewTexture { rel: name.clone(), bmp: bmp_bytes(&Image { w: 4, h: 4, rgb: vec![128; 48] }) });
                    rep.warn(format!("texture {i}: not decodable ({e}), grey placeholder {name}"));
                    tr.how = "missing";
                    tr.name = name.clone();
                    (name.into_bytes(), None)
                }
                Ok(dec) => {
                    let m = opts.textures.and_then(|lib| {
                        lib.best_match(&dec, &|rel| 1000 - opts.samples.and_then(|s| s.get(rel)).map_or(0, |s| s.uses.min(999))).map(|m| (lib, m))
                    });
                    match m {
                        Some((lib, m)) if m.score <= if dec.w.min(dec.h) < 16 { 0.5 } else { (m.noise * opts.match_threshold + 1.0).min(8.0) } => {
                            let src = &lib.sources[m.source];
                            tr.how = "matched";
                            tr.score = m.score;
                            tr.second_best = m.second_best;
                            tr.noise = m.noise;
                            tr.duplicates = m.duplicates.iter().map(|&d| lib.sources[d].rel.clone()).collect();
                            tr.name = src.rel.clone();
                            if m.second_best - m.score < 0.7 {
                                rep.warn(format!("texture {i}: weak match {} (err {:.2}, next {:.2})", src.rel, m.score, m.second_best));
                            }
                            let sample = opts.samples.and_then(|s| s.get(&src.rel)).cloned();
                            (src.rel.clone().into_bytes(), sample)
                        }
                        other => {
                            if let Some((_, m)) = &other {
                                rep.note(format!("texture {i}: best source {} err {:.2} vs DXT1 noise {:.2} of that source: no match, written as new file", lib_name(opts, m.source), m.score, m.noise));
                            }
                            let name = format!("w{:02}_{:02}.bmp", opts.world, i);
                            new_textures.push(NewTexture { rel: name.clone(), bmp: bmp_bytes(&dec) });
                            tr.how = "new";
                            tr.name = name.clone();
                            (name.into_bytes(), None)
                        }
                    }
                }
            }
        };

        // CoordSize: UV vote of this world beats the sample (the mesh must re-export identically)
        let uv = ex.cs_votes.get(i).copied().unwrap_or([0, 0]);
        let uv_cs = if uv[0] + uv[1] == 0 { None } else if uv[0] >= uv[1] { Some(1u8) } else { Some(2u8) };
        if uv[0] > 0 && uv[1] > 0 {
            rep.warn(format!("texture {i}: faces with both CoordSize UV sets ({} / {})", uv[0], uv[1]));
        }
        let (coord_size, csrc) = match (uv_cs, sample.as_ref()) {
            (Some(c), Some(s)) if s.coord_size != c => {
                rep.warn(format!("texture {i} {}: CoordSize from UV {c} overrides sample {}", tr.name, s.coord_size));
                (c, "uv(override)")
            }
            (Some(c), _) => (c, "uv"),
            (None, Some(s)) => (s.coord_size, "sample"),
            (None, None) => (if i == 0 { 1 } else { 2 }, "default"),
        };
        let (sound_type, ssrc) = match (vote, sample.take()) {
            (Some(v), Some(s)) if (s.sound_type & 0xFF) as u8 == v => (s.sound_type, "sample"),
            (Some(v), Some(s)) => {
                rep.warn(format!("texture {i} {}: sound map votes {v} but sample SoundType is {}; vote used", tr.name, s.sound_type));
                (v as i32, "vote(override)")
            }
            (Some(v), None) => (v as i32, if cells == 0 { "default" } else { "vote" }),
            (None, Some(s)) => (s.sound_type, "sample"),
            (None, None) => (0, "default"),
        };
        if let Some(v) = votes.get(i) {
            if v.len() > 1 {
                let tot: u32 = v.values().sum();
                let top = v.values().max().copied().unwrap_or(0);
                rep.warn(format!("texture {i} {}: sound map has {} different values over its {tot} cells ({} outvoted)", tr.name, v.len(), tot - top));
            }
        }
        tr.coord_size = coord_size;
        tr.coord_src = csrc;
        tr.sound_type = sound_type;
        tr.sound_src = ssrc;
        rep.textures.push(tr);
        textures.push(TerrainTexture { index: i as i32, filename, reserved: [0; 8], coord_size, sound_type, area_texture: 0 });
    }
    if textures.is_empty() {
        textures.push(TerrainTexture { index: 0, filename: b"NULL".to_vec(), reserved: [0; 8], coord_size: 1, sound_type: 0, area_texture: 0 });
    }

    // --- colour maps ----------------------------------------------------------------------------------------------------
    let mut colormap = vec![0xFF80_8080u32; 64 * BLOCK_N];
    let mut small_acc = vec![[0u32; 3]; CELLS_SIZE];
    for (b, blob) in mcl.color_maps.iter().enumerate().take(64) {
        match dxt::decode_dxt1(blob) {
            Ok(img) if img.w == 256 && img.h == 256 => {
                let (j, k) = (b / 8, b % 8);
                for row in 0..256 {
                    for col in 0..256 {
                        let c = img.get(col, row);
                        colormap[b * BLOCK_N + row * 256 + col] = rgb_to_x8r8g8b8(c);
                        let (cx, cz) = (j * 32 + col / 8, k * 32 + row / 8);
                        let a = &mut small_acc[cz * 256 + cx];
                        for q in 0..3 {
                            a[q] += c[q] as u32;
                        }
                    }
                }
            }
            _ => rep.warn(format!("colour map block {b}: not a 256x256 DXT1 image, grey fill")),
        }
    }
    let colormap_small: Vec<u32> = small_acc.iter().map(|a| ((a[0] + 32) / 64) << 16 | ((a[1] + 32) / 64) << 8 | (a[2] + 32) / 64).collect();
    rep.note("colour map = decoded merged DXT1 image, lightmap = 0xFFFFFFFF (neutral), small colour map = 8x8 box mean, small lightmap neutral");

    // --- stuffs, objects -------------------------------------------------------------------------------------------------
    // drop the runtime-only special shop NPC (and its model when nothing else uses it)
    let is_shop = |n: &Npc| {
        !opts.keep_runtime_npc && n.npc_type == 1 && n.npc_id == 50 && n.tag == 0 && n.pos == [0.0, 0.0, 0.0] && mcl.stuffs.get(n.stuff as usize).map_or(false, |s| String::from_utf8_lossy(&s.name).to_ascii_lowercase().ends_with("character\\wrms.ebm"))
    };
    let dropped: Vec<usize> = mcl.npcs.iter().enumerate().filter(|(_, n)| is_shop(n)).map(|(i, _)| i).collect();
    if !dropped.is_empty() {
        rep.note(format!("dropped {} runtime-only special shop NPC(s) (id 50 at 0,0,0, Character\\wRMS.ebm); not produced by the editor", dropped.len()));
    }
    let mut stuff_used = vec![false; mcl.stuffs.len()];
    for p in mcl.entities.iter().chain(&mcl.stepables) {
        if let Some(u) = stuff_used.get_mut(p.stuff as usize) {
            *u = true;
        }
    }
    for (i, n) in mcl.npcs.iter().enumerate() {
        if !dropped.contains(&i) {
            if let Some(u) = stuff_used.get_mut(n.stuff as usize) {
                *u = true;
            }
        }
    }
    let mut remap = vec![-1i32; mcl.stuffs.len()];
    let mut stuffs: Vec<Vec<u8>> = Vec::new();
    for (i, s) in mcl.stuffs.iter().enumerate() {
        let wrms = String::from_utf8_lossy(&s.name).to_ascii_lowercase().ends_with("character\\wrms.ebm");
        if stuff_used[i] || !(wrms && !dropped.is_empty()) {
            remap[i] = stuffs.len() as i32;
            stuffs.push(s.name.clone());
        }
    }
    let rs = |i: i32, what: &str, rep: &mut Report| -> i32 {
        match usize::try_from(i).ok().and_then(|i| remap.get(i)).copied() {
            Some(v) if v >= 0 => v,
            _ => {
                rep.warn(format!("{what}: stuff index {i} invalid, using 0"));
                0
            }
        }
    };

    // ground heights for the y inverse: H2 = mcl heights, H1 = reconstructed editor heights
    let fstep = |x: f32, z: f32, water: bool| -> f32 {
        if water {
            return 0.0;
        }
        let (px, pz) = (x.rem_euclid(25600.0), z.rem_euclid(25600.0));
        height_single(&mcl.height, px, pz) - height_single(&height, px, pz)
    };
    let mk_obj = |name: Vec<u8>, pos: [f32; 3], rot: [f32; 4], scale: [f32; 3], stuff: i32, rep: &mut Report, what: &str| -> GameObject {
        let st = rs(stuff, what, rep);
        let water = is_water_stuff(&stuffs[st as usize]);
        let y = pos[1] + fstep(pos[0], pos[2], water);
        GameObject {
            name,
            pos: [pos[0].round() as i32, y.round() as i32, pos[2].round() as i32],
            rot: rot_deg_from_quat(rot),
            scale: [(scale[0] * 100.0).round() as i32, (scale[1] * 100.0).round() as i32, (scale[2] * 100.0).round() as i32],
            visible: 1,
            stuff_index: st,
        }
    };
    let mut objects: Vec<GameObject> = Vec::new();
    let mut types: Vec<(usize, u32, u32, u32)> = Vec::new();
    for (i, e) in mcl.entities.iter().enumerate() {
        let stem = mcl.stuffs.get(e.stuff as usize).map(|s| stuff_stem(&s.name)).unwrap_or_default();
        let name = format!("{stem}{}", objects.len()).into_bytes();
        objects.push(mk_obj(name, e.pos, e.rot, e.scale, e.stuff, &mut rep, &format!("entity {i}")));
    }
    let mut consumed = vec![false; mcl.stepables.len()];
    // NPCs first so an identical stepable record can be folded into the NPC object (types 2|4)
    let mut npc_objs: Vec<(usize, GameObject, u32)> = Vec::new();
    for (i, n) in mcl.npcs.iter().enumerate() {
        if dropped.contains(&i) {
            continue;
        }
        let mut t = GT_NPC;
        if let Some(si) = mcl.stepables.iter().enumerate().position(|(k, s)| !consumed[k] && same_placed(s, n)) {
            consumed[si] = true;
            t |= GT_STEPABLE;
        }
        let o = mk_obj(n.name.clone(), n.pos, n.rot, n.scale, n.stuff, &mut rep, &format!("npc {i}"));
        npc_objs.push((i, o, t));
    }
    for (i, s) in mcl.stepables.iter().enumerate() {
        if consumed[i] {
            continue;
        }
        let stem = mcl.stuffs.get(s.stuff as usize).map(|s| stuff_stem(&s.name)).unwrap_or_default();
        let name = format!("{stem}{}", objects.len()).into_bytes();
        let o = mk_obj(name, s.pos, s.rot, s.scale, s.stuff, &mut rep, &format!("stepable {i}"));
        types.push((objects.len(), GT_STEPABLE, 0, 0));
        objects.push(o);
    }
    for (i, o, t) in npc_objs {
        let n = &mcl.npcs[i];
        types.push((objects.len(), t, n.npc_type, (n.tag as u32 & 0xFFFF) | ((n.npc_id as u32) << 16)));
        objects.push(o);
    }
    if !mcl.warps.is_empty() {
        rep.warn(format!("{} warp record(s): the .mcl keeps only the world rectangle, the editor object (model, rotation) is lost; written as unit-scale marker objects centred on the rectangle (UNVERIFIED, no sample has warps)", mcl.warps.len()));
    }
    for w in &mcl.warps {
        let (cx, cz) = ((w.rect[0] + w.rect[2]) as f32 * 50.0, (w.rect[1] + w.rect[3]) as f32 * 50.0);
        let gy = height_single(&height, cx.rem_euclid(25600.0), cz.rem_euclid(25600.0));
        objects.push(GameObject { name: format!("warp{}", objects.len()).into_bytes(), pos: [cx as i32, gy as i32, cz as i32], rot: [0; 3], scale: [100; 3], visible: 1, stuff_index: 0 });
        types.push((objects.len() - 1, GT_WARP, 0, w.target as u32));
    }
    if (!mcl.warps.is_empty() || !objects.is_empty()) && stuffs.is_empty() {
        return Err(Error::Invalid("objects without stuffs".into()));
    }
    let type_entries: Vec<TypeEntry> = types.into_iter().map(|(o, t, nt, id)| TypeEntry { object_index: o as i32, types: t, npc_type: nt, id }).collect();
    rep.note(format!("objects: {} ({} entities, {} stepables, {} NPCs, {} warps), stuffs {}", objects.len(), mcl.entities.len(), mcl.stepables.len(), mcl.npcs.len() - dropped.len(), mcl.warps.len(), stuffs.len()));

    // --- env objects ---------------------------------------------------------------------------------------------------
    let env_objects: Vec<EnvObject> = mcl
        .env_objects
        .iter()
        .map(|e| EnvObject { model: e.name.clone(), min_time: e.min_time, max_time: e.max_time, frequency: e.frequency, auto_intensity: (e.auto_intensity != 0) as u8 })
        .collect();

    // --- camera default: look at the middle of the walkable area ----------------------------------------------------------
    let (mut x0, mut x1, mut z0, mut z1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
    for x in 0..CELL_DIM {
        for z in 0..CELL_DIM {
            if mcl.attr[x * CELL_DIM + z] & 1 == 0 {
                x0 = x0.min(x as i32);
                x1 = x1.max(x as i32);
                z0 = z0.min(z as i32);
                z1 = z1.max(z as i32);
            }
        }
    }
    if x0 > x1 {
        (x0, x1, z0, z1) = (120, 136, 120, 136);
    }
    let (lx, lz) = (((x0 + x1) * 50) as f32, ((z0 + z1) * 50) as f32);
    let ly = height_single(&height, lx.rem_euclid(25600.0), lz.rem_euclid(25600.0));
    let lookat = [lx, ly, lz];
    let eye = [lx, ly + 3000.0, lz - 2200.0];

    // --- assemble ---------------------------------------------------------------------------------------------------------
    let cell = TerrainCell {
        index_x: mcl.index_x,
        index_z: mcl.index_z,
        height,
        tile1: ex.t1.clone(),
        tile2: ex.t2.clone(),
        alpha,
        attribute: mcl.attr.clone(),
        colormap_small,
        lightmap_small: vec![0xFFFF_FFFF; CELLS_SIZE],
        colormap,
        lightmap: vec![0xFFFF_FFFF; 64 * BLOCK_N],
    };
    let map = MapFile {
        version: 3,
        eye,
        lookat,
        eye_presets: [[0.0, 83.91, -100.0]; 10],
        lookat_presets: [[0.0; 3]; 10],
        light: light_from_bytes(&mcl.header.light)?,
        material: Material { diffuse: [0.8, 0.8, 0.8, 1.0], ambient: [0.205, 0.205, 0.205, 1.0], specular: [0.0; 4], emissive: [0.0, 0.0, 0.0, 1.0], power: 0.0 },
        water_color: mcl.water.1,
        water_operation: mcl.water.0,
        water_speed: mcl.water.3,
        water_bump: mcl.water.2,
        map_style: mcl.header.map_style,
        view_range: 32,
        reflect_level: mcl.header.reflect_level,
        fog_start: mcl.header.fog_start,
        fog_end: mcl.header.fog_end,
        fog_color: mcl.header.fog_color,
        textures,
        area_infos: Vec::new(),
        join_infos: Vec::new(),
        cells: vec![cell],
        stuffs,
        objects,
        type_entries: Some(type_entries),
        env_objects: Some(env_objects),
        trailing: Vec::new(),
    };

    // --- companions ---------------------------------------------------------------------------------------------------------
    let m = MFile { cells: vec![MCell { index_x: mcl.index_x, index_z: mcl.index_z, attribute: mcl.attr.clone() }] };
    let ms = MsFile {
        amb_maps: vec![mcl.ambience_map.clone()],
        sets: mcl.ambience_sets.iter().enumerate().map(|(i, s)| AmbienceSet { caption: format!("Ambience {}", i + 1).into_bytes(), sounds: s.clone() }).collect(),
    };
    let (npcs, warps) = MsrFile::npcs_warps_from_map(&map);
    let msr = MsrFile { mobs: mcl.mobs.iter().map(|&c| MobGroup { code: c, ranges: Vec::new(), declared_ranges: None }).collect(), npcs, warps };
    rep.note(format!("msr: {} mob codes without rectangles (the .mcl keeps no ranges), {} NPC and {} WARP lines from the objects", msr.mobs.len(), msr.npcs.len(), msr.warps.len()));
    Ok(Conversion { map, m, ms, msr, new_textures, report: rep })
}
