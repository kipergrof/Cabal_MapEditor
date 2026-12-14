//! Agreement of the autofill proposal with the blocked cells that are already in a map (the original designers'
//! choices). Cells are only judged near entities: terrain cliffs and map borders are blocked for other reasons.
use crate::autofill::{raster, ModelStore, Params, Raster};
use cabal_map::mcl::{Mcl, ATTR_BLOCKED, A_DIM};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Score {
    pub tp: usize,
    pub fp: usize,
    pub fn_: usize,
    pub tn: usize,
}

impl Score {
    pub fn precision(&self) -> f64 {
        if self.tp + self.fp == 0 { 0.0 } else { self.tp as f64 / (self.tp + self.fp) as f64 }
    }
    pub fn recall(&self) -> f64 {
        if self.tp + self.fn_ == 0 { 0.0 } else { self.tp as f64 / (self.tp + self.fn_) as f64 }
    }
    pub fn f1(&self) -> f64 {
        let (p, r) = (self.precision(), self.recall());
        if p + r == 0.0 { 0.0 } else { 2.0 * p * r / (p + r) }
    }
}

/// Cells within `near` cells (Chebyshev) of any touched cell.
pub fn near_region(touched: &[bool], near: usize) -> Vec<bool> {
    let n = A_DIM;
    // separable dilation
    let mut tmp = vec![false; n * n];
    for x in 0..n {
        for z in 0..n {
            if touched[x * n + z] {
                for dz in z.saturating_sub(near)..=(z + near).min(n - 1) {
                    tmp[x * n + dz] = true;
                }
            }
        }
    }
    let mut out = vec![false; n * n];
    for x in 0..n {
        for z in 0..n {
            if tmp[x * n + z] {
                for dx in x.saturating_sub(near)..=(x + near).min(n - 1) {
                    out[dx * n + z] = true;
                }
            }
        }
    }
    out
}

pub fn score(mcl: &Mcl, ras: &Raster, region: &[bool], p: &Params) -> Score {
    let mut s = Score::default();
    let proposal = ras.proposal(p);
    for c in (0..A_DIM * A_DIM).filter(|&c| region[c]) {
        let (want, have) = (proposal[c], mcl.attr[c] & ATTR_BLOCKED != 0);
        match (want, have) {
            (true, true) => s.tp += 1,
            (true, false) => s.fp += 1,
            (false, true) => s.fn_ += 1,
            (false, false) => s.tn += 1,
        }
    }
    s
}

#[derive(Clone, Debug)]
pub struct SweepRow {
    pub lo: f32,
    pub hi: f32,
    pub cover: f32,
    pub fill: u32,
    pub score: Score,
}

/// Where agreement is judged: near any geometry of an entity (`Touch`, at any height) or near the geometry inside a
/// fixed reference band (`Band`, the stricter reading: cells next to something that could block).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RegionKind {
    Touch,
    Band,
    /// `Band` without steep terrain cells (corner height range over `STEEP`), which designers block as cliffs.
    Flat,
}

/// Corner height range (world units) from which a cell counts as a cliff.
pub const STEEP: f32 = 60.0;

/// Fixed reference band so every parameter combination is judged on the same cells.
pub const REF_BAND: (f32, f32) = (20.0, 250.0);

pub fn region_for(mcl: &Mcl, store: &mut ModelStore, base: &Params, kind: RegionKind, near: usize) -> Vec<bool> {
    // all solid models, whatever the filters: excluding a model must show up as lost recall
    let p = Params { band_lo: REF_BAND.0, band_hi: REF_BAND.1, skip_blend: false, skip_additive: false, skip_alpha_test: false, include: Vec::new(), exclude: Vec::new(), ..base.clone() };
    let ras = raster(mcl, store, &p, None, None);
    match kind {
        RegionKind::Touch => near_region(&ras.touched, near),
        RegionKind::Band => near_region(&ras.mask.iter().map(|m| *m != 0).collect::<Vec<_>>(), near),
        RegionKind::Flat => {
            let mut r = near_region(&ras.mask.iter().map(|m| *m != 0).collect::<Vec<_>>(), near);
            for x in 0..A_DIM {
                for z in 0..A_DIM {
                    let h = [mcl.hget(x, z), mcl.hget(x + 1, z), mcl.hget(x, z + 1), mcl.hget(x + 1, z + 1)];
                    let (lo, hi) = (h.iter().cloned().fold(f32::MAX, f32::min), h.iter().cloned().fold(f32::MIN, f32::max));
                    if hi - lo > STEEP {
                        r[x * A_DIM + z] = false;
                    }
                }
            }
            r
        }
    }
}

