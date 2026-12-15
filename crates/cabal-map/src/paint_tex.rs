//! Terrain texture brush: assigns tile1 (detail, Mesh1) / tile2 (base, Mesh2) textures and the blend alpha, and adds
//! textures to the map's table. Works on the grid model of `terrain_mesh` (extract the touched blocks, edit, regenerate
//! them), so the result is the same mesh layout the map generator and the shipped maps use.
use crate::dxt;
use crate::edit::Rect;
use crate::mcl::*;
use crate::terrain_mesh::{build_block, extract_blocks};
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TexMode {
    /// Layer 1 = tile1 = the sparse detail layer (Mesh1); painted in with the brush weight as its visibility.
    Layer1,
    /// Layer 2 = tile2 = the base layer (Mesh2); covers the cell, hides a detail layer in proportion to the weight.
    Layer2,
    /// Only the blend alpha of existing detail cells moves toward `alpha`.
    Alpha,
    /// Removes the detail layer from the cells.
    EraseLayer1,
}

impl TexMode {
    pub fn parse(s: &str) -> Option<TexMode> {
        Some(match s {
            "layer1" | "1" | "detail" => TexMode::Layer1,
            "layer2" | "2" | "base" => TexMode::Layer2,
            "alpha" | "blend" => TexMode::Alpha,
            "erase" | "erase_layer1" => TexMode::EraseLayer1,
            _ => return None,
        })
    }
}

/// Brush footprint in cell units (x, z; cell (cx, cz) spans cx..cx+1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    /// Whole cells of a rectangle, full weight.
    Rect(Rect),
    /// `radius` in cells; `round` = circle, else a square of half-width `radius`.
    Brush { cx: f32, cz: f32, radius: f32, round: bool },
}

#[derive(Clone, Copy, Debug)]
pub struct TexPaint {
    pub mode: TexMode,
    /// Texture id (1..=255); unused by `Alpha` and `EraseLayer1`.
    pub tex: u32,
    /// Weight of tile2 that `Alpha` aims at: 0 = tile1 only, 255 = tile2 only.
    pub alpha: u8,
    /// 0..=1, scales the weight at every point.
    pub strength: f32,
    /// 0 = hard edge, 1 = weight falls linearly from the centre to the rim.
    pub falloff: f32,
    pub shape: Shape,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PaintReport {
    pub cells: usize,
    pub corners: usize,
    pub blocks: usize,
    /// Blocks left alone because their meshes are not plain grid-cell triangles (regenerating would lose faces).
    pub skipped_blocks: Vec<usize>,
}

impl Shape {
    /// Cell range (inclusive) that can be touched.
    fn bounds(&self) -> Rect {
        match *self {
            Shape::Rect(r) => r,
            Shape::Brush { cx, cz, radius, .. } => Rect::new((cx - radius).floor() as i32 - 1, (cz - radius).floor() as i32 - 1, (cx + radius).ceil() as i32, (cz + radius).ceil() as i32),
        }
    }

    /// Normalised distance (0 centre, 1 rim) of point (x, z), `None` for rects.
    fn dist(&self, x: f32, z: f32) -> Option<f32> {
        match *self {
            Shape::Rect(_) => None,
            Shape::Brush { cx, cz, radius, round } => {
                let (dx, dz) = ((x - cx).abs(), (z - cz).abs());
                let d = if round { (dx * dx + dz * dz).sqrt() } else { dx.max(dz) };
                Some(d / radius.max(1e-3))
            }
        }
    }

    fn has_cell(&self, cx: i32, cz: i32) -> bool {
        match *self {
            Shape::Rect(r) => r.contains(cx, cz),
            _ => self.dist(cx as f32 + 0.5, cz as f32 + 0.5).is_some_and(|d| d <= 1.0),
        }
    }

