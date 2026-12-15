//! Terrain mesh generator: per-cell tile layers + height grid -> the two meshes of every 32x32-cell block.
//! Layout rules are those of the shipped maps (docs/mcl-format.md, "Terrain meshes"). The vertex/face *order* of the
//! shipped files is the output of a vertex-cache optimiser and is not reproduced; the generated order is simply
//! deterministic (cell order), faces are grouped by texture id.
use crate::mcl::*;
use std::collections::HashMap;

pub const CELLS: usize = A_DIM;
const FNV: u64 = 0xcbf29ce484222325;

/// What the meshes encode, in grid terms. Tiles are the *final* per-mesh layers (the original editor's "optimise" step,
/// which drops a detail face under an identical base face, is not applied here).
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainLayers {
    /// Mesh1 (PCT, detail) texture per cell `[cx*256+cz]`, 0 = no face.
    pub tile1: Vec<u8>,
    /// Mesh2 (PT, base) texture per cell, 0 = no face.
    pub tile2: Vec<u8>,
    /// Mesh1 vertex alpha `[x*257+z]` = weight of tile2 (base): 0 shows tile1 only, 255 tile2 only. Written to all four diffuse bytes.
    pub alpha: Vec<u8>,
    /// UV tiling per texture id: 2 = one texture repeat per 2x2 cells (every shipped map), 1 = per cell. Missing = 2.
    pub coord_size: Vec<u8>,
}

impl TerrainLayers {
    /// Base texture on every cell, no detail layer.
    pub fn uniform(base: u8) -> TerrainLayers {
        TerrainLayers { tile1: vec![0; A_DIM * A_DIM], tile2: vec![base; A_DIM * A_DIM], alpha: vec![0; H_DIM * H_DIM], coord_size: Vec::new() }
    }

    pub fn coord(&self, tex: u32) -> u8 {
        match self.coord_size.get(tex as usize) {
            Some(&c) if c == 1 => 1,
            _ => 2,
        }
    }
}

/// Block-local UV of grid corner (lx, lz) (0..=32). CoordSize 2 is verified on all shipped maps; CoordSize 1 follows the
/// original editor's rule and is never used by shipped data.
pub fn uv_of(coord_size: u8, lx: usize, lz: usize) -> [f32; 2] {
    if coord_size == 1 {
        [lx as f32, 32.0 - lz as f32]
    } else {
        [lx as f32 / 2.0, 32.5 - lz as f32 / 2.0]
    }
}

struct MeshBuilder {
    pct: bool,
    verts: Vec<u8>,
    map: HashMap<(u8, u8, u8, u8), u16>,
    faces: Vec<(u32, [u16; 3])>,
}

impl MeshBuilder {
    fn new(pct: bool) -> MeshBuilder {
        MeshBuilder { pct, verts: Vec::new(), map: HashMap::new(), faces: Vec::new() }
    }

    fn vert(&mut self, pos: [f32; 3], diffuse: u8, uv: [f32; 2], key: (u8, u8, u8, u8)) -> u16 {
        if let Some(&i) = self.map.get(&key) {
            return i;
        }
        let i = (self.verts.len() / if self.pct { VERT_PCT } else { VERT_PT }) as u16;
        for f in pos {
            self.verts.extend(f.to_le_bytes());
        }
        if self.pct {
            self.verts.extend([diffuse; 4]);
        }
        for f in uv {
            self.verts.extend(f.to_le_bytes());
        }
        self.map.insert(key, i);
        i
    }

    fn finish(mut self) -> Mesh {
        if self.faces.is_empty() {
            return Mesh { exists_raw: 0, pct: self.pct, ..Default::default() };
        }
        self.faces.sort_by_key(|f| f.0); // stable: cell order inside a texture
        let tex_index: Vec<i32> = {
            let mut t: Vec<i32> = self.faces.iter().map(|f| f.0 as i32).collect();
            t.dedup();
            t
        };
        Mesh {
            exists_raw: 0xFFFF_FFFF,
            pct: self.pct,
            verts: self.verts,
            indices: self.faces.iter().flat_map(|f| f.1).collect(),
            face_attr: self.faces.iter().map(|f| f.0).collect(),
            tex_index,
        }
    }
}

