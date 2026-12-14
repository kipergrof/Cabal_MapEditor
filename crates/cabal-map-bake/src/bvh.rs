//! Triangle BVH with a two-sided any-hit query (shadow rays).

#[derive(Clone, Copy)]
pub struct Tri {
    pub a: [f32; 3],
    pub e1: [f32; 3],
    pub e2: [f32; 3],
    /// `NO_ALPHA` or an index into the scene's alpha-test table.
    pub alpha: u32,
}

pub const NO_ALPHA: u32 = u32::MAX;

#[derive(Clone, Copy)]
struct Node {
    min: [f32; 3],
    max: [f32; 3],
    /// Inner: index of the right child (the left child is the next node). Leaf: first triangle.
    a: u32,
    /// Leaf: triangle count; inner: 0.
    n: u32,
}

pub struct Bvh {
    nodes: Vec<Node>,
    pub tris: Vec<Tri>,
}

const LEAF: usize = 4;

fn tri_bounds(t: &Tri) -> ([f32; 3], [f32; 3]) {
    let (mut lo, mut hi) = (t.a, t.a);
    for k in 0..3 {
        for p in [t.a[k] + t.e1[k], t.a[k] + t.e2[k]] {
            lo[k] = lo[k].min(p);
            hi[k] = hi[k].max(p);
        }
    }
    (lo, hi)
}

impl Bvh {
    pub fn build(tris: Vec<Tri>) -> Bvh {
        let n = tris.len();
        let mut b = Bvh { nodes: Vec::with_capacity(n / 2 + 1), tris: Vec::new() };
        if n == 0 {
            return b;
        }
        let bounds: Vec<([f32; 3], [f32; 3])> = tris.iter().map(tri_bounds).collect();
        let mut order: Vec<u32> = (0..n as u32).collect();
        b.split(&bounds, &mut order, 0, n);
        b.tris = order.iter().map(|&i| tris[i as usize]).collect();
        b
    }

    fn split(&mut self, bounds: &[([f32; 3], [f32; 3])], order: &mut [u32], first: usize, count: usize) -> usize {
        let idx = self.nodes.len();
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let (mut clo, mut chi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for &i in &order[..count] {
            let (l, h) = bounds[i as usize];
            for k in 0..3 {
                lo[k] = lo[k].min(l[k]);
                hi[k] = hi[k].max(h[k]);
                let c = 0.5 * (l[k] + h[k]);
                clo[k] = clo[k].min(c);
                chi[k] = chi[k].max(c);
            }
        }
        self.nodes.push(Node { min: lo, max: hi, a: first as u32, n: count as u32 });
        if count <= LEAF {
            return idx;
        }
        let ext = [chi[0] - clo[0], chi[1] - clo[1], chi[2] - clo[2]];
        let axis = if ext[0] >= ext[1] && ext[0] >= ext[2] { 0 } else if ext[1] >= ext[2] { 1 } else { 2 };
        if ext[axis] <= 0.0 {
            return idx;
        }
        let mid = count / 2;
        order[..count].select_nth_unstable_by(mid, |&p, &q| {
            let cp = bounds[p as usize].0[axis] + bounds[p as usize].1[axis];
            let cq = bounds[q as usize].0[axis] + bounds[q as usize].1[axis];
            cp.total_cmp(&cq)
        });
        let (l, r) = order[..count].split_at_mut(mid);
        self.split(bounds, l, first, mid);
        let right = self.split(bounds, r, first + mid, count - mid);
        self.nodes[idx].a = right as u32;
        self.nodes[idx].n = 0;
        idx
    }

    pub fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// Visits every triangle hit by the ray `o + t d`, `t` in (`tmin`, `tmax`); `f(tri, u, v)` returns true to stop.
    pub fn any_hit(&self, o: [f32; 3], d: [f32; 3], tmin: f32, tmax: f32, f: &mut impl FnMut(&Tri, f32, f32) -> bool) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let inv = [1.0 / d[0], 1.0 / d[1], 1.0 / d[2]];
        let mut stack = [0u32; 64];
        let mut sp = 1;
        stack[0] = 0;
        while sp > 0 {
            sp -= 1;
            let cur = stack[sp];
            let node = &self.nodes[cur as usize];
            let (mut t0, mut t1) = (tmin, tmax);
            for k in 0..3 {
                let (a, b) = ((node.min[k] - o[k]) * inv[k], (node.max[k] - o[k]) * inv[k]);
                let (a, b) = if a < b { (a, b) } else { (b, a) };
                // NaN (0 * inf) compares false and keeps the slab open
                if a > t0 {
                    t0 = a;
                }
                if b < t1 {
                    t1 = b;
                }
            }
            if t0 > t1 {
                continue;
            }
            if node.n > 0 {
                for t in &self.tris[node.a as usize..(node.a + node.n) as usize] {
                    if let Some((tt, u, v)) = hit_tri(t, o, d) {
                        if tt > tmin && tt < tmax && f(t, u, v) {
                            return true;
                        }
                    }
                }
            } else {
                // depth first layout: the left child directly follows its parent
                stack[sp] = node.a;
                stack[sp + 1] = cur + 1;
                sp += 2;
            }
        }
        false
    }
}

fn hit_tri(t: &Tri, o: [f32; 3], d: [f32; 3]) -> Option<(f32, f32, f32)> {
    let p = cross(d, t.e2);
    let det = dot(t.e1, p);
    if det.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let s = [o[0] - t.a[0], o[1] - t.a[1], o[2] - t.a[2]];
    let u = dot(s, p) * inv;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = cross(s, t.e1);
    let v = dot(d, q) * inv;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    Some((dot(t.e2, q) * inv, u, v))
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
