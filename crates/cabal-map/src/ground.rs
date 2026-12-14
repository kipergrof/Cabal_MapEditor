//! Ground look: per-cell tile layers reconstructed from the terrain meshes, the map textures as one uniform mip chain
//! per texture, and the colour-map combine. Shared by the CPU previews and the 3D viewport.
//!
//! Layers: Mesh1 (PCT) = tile1, Mesh2 (PT) = tile2. The Mesh1 vertex diffuse byte is the weight of tile2:
//! 0 = tile1 only, 255 = tile2 only (the neighbouring cells of a blended patch show tile1 where the edge alpha is 0
//! and tile2 where it is 255). Cells without a Mesh1 face show tile2 only.
use crate::dxt;
use crate::mcl::*;

/// Marks "no texture" in a cell / layer table.
pub const NO_TEX: u16 = u16::MAX;
/// Largest texture edge kept on the GPU / in the CPU mip chains.
pub const MAX_TEX: usize = 512;

/// How the baked colour map and the tile texture are combined.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    /// D3DTOP_ADDSIGNED: `tex + (map - 0.5)`, clamped. Alternative to the default, see docs/mcl-format.md.
    AddSigned,
    /// Plain `tex * map`; kept only to compare against the data.
    Modulate,
    /// D3DTOP_MODULATE2X: `tex * map * 2`, clamped (0x80 is neutral). Default.
    Modulate2x,
}

pub fn combine(mode: Combine, tex: [f32; 3], map: [f32; 3]) -> [f32; 3] {
    match mode {
        Combine::AddSigned => [(tex[0] + map[0] - 0.5).clamp(0.0, 1.0), (tex[1] + map[1] - 0.5).clamp(0.0, 1.0), (tex[2] + map[2] - 0.5).clamp(0.0, 1.0)],
        Combine::Modulate => [tex[0] * map[0], tex[1] * map[1], tex[2] * map[2]],
        Combine::Modulate2x => [(tex[0] * map[0] * 2.0).min(1.0), (tex[1] * map[1] * 2.0).min(1.0), (tex[2] * map[2] * 2.0).min(1.0)],
    }
}

/// One terrain cell. Corner index `k = dx * 2 + dz` (dx / dz = 0 at the low X / Z edge).
#[derive(Clone, Copy, Debug)]
pub struct GroundCell {
    pub t1: u16,
    pub t2: u16,
    /// Weight of tile2 per corner (0..255).
    pub a: [u8; 4],
    pub uv1: [[f32; 2]; 4],
    pub uv2: [[f32; 2]; 4],
}