/// Scores every band x cover combination (one raster per band).
pub fn sweep(mcl: &Mcl, store: &mut ModelStore, base: &Params, bands: &[(f32, f32)], covers: &[f32], fills: &[u32], region: &[bool]) -> (usize, Vec<SweepRow>) {
    let mut rows = Vec::new();
    for &(lo, hi) in bands {
        let p = Params { band_lo: lo, band_hi: hi, ..base.clone() };
        let ras = raster(mcl, store, &p, None, None);
        for &c in covers {
            for &f in fills {
                let q = Params { min_cover: c, fill_max: f, ..p.clone() };
                rows.push(SweepRow { lo, hi, cover: c, fill: f, score: score(mcl, &ras, region, &q) });
            }
        }
    }
    (region.iter().filter(|b| **b).count(), rows)
}

#[derive(Clone, Debug, Default)]
pub struct ModelRow {
    pub name: String,
    pub instances: usize,
    /// Cells this model alone fills to the threshold, split by whether the map has them blocked.
    pub own_agree: usize,
    pub own_extra: usize,
    /// Blocked cells in the region that this model touches while nobody proposes them.
    pub missed_touching: usize,
}

/// Per-model (and per-folder) disagreement at the given parameters.
pub fn per_model(mcl: &Mcl, store: &mut ModelStore, p: &Params, region: &[bool]) -> (Vec<ModelRow>, Vec<ModelRow>) {
    let all = raster(mcl, store, p, None, None);
    let all_prop = all.proposal(p);
    let mut by_stuff: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
    for (i, e) in mcl.entities.iter().enumerate() {
        by_stuff.entry(e.stuff).or_default().push(i);
    }
    let mut rows = Vec::new();
    for (stuff, ids) in by_stuff {
        let r = raster(mcl, store, p, Some(&ids), None);
        if r.entities_used == 0 {
            continue;
        }
        let prop = r.proposal(&Params { fill_max: 0, ..p.clone() });
        let mut row = ModelRow { name: mcl.stuff_name(stuff), instances: ids.len(), ..Default::default() };
        for c in (0..A_DIM * A_DIM).filter(|&c| region[c]) {
            let blocked = mcl.attr[c] & ATTR_BLOCKED != 0;
            if prop[c] {
                if blocked { row.own_agree += 1 } else { row.own_extra += 1 }
            } else if r.touched[c] && blocked && !all_prop[c] {
                row.missed_touching += 1;
            }
        }
        rows.push(row);
    }
    let mut folders: BTreeMap<String, ModelRow> = BTreeMap::new();
    for r in &rows {
        let parts: Vec<&str> = r.name.split(['\\', '/']).collect();
        let key = if parts.len() > 2 { parts[..parts.len() - 1].join("\\") } else { parts[0].to_string() };
        let f = folders.entry(key.clone()).or_insert_with(|| ModelRow { name: key, ..Default::default() });
        f.instances += r.instances;
        f.own_agree += r.own_agree;
        f.own_extra += r.own_extra;
        f.missed_touching += r.missed_touching;
    }
    (rows, folders.into_values().collect())
}

/// Top-down view with the proposal painted over it: yellow = would block, blue = would unblock, red = already blocked.
pub fn preview_png(mcl: &Mcl, rect: cabal_map::edit::Rect, size: u32, p: &crate::autofill::Preview) -> Result<Vec<u8>, String> {
    use cabal_map::render::{render_view, ViewOptions};
    let opts = ViewOptions { size, blocked: true, entities: true, ..Default::default() };
    let v = render_view(mcl, rect, &opts).map_err(|e| e.to_string())?;
    let dec = png::Decoder::new(std::io::Cursor::new(&v.png));
    let mut rd = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; rd.output_buffer_size()];
    let info = rd.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let ch = info.color_type.samples();
    let mut tint = vec![0u8; A_DIM * A_DIM];
    for &c in &p.would_block {
        tint[c as usize] = 1;
    }
    for &c in &p.would_unblock {
        tint[c as usize] = 2;
    }
    for y in 0..info.height as usize {
        for x in 0..info.width as usize {
            let (cx, cz) = ((rect.x0 as f32 + x as f32 / v.px_per_cell) as usize, (rect.z0 as f32 + y as f32 / v.px_per_cell) as usize);
            if cx >= A_DIM || cz >= A_DIM {
                continue;
            }
            let c = match tint[cx * A_DIM + cz] {
                1 => [255u8, 230, 0],
                2 => [40, 120, 255],
                _ => continue,
            };
            let o = (y * info.width as usize + x) * ch;
            for k in 0..3 {
                buf[o + k] = ((buf[o + k] as u32 + c[k] as u32 * 2) / 3) as u8;
            }
        }
    }
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, info.width, info.height);
        enc.set_color(info.color_type);
        enc.set_depth(info.bit_depth);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&buf[..info.buffer_size()]).map_err(|e| e.to_string())?;
    }
    Ok(out)
}
