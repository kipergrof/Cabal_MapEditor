//! hires <mcl> <data_dir> <out_dir> <name> [--ppc 64] [--tone match|none] [--world N] [--combine add|mod2x] [--no-objects] [--no-water] [--crop x0,z0,w,h] [--no-pyramid]
//! Top-down north-up render of a world, tiled for memory. Writes <name>_<edge>.png (full + 4096) and <name>/<level>/<x>_<y>.png (1024 px tiles).
use cabal_map::ground::{Combine, Ground};
use cabal_map::mcl::Mcl;
use cabal_minimap::hires::{north_up_row, ColourMap, Scene, Tone};
use cabal_minimap::models::{DirModels, ModelSource};
use cabal_minimap::objects;
use std::io::Write;
use std::time::Instant;

struct Img {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

fn half(s: &Img) -> Img {
    let (w, h) = (s.w / 2, s.h / 2);
    let mut px = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let (mut c, mut a) = ([0u32; 3], 0u32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let o = ((y * 2 + dy) * s.w + x * 2 + dx) * 4;
                let al = s.px[o + 3] as u32;
                for k in 0..3 {
                    c[k] += s.px[o + k] as u32 * al;
                }
                a += al;
            }
            let o = (y * w + x) * 4;
            if let Some(d) = a.checked_add(0).filter(|d| *d > 0) {
                for k in 0..3 {
                    px[o + k] = ((c[k] + d / 2) / d) as u8;
                }
            }
            px[o + 3] = ((a + 2) / 4) as u8;
        }
    }
    Img { w, h, px }
}