impl Default for GroundCell {
    fn default() -> Self {
        GroundCell { t1: NO_TEX, t2: NO_TEX, a: [255; 4], uv1: [[0.0; 2]; 4], uv2: [[0.0; 2]; 4] }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockState {
    /// Every cell with a face has usable textures.
    Textured,
    /// No terrain faces at all (empty block).
    Empty,
    /// Mesh data unusable or only partly usable: the affected cells show the colour map only.
    Fallback,
}

#[derive(Clone, Debug)]
pub struct BlockGround {
    /// `[lx * 32 + lz]`
    pub cells: Vec<GroundCell>,
    pub state: BlockState,
    /// Cells with a face but no usable texture / geometry.
    pub bad_cells: usize,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GroundDiag {
    pub textured: usize,
    pub empty: usize,
    /// Blocks that show colour map only in at least one cell.
    pub fallback: usize,
    pub bad_cells: usize,
}

impl GroundDiag {
    pub fn of(blocks: &[BlockGround]) -> GroundDiag {
        let mut d = GroundDiag::default();
        for b in blocks {
            match b.state {
                BlockState::Textured => d.textured += 1,
                BlockState::Empty => d.empty += 1,
                BlockState::Fallback => d.fallback += 1,
            }
            d.bad_cells += b.bad_cells;
        }
        d
    }
    pub fn text(&self) -> String {
        format!("ground blocks: {} textured, {} empty, {} colour-map fallback ({} cells)", self.textured, self.empty, self.fallback, self.bad_cells)
    }
}

fn grid_of(p: [f32; 3], ix: i32, iz: i32) -> Option<(i32, i32)> {
    let (fx, fz) = (p[0] / CELL, p[2] / CELL);
    if !fx.is_finite() || !fz.is_finite() || (fx - fx.round()).abs() > 1e-3 || (fz - fz.round()).abs() > 1e-3 {
        return None;
    }
    Some((fx.round() as i32 - ix * 256, fz.round() as i32 - iz * 256))
}

fn vert_uv(m: &Mesh, v: usize) -> [f32; 2] {
    let o = v * m.stride() + if m.pct { 16 } else { 12 };
    [f32_at(&m.verts, o), f32_at(&m.verts, o + 4)]
}

/// Cell corners that are missing follow the parallelogram rule (`opposite = n1 + n2 - o`).
fn fill_corners(set: &mut [bool; 4], a: &mut [f32; 4], uv: &mut [[f32; 2]; 4]) -> bool {
    let n = set.iter().filter(|s| **s).count();
    if n == 4 {
        return true;
    }
    if n < 3 {
        return false;
    }
    let k = set.iter().position(|s| !*s).unwrap();
    let (n1, n2, o) = (k ^ 1, k ^ 2, 3 - k);
    a[k] = a[n1] + a[n2] - a[o];
    for c in 0..2 {
        uv[k][c] = uv[n1][c] + uv[n2][c] - uv[o][c];
    }
    set[k] = true;
    true
}

/// Fingerprint of the tile ids and mesh shape of block `j`: changes when a face texture is edited (tile data is never edited otherwise).
pub fn block_key(mcl: &Mcl, j: usize) -> u64 {
    let b = &mcl.blocks[j];
    let mut h: u64 = 0xcbf29ce484222325;
    for (k, m) in [&b.mesh1, &b.mesh2].into_iter().enumerate() {
        h = (h ^ m.exists_raw as u64 ^ (m.verts.len() as u64) << 8 ^ (k as u64) << 60).wrapping_mul(0x100000001b3);
        for &a in &m.face_attr {
            h = (h ^ a as u64).wrapping_mul(0x100000001b3).rotate_left(7);
        }
    }
    h
}

/// Reconstructs the cell table of block `j` (index bx*8+bz) from its meshes.
pub fn block_ground(mcl: &Mcl, j: usize) -> BlockGround {
    let mut cells = vec![GroundCell::default(); BLOCK_CELLS * BLOCK_CELLS];
    let blk = &mcl.blocks[j];
    let (ox, oz) = ((j / 8 * BLOCK_CELLS) as i32, (j % 8 * BLOCK_CELLS) as i32);
    let n_tex = mcl.textures.len();
    let usable = |t: u32| (t as usize) < n_tex && !mcl.textures[t as usize].is_empty() && t < NO_TEX as u32;
    // per layer and cell: corners seen so far
    let mut seen = [vec![[false; 4]; 1024], vec![[false; 4]; 1024]];
    let mut alpha = vec![[0.0f32; 4]; 1024];
    let mut uvs = [vec![[[0.0f32; 2]; 4]; 1024], vec![[[0.0f32; 2]; 4]; 1024]];
    let mut tex = [vec![NO_TEX; 1024], vec![NO_TEX; 1024]];
    let mut bad = vec![false; 1024];
    let mut any_face = false;
    let mut unmapped = 0usize;
    for (layer, m) in [(0usize, &blk.mesh1), (1usize, &blk.mesh2)] {
        if !m.exists() || m.verts.len() % m.stride() != 0 || m.indices.len() < m.num_faces() * 3 {
            continue;
        }
        let nv = m.num_verts();
        for f in 0..m.num_faces() {
            let idx = [m.indices[f * 3] as usize, m.indices[f * 3 + 1] as usize, m.indices[f * 3 + 2] as usize];
            if idx.iter().any(|&i| i >= nv) {
                unmapped += 1;
                continue;
            }
            any_face = true;
            let g: Vec<Option<(i32, i32)>> = idx.iter().map(|&i| grid_of(m.vert_pos(i), mcl.index_x, mcl.index_z)).collect();
            if g.iter().any(|p| p.is_none()) {
                unmapped += 1;
                continue;
            }
            let g: Vec<(i32, i32)> = g.into_iter().flatten().collect();
            let (x0, z0) = (g.iter().map(|p| p.0).min().unwrap(), g.iter().map(|p| p.1).min().unwrap());
            let (x1, z1) = (g.iter().map(|p| p.0).max().unwrap(), g.iter().map(|p| p.1).max().unwrap());
            let (lx, lz) = (x0 - ox, z0 - oz);
            if x1 - x0 != 1 || z1 - z0 != 1 || !(0..32).contains(&lx) || !(0..32).contains(&lz) {
                unmapped += 1;
                continue;
            }
            let c = (lx * 32 + lz) as usize;
            let t = m.face_attr[f];
            if !usable(t) {
                bad[c] = true;
            } else if tex[layer][c] != NO_TEX && tex[layer][c] != t as u16 {
                // both triangles must agree; keep the first, the cell stays drawable
            } else {
                tex[layer][c] = t as u16;
            }
            for (v, p) in idx.iter().zip(&g) {
                let k = ((p.0 - x0) * 2 + (p.1 - z0)) as usize;
                uvs[layer][c][k] = vert_uv(m, *v);
                seen[layer][c][k] = true;
                if layer == 0 {
                    let o = *v * m.stride() + 12;
                    alpha[c][k] = m.verts[o] as f32;
                }
            }
        }
    }
    let mut bad_cells = 0;
    let mut covered = 0;
    for c in 0..1024 {
        let has1 = tex[0][c] != NO_TEX;
        let has2 = tex[1][c] != NO_TEX;
        let any_here = has1 || has2 || bad[c] || seen[0][c].iter().any(|s| *s) || seen[1][c].iter().any(|s| *s);
        if !any_here {
            continue;
        }
        covered += 1;
        let mut cell = GroundCell::default();
        let mut ok = true;
        // tile2 may be missing where only tile1 exists: show tile1 as the base
        let (mut t1, mut t2) = (tex[0][c], tex[1][c]);
        let (mut u1, mut u2) = (uvs[0][c], uvs[1][c]);
        let (mut s1, mut s2) = (seen[0][c], seen[1][c]);
        let mut al = alpha[c];
        let mut dummy_a = [0.0f32; 4];
        if t1 != NO_TEX && !fill_corners(&mut s1, &mut al, &mut u1) {
            t1 = NO_TEX;
            ok = false;
        }
        if t2 != NO_TEX && !fill_corners(&mut s2, &mut dummy_a, &mut u2) {
            t2 = NO_TEX;
            ok = false;
        }
        if t2 == NO_TEX && t1 != NO_TEX {
            (t2, u2) = (t1, u1);
            t1 = NO_TEX;
        }
        if t2 == NO_TEX || bad[c] || !ok {
            bad_cells += 1;
            cells[c] = GroundCell::default();
            continue;
        }
        cell.t1 = t1;
        cell.t2 = t2;
        cell.uv1 = u1;
        cell.uv2 = u2;
        if t1 == NO_TEX {
            cell.a = [255; 4];
            cell.uv1 = u2;
        } else {
            cell.a = [al[0].clamp(0.0, 255.0) as u8, al[1].clamp(0.0, 255.0) as u8, al[2].clamp(0.0, 255.0) as u8, al[3].clamp(0.0, 255.0) as u8];
        }
        cells[c] = cell;
    }
    let (state, note) = if !any_face && unmapped == 0 {
        (BlockState::Empty, None)
    } else if bad_cells > 0 || unmapped > 0 {
        (BlockState::Fallback, Some(format!("{} cells without usable texture, {} faces off the grid", bad_cells, unmapped)))
    } else {
        (BlockState::Textured, None)
    };
    let _ = covered;
    BlockGround { cells, state, bad_cells: bad_cells + unmapped, note }
}

pub fn all_blocks(mcl: &Mcl) -> Vec<BlockGround> {
    (0..BLOCKS).map(|j| block_ground(mcl, j)).collect()
}

/// Every map texture resampled to one square size with a full mip chain (RGBA8).
pub struct GroundTextures {
    pub size: usize,
    /// texture id -> layer, `NO_TEX` when the texture is empty / not DXT1
    pub layer_of: Vec<u16>,
    /// `[layer][mip]` RGBA
    pub layers: Vec<Vec<Vec<u8>>>,
}

fn bilinear_wrap(src: &[u8], w: usize, h: usize, x: f32, y: f32) -> [f32; 3] {
    let (fx, fy) = (x.floor(), y.floor());
    let (tx, ty) = (x - fx, y - fy);
    let (x0, y0) = ((fx as i64).rem_euclid(w as i64) as usize, (fy as i64).rem_euclid(h as i64) as usize);
    let (x1, y1) = ((x0 + 1) % w, (y0 + 1) % h);
    let px = |a: usize, b: usize, k: usize| src[(b * w + a) * 4 + k] as f32;
    let mut out = [0.0; 3];
    for k in 0..3 {
        let top = px(x0, y0, k) * (1.0 - tx) + px(x1, y0, k) * tx;
        let bot = px(x0, y1, k) * (1.0 - tx) + px(x1, y1, k) * tx;
        out[k] = top * (1.0 - ty) + bot * ty;
    }
    out
}

fn rgba_of(img: &dxt::Image) -> Vec<u8> {
    let mut v = Vec::with_capacity(img.w * img.h * 4);
    for p in img.rgb.chunks_exact(3) {
        v.extend_from_slice(&[p[0], p[1], p[2], 255]);
    }
    v
}

fn halve(src: &[u8], w: usize, h: usize) -> Vec<u8> {
    let (nw, nh) = ((w / 2).max(1), (h / 2).max(1));
    let mut out = vec![255u8; nw * nh * 4];
    for y in 0..nh {
        for x in 0..nw {
            for k in 0..3 {
                let at = |dx: usize, dy: usize| src[(((y * 2 + dy).min(h - 1)) * w + (x * 2 + dx).min(w - 1)) * 4 + k] as u32;
                out[(y * nw + x) * 4 + k] = ((at(0, 0) + at(1, 0) + at(0, 1) + at(1, 1) + 2) / 4) as u8;
            }
        }
    }
    out
}

fn mip_chain(base: Vec<u8>, size: usize) -> Vec<Vec<u8>> {
    let mut mips = vec![base];
    let mut s = size;
    while s > 1 {
        let next = halve(mips.last().unwrap(), s, s);
        mips.push(next);
        s /= 2;
    }
    mips
}

fn build_layer(dds: &[u8], size: usize) -> Option<Vec<Vec<u8>>> {
    let img = dxt::decode_dxt1(dds).ok()?;
    let (mut w, mut h) = (img.w, img.h);
    let mut px = rgba_of(&img);
    // downscale oversize sources with a box filter first
    while (w > size || h > size) && w % 2 == 0 && h % 2 == 0 && w > 1 && h > 1 {
        px = halve(&px, w, h);
        w /= 2;
        h /= 2;
    }
    let base = if w == size && h == size {
        px
    } else {
        let mut out = vec![255u8; size * size * 4];
        for y in 0..size {
            for x in 0..size {
                let c = bilinear_wrap(&px, w, h, (x as f32 + 0.5) * w as f32 / size as f32 - 0.5, (y as f32 + 0.5) * h as f32 / size as f32 - 0.5);
                for k in 0..3 {
                    out[(y * size + x) * 4 + k] = (c[k] + 0.5) as u8;
                }
            }
        }
        out
    };
    Some(mip_chain(base, size))
}

impl GroundTextures {
    pub fn build(mcl: &Mcl) -> GroundTextures {
        let infos: Vec<Option<(usize, usize)>> = mcl.textures.iter().map(|t| dxt::dds_info(t).filter(|i| &i.2 == b"DXT1").map(|i| (i.0, i.1))).collect();
        let max_native = infos.iter().flatten().map(|&(w, h)| w.max(h)).max().unwrap_or(4);
        let size = max_native.next_power_of_two().clamp(4, MAX_TEX);
        let ids: Vec<usize> = (0..mcl.textures.len()).filter(|&i| infos[i].is_some()).collect();
        let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8).min(ids.len().max(1));
        let mut built: Vec<Option<Vec<Vec<u8>>>> = vec![None; ids.len()];
        std::thread::scope(|s| {
            let chunk = ids.len().div_ceil(threads.max(1)).max(1);
            for (ci, out) in built.chunks_mut(chunk).enumerate() {
                let ids = &ids;
                s.spawn(move || {
                    for (k, o) in out.iter_mut().enumerate() {
                        *o = build_layer(&mcl.textures[ids[ci * chunk + k]], size);
                    }
                });
            }
        });
        let mut layer_of = vec![NO_TEX; mcl.textures.len()];
        let mut layers = Vec::new();
        for (k, b) in built.into_iter().enumerate() {
            if let Some(m) = b {
                layer_of[ids[k]] = layers.len() as u16;
                layers.push(m);
            }
        }
        GroundTextures { size, layer_of, layers }
    }

    pub fn mips(&self) -> usize {
        self.size.trailing_zeros() as usize + 1
    }

    pub fn layer(&self, tex: u16) -> Option<usize> {
        self.layer_of.get(tex as usize).copied().filter(|l| *l != NO_TEX).map(|l| l as usize)
    }

    /// Trilinear sample of a layer; `u`, `v` in texture repeats, `lod` in mip levels.
    pub fn sample(&self, layer: usize, u: f32, v: f32, lod: f32) -> [f32; 3] {
        let top = (self.mips() - 1) as f32;
        let lod = lod.clamp(0.0, top);
        let l0 = lod.floor() as usize;
        let l1 = (l0 + 1).min(self.mips() - 1);
        let f = lod - l0 as f32;
        let at = |l: usize| {
            let s = self.size >> l;
            bilinear_wrap(&self.layers[layer][l], s, s, u * s as f32 - 0.5, v * s as f32 - 0.5)
        };
        let a = at(l0);
        if f < 1e-3 || l0 == l1 {
            return [a[0] / 255.0, a[1] / 255.0, a[2] / 255.0];
        }
        let b = at(l1);
        [(a[0] + (b[0] - a[0]) * f) / 255.0, (a[1] + (b[1] - a[1]) * f) / 255.0, (a[2] + (b[2] - a[2]) * f) / 255.0]
    }
}

/// Everything the CPU previews need.
pub struct Ground {
    pub textures: GroundTextures,
    pub blocks: Vec<BlockGround>,
}

fn lerp3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn bilerp<const N: usize>(c: &[[f32; N]; 4], fx: f32, fz: f32) -> [f32; N] {
    let mut o = [0.0; N];
    for k in 0..N {
        let lo = c[0][k] * (1.0 - fz) + c[1][k] * fz;
        let hi = c[2][k] * (1.0 - fz) + c[3][k] * fz;
        o[k] = lo * (1.0 - fx) + hi * fx;
    }
    o
}

fn uv_span(uv: &[[f32; 2]; 4]) -> f32 {
    (uv[2][0] - uv[0][0]).abs().max((uv[2][1] - uv[0][1]).abs()).max((uv[1][0] - uv[0][0]).abs()).max((uv[1][1] - uv[0][1]).abs())
}

impl Ground {
    pub fn build(mcl: &Mcl) -> Ground {
        Ground { textures: GroundTextures::build(mcl), blocks: all_blocks(mcl) }
    }

    pub fn diag(&self) -> GroundDiag {
        GroundDiag::of(&self.blocks)
    }

    /// Recomputes the cell table of one block after a face-texture edit.
    pub fn refresh_block(&mut self, mcl: &Mcl, j: usize) {
        self.blocks[j] = block_ground(mcl, j);
    }

    /// Composed 256x256 image of block `j` (8 px per cell, same grid as the colour map).
    pub fn block_image(&self, mcl: &Mcl, j: usize, mode: Combine) -> Option<dxt::Image> {
        let cm = dxt::decode_dxt1(&mcl.color_maps[j]).ok()?;
        let (ox, oz) = ((j / 8 * BLOCK_CELLS) as f32, (j % 8 * BLOCK_CELLS) as f32);
        let mut out = dxt::Image::new(cm.w, cm.h);
        let ppc = cm.w as f32 / BLOCK_CELLS as f32;
        for y in 0..cm.h {
            for x in 0..cm.w {
                let c = cm.get(x, y);
                let rgb = match self.colour_at(ox + (x as f32 + 0.5) / ppc, oz + (y as f32 + 0.5) / ppc, ppc) {
                    Some(t) => {
                        let r = combine(mode, t, [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0]);
                        [(r[0] * 255.0 + 0.5) as u8, (r[1] * 255.0 + 0.5) as u8, (r[2] * 255.0 + 0.5) as u8]
                    }
                    None => c,
                };
                out.set(x, y, rgb);
            }
        }
        Some(out)
    }

    /// Tile colour (0..1) at the world position given in cell units; `texels_per_px` = source texture repeats per output pixel scale
    /// is derived from `px_per_cell`. `None` where the cell has no usable texture.
    pub fn colour_at(&self, cx: f32, cz: f32, px_per_cell: f32) -> Option<[f32; 3]> {
        let (ix, iz) = ((cx.floor() as i32).clamp(0, 255), (cz.floor() as i32).clamp(0, 255));
        let (fx, fz) = ((cx - ix as f32).clamp(0.0, 1.0), (cz - iz as f32).clamp(0.0, 1.0));
        let j = (ix / 32 * 8 + iz / 32) as usize;
        let cell = &self.blocks[j].cells[((ix % 32) * 32 + iz % 32) as usize];
        let l2 = self.textures.layer(cell.t2)?;
        let size = self.textures.size as f32;
        let uv2 = bilerp(&cell.uv2, fx, fz);
        let lod2 = (size * uv_span(&cell.uv2) / px_per_cell.max(1e-3)).max(1.0).log2();
        let c2 = self.textures.sample(l2, uv2[0], uv2[1], lod2);
        if cell.t1 == NO_TEX {
            return Some(c2);
        }
        let l1 = self.textures.layer(cell.t1)?;
        let a = bilerp(&[[cell.a[0] as f32], [cell.a[1] as f32], [cell.a[2] as f32], [cell.a[3] as f32]], fx, fz)[0] / 255.0;
        let uv1 = bilerp(&cell.uv1, fx, fz);
        let lod1 = (size * uv_span(&cell.uv1) / px_per_cell.max(1e-3)).max(1.0).log2();
        let c1 = self.textures.sample(l1, uv1[0], uv1[1], lod1);
        Some(lerp3(c1, c2, a))
    }
}
