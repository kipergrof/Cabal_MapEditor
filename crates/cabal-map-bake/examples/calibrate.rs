//! Bakes an original `.map` with the baker and compares with the lightmap stored in it (calibration study).
//! usage: calibrate <world.map> <Data dir> <out prefix> [key=value ...] [crop=x,z,size]
use cabal_map_bake::*;
use cabal_mapfile::convert::quat_from_rot_deg;
use cabal_mapfile::map::MapFile;

fn write_png(path: &str, w: usize, h: usize, rgb: &[u8]) {
    let f = std::fs::File::create(path).unwrap();
    let mut e = png::Encoder::new(f, w as u32, h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.write_header().unwrap().write_image_data(rgb).unwrap();
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let m = MapFile::load(&a[1]).unwrap();
    let models = DirModels::new(&a[2]);
    let mut p = BakeParams::default();
    let l = &m.light;
    p.sun = l.direction;
    p.ambient = m.material.ambient[0];
    p.diffuse = m.material.diffuse[0];
    let mut crop = None;
    let mut skip_objects = false;
    for kv in &a[4..] {
        let (k, v) = kv.split_once('=').unwrap();
        let f: f32 = v.split(',').next().unwrap().parse().unwrap_or(0.0);
        match k {
            "ambient" => p.ambient = f,
            "diffuse" => p.diffuse = f,
            "darkness" => p.darkness = f,
            "softness" => p.softness = f,
            "samples" => p.samples = f as u32,
            "radius" => p.sun_radius_deg = f,
            "foliage" => p.foliage_opacity = f,
            "maxshadow" => p.max_shadow = f,
            "terrain" => p.terrain_shadows = f != 0.0,
            "objects" => p.object_shadows = f != 0.0,
            "castflag" => p.require_cast_flag = f != 0.0,
            "noobj" => skip_objects = f != 0.0,
            "crop" => {
                let v: Vec<usize> = v.split(',').map(|x| x.parse().unwrap()).collect();
                crop = Some((v[0], v[1], v[2]));
            }
            _ => panic!("unknown key {k}"),
        }
    }
    let c = &m.cells[0];
    let hf = HeightField::new(&c.height);
    // original lightmap on the 2048 grid
    let mut orig = vec![0f32; TEXELS * TEXELS];
    for j in 0..8 {
        for k in 0..8 {
            let blk = c.lightmap_block(j, k);
            for r in 0..256 {
                for col in 0..256 {
                    orig[(k * 256 + r) * TEXELS + j * 256 + col] = ((blk[r * 256 + col] >> 8) & 0xFF) as f32;
                }
            }
        }
    }
    let t0 = std::time::Instant::now();
    let mut insts = Vec::new();
    let (mut missing, mut loaded) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    for o in m.objects.iter() {
        if o.visible == 0 || skip_objects {
            continue;
        }
        let stuff = String::from_utf8_lossy(&m.stuffs[o.stuff_index as usize]).to_string();
        match models.caster(&stuff) {
            Some(cst) => {
                loaded.insert(stuff.clone());
                let ground = hf.height(o.pos[0] as f32, o.pos[2] as f32);
                insts.push(Instance { caster: cst, pos: [o.pos[0] as f32, o.pos[1] as f32, o.pos[2] as f32], rot: quat_from_rot_deg(o.rot), scale: o.scale.map(|s| s as f32 / 100.0), ground });
            }
            None => {
                missing.insert(stuff);
            }
        }
    }
    eprintln!("{} instances ({} models loaded, {} not casting/missing) in {:.1}s", insts.len(), loaded.len(), missing.len(), t0.elapsed().as_secs_f32());
    let rect = TexelRect::WHOLE;
    let t1 = std::time::Instant::now();
    let scene = Scene::build(&hf, &insts, &rect, &p);
    eprintln!("scene: {} tris from {} instances, built in {:.1}s", scene.tri_count, scene.instance_count, t1.elapsed().as_secs_f32());
    let t2 = std::time::Instant::now();
    let ctl = Control::default();
    let lay = bake(&hf, &scene, &p, rect, &ctl).unwrap();
    eprintln!("bake {:.1}s", t2.elapsed().as_secs_f32());
    // metrics
    let n = TEXELS * TEXELS;
    let (mut sad, mut sx, mut sy, mut sxx, mut syy, mut sxy) = (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    let (mut msad, mut mn, mut msx, mut msy, mut msxx, mut msyy, mut msxy) = (0f64, 0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    let mut base = vec![0f32; n];
    let to_sun = [-p.sun[0], -p.sun[1], -p.sun[2]];
    let ln = (to_sun[0] * to_sun[0] + to_sun[1] * to_sun[1] + to_sun[2] * to_sun[2]).sqrt();
    for z in 0..TEXELS {
        for x in 0..TEXELS {
            let nrm = hf.normal((x as f32 + 0.5) * TEXEL, (z as f32 + 0.5) * TEXEL);
            let nl = ((nrm[0] * to_sun[0] + nrm[1] * to_sun[1] + nrm[2] * to_sun[2]) / ln).max(0.0);
            base[z * TEXELS + x] = ((p.ambient + p.diffuse * nl) * 255.0).min(255.0);
        }
    }
    for i in 0..n {
        let (o, u) = (orig[i] as f64, lay.v[i].round() as f64);
        sad += (o - u).abs();
        sx += o;
        sy += u;
        sxx += o * o;
        syy += u * u;
        sxy += o * u;
        let b = base[i] as f64;
        if (o - b).abs() > 8.0 || (u - b).abs() > 8.0 {
            mn += 1.0;
            msad += (o - u).abs();
            msx += o;
            msy += u;
            msxx += o * o;
            msyy += u * u;
            msxy += o * u;
        }
    }
    let corr = |n: f64, sx: f64, sy: f64, sxx: f64, syy: f64, sxy: f64| (n * sxy - sx * sy) / ((n * sxx - sx * sx).sqrt() * (n * syy - sy * sy).sqrt()).max(1e-9);
    let nf = n as f64;
    println!("MAD {:.3} corr {:.4} | shadowed-area texels {} ({:.1}%) MAD {:.2} corr {:.3}", sad / nf, corr(nf, sx, sy, sxx, syy, sxy), mn, 100.0 * mn / nf, msad / mn.max(1.0), corr(mn, msx, msy, msxx, msyy, msxy));
    // pictures: [orig | ours | diff] of the crop (or the whole map at half size)
    let (cx, cz, cs) = crop.unwrap_or((0, 0, TEXELS));
    let step = if crop.is_some() { 1 } else { 2 };
    let sz = cs / step;
    let mut img = vec![0u8; sz * 3 * sz * 3];
    for y in 0..sz {
        for x in 0..sz {
            let i = (cz + y * step) * TEXELS + cx + x * step;
            let (o, u) = (orig[i], lay.v[i]);
            let d = ((u - o) * 3.0 + 128.0).clamp(0.0, 255.0) as u8;
            for (panel, v) in [(0, o as u8), (1, u as u8), (2, d)] {
                let q = (y * sz * 3 + panel * sz + x) * 3;
                img[q..q + 3].copy_from_slice(&[v, v, v]);
            }
        }
    }
    write_png(&format!("{}.png", a[3]), sz * 3, sz, &img[..sz * 3 * sz * 3]);
}
