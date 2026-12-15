//! Synthetic maps (no game data): known landforms, a known kit, a known path graph, noise maps and shuffled versions
//! of real maps. Used by the tests and by the validation.
use crate::extract::{MapData, Obj, ObjKind, N, NH};
use crate::walknet::Rng;

pub fn blank(name: &str) -> MapData {
    MapData {
        name: name.into(),
        h: vec![0.0; NH * NH],
        walk: vec![false; N * N],
        ground: vec![true; N * N],
        tex_base: vec![1; N * N],
        tex_detail: vec![0; N * N],
        detail_w: vec![0.0; N * N],
        color: vec![[128, 128, 128]; N * N],
        water: vec![false; N * N],
        tex_rgb: vec![(1, [120, 120, 120])],
        objs: Vec::new(),
        npcs: Vec::new(),
        server: None,
    }
}

pub fn obj(model: &str, x: f32, z: f32, yaw: f32, radius: f32, height: f32) -> Obj {
    Obj { model: model.into(), kind: ObjKind::Model, x, z, y: 0.0, yaw, scale: 1.0, radius, height, stepable: false }
}

/// Height field from a function of the grid point (x, z in 0..=256).
pub fn set_heights(d: &mut MapData, f: impl Fn(f32, f32) -> f32) {
    for x in 0..NH {
        for z in 0..NH {
            d.h[x * NH + z] = f(x as f32, z as f32);
        }
    }
}

