//! Does an `.mcl` colour map already contain object shadows? Compares the colour of texels that the baker would put in
//! object shadow with the colour of their unshadowed neighbourhood (33 x 33 texels). A ratio near 1 = no baked shadows.
//! usage: probe <world.mcl> <Data dir> [sun x,y,z]
use cabal_map::dxt;
use cabal_map::Mcl;
use cabal_map_bake::*;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let m = Mcl::load(&a[1]).unwrap();
    let mut p = BakeParams { softness: 0.0, samples: 1, terrain_shadows: false, threads: 0, ..Default::default() };
    if let Some(s) = BakeParams::sun_from_mcl(&m) {
        p.sun = s;
    }
    if let Some(s) = a.get(3) {
        let v: Vec<f32> = s.split(',').map(|x| x.parse().unwrap()).collect();
        p.sun = [v[0], v[1], v[2]];
    }
    let models = DirModels::new(&a[2]);
    let hf = HeightField::new(&m.height);
    let inst = apply::instances(&m, &models);
    let scene = Scene::build(&hf, &inst, &TexelRect::WHOLE, &p);
    let with = bake(&hf, &scene, &p, TexelRect::WHOLE, &Control::default()).unwrap();
    let mut q = p.clone();
    q.object_shadows = false;
    let none_scene = Scene::build(&hf, &[], &TexelRect::WHOLE, &q);
    let none = bake(&hf, &none_scene, &q, TexelRect::WHOLE, &Control::default()).unwrap();
    let n = TEXELS;
    let mut lum = vec![0f32; n * n];
    for j in 0..64 {
        let img = dxt::decode_dxt1(&m.color_maps[j]).unwrap();
        let (bx, bz) = (j / 8, j % 8);
        for z in 0..256 {
            for x in 0..256 {
                let c = img.get(x, z);
                lum[(bz * 256 + z) * n + bx * 256 + x] = 0.3 * c[0] as f32 + 0.59 * c[1] as f32 + 0.11 * c[2] as f32;
            }
        }
    }
    let mask: Vec<bool> = (0..n * n).map(|i| with.v[i] < none.v[i] * 0.7).collect();
    let dil = 12usize;
    // integral images of lum and count over texels that are not in any shadow zone (dilated)
    let mut sum = vec![0f64; (n + 1) * (n + 1)];
    let mut cnt = vec![0f64; (n + 1) * (n + 1)];
    for z in 0..n {
        for x in 0..n {
            let ok = !mask[z * n + x];
            let i = (z + 1) * (n + 1) + x + 1;
            sum[i] = sum[i - 1] + sum[i - (n + 1)] - sum[i - (n + 1) - 1] + if ok { lum[z * n + x] as f64 } else { 0.0 };
            cnt[i] = cnt[i - 1] + cnt[i - (n + 1)] - cnt[i - (n + 1) - 1] + if ok { 1.0 } else { 0.0 };
        }
    }
    let (mut inside, mut ring, mut k) = (0f64, 0f64, 0f64);
    let mut ratios = Vec::new();
    for z in 0..n {
        for x in 0..n {
            if !mask[z * n + x] {
                continue;
            }
            let (x0, z0, x1, z1) = (x.saturating_sub(16), z.saturating_sub(16), (x + 17).min(n), (z + 17).min(n));
            let g = |v: &Vec<f64>| v[z1 * (n + 1) + x1] - v[z0 * (n + 1) + x1] - v[z1 * (n + 1) + x0] + v[z0 * (n + 1) + x0];
            let c = g(&cnt);
            if c < 100.0 {
                continue;
            }
            let r = g(&sum) / c;
            inside += lum[z * n + x] as f64;
            ring += r;
            k += 1.0;
            if lum[z * n + x] > 10.0 {
                ratios.push(lum[z * n + x] as f64 / r.max(1.0));
            }
        }
    }
    let _ = dil;
    ratios.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let med = ratios.get(ratios.len() / 2).copied().unwrap_or(0.0);
    println!("{}: object-shadow texels {} ({:.2}%), mean lum inside {:.1} vs neighbourhood {:.1}, ratio of means {:.3}, median ratio {:.3}", a[1].is_empty() as u8, k, 100.0 * k / (n * n) as f64, inside / k.max(1.0), ring / k.max(1.0), inside / ring.max(1.0), med);
}
