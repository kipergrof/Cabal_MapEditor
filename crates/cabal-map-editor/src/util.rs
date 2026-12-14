use cabal_map::mcl::CELL;

pub fn hash_bytes(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    let mut it = b.chunks_exact(8);
    for c in &mut it {
        h = (h ^ u64::from_le_bytes(c.try_into().unwrap())).wrapping_mul(0x100000001b3).rotate_left(5);
    }
    for &x in it.remainder() {
        h = (h ^ x as u64).wrapping_mul(0x100000001b3);
    }
    h
}

pub fn hash_u32s(v: &[u32]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in v {
        h = (h ^ x as u64).wrapping_mul(0x100000001b3).rotate_left(7);
    }
    h
}

pub fn hash_f32s(v: &[f32]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in v {
        h = (h ^ x.to_bits() as u64).wrapping_mul(0x100000001b3).rotate_left(7);
    }
    h
}

/// Stable bright colour per model name (same idea as the headless renderer).
pub fn model_colour(name: &str) -> [u8; 3] {
    let mut h: u32 = 2166136261;
    for b in name.to_lowercase().bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    [90 + (h & 0x7F) as u8 + 38, 90 + ((h >> 8) & 0x7F) as u8 + 38, 90 + ((h >> 16) & 0x7F) as u8 + 38]
}

/// Rotates v by quaternion q = (x, y, z, w).
pub fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    let t = [2.0 * (y * v[2] - z * v[1]), 2.0 * (z * v[0] - x * v[2]), 2.0 * (x * v[1] - y * v[0])];
    [
        v[0] + w * t[0] + (y * t[2] - z * t[1]),
        v[1] + w * t[1] + (z * t[0] - x * t[2]),
        v[2] + w * t[2] + (x * t[1] - y * t[0]),
    ]
}

/// Yaw about Y in degrees (matches `quat_from_euler_deg` for pure yaw).
pub fn yaw_deg(q: [f32; 4]) -> f32 {
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    (2.0 * (w * y + x * z)).atan2(1.0 - 2.0 * (y * y + x * x)).to_degrees()
}

pub fn cross(o: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Convex hull (monotone chain) of 2D points.
pub fn hull(mut p: Vec<[f32; 2]>) -> Vec<[f32; 2]> {
    p.sort_by(|a, b| a[0].partial_cmp(&b[0]).unwrap_or(std::cmp::Ordering::Equal).then(a[1].partial_cmp(&b[1]).unwrap_or(std::cmp::Ordering::Equal)));
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let mut h: Vec<[f32; 2]> = Vec::new();
    for &pt in &p {
        while h.len() >= 2 && cross(h[h.len() - 2], h[h.len() - 1], pt) <= 0.0 {
            h.pop();
        }
        h.push(pt);
    }
    let lo = h.len() + 1;
    for &pt in p.iter().rev().skip(1) {
        while h.len() >= lo && cross(h[h.len() - 2], h[h.len() - 1], pt) <= 0.0 {
            h.pop();
        }
        h.push(pt);
    }
    h.pop();
    h
}

pub fn point_in_poly(poly: &[[f32; 2]], p: [f32; 2]) -> bool {
    let mut inside = false;
    let mut j = poly.len().wrapping_sub(1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1]) && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

pub fn poly_area(poly: &[[f32; 2]]) -> f32 {
    let mut a = 0.0;
    for i in 0..poly.len() {
        let (p, q) = (poly[i], poly[(i + 1) % poly.len()]);
        a += p[0] * q[1] - q[0] * p[1];
    }
    a.abs() / 2.0
}

pub fn cell_of(world: f32) -> i32 {
    (world / CELL).floor() as i32
}
