//! Measuring a generated minimap against an original: luminance correlation, the 8-orientation search with a scale/offset
//! fit, and tone statistics. This is how the layout constants in `layout` and the "match originals" preset were derived.
use crate::raster::Raster;
use crate::Canvas;

pub fn luma(c: &Canvas) -> Vec<f32> {
    c.rgba.chunks_exact(4).map(|p| 0.299 * p[0] as f32 + 0.587 * p[1] as f32 + 0.114 * p[2] as f32).collect()
}

/// Normalised cross-correlation of two equally long series (-1..1; 0 when one is constant).
pub fn ncc(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len() as f64;
    if a.len() < 2 {
        return 0.0;
    }
    let (ma, mb) = (a.iter().map(|&v| v as f64).sum::<f64>() / n, b.iter().map(|&v| v as f64).sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (*x as f64 - ma, *y as f64 - mb);
        sab += x * y;
        saa += x * x;
        sbb += y * y;
    }
    if saa < 1e-9 || sbb < 1e-9 {
        return 0.0;
    }
    (sab / (saa * sbb).sqrt()) as f32
}

/// Correlation of two same-size images over the pixels that are opaque (alpha >= 128) in both.
pub fn correlate(orig: &Canvas, gen: &Canvas) -> f32 {
    assert_eq!((orig.w, orig.h), (gen.w, gen.h));
    let (lo, lg) = (luma(orig), luma(gen));
    let (mut a, mut b) = (Vec::new(), Vec::new());
    for i in 0..lo.len() {
        if orig.rgba[i * 4 + 3] >= 128 && gen.rgba[i * 4 + 3] >= 128 {
            a.push(lo[i]);
            b.push(lg[i]);
        }
    }
    ncc(&a, &b)
}

/// One of the 8 flips / rotations: bit 0 swaps the axes, bit 1 mirrors u, bit 2 mirrors v (applied to unit map coordinates
/// u = x / 256, v = z / 256 in this order).
pub fn orient(o: u8, u: f32, v: f32) -> (f32, f32) {
    let (mut u, mut v) = (u, v);
    if o & 1 != 0 {
        std::mem::swap(&mut u, &mut v);
    }
    if o & 2 != 0 {
        u = 1.0 - u;
    }
    if o & 4 != 0 {
        v = 1.0 - v;
    }
    (u, v)
}

fn inverse_orient(o: u8, mut u: f32, mut v: f32) -> (f32, f32) {
    if o & 4 != 0 {
        v = 1.0 - v;
    }
    if o & 2 != 0 {
        u = 1.0 - u;
    }
    if o & 1 != 0 {
        std::mem::swap(&mut u, &mut v);
    }
    (u, v)
}

/// A placement hypothesis: orientation, edge of the drawn map and its top-left corner, all in original pixels.
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub orient: u8,
    pub sx: f32,
    pub sy: f32,
    pub ox: f32,
    pub oy: f32,
    pub ncc: f32,
}

/// Correlation of `orig` (luminance `lo`) with the map-space render `r` under the placement `f`, sampling the original every `step` px.
pub fn score(orig: &Canvas, lo: &[f32], r: &Raster, rl: &[f32], f: &Fit, step: f32) -> f32 {
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let ppc = r.ppc as f32;
    let (w, h) = (orig.w as f32, orig.h as f32);
    let mut y = f.oy.max(0.0);
    while y < (f.oy + f.sy).min(h - 1.0) {
        let mut x = f.ox.max(0.0);
        while x < (f.ox + f.sx).min(w - 1.0) {
            let (u, v) = inverse_orient(f.orient, (x - f.ox) / f.sx, (y - f.oy) / f.sy);
            let (cx, cz) = (u * 256.0, v * 256.0);
            let (ix, iz) = ((cx as usize).min(255), (cz as usize).min(255));
            if r.footprint[iz * 256 + ix] {
                let (px, py) = ((cx * ppc).clamp(0.0, 256.0 * ppc - 1.001), (cz * ppc).clamp(0.0, 256.0 * ppc - 1.001));
                let (x0, y0) = (px as usize, py as usize);
                let (tx, ty) = (px - x0 as f32, py - y0 as f32);
                let side = r.image.w;
                let g = |i: usize, j: usize| rl[j * side + i];
                let val = (g(x0, y0) * (1.0 - tx) + g(x0 + 1, y0) * tx) * (1.0 - ty) + (g(x0, y0 + 1) * (1.0 - tx) + g(x0 + 1, y0 + 1) * tx) * ty;
                a.push(lo[(y as usize) * orig.w + x as usize]);
                b.push(val);
            }
            x += step;
        }
        y += step;
    }
    if a.len() < 400 {
        return -2.0;
    }
    ncc(&a, &b)
}