fn write_png(path: &std::path::Path, w: usize, h: usize, rows: impl Iterator<Item = Vec<u8>>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let f = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
    let mut enc = png::Encoder::new(f, w as u32, h as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().unwrap().into_stream_writer().unwrap();
    for r in rows {
        wr.write_all(&r).unwrap();
    }
    wr.finish().unwrap();
}

fn save(img: &Img, path: &std::path::Path) {
    write_png(path, img.w, img.h, (0..img.h).map(|y| img.px[y * img.w * 4..(y + 1) * img.w * 4].to_vec()));
}

/// Fits the tone curve on the whole map rendered at 8 px per cell, box-scaled to the game file's 440 px map area, against the
/// same area of `<Data>/UI/Map/<N>_Max.dds` (inner part only: the painted rim, the 36 px margin and edge markers are skipped).
fn fit_tone(mcl: &Mcl, sc: &Scene, mcl_p: &str, data: &str, world: Option<String>) -> Tone {
    let world: u32 = world.map(|w| w.parse().unwrap()).unwrap_or_else(|| {
        let f = std::path::Path::new(mcl_p).file_stem().unwrap().to_string_lossy().to_string();
        f.trim_start_matches("world_").parse().expect("cannot read the world number from the file name, pass --world N")
    });
    let dir = std::path::Path::new(data).join("UI").join("Map");
    let refp = cabal_minimap::models::resolve(&dir, &format!("{world}_Max.dds")).expect("reference <N>_Max.dds not found");
    let rf = cabal_minimap::dds::decode(&std::fs::read(refp).unwrap()).unwrap();
    let mut lo = Scene::new(mcl, sc.ground, sc.cmap, sc.inst, 8, sc.combine);
    lo.objects = sc.objects;
    lo.water = sc.water;
    let m = lo.render(0, 0, 256, 256);
    let flipped = {
        let mut f = cabal_minimap::Canvas::new(m.w, m.h);
        for y in 0..m.h {
            let r = north_up_row(m.h, 0, 8, y);
            f.rgba[r * m.w * 4..(r + 1) * m.w * 4].copy_from_slice(&m.rgba[y * m.w * 4..(y + 1) * m.w * 4]);
        }
        f
    };
    let mine = flipped.scaled(440);
    let k = rf.w / 512;
    let (inset, edge) = (14usize, 412usize);
    let (mut src, mut refpx) = (Vec::new(), Vec::new());
    for y in inset..inset + edge {
        for x in inset..inset + edge {
            let p = mine.get(x, y);
            src.push([p[0], p[1], p[2]]);
        }
    }
    for y in (36 + inset) * k..(36 + inset + edge) * k {
        for x in (36 + inset) * k..(36 + inset + edge) * k {
            let p = rf.get(x, y);
            if p[3] == 255 {
                refpx.push([p[0], p[1], p[2]]);
            }
        }
    }
    let t = Tone::fit(&src, &refpx);
    let stat = |v: &[[u8; 3]], c: usize| {
        let mut a: Vec<u8> = v.iter().map(|p| p[c]).collect();
        a.sort_unstable();
        let n = a.len() - 1;
        (a.iter().map(|&x| x as f64).sum::<f64>() / a.len() as f64, a[n / 20], a[n / 2], a[n * 19 / 20])
    };
    for c in 0..3 {
        let toned: Vec<[u8; 3]> = src.iter().map(|p| { let mut q = [p[0], p[1], p[2], 255]; t.apply_px(&mut q); [q[0], q[1], q[2]] }).collect();
        let clipped = toned.iter().filter(|p| p[c] == 255).count() as f64 / toned.len() as f64 * 100.0;
        let src_clipped = src.iter().filter(|p| p[c] == 255).count() as f64 / src.len() as f64 * 100.0;
        eprintln!("tone ch{c} before mean/p5/p50/p95 {:?} after {:?} game {:?}  255-clipped {:.2}% (before {:.2}%)", stat(&src, c), stat(&toned, c), stat(&refpx, c), clipped, src_clipped);
    }
    eprintln!("tone lut r: {:?}", (0..256).step_by(32).map(|i| t.lut[0][i]).collect::<Vec<_>>());
    t
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let opt = |k: &str| a.iter().position(|x| x == k).map(|i| a[i + 1].clone());
    let has = |k: &str| a.iter().any(|x| x == k);
    let (mcl_p, data, out_dir, name) = (&a[0], &a[1], std::path::PathBuf::from(&a[2]), &a[3]);
    let ppc: usize = opt("--ppc").map_or(64, |v| v.parse().unwrap());
    let comb = match opt("--combine").as_deref() { Some("add") => Combine::AddSigned, _ => Combine::Modulate2x };
    let crop: Vec<usize> = opt("--crop").map_or(vec![0, 0, 256, 256], |v| v.split(',').map(|x| x.parse().unwrap()).collect());
    let (cx0, cz0, cw, ch) = (crop[0], crop[1], crop[2], crop[3]);
    let t0 = Instant::now();
    let mcl = Mcl::load(mcl_p).unwrap();
    let ground = Ground::build(&mcl);
    let cmap = ColourMap::build(&mcl);
    {
        let mut sizes = std::collections::BTreeMap::new();
        for t in &mcl.textures {
            if let Some(i) = cabal_map::dxt::dds_info(t) { *sizes.entry((i.0, i.1)).or_insert(0) += 1; }
        }
        let mut spans = vec![];
        for b in &ground.blocks { for c in b.cells.iter().filter(|c| c.t2 != cabal_map::ground::NO_TEX) {
            let u = &c.uv2; spans.push((u[2][0]-u[0][0]).abs().max((u[2][1]-u[0][1]).abs()).max((u[1][0]-u[0][0]).abs()).max((u[1][1]-u[0][1]).abs()));
        } }
        spans.sort_by(f32::total_cmp);
        let m = spans[spans.len()/2];
        eprintln!("tile texture sizes {:?}; ground tex edge {}; median uv span/cell {:.3} => {:.1} texels per cell at native 512", sizes, ground.textures.size, m, m * ground.textures.size as f32);
    }
    let names: Vec<String> = mcl.stuffs.iter().map(|s| cabal_map::mcl::decode_cp949(&s.name)).collect();
    let models = DirModels::load(std::path::Path::new(data), &names, objects::threads());
    eprintln!("models {} of {} ({:?})", models.loaded(), models.requested(), t0.elapsed());
    let inst = if has("--no-objects") { vec![] } else { objects::instances(&mcl, &models as &dyn ModelSource) };
    eprintln!("instances {}", inst.len());
    let mut sc = Scene::new(&mcl, &ground, &cmap, &inst, ppc, comb);
    sc.objects = !inst.is_empty();
    sc.water = !has("--no-water");
    let tone = if opt("--tone").as_deref() == Some("none") { Tone::identity() } else { fit_tone(&mcl, &sc, mcl_p, data, opt("--world")) };
    sc.tone = tone;
    let (fw, fh) = (cw * ppc, ch * ppc);
    let mut full = Img { w: fw, h: fh, px: vec![0u8; fw * fh * 4] };
    let tc = 32usize;
    for tz in (0..ch).step_by(tc) {
        for tx in (0..cw).step_by(tc) {
            let t = sc.render(cx0 + tx, cz0 + tz, tc.min(cw - tx), tc.min(ch - tz));
            for y in 0..t.h {
                // map row 0 = Z 0 (south) -> image row fh-1 (north up)
                let gy = north_up_row(fh, tz, ppc, y);
                let o = (gy * fw + tx * ppc) * 4;
                full.px[o..o + t.w * 4].copy_from_slice(&t.rgba[y * t.w * 4..(y + 1) * t.w * 4]);
            }
        }
        eprintln!("rows z={tz} {:?}", t0.elapsed());
    }
    let mut levels = vec![full];
    while levels.last().unwrap().w > 1024 {
        let n = half(levels.last().unwrap());
        levels.push(n);
    }
    if has("--crop") {
        save(&levels[0], &out_dir.join(format!("{name}.png")));
    }
    for l in &levels {
        let edge = l.w.max(l.h);
        if edge == 16384 || edge == 8192 || edge == 4096 {
            save(l, &out_dir.join(format!("{name}_{}k.png", edge / 1024)));
        }
        if !has("--no-pyramid") {
            let dir = out_dir.join(name).join(format!("{}k", edge / 1024));
            for ty in 0..l.h.div_ceil(1024) {
                for tx in 0..l.w.div_ceil(1024) {
                    let (w, h) = (1024.min(l.w - tx * 1024), 1024.min(l.h - ty * 1024));
                    write_png(&dir.join(format!("{tx}_{ty}.png")), w, h, (0..h).map(|y| {
                        let o = ((ty * 1024 + y) * l.w + tx * 1024) * 4;
                        l.px[o..o + w * 4].to_vec()
                    }));
                }
            }
        }
    }
    eprintln!("done {:?}", t0.elapsed());
}