/// `heights` = `[x*257+z]`; `index` = (index_x, index_z) of the map (world offset of the 256-cell terrain, 0 in all shipped data).
fn build_mesh(layers: &TerrainLayers, heights: &[f32], index: (i32, i32), bx: usize, bz: usize, detail: bool) -> Mesh {
    let tiles = if detail { &layers.tile1 } else { &layers.tile2 };
    let mut b = MeshBuilder::new(detail);
    for lx in 0..BLOCK_CELLS {
        for lz in 0..BLOCK_CELLS {
            let (cx, cz) = (bx * BLOCK_CELLS + lx, bz * BLOCK_CELLS + lz);
            let tex = tiles[cx * A_DIM + cz];
            if tex == 0 {
                continue;
            }
            let cs = layers.coord(tex as u32);
            // one vertex copy per texture group, as the attribute sort of the original pipeline leaves it
            let mut v = |dx: usize, dz: usize| {
                let (gx, gz) = (cx + dx, cz + dz);
                let pos = [((index.0 as i64 * 256 + gx as i64) as f32) * CELL, heights[gx * H_DIM + gz], ((index.1 as i64 * 256 + gz as i64) as f32) * CELL];
                let a = if detail { layers.alpha[gx * H_DIM + gz] } else { 0 };
                b.vert(pos, a, uv_of(cs, lx + dx, lz + dz), ((lx + dx) as u8, (lz + dz) as u8, cs, tex))
            };
            let (a, bq, c, d) = (v(0, 0), v(1, 0), v(0, 1), v(1, 1));
            b.faces.push((tex as u32, [a, d, bq]));
            b.faces.push((tex as u32, [a, c, d]));
        }
    }
    b.finish()
}