/// Known landforms: rim mountains around the edge, a plateau, a basin, a ridge and a valley, plains between.
/// Returns the map and the cell centres of each feature (name, cell).
pub fn landform_map() -> (MapData, Vec<(&'static str, (usize, usize))>) {
    let mut d = blank("synthetic_landforms");
    let ramp = |v: f32, a: f32, b: f32| ((v - a) / (b - a)).clamp(0.0, 1.0);
    set_heights(&mut d, |x, z| {
        let edge = x.min(z).min(256.0 - x).min(256.0 - z);
        let rim = 1200.0 * (1.0 - ramp(edge, 8.0, 22.0));
        // plateau: 30x30 flat top at (65..95, 65..95), 500 high, steep sides
        let px = ramp(x, 61.0, 65.0) * (1.0 - ramp(x, 95.0, 99.0));
        let pz = ramp(z, 61.0, 65.0) * (1.0 - ramp(z, 95.0, 99.0));
        let plateau = 500.0 * px * pz;
        // basin: bowl centred (180, 80), flat floor radius 12, wall up to radius 24
        let rb = ((x - 180.0).powi(2) + (z - 80.0).powi(2)).sqrt();
        let basin = -400.0 * (1.0 - ramp(rb, 12.0, 24.0));
        // ridge: crest along z = 180 from x 40 to 120, 500 high, 10 cells half-width
        let ridge = if (40.0..=120.0).contains(&x) { 500.0 * (1.0 - ((z - 180.0).abs() / 10.0)).max(0.0) } else { 0.0 };
        // valley: channel along x = 180 from z 140 to 230, 300 deep, 7 cells half-width, 3-cell flat floor
        let valley = if (140.0..=230.0).contains(&z) { -300.0 * (1.0 - (((x - 180.0).abs() - 3.0).max(0.0) / 7.0)).max(0.0) } else { 0.0 };
        rim + plateau + basin + ridge + valley
    });
    for x in 0..N {
        for z in 0..N {
            let i = x * N + z;
            d.walk[i] = d.slope_deg(x, z) < 20.0 && x.min(z).min(N - 1 - x).min(N - 1 - z) > 20;
        }
    }
    (d, vec![("rim", (15, 128)), ("plateau", (80, 80)), ("basin", (180, 80)), ("ridge", (80, 182)), ("valley", (180, 185)), ("plain", (130, 130)), ("cliff", (63, 80))])
}

/// Known path graph: four 21-cell rooms on a square linked by four 3-cell corridors (one loop), one dead-end corridor.
pub fn path_graph_map() -> MapData {
    let mut d = blank("synthetic_paths");
    let rooms = [(60usize, 60usize), (60, 190), (190, 60), (190, 190)];
    for x in 0..N {
        for z in 0..N {
            let room = rooms.iter().any(|(cx, cz)| (x as f32 - *cx as f32).powi(2) + (z as f32 - *cz as f32).powi(2) <= 100.0);
            let band = |v: usize, c: usize| v + 1 >= c && v <= c + 1;
            let corr = (band(x, 60) || band(x, 190)) && (60..=190).contains(&z) || (band(z, 60) || band(z, 190)) && (60..=190).contains(&x);
            let dead = band(z, 125) && (190..=230).contains(&x);
            d.walk[x * N + z] = room || corr || dead;
        }
    }
    d
}

/// A 3-piece kit (wall, wall turned 90 degrees 300 units to its right, torch 150 units ahead) placed 6 times at
/// different rotations, among 400 randomly placed trees.
pub fn kit_map(seed: u64) -> MapData {
    let mut d = blank("synthetic_kit");
    for i in 0..N * N {
        d.walk[i] = true;
    }
    let mut r = Rng(seed | 1);
    for k in 0..6 {
        let (x, z) = (3000.0 + (k % 3) as f32 * 7000.0, 5000.0 + (k / 3) as f32 * 9000.0);
        let yaw = r.f() * 360.0;
        let place = |dx: f32, dz: f32| {
            let t = yaw.to_radians();
            (x + t.cos() * dx - t.sin() * dz, z + t.sin() * dx + t.cos() * dz)
        };
        d.objs.push(obj("kit/wall.ebm", x, z, yaw, 150.0, 300.0));
        let p = place(300.0, 0.0);
        d.objs.push(obj("kit/wall.ebm", p.0, p.1, yaw + 90.0, 150.0, 300.0));
        let p = place(0.0, 150.0);
        d.objs.push(obj("kit/torch.ebm", p.0, p.1, yaw, 20.0, 200.0));
    }
    for _ in 0..400 {
        d.objs.push(obj("nature/tree.ebm", r.f() * 25000.0 + 300.0, r.f() * 25000.0 + 300.0, r.f() * 360.0, 100.0, 600.0));
    }
    d
}

fn fbm(seed: u64, octaves: u32) -> Vec<f32> {
    let mut out = vec![0f32; NH * NH];
    let mut amp = 1.0;
    let mut cell = 64usize;
    let mut r = Rng(seed | 1);
    for _ in 0..octaves {
        let g = NH / cell + 2;
        let lat: Vec<f32> = (0..g * g).map(|_| r.f() * 2.0 - 1.0).collect();
        for x in 0..NH {
            for z in 0..NH {
                let (fx, fz) = (x as f32 / cell as f32, z as f32 / cell as f32);
                let (ix, iz) = (fx as usize, fz as usize);
                let (tx, tz) = (fx - ix as f32, fz - iz as f32);
                let s = |t: f32| t * t * (3.0 - 2.0 * t);
                let v = |a: usize, b: usize| lat[a * g + b];
                let top = v(ix, iz) * (1.0 - s(tx)) + v(ix + 1, iz) * s(tx);
                let bot = v(ix, iz + 1) * (1.0 - s(tx)) + v(ix + 1, iz + 1) * s(tx);
                out[x * NH + z] += amp * (top * (1.0 - s(tz)) + bot * s(tz));
            }
        }
        amp *= 0.5;
        cell = (cell / 2).max(2);
    }
    out
}

/// Random terrain (fractal noise) with walkable = low and not steep, and randomly placed models.
pub fn noise_map(seed: u64) -> MapData {
    let mut d = blank(&format!("noise_{seed}"));
    let n = fbm(seed, 6);
    for (h, v) in d.h.iter_mut().zip(&n) {
        *h = v * 900.0;
    }
    let mut hs: Vec<f32> = (0..N).flat_map(|x| (0..N).map(move |z| (x, z))).map(|(x, z)| d.hc(x, z)).collect();
    hs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let lvl = hs[hs.len() * 45 / 100];
    for x in 0..N {
        for z in 0..N {
            d.walk[x * N + z] = d.hc(x, z) < lvl && d.slope_deg(x, z) < 25.0;
        }
    }
    let mut r = Rng(seed.wrapping_mul(31) | 1);
    let models = ["noise/a.ebm", "noise/b.ebm", "noise/c.ebm", "noise/d.ebm", "noise/e.ebm"];
    for _ in 0..3000 {
        let m = models[r.below(models.len())];
        d.objs.push(obj(m, r.f() * 25600.0, r.f() * 25600.0, r.f() * 360.0, 100.0 + r.f() * 200.0, 200.0 + r.f() * 600.0));
    }
    for t in 0..N * N {
        let k = 1 + (d.slope_deg(t / N, t % N) / 20.0) as u64;
        d.tex_base[t] = k;
    }
    d.tex_rgb = (1..5).map(|k| (k, [100 + k as u8 * 20, 100, 90])).collect();
    d
}

/// Real map with its 32x32-cell blocks shuffled and half of them turned by 180 degrees (objects move with their block):
/// local statistics stay, the large layout breaks.
pub fn shuffle_blocks(d: &MapData, seed: u64) -> MapData {
    const B: usize = 32;
    let nb = N / B;
    let mut r = Rng(seed | 1);
    let mut perm: Vec<usize> = (0..nb * nb).collect();
    for k in (1..perm.len()).rev() {
        perm.swap(k, r.below(k + 1));
    }
    // identity or a half turn, so object yaws stay consistent with their block
    let tr: Vec<u8> = (0..nb * nb).map(|_| if r.below(2) == 0 { 0 } else { 6 }).collect();
    let mut out = d.clone();
    out.name = format!("{}_blocks{}", d.name, seed);
    // local transform inside a block of size s
    let t = |a: usize, b: usize, k: u8, s: usize| {
        let (mut p, mut q) = if k & 1 == 1 { (b, a) } else { (a, b) };
        if k & 2 == 2 {
            p = s - 1 - p;
        }
        if k & 4 == 4 {
            q = s - 1 - q;
        }
        (p, q)
    };
    for (dst, &src) in perm.iter().enumerate() {
        let (sx, sz, dx, dz) = (src / nb * B, src % nb * B, dst / nb * B, dst % nb * B);
        let k = tr[dst];
        for a in 0..B {
            for b in 0..B {
                let (p, q) = t(a, b, k, B);
                let (i, j) = ((sx + a) * N + sz + b, (dx + p) * N + dz + q);
                out.walk[j] = d.walk[i];
                out.ground[j] = d.ground[i];
                out.tex_base[j] = d.tex_base[i];
                out.tex_detail[j] = d.tex_detail[i];
                out.detail_w[j] = d.detail_w[i];
                out.color[j] = d.color[i];
                out.water[j] = d.water[i];
            }
        }
        for a in 0..=B {
            for b in 0..=B {
                let (p, q) = t(a, b, k, B + 1);
                out.h[(dx + p) * NH + dz + q] = d.h[(sx + a) * NH + sz + b];
            }
        }
    }
    out.objs = d
        .objs
        .iter()
        .filter_map(|o| {
            let (cx, cz) = (o.x / 100.0, o.z / 100.0);
            if !(0.0..N as f32).contains(&cx) || !(0.0..N as f32).contains(&cz) {
                return None;
            }
            let src = (cx as usize / B) * nb + cz as usize / B;
            let dst = perm.iter().position(|p| *p == src)?;
            let (la, lb) = (cx - (src / nb * B) as f32, cz - (src % nb * B) as f32);
            let k = tr[dst];
            let (mut p, mut q) = if k & 1 == 1 { (lb, la) } else { (la, lb) };
            if k & 2 == 2 {
                p = B as f32 - p;
            }
            if k & 4 == 4 {
                q = B as f32 - q;
            }
            let mut o2 = o.clone();
            o2.x = ((dst / nb * B) as f32 + p) * 100.0;
            o2.z = ((dst % nb * B) as f32 + q) * 100.0;
            if k == 6 {
                o2.yaw += 180.0;
            }
            Some(o2)
        })
        .collect();
    out
}

/// Real map with every model moved to a random ground cell and turned at random.
pub fn shuffle_objects(d: &MapData, seed: u64) -> MapData {
    let mut out = d.clone();
    out.name = format!("{}_objects{}", d.name, seed);
    let ground: Vec<usize> = (0..N * N).filter(|&i| d.ground[i]).collect();
    let mut r = Rng(seed | 1);
    for o in out.objs.iter_mut() {
        let c = ground[r.below(ground.len())];
        o.x = ((c / N) as f32 + r.f()) * 100.0;
        o.z = ((c % N) as f32 + r.f()) * 100.0;
        o.yaw = r.f() * 360.0;
    }
    out
}