/// Coarse search over the 8 orientations and the scale (edge 0.70..0.95 of the image) and offset, then a coordinate-descent
/// refinement of the best one. Returns the best fit per orientation, best first.
pub fn search(orig: &Canvas, r: &Raster) -> Vec<Fit> {
    let (lo, rl) = (luma(orig), luma(&r.image));
    let k = orig.w as f32 / 512.0;
    let step = 4.0 * k;
    let sizes: Vec<f32> = (0..=20).map(|i| (1.55 + i as f32 * 0.02) * 256.0 * k).collect();
    let jobs: Vec<(u8, f32)> = (0..8u8).flat_map(|o| sizes.iter().map(move |&s| (o, s))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let out = std::sync::Mutex::new(Vec::<Fit>::new());
    std::thread::scope(|sc| {
        for _ in 0..crate::objects::threads() {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let Some(&(o, s)) = jobs.get(i) else { break };
                let mut best = Fit { orient: o, sx: s, sy: s, ox: 0.0, oy: 0.0, ncc: -2.0 };
                let (lo_off, hi_off) = (-0.15 * orig.w as f32, orig.w as f32 - s + 0.15 * orig.w as f32);
                let mut ox = lo_off;
                while ox <= hi_off {
                    let mut oy = lo_off;
                    while oy <= hi_off {
                        let f = Fit { ox, oy, ncc: 0.0, ..best };
                        let c = score(orig, &lo, r, &rl, &f, step);
                        if c > best.ncc {
                            best = Fit { ncc: c, ..f };
                        }
                        oy += step;
                    }
                    ox += step;
                }
                out.lock().unwrap().push(best);
            });
        }
    });
    let all = out.into_inner().unwrap();
    let mut per: Vec<Fit> = (0..8u8).filter_map(|o| all.iter().filter(|f| f.orient == o).copied().max_by(|a, b| a.ncc.total_cmp(&b.ncc))).collect();
    per.sort_by(|a, b| b.ncc.total_cmp(&a.ncc));
    if let Some(best) = per.first().copied() {
        per[0] = refine(orig, &lo, r, &rl, best);
    }
    per
}

/// Coordinate descent over (sx, sy, ox, oy) from a start fit.
pub fn refine(orig: &Canvas, lo: &[f32], r: &Raster, rl: &[f32], start: Fit) -> Fit {
    let k = orig.w as f32 / 512.0;
    let step = 3.0 * k;
    let mut f = Fit { ncc: score(orig, lo, r, rl, &start, step), ..start };
    let mut st = [0.01 * f.sx, 0.01 * f.sy, 2.0 * k, 2.0 * k];
    for _ in 0..80 {
        let mut improved = false;
        for i in 0..4 {
            for dir in [-1.0f32, 1.0] {
                let mut q = f;
                match i {
                    0 => q.sx += dir * st[0],
                    1 => q.sy += dir * st[1],
                    2 => q.ox += dir * st[2],
                    _ => q.oy += dir * st[3],
                }
                q.ncc = score(orig, lo, r, rl, &q, step);
                if q.ncc > f.ncc + 1e-5 {
                    f = q;
                    improved = true;
                }
            }
        }
        if !improved {
            let mut any = false;
            for (i, s) in st.iter_mut().enumerate() {
                *s *= 0.5;
                if *s > if i < 2 { 0.0004 * f.sx } else { 0.1 } {
                    any = true;
                }
            }
            if !any {
                break;
            }
        }
    }
    f
}