    /// Weight 0..=1 at a grid corner; a cell of the footprint reaches up to 0.71 cells past the rim, so corners are measured against the rim plus 0.75 cells.
    fn corner_weight(&self, gx: i32, gz: i32, falloff: f32) -> f32 {
        let Shape::Brush { radius, .. } = *self else { return 1.0 };
        let d = self.dist(gx as f32, gz as f32).unwrap() * radius;
        let rc = radius + 0.75;
        ((rc - d) / (falloff.clamp(0.0, 1.0) * rc).max(1e-4)).clamp(0.0, 1.0)
    }
}

fn block_of(cx: i32, cz: i32) -> usize {
    (cx as usize / BLOCK_CELLS) * 8 + cz as usize / BLOCK_CELLS
}

/// Paints into `mcl`. Cells outside the 256x256 grid are ignored. Returns what changed (0 cells and 0 corners = nothing to undo).
pub fn paint_texture(mcl: &mut Mcl, p: &TexPaint) -> Result<PaintReport> {
    if matches!(p.mode, TexMode::Layer1 | TexMode::Layer2) {
        let ok = (1..=255).contains(&p.tex) && (p.tex as usize) < mcl.textures.len() && !mcl.textures[p.tex as usize].is_empty();
        if !ok {
            return Err(Error::new(format!("texture {} does not exist (1..{}), is a NULL texture or has an id above 255", p.tex, mcl.textures.len().min(256) - 1)));
        }
    }
    if !(0.0..=1.0).contains(&p.strength) || !(0.0..=1.0).contains(&p.falloff) {
        return Err(Error::new("strength and falloff must be 0..1"));
    }
    if let Shape::Brush { radius, .. } = p.shape {
        if !(radius > 0.0) {
            return Err(Error::new("radius must be > 0"));
        }
    }
    let b = p.shape.bounds();
    let (x0, z0, x1, z1) = (b.x0.max(0), b.z0.max(0), b.x1.min(255), b.z1.min(255));
    let mut rep = PaintReport::default();
    if x0 > x1 || z0 > z1 {
        return Ok(rep);
    }
    // blocks of the cells that may change, and of their neighbours (a corner alpha is shared by up to four cells)
    let mut want: Vec<usize> = Vec::new();
    for bx in (x0 - 1).max(0) / 32..=(x1 + 1).min(255) / 32 {
        for bz in (z0 - 1).max(0) / 32..=(z1 + 1).min(255) / 32 {
            want.push(bx as usize * 8 + bz as usize);
        }
    }
    let mut ex = extract_blocks(mcl, Some(&want));
    rep.skipped_blocks = ex.bad_blocks.clone();
    let usable = |cx: i32, cz: i32| (0..256).contains(&cx) && (0..256).contains(&cz) && !ex.bad_blocks.contains(&block_of(cx, cz));
    let old = (ex.layers.tile1.clone(), ex.layers.tile2.clone(), ex.layers.alpha.clone());
    let (a_dim, h_dim) = (A_DIM, H_DIM);
    let had_detail = |lay: &Vec<u8>, gx: i32, gz: i32| [(gx - 1, gz - 1), (gx, gz - 1), (gx - 1, gz), (gx, gz)].iter().any(|&(cx, cz)| (0..256).contains(&cx) && (0..256).contains(&cz) && lay[cx as usize * a_dim + cz as usize] != 0);
    // a corner is editable when every cell around it lies in a usable block
    let corner_ok = |gx: i32, gz: i32| [(gx - 1, gz - 1), (gx, gz - 1), (gx - 1, gz), (gx, gz)].iter().all(|&(cx, cz)| !(0..256).contains(&cx) || !(0..256).contains(&cz) || usable(cx, cz));
    let cells: Vec<(i32, i32)> = (x0..=x1).flat_map(|cx| (z0..=z1).map(move |cz| (cx, cz))).filter(|&(cx, cz)| p.shape.has_cell(cx, cz) && usable(cx, cz)).collect();
    let mut corner_set: Vec<(i32, i32)> = Vec::new();
    for &(cx, cz) in &cells {
        for (dx, dz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            corner_set.push((cx + dx, cz + dz));
        }
    }
    corner_set.sort();
    corner_set.dedup();
    let corner_set: Vec<(i32, i32)> = corner_set.into_iter().filter(|&(gx, gz)| corner_ok(gx, gz)).collect();
    let lay = &mut ex.layers;
    match p.mode {
        TexMode::Layer1 | TexMode::EraseLayer1 => {
            for &(cx, cz) in &cells {
                lay.tile1[cx as usize * a_dim + cz as usize] = if p.mode == TexMode::Layer1 { p.tex as u8 } else { 0 };
            }
        }
        TexMode::Layer2 => {
            for &(cx, cz) in &cells {
                lay.tile2[cx as usize * a_dim + cz as usize] = p.tex as u8;
            }
        }
        TexMode::Alpha => {}
    }
    if p.mode != TexMode::EraseLayer1 {
        for &(gx, gz) in &corner_set {
            let w = p.shape.corner_weight(gx, gz, p.falloff) * p.strength;
            let k = gx as usize * h_dim + gz as usize;
            let detail_before = had_detail(&old.0, gx, gz);
            let cur = if detail_before { old.2[k] as f32 } else { 255.0 };
            // alpha = weight of tile2: layer 1 paints toward 0, layer 2 and the alpha mode toward their targets
            let target = match p.mode {
                TexMode::Layer1 => 0.0,
                TexMode::Layer2 => 255.0,
                _ => p.alpha as f32,
            };
            if p.mode == TexMode::Alpha && !detail_before {
                continue;
            }
            if p.mode == TexMode::Layer2 && !detail_before {
                continue;
            }
            lay.alpha[k] = (cur + (target - cur) * w).round().clamp(0.0, 255.0) as u8;
        }
    }
    // corners that lost their last detail cell keep a stale alpha; it is not stored (no face), nothing to do.
    // diff -> blocks to regenerate
    let mut dirty: Vec<usize> = Vec::new();
    let mut mark = |cx: i32, cz: i32| {
        if (0..256).contains(&cx) && (0..256).contains(&cz) {
            let j = block_of(cx, cz);
            if !dirty.contains(&j) {
                dirty.push(j);
            }
        }
    };
    for cx in x0 - 1..=x1 + 1 {
        for cz in z0 - 1..=z1 + 1 {
            if !(0..256).contains(&cx) || !(0..256).contains(&cz) {
                continue;
            }
            let k = cx as usize * a_dim + cz as usize;
            if lay.tile1[k] != old.0[k] || lay.tile2[k] != old.1[k] {
                rep.cells += 1;
                mark(cx, cz);
            }
        }
    }
    for gx in x0..=x1 + 1 {
        for gz in z0..=z1 + 1 {
            let k = gx as usize * h_dim + gz as usize;
            // only corners of detail cells are stored; a changed value elsewhere has no mesh to show it
            if lay.alpha[k] != old.2[k] && had_detail(&lay.tile1, gx, gz) {
                rep.corners += 1;
                for (dx, dz) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
                    mark(gx + dx, gz + dz);
                }
            }
        }
    }
    dirty.retain(|j| want.contains(j) && !ex.bad_blocks.contains(j));
    dirty.sort();
    for &j in &dirty {
        mcl.blocks[j] = build_block(&ex.layers, &ex.heights, (mcl.index_x, mcl.index_z), j / 8, j % 8);
    }
    rep.blocks = dirty.len();
    Ok(rep)
}

