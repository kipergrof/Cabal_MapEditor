//! Grid helpers on the map layout: 257x257 height vertices `[x*257+z]`, 256x256 cells `[cx*256+cz]`.
use cabal_map::mcl::{A_DIM, H_DIM};

pub const N: usize = H_DIM;
pub const C: usize = A_DIM;

pub fn vi(x: usize, z: usize) -> usize {
    x * N + z
}
pub fn ci(x: usize, z: usize) -> usize {
    x * C + z
}

/// Height range over the four corners of a cell (world units per 100-unit cell): the slope measure used throughout,
/// the same one as the map check's "extremely steep" rule.
pub fn cell_rise(h: &[f32], cx: usize, cz: usize) -> f32 {
    let v = [h[vi(cx, cz)], h[vi(cx + 1, cz)], h[vi(cx, cz + 1)], h[vi(cx + 1, cz + 1)]];
    let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |a, b| (a.0.min(*b), a.1.max(*b)));
    hi - lo
}

pub fn rises(h: &[f32]) -> Vec<f32> {
    let mut r = vec![0.0; C * C];
    for cx in 0..C {
        for cz in 0..C {
            r[ci(cx, cz)] = cell_rise(h, cx, cz);
        }
    }
    r
}

/// Separable box blur of radius `r` on a square `dim` grid (edges clamp). Repeated 3 times it approximates a Gaussian.
pub fn blur(src: &[f32], dim: usize, r: usize) -> Vec<f32> {
    if r == 0 {
        return src.to_vec();
    }
    let mut tmp = vec![0.0f32; src.len()];
    let mut out = vec![0.0f32; src.len()];
    let pass = |inp: &[f32], out: &mut [f32], along_x: bool| {
        for a in 0..dim {
            let at = |b: isize| -> f32 {
                let b = b.clamp(0, dim as isize - 1) as usize;
                if along_x { inp[b * dim + a] } else { inp[a * dim + b] }
            };
            let mut s: f32 = (-(r as isize)..=r as isize).map(at).sum();
            for b in 0..dim {
                let k = if along_x { b * dim + a } else { a * dim + b };
                out[k] = s / (2 * r + 1) as f32;
                s += at(b as isize + r as isize + 1) - at(b as isize - r as isize);
            }
        }
    };
    pass(src, &mut tmp, true);
    pass(&tmp, &mut out, false);
    out
}

pub fn gauss(src: &[f32], dim: usize, r: usize) -> Vec<f32> {
    let a = blur(src, dim, r);
    let b = blur(&a, dim, r);
    blur(&b, dim, r)
}

/// Chamfer distance (cells, 1 / 1.414 steps) to the nearest `true` cell; `f32::MAX` when there is none.
pub fn distance(seed: &[bool], dim: usize) -> Vec<f32> {
    let mut d: Vec<f32> = seed.iter().map(|&s| if s { 0.0 } else { f32::MAX }).collect();
    let s2 = std::f32::consts::SQRT_2;
    let get = |d: &Vec<f32>, x: isize, z: isize| if x < 0 || z < 0 || x >= dim as isize || z >= dim as isize { f32::MAX } else { d[x as usize * dim + z as usize] };
    for x in 0..dim as isize {
        for z in 0..dim as isize {
            let k = x as usize * dim + z as usize;
            let m = get(&d, x - 1, z).min(get(&d, x, z - 1)) + 1.0;
            let m = m.min(get(&d, x - 1, z - 1).min(get(&d, x - 1, z + 1)) + s2);
            if m < d[k] {
                d[k] = m;
            }
        }
    }
    for x in (0..dim as isize).rev() {
        for z in (0..dim as isize).rev() {
            let k = x as usize * dim + z as usize;
            let m = get(&d, x + 1, z).min(get(&d, x, z + 1)) + 1.0;
            let m = m.min(get(&d, x + 1, z + 1).min(get(&d, x + 1, z - 1)) + s2);
            if m < d[k] {
                d[k] = m;
            }
        }
    }
    d
}

/// 4-connected components of the `true` cells of a `C`x`C` mask, labels 1.., 0 = not in the mask. Returns (labels, sizes) with `sizes[0] = 0`.
pub fn components(mask: &[bool]) -> (Vec<u32>, Vec<usize>) {
    let mut lab = vec![0u32; C * C];
    let mut sizes = vec![0usize];
    let mut stack = Vec::new();
    for s in 0..C * C {
        if !mask[s] || lab[s] != 0 {
            continue;
        }
        let id = sizes.len() as u32;
        let mut n = 0;
        lab[s] = id;
        stack.push(s);
        while let Some(k) = stack.pop() {
            n += 1;
            let (x, z) = (k / C, k % C);
            let mut visit = |nx: usize, nz: usize| {
                let j = ci(nx, nz);
                if mask[j] && lab[j] == 0 {
                    lab[j] = id;
                    stack.push(j);
                }
            };
            if x > 0 {
                visit(x - 1, z);
            }
            if x + 1 < C {
                visit(x + 1, z);
            }
            if z > 0 {
                visit(x, z - 1);
            }
            if z + 1 < C {
                visit(x, z + 1);
            }
        }
        sizes.push(n);
    }
    (lab, sizes)
}

/// Cell mask -> vertex weight: a vertex is in when any of its (up to four) cells is.
pub fn cells_to_vertices(m: &[bool]) -> Vec<bool> {
    let mut v = vec![false; N * N];
    for x in 0..N {
        for z in 0..N {
            v[vi(x, z)] = [(x.wrapping_sub(1), z.wrapping_sub(1)), (x, z.wrapping_sub(1)), (x.wrapping_sub(1), z), (x, z)].iter().any(|&(cx, cz)| cx < C && cz < C && m[ci(cx, cz)]);
        }
    }
    v
}

pub fn percentile(v: &mut [f32], p: f32) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[((v.len() - 1) as f32 * p).round() as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_and_components() {
        let mut m = vec![false; C * C];
        m[ci(10, 10)] = true;
        let d = distance(&m, C);
        assert_eq!(d[ci(10, 10)], 0.0);
        assert_eq!(d[ci(13, 10)], 3.0);
        assert!((d[ci(12, 12)] - 2.0 * std::f32::consts::SQRT_2).abs() < 1e-4);
        m[ci(11, 10)] = true;
        m[ci(50, 50)] = true;
        let (lab, sizes) = components(&m);
        assert_eq!(sizes.len(), 3);
        assert_eq!(lab[ci(10, 10)], lab[ci(11, 10)]);
        assert_ne!(lab[ci(10, 10)], lab[ci(50, 50)]);
    }

    #[test]
    fn blur_keeps_mean_of_constant() {
        let v = vec![5.0; C * C];
        assert!(gauss(&v, C, 3).iter().all(|x| (x - 5.0).abs() < 1e-4));
    }
}