/// Bounding box of all vertices of both meshes; all zero when the block has no face (as in the shipped maps).
fn block_bounds(m1: &Mesh, m2: &Mesh) -> ([f32; 3], [f32; 3]) {
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for m in [m1, m2] {
        for i in 0..m.num_verts() {
            let p = m.vert_pos(i);
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    if lo[0] > hi[0] {
        return ([0.0; 3], [0.0; 3]);
    }
    (lo, hi)
}

pub fn build_block(layers: &TerrainLayers, heights: &[f32], index: (i32, i32), bx: usize, bz: usize) -> TerrainBlock {
    let mesh1 = build_mesh(layers, heights, index, bx, bz, true);
    let mesh2 = build_mesh(layers, heights, index, bx, bz, false);
    let (vmin, vmax) = block_bounds(&mesh1, &mesh2);
    TerrainBlock { vmin, vmax, mesh1, mesh2 }
}

/// All 64 blocks, index `bx*8+bz`.
pub fn build_blocks(layers: &TerrainLayers, heights: &[f32], index: (i32, i32)) -> Vec<TerrainBlock> {
    (0..BLOCKS).map(|j| build_block(layers, heights, index, j / 8, j % 8)).collect()
}

/// Tile layers and Heightmap1 read back from the meshes of a map.
pub struct Extracted {
    pub layers: TerrainLayers,
    /// Mesh vertex Y where a vertex exists, the map's height grid elsewhere.
    pub heights: Vec<f32>,
    pub problems: Vec<String>,
    /// Blocks (`bx*8+bz`) with a face that is no grid-cell triangle or with conflicting face textures: regenerating them would lose data.
    pub bad_blocks: Vec<usize>,
}

/// Inverse of the generator. Needs every face to be one of the two triangles of a grid cell with a texture id < 256.
pub fn extract_layers(mcl: &Mcl) -> Extracted {
    extract_blocks(mcl, None)
}

/// `extract_layers` restricted to the blocks in `only` (other blocks stay empty, heights come from the height grid).
pub fn extract_blocks(mcl: &Mcl, only: Option<&[usize]>) -> Extracted {
    let mut bad_blocks = Vec::new();
    let mut lay = TerrainLayers { tile1: vec![0; A_DIM * A_DIM], tile2: vec![0; A_DIM * A_DIM], alpha: vec![0; H_DIM * H_DIM], coord_size: vec![2; 256.max(mcl.textures.len())] };
    let mut heights = mcl.height.clone();
    let mut cs_votes = vec![[0u32; 2]; lay.coord_size.len()];
    let (mut bad_face, mut conflicts) = (0usize, 0usize);
    for (b, blk) in mcl.blocks.iter().enumerate() {
        if only.is_some_and(|o| !o.contains(&b)) {
            continue;
        }
        let bz = b % 8;
        let before = bad_face + conflicts;
        for (detail, m) in [(true, &blk.mesh1), (false, &blk.mesh2)] {
            if !m.exists() {
                continue;
            }
            let grid: Vec<Option<(i32, i32)>> = (0..m.num_verts())
                .map(|v| {
                    let p = m.vert_pos(v);
                    let (fx, fz) = (p[0] / CELL - (mcl.index_x * 256) as f32, p[2] / CELL - (mcl.index_z * 256) as f32);
                    ((fx - fx.round()).abs() < 1e-3 && (fz - fz.round()).abs() < 1e-3 && (0.0..=256.0).contains(&fx.round()) && (0.0..=256.0).contains(&fz.round())).then(|| (fx.round() as i32, fz.round() as i32))
                })
                .collect();
            for (v, g) in grid.iter().enumerate() {
                if let Some((gx, gz)) = g {
                    let k = *gx as usize * H_DIM + *gz as usize;
                    heights[k] = m.vert_pos(v)[1];
                    if detail {
                        lay.alpha[k] = m.verts[v * m.stride() + 12];
                    }
                }
            }
            for f in 0..m.num_faces() {
                let ids = [m.indices[f * 3] as usize, m.indices[f * 3 + 1] as usize, m.indices[f * 3 + 2] as usize];
                let g: Vec<(i32, i32)> = ids.iter().filter_map(|&i| grid.get(i).copied().flatten()).collect();
                let tex = m.face_attr[f];
                if g.len() != 3 || tex > 255 {
                    bad_face += 1;
                    continue;
                }
                let (x0, z0) = (g.iter().map(|p| p.0).min().unwrap(), g.iter().map(|p| p.1).min().unwrap());
                let (x1, z1) = (g.iter().map(|p| p.0).max().unwrap(), g.iter().map(|p| p.1).max().unwrap());
                if x1 - x0 != 1 || z1 - z0 != 1 || x0 > 255 || z0 > 255 {
                    bad_face += 1;
                    continue;
                }
                let tgt = if detail { &mut lay.tile1 } else { &mut lay.tile2 };
                let cell = x0 as usize * A_DIM + z0 as usize;
                if tgt[cell] != 0 && tgt[cell] != tex as u8 {
                    conflicts += 1;
                }
                tgt[cell] = tex as u8;
                let o = ids[0] * m.stride() + if m.pct { 16 } else { 12 };
                let v = f32_at(&m.verts, o + 4);
                let lz = (g[0].1 - (bz * BLOCK_CELLS) as i32) as f32;
                if (v - (32.0 - lz)).abs() < 2e-3 {
                    cs_votes[tex as usize][0] += 1;
                } else if (v - (32.5 - lz / 2.0)).abs() < 2e-3 {
                    cs_votes[tex as usize][1] += 1;
                }
            }
        }
        if bad_face + conflicts != before {
            bad_blocks.push(b);
        }
    }
    for (t, v) in cs_votes.iter().enumerate() {
        if v[0] > v[1] {
            lay.coord_size[t] = 1;
        }
    }
    let mut problems = Vec::new();
    if bad_face > 0 {
        problems.push(format!("{bad_face} faces that are not a grid cell triangle"));
    }
    if conflicts > 0 {
        problems.push(format!("{conflicts} cells with conflicting face textures"));
    }
    Extracted { layers: lay, heights, problems, bad_blocks }
}

/// Rebuilds one block of `mcl` from its own current content (tiles/alpha from the meshes, heights from the vertices).
/// Useful after bulk texture or height changes; keeps the block's tile layers, regenerates order and bounds.
pub fn rebuild_block(mcl: &mut Mcl, bx: usize, bz: usize) {
    let ex = extract_layers(mcl);
    let j = bx * 8 + bz;
    mcl.blocks[j] = build_block(&ex.layers, &ex.heights, (mcl.index_x, mcl.index_z), bx, bz);
}

/// Adds or replaces detail (Mesh1) faces with texture `tex` over the cells of `rect`, `alpha` (weight of the base tile, 0..=255) on their
/// corners, and regenerates the touched blocks. Returns the number of cells set. The brush of `Editor::set_face_texture`
/// only retextures existing faces; this is the way to create a detail layer on a map that has none.
pub fn paint_detail(mcl: &mut Mcl, rect: crate::edit::Rect, tex: u8, alpha: u8) -> usize {
    let mut ex = extract_layers(mcl);
    let mut n = 0;
    for cx in rect.x0.max(0)..=rect.x1.min(255) {
        for cz in rect.z0.max(0)..=rect.z1.min(255) {
            ex.layers.tile1[cx as usize * A_DIM + cz as usize] = tex;
            n += 1;
            for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                ex.layers.alpha[(cx as usize + dx) * H_DIM + cz as usize + dz] = alpha;
            }
        }
    }
    // corner alpha is shared with the neighbouring cells: include the blocks one cell around
    let (bx0, bx1, bz0, bz1) = ((rect.x0 - 1).max(0) as usize / 32, (rect.x1 + 1).min(255) as usize / 32, (rect.z0 - 1).max(0) as usize / 32, (rect.z1 + 1).min(255) as usize / 32);
    for bx in bx0..=bx1 {
        for bz in bz0..=bz1 {
            mcl.blocks[bx * 8 + bz] = build_block(&ex.layers, &ex.heights, (mcl.index_x, mcl.index_z), bx, bz);
        }
    }
    n
}

fn hash_bytes(b: &[u8]) -> u64 {
    b.iter().fold(FNV, |h, &x| (h ^ x as u64).wrapping_mul(0x100000001b3))
}

/// Order-independent comparison of two blocks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BlockCompare {
    /// both meshes exist / are absent alike
    pub exists: bool,
    /// same multiset of vertices (position, diffuse, UV)
    pub verts: bool,
    /// same multiset of (texture, triangle with cyclic rotation ignored, winding kept)
    pub faces: bool,
    /// same set of texture ids
    pub tex_set: bool,
    pub bounds: bool,
    /// byte-identical meshes (needs identical order)
    pub exact: bool,
}

