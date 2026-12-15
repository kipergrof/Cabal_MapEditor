//! Small raster helpers on square x-major grids (`[x * n + z]`).

/// Mean over a (2r+1)^2 window, edges clamped to the grid (summed-area table).
pub fn box_mean(v: &[f32], n: usize, r: usize) -> Vec<f32> {
    let mut s = vec![0f64; (n + 1) * (n + 1)];
    for x in 0..n {
        for z in 0..n {
            s[(x + 1) * (n + 1) + z + 1] = v[x * n + z] as f64 + s[x * (n + 1) + z + 1] + s[(x + 1) * (n + 1) + z] - s[x * (n + 1) + z];
        }
    }
    let mut out = vec![0f32; n * n];
    for x in 0..n {
        for z in 0..n {
            let (x0, x1, z0, z1) = (x.saturating_sub(r), (x + r + 1).min(n), z.saturating_sub(r), (z + r + 1).min(n));
            let sum = s[x1 * (n + 1) + z1] - s[x0 * (n + 1) + z1] - s[x1 * (n + 1) + z0] + s[x0 * (n + 1) + z0];
            out[x * n + z] = (sum / ((x1 - x0) * (z1 - z0)) as f64) as f32;
        }
    }
    out
}

/// 1D squared-distance transform (Felzenszwalb & Huttenlocher).
fn dt1(f: &[f64], out: &mut [f64]) {
    let n = f.len();
    let mut v = vec![0usize; n];
    let mut zb = vec![0f64; n + 1];
    let mut k = 0usize;
    zb[0] = f64::NEG_INFINITY;
    zb[1] = f64::INFINITY;
    for q in 1..n {
        let mut s;
        loop {
            let p = v[k];
            s = ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64)) / (2.0 * (q as f64 - p as f64));
            if s <= zb[k] && k > 0 {
                k -= 1;
            } else {
                break;
            }
        }
        k += 1;
        v[k] = q;
        zb[k] = s;
        zb[k + 1] = f64::INFINITY;
    }
    k = 0;
    for (q, o) in out.iter_mut().enumerate() {
        while zb[k + 1] < q as f64 {
            k += 1;
        }
        let d = q as f64 - v[k] as f64;
        *o = d * d + f[v[k]];
    }
}

/// Euclidean distance (cells) from each `true` cell to the nearest `false` cell; cells outside the grid count as
/// `false` when `edge_is_wall`.
pub fn edt(inside: &[bool], n: usize, edge_is_wall: bool) -> Vec<f32> {
    let big = 1e12f64;
    let pad = if edge_is_wall { 1 } else { 0 };
    let m = n + 2 * pad;
    let mut g = vec![0f64; m * m];
    for x in 0..n {
        for z in 0..n {
            g[(x + pad) * m + z + pad] = if inside[x * n + z] { big } else { 0.0 };
        }
    }
    let mut tmp = vec![0f64; m];
    // along z
    for x in 0..m {
        let row: Vec<f64> = g[x * m..x * m + m].to_vec();
        dt1(&row, &mut tmp);
        g[x * m..x * m + m].copy_from_slice(&tmp);
    }
    // along x
    let mut col = vec![0f64; m];
    for z in 0..m {
        for x in 0..m {
            col[x] = g[x * m + z];
        }
        dt1(&col, &mut tmp);
        for x in 0..m {
            g[x * m + z] = tmp[x];
        }
    }
    let mut out = vec![0f32; n * n];
    for x in 0..n {
        for z in 0..n {
            out[x * n + z] = g[(x + pad) * m + z + pad].min(big).sqrt() as f32;
        }
    }
    out
}

/// 8-connected components of `mask`; label 0 = background, 1.. = components. Returns (labels, sizes) with sizes[0] = 0.
pub fn label(mask: &[bool], n: usize, eight: bool) -> (Vec<u32>, Vec<usize>) {
    let mut lab = vec![0u32; n * n];
    let mut sizes = vec![0usize];
    let mut stack = Vec::new();
    for s in 0..n * n {
        if !mask[s] || lab[s] != 0 {
            continue;
        }
        let id = sizes.len() as u32;
        let mut cnt = 0;
        lab[s] = id;
        stack.push(s);
        while let Some(i) = stack.pop() {
            cnt += 1;
            let (x, z) = ((i / n) as i32, (i % n) as i32);
            for (dx, dz) in NB8 {
                if !eight && dx != 0 && dz != 0 {
                    continue;
                }
                let (a, b) = (x + dx, z + dz);
                if a < 0 || b < 0 || a >= n as i32 || b >= n as i32 {
                    continue;
                }
                let j = a as usize * n + b as usize;
                if mask[j] && lab[j] == 0 {
                    lab[j] = id;
                    stack.push(j);
                }
            }
        }
        sizes.push(cnt);
    }
    (lab, sizes)
}

