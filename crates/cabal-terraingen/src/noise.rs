//! Deterministic randomness: a seeded generator and lattice gradient noise. No global state, no platform RNG, so the
//! same seed gives the same terrain on every run.

/// SplitMix64: small, fast and good enough for placement decisions.
#[derive(Clone, Debug)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    /// Independent stream for a named stage, so adding a stage does not shift the others.
    pub fn stream(seed: u64, stage: u64) -> Rng {
        Rng::new(mix(seed ^ mix(stage.wrapping_add(0x51_7CC1_B727_220A))))
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.0)
    }
    /// Uniform in [0, 1).
    pub fn f(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }
    pub fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.f()
    }
    pub fn below(&mut self, n: usize) -> usize {
        if n == 0 { 0 } else { (self.next_u64() % n as u64) as usize }
    }
}

pub fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn lattice(seed: u64, ix: i32, iz: i32) -> u64 {
    mix(seed ^ (ix as u32 as u64).wrapping_mul(0x8DA6_B343) ^ ((iz as u32 as u64) << 32).wrapping_mul(0xD816_3841))
}

fn grad(seed: u64, ix: i32, iz: i32, dx: f32, dz: f32) -> f32 {
    // 16 directions: enough to avoid the axis bias of 4-gradient noise
    let a = (lattice(seed, ix, iz) >> 60) as f32 * (std::f32::consts::TAU / 16.0);
    a.cos() * dx + a.sin() * dz
}

fn fade(t: f32) -> f32 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Gradient noise in about [-1, 1], lattice spacing 1.
pub fn gradient(seed: u64, x: f32, z: f32) -> f32 {
    let (fx, fz) = (x.floor(), z.floor());
    let (ix, iz) = (fx as i32, fz as i32);
    let (dx, dz) = (x - fx, z - fz);
    let (u, v) = (fade(dx), fade(dz));
    let n00 = grad(seed, ix, iz, dx, dz);
    let n10 = grad(seed, ix + 1, iz, dx - 1.0, dz);
    let n01 = grad(seed, ix, iz + 1, dx, dz - 1.0);
    let n11 = grad(seed, ix + 1, iz + 1, dx - 1.0, dz - 1.0);
    let a = n00 + (n10 - n00) * u;
    let b = n01 + (n11 - n01) * u;
    (a + (b - a) * v) * 1.41
}

/// Fractal sum of `octaves` gradient noises, amplitude normalised to about [-1, 1].
pub fn fbm(seed: u64, x: f32, z: f32, octaves: u32, gain: f32) -> f32 {
    let (mut s, mut a, mut f, mut norm) = (0.0, 1.0, 1.0, 0.0);
    for o in 0..octaves {
        // rotate each octave a little so lattice rows of different octaves do not line up
        let (rx, rz) = (x * f * 0.866 - z * f * 0.5 * (o & 1) as f32, z * f * 0.866 + x * f * 0.5 * (o & 1) as f32);
        s += a * gradient(seed.wrapping_add(o as u64 * 7919), rx + o as f32 * 17.3, rz - o as f32 * 9.1);
        norm += a;
        a *= gain;
        f *= 2.03;
    }
    s / norm
}

/// Ridged multifractal in [0, 1]: sharp crests, used for mountain rims.
pub fn ridged(seed: u64, x: f32, z: f32, octaves: u32) -> f32 {
    let (mut s, mut a, mut f, mut norm, mut w) = (0.0, 1.0, 1.0, 0.0, 1.0f32);
    for o in 0..octaves {
        let n = 1.0 - gradient(seed.wrapping_add(o as u64 * 104_729), x * f + o as f32 * 3.7, z * f - o as f32 * 5.3).abs();
        let n = n * n * w;
        w = (n * 1.6).clamp(0.0, 1.0);
        s += a * n;
        norm += a;
        a *= 0.5;
        f *= 2.1;
    }
    s / norm
}

/// Domain warp: offsets (x, z) by a smooth noise vector field of `amount` (same units as x, z) at `scale`.
pub fn warp(seed: u64, x: f32, z: f32, scale: f32, amount: f32) -> (f32, f32) {
    if amount <= 0.0 {
        return (x, z);
    }
    let (sx, sz) = (x / scale, z / scale);
    let wx = fbm(seed ^ 0xA1, sx + 5.2, sz + 1.3, 3, 0.5);
    let wz = fbm(seed ^ 0xB2, sx - 7.7, sz + 9.2, 3, 0.5);
    (x + wx * amount, z + wz * amount)
}

pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_streams_differ() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
        assert_ne!(Rng::stream(7, 1).next_u64(), Rng::stream(7, 2).next_u64());
    }

    #[test]
    fn noise_range_and_continuity() {
        let mut lo = f32::MAX;
        let mut hi = f32::MIN;
        for i in 0..4000 {
            let (x, z) = (i as f32 * 0.137, (i * 7 % 311) as f32 * 0.071);
            let n = fbm(3, x, z, 5, 0.5);
            lo = lo.min(n);
            hi = hi.max(n);
            assert!((gradient(3, x, z) - gradient(3, x + 1e-3, z)).abs() < 0.01);
        }
        assert!(lo > -1.2 && hi < 1.2 && hi - lo > 0.8, "{lo} {hi}");
    }
}