/// Mean and standard deviation of luminance and mean saturation over the opaque pixels.
#[derive(Clone, Copy, Debug, Default)]
pub struct Tone {
    pub mean: f32,
    pub std: f32,
    pub sat: f32,
}

pub fn tone(c: &Canvas) -> Tone {
    let (mut s, mut s2, mut sat, mut n) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for p in c.rgba.chunks_exact(4).filter(|p| p[3] >= 128) {
        let l = 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
        let mx = p[0].max(p[1]).max(p[2]) as f64;
        let mn = p[0].min(p[1]).min(p[2]) as f64;
        s += l;
        s2 += l * l;
        sat += if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
        n += 1.0;
    }
    if n == 0.0 {
        return Tone::default();
    }
    let m = s / n;
    Tone { mean: m as f32, std: (s2 / n - m * m).max(0.0).sqrt() as f32, sat: (sat / n) as f32 }
}

/// Pixels (every `stride`-th) that are opaque in both images, as RGB triples.
fn pairs(orig: &Canvas, gen: &Canvas, stride: usize) -> Vec<([f32; 3], [f32; 3])> {
    let mut v = Vec::new();
    for y in (0..orig.h).step_by(stride) {
        for x in (0..orig.w).step_by(stride) {
            let (o, g) = (orig.get(x, y), gen.get(x, y));
            if o[3] >= 128 && g[3] >= 128 {
                v.push(([o[0] as f32, o[1] as f32, o[2] as f32], [g[0] as f32, g[1] as f32, g[2] as f32]));
            }
        }
    }
    v
}

fn stats(px: impl Iterator<Item = [f32; 3]>) -> (f32, f32, f32) {
    let (mut s, mut s2, mut sat, mut n) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
    for p in px {
        let l = 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64;
        let mx = p[0].max(p[1]).max(p[2]) as f64;
        let mn = p[0].min(p[1]).min(p[2]) as f64;
        s += l;
        s2 += l * l;
        sat += if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
        n += 1.0;
    }
    if n == 0.0 {
        return (0.0, 0.0, 0.0);
    }
    let m = s / n;
    (m as f32, (s2 / n - m * m).max(0.0).sqrt() as f32, (sat / n) as f32)
}

/// Grid search of (brightness, offset, saturation) so that the tone statistics (mean, spread, saturation of the luminance
/// over the pixels both images cover) of the generated images match the originals on average over all pairs.
/// Returns `(brightness, offset, saturation, residual)`; the pairs must be generated with the neutral style.
pub fn fit_tone(set: &[(Canvas, Canvas)]) -> (f32, f32, f32, f32) {
    let data: Vec<_> = set.iter().map(|(o, g)| (pairs(o, g, 4), stats(pairs(o, g, 4).into_iter().map(|p| p.0)))).collect();
    let mut best = (1.0, 0.0, 1.0, f32::MAX);
    for bi in 0..=10 {
        let brightness = 1.0 + bi as f32 * 0.1;
        for oi in 0..=16 {
            let offset = oi as f32 * 5.0;
            for si in 0..=10 {
                let saturation = 0.6 + si as f32 * 0.1;
                let st = crate::style::Style { brightness, offset, saturation, ..crate::style::Style::of(crate::style::Preset::Plain) };
                let mut cost = 0.0;
                for (px, target) in &data {
                    let got = stats(px.iter().map(|p| crate::style::tone(p.1, &st)));
                    cost += ((got.0 - target.0) / 40.0).powi(2) + ((got.1 - target.1) / 40.0).powi(2) + ((got.2 - target.2) / 0.25).powi(2);
                }
                cost /= data.len().max(1) as f32;
                if cost < best.3 {
                    best = (brightness, offset, saturation, cost);
                }
            }
        }
    }
    best
}