pub const NB8: [(i32, i32); 8] = [(-1, -1), (-1, 0), (-1, 1), (0, -1), (0, 1), (1, -1), (1, 0), (1, 1)];

/// Zhang-Suen thinning: one-cell-wide skeleton of `mask` (8-connected).
pub fn thin(mask: &[bool], n: usize) -> Vec<bool> {
    let mut m = mask.to_vec();
    let at = |m: &[bool], x: i32, z: i32| x >= 0 && z >= 0 && x < n as i32 && z < n as i32 && m[x as usize * n + z as usize];
    loop {
        let mut changed = false;
        for pass in 0..2 {
            let mut del = Vec::new();
            for x in 0..n as i32 {
                for z in 0..n as i32 {
                    if !m[x as usize * n + z as usize] {
                        continue;
                    }
                    // p2..p9 clockwise starting north (x-1)
                    let p = [at(&m, x - 1, z), at(&m, x - 1, z + 1), at(&m, x, z + 1), at(&m, x + 1, z + 1), at(&m, x + 1, z), at(&m, x + 1, z - 1), at(&m, x, z - 1), at(&m, x - 1, z - 1)];
                    let b = p.iter().filter(|v| **v).count();
                    if !(2..=6).contains(&b) {
                        continue;
                    }
                    let a = (0..8).filter(|&i| !p[i] && p[(i + 1) % 8]).count();
                    if a != 1 {
                        continue;
                    }
                    let ok = if pass == 0 { !(p[0] && p[2] && p[4]) && !(p[2] && p[4] && p[6]) } else { !(p[0] && p[2] && p[6]) && !(p[0] && p[4] && p[6]) };
                    if ok {
                        del.push(x as usize * n + z as usize);
                    }
                }
            }
            if !del.is_empty() {
                changed = true;
                for i in del {
                    m[i] = false;
                }
            }
        }
        if !changed {
            return m;
        }
    }
}

/// Dilation of `mask` by a disk of radius `r` cells.
pub fn dilate(mask: &[bool], n: usize, r: f32) -> Vec<bool> {
    let inv: Vec<bool> = mask.iter().map(|b| !b).collect();
    let d = edt(&inv, n, false);
    d.iter().map(|v| *v <= r).collect()
}

/// Percentile (0..100) of a slice by sorting a copy; 0 for an empty slice.
pub fn pct(v: &[f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    let mut s: Vec<f32> = v.iter().copied().filter(|x| x.is_finite()).collect();
    if s.is_empty() {
        return 0.0;
    }
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = ((p / 100.0) * (s.len() - 1) as f32).round() as usize;
    s[i.min(s.len() - 1)]
}

/// p10 / p50 / p90 rounded for the profile.
pub fn p3(v: &[f32]) -> [f32; 3] {
    [round(pct(v, 10.0), 2), round(pct(v, 50.0), 2), round(pct(v, 90.0), 2)]
}

pub fn round(v: f32, digits: i32) -> f32 {
    let k = 10f32.powi(digits);
    (v * k).round() / k
}

/// Writes an RGB image; `rgb` row-major with `w` columns.
pub fn write_png(path: &std::path::Path, w: usize, h: usize, rgb: &[u8]) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().and_then(|mut wr| wr.write_image_data(rgb)).map_err(|e| e.to_string())
}

pub fn png_bytes(w: usize, h: usize, rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w as u32, h as u32);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().unwrap();
        wr.write_image_data(rgb).unwrap();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edt_matches_brute_force() {
        let n = 20;
        let mask: Vec<bool> = (0..n * n).map(|i| (i * 7919 % 13) != 0).collect();
        let d = edt(&mask, n, true);
        for x in 0..n {
            for z in 0..n {
                let mut best = f32::MAX;
                for a in -1..=n as i32 {
                    for b in -1..=n as i32 {
                        let outside = a < 0 || b < 0 || a >= n as i32 || b >= n as i32;
                        if outside || !mask[a as usize * n + b as usize] {
                            best = best.min((((a - x as i32).pow(2) + (b - z as i32).pow(2)) as f32).sqrt());
                        }
                    }
                }
                let want = if mask[x * n + z] { best } else { 0.0 };
                assert!((d[x * n + z] - want).abs() < 1e-3, "{x},{z}: {} vs {}", d[x * n + z], want);
            }
        }
    }

    #[test]
    fn thinning_of_a_bar_is_a_line() {
        let n = 30;
        let mask: Vec<bool> = (0..n * n).map(|i| (10..15).contains(&(i % n)) && (3..27).contains(&(i / n))).collect();
        let s = thin(&mask, n);
        for x in 6..24 {
            assert_eq!((0..n).filter(|z| s[x * n + z]).count(), 1, "row {x}");
        }
    }
}