impl BlockCompare {
    pub fn semantic(&self) -> bool {
        self.exists && self.verts && self.faces && self.tex_set
    }
}

fn mesh_keys(m: &Mesh) -> (Vec<u64>, Vec<(u32, [u64; 3])>, Vec<i32>) {
    let vh: Vec<u64> = (0..m.num_verts()).map(|v| hash_bytes(&m.verts[v * m.stride()..(v + 1) * m.stride()])).collect();
    let mut fk: Vec<(u32, [u64; 3])> = (0..m.num_faces())
        .map(|f| {
            let t = [vh[m.indices[f * 3] as usize], vh[m.indices[f * 3 + 1] as usize], vh[m.indices[f * 3 + 2] as usize]];
            let r = (0..3).map(|s| [t[s], t[(s + 1) % 3], t[(s + 2) % 3]]).min().unwrap();
            (m.face_attr[f], r)
        })
        .collect();
    fk.sort();
    let mut vs = vh;
    vs.sort();
    let mut ts = m.tex_index.clone();
    ts.sort();
    (vs, fk, ts)
}

pub fn compare_blocks(a: &TerrainBlock, b: &TerrainBlock) -> BlockCompare {
    let mut c = BlockCompare { exists: true, verts: true, faces: true, tex_set: true, bounds: a.vmin == b.vmin && a.vmax == b.vmax, exact: true };
    for (x, y) in [(&a.mesh1, &b.mesh1), (&a.mesh2, &b.mesh2)] {
        if x.exists() != y.exists() {
            c.exists = false;
        }
        c.exact &= x == y;
        if !x.exists() || !y.exists() {
            continue;
        }
        let (xv, xf, xt) = mesh_keys(x);
        let (yv, yf, yt) = mesh_keys(y);
        c.verts &= xv == yv;
        c.faces &= xf == yf;
        c.tex_set &= xt == yt;
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(h: f32) -> Vec<f32> {
        vec![h; H_DIM * H_DIM]
    }

    #[test]
    fn flat_block_invariants() {
        let lay = TerrainLayers::uniform(1);
        let b = build_block(&lay, &flat(7.0), (0, 0), 3, 5);
        assert!(!b.mesh1.exists() && b.mesh1.pct);
        let m = &b.mesh2;
        assert!(m.exists() && !m.pct);
        assert_eq!((m.num_verts(), m.num_faces()), (33 * 33, 2048));
        assert_eq!(m.tex_index, vec![1]);
        assert_eq!(b.vmin, [9600.0, 7.0, 16000.0]);
        assert_eq!(b.vmax, [12800.0, 7.0, 19200.0]);
        assert!(m.indices.iter().all(|&i| (i as usize) < m.num_verts()));
        // every face is a grid-cell triangle inside its block with its centroid in the cell
        for f in 0..m.num_faces() {
            let (cx, cz) = m.face_cell(f);
            assert!((96..128).contains(&cx) && (160..192).contains(&cz));
        }
        // UVs of CoordSize 2: block corner (0,0) -> (0, 32.5), far corner -> (16, 16.5)
        let uvs: Vec<[f32; 2]> = (0..m.num_verts()).map(|v| [f32_at(&m.verts, v * VERT_PT + 12), f32_at(&m.verts, v * VERT_PT + 16)]).collect();
        assert!(uvs.contains(&[0.0, 32.5]) && uvs.contains(&[16.0, 16.5]));
    }

    #[test]
    fn two_layers_alpha_and_extract_roundtrip() {
        let mut lay = TerrainLayers::uniform(1);
        let mut h = flat(0.0);
        for (i, v) in h.iter_mut().enumerate() {
            *v = (i % 13) as f32 * 3.0;
        }
        for cx in 40..50 {
            for cz in 70..75 {
                lay.tile1[cx * A_DIM + cz] = 2;
            }
        }
        for x in 40..=50 {
            for z in 70..=75 {
                lay.alpha[x * H_DIM + z] = ((x * 7 + z) % 256) as u8;
            }
        }
        lay.coord_size = vec![2, 2, 1];
        let blocks = build_blocks(&lay, &h, (0, 0));
        let b = &blocks[8 + 2];
        assert!(b.mesh1.exists() && b.mesh1.pct);
        assert_eq!(b.mesh1.num_faces(), 10 * 5 * 2 - 0);
        // diffuse bytes are the alpha, replicated
        let o = 12;
        assert_eq!(b.mesh1.verts[o], b.mesh1.verts[o + 3]);
        // faces are grouped by texture id
        assert!(b.mesh2.face_attr.windows(2).all(|w| w[0] <= w[1]));
        let mut mcl = crate::testdata::tiny_mcl();
        mcl.blocks = blocks.clone();
        mcl.height = h.clone();
        let ex = extract_layers(&mcl);
        assert!(ex.problems.is_empty(), "{:?}", ex.problems);
        assert_eq!(ex.layers.tile1, lay.tile1);
        assert_eq!(ex.layers.tile2, lay.tile2);
        assert_eq!(ex.layers.coord_size[2], 1);
        let again = build_blocks(&ex.layers, &ex.heights, (0, 0));
        for (a, b) in blocks.iter().zip(&again) {
            assert!(compare_blocks(a, b).exact);
        }
    }

    #[test]
    fn compare_ignores_order_only() {
        let lay = TerrainLayers::uniform(1);
        let a = build_block(&lay, &flat(0.0), (0, 0), 0, 0);
        let mut b = a.clone();
        let n = b.mesh2.num_faces();
        for k in 0..3 {
            b.mesh2.indices.swap(k, 3 * (n - 1) + k);
        }
        let c = compare_blocks(&a, &b);
        assert!(c.semantic() && !c.exact);
        b.mesh2.face_attr[0] = 2;
        assert!(!compare_blocks(&a, &b).semantic());
    }
}