/// Appends a DXT1 DDS to the texture table and returns its id. An identical entry that exists already is reused.
/// Ids are limited to 255 because the face layers store them in one byte.
pub fn add_texture(mcl: &mut Mcl, dds: Vec<u8>) -> Result<(usize, bool)> {
    match dxt::dds_info(&dds) {
        Some((w, h, cc)) if &cc == b"DXT1" && w >= 4 && h >= 4 && w.is_power_of_two() && h.is_power_of_two() => {}
        Some((_, _, cc)) => return Err(Error::new(format!("texture must be DXT1 with power-of-two size, found {:?}", String::from_utf8_lossy(&cc)))),
        None => return Err(Error::new("not a DDS texture")),
    }
    if let Some(i) = mcl.textures.iter().position(|t| *t == dds) {
        return Ok((i, false));
    }
    if mcl.textures.len() > 255 {
        return Err(Error::new("texture table is full (ids are limited to 0..255)"));
    }
    mcl.textures.push(dds);
    Ok((mcl.textures.len() - 1, true))
}

impl crate::edit::Editor {
    /// One undo step (nested in a stroke: part of it); nothing is recorded when the dab changes nothing.
    pub fn paint_texture(&mut self, p: &TexPaint) -> Result<(crate::edit::Report, PaintReport)> {
        let mut out = PaintReport::default();
        let r = self.modify("texture paint", |m| {
            out = paint_texture(m, p)?;
            Ok(out.cells + out.corners)
        })?;
        let text = format!(
            "{:?}: {} cells and {} corner alphas changed in {} blocks{}",
            p.mode,
            out.cells,
            out.corners,
            out.blocks,
            if out.skipped_blocks.is_empty() { String::new() } else { format!(" (skipped blocks without a plain cell grid: {:?})", out.skipped_blocks) }
        );
        Ok((crate::edit::Report { summary: text, changed: r.changed }, out))
    }

    /// Adds a DXT1 DDS to the texture table (undoable); returns its id and whether it was new.
    pub fn add_texture(&mut self, dds: Vec<u8>) -> Result<(usize, bool)> {
        let mut res = (0, false);
        self.modify("texture added", |m| {
            res = add_texture(m, dds)?;
            Ok(res.1 as usize)
        })?;
        Ok(res)
    }
}
