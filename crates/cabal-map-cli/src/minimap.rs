//! `cabal-map minimap`: export a map's minimap files, or measure a generated one against an original.
use super::{need, settings_from, Args};
use cabal_map::mcl::Mcl;
use cabal_map_tools::minimap::{export_minimap, MinimapArgs};
use cabal_minimap::{calibrate, dds, export as mm, ExportOptions, Preset};
use std::path::{Path, PathBuf};

pub fn run(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--no-objects", "--no-water", "--no-mips", "--overwrite", "--search"]);
    let path = need(&a, "<mcl>")?;
    let mcl = Mcl::load(path).map_err(|e| e.to_string())?;
    let st = settings_from(&a);
    let mut args = MinimapArgs::default();
    args.out_dir = a.get(&["--out", "-o"]).map(PathBuf::from);
    args.world = a.get(&["--world"]).map(|w| w.parse().map_err(|_| "bad --world".to_string())).transpose()?;
    if let Some(p) = a.get(&["--preset"]) {
        args.preset = Preset::parse(p).ok_or("--preset must be match-originals or plain")?;
    }
    if let Some(f) = a.get(&["--format"]) {
        args.format = dds::Format::parse(f).ok_or("--format must be dxt1, dxt3 or argb")?;
    }
    if let Some(s) = a.get(&["--size"]) {
        args.size = s.parse().map_err(|_| "bad --size".to_string())?;
    }
    args.mips = !a.has("--no-mips");
    args.objects = !a.has("--no-objects");
    args.water = !a.has("--no-water");
    args.height_shade = a.get(&["--height-shade"]).map(|s| s.parse().map_err(|_| "bad --height-shade".to_string())).transpose()?;
    args.data_dir = st.data_dir.clone();
    args.overwrite = a.has("--overwrite");
    args.tune = a.get(&["--tune"]).unwrap_or("").to_string();
    if let Some(orig) = a.get(&["--compare"]) {
        return compare(&mcl, Path::new(path), &args, orig, &a);
    }
    let mut cfg = st.to_config(false);
    cfg.protected_dirs.extend(cabal_map_tools::settings::detect_data_dir(Path::new(path)));
    let o = export_minimap(&mcl, Path::new(path), &args, &cfg)?;
    println!("{}", o.summary);
    Ok(true)
}

/// Correlation with an original file (same layout), plus the free orientation/scale search with `--search`;
/// `--side-by-side out.png` writes original | generated.
fn compare(mcl: &Mcl, source: &Path, args: &MinimapArgs, orig: &str, a: &Args) -> Result<bool, String> {
    let raw = std::fs::read(orig).map_err(|e| format!("{orig}: {e}"))?;
    let oi = dds::info(&raw).ok_or("not a DDS file")?;
    let original = dds::decode(&raw)?;
    let world = args.world.or_else(|| cabal_map_tools::minimap::world_from_name(source)).unwrap_or(0);
    let mut o = ExportOptions::new(world);
    o.preset = args.preset;
    o.size = original.w;
    o.objects = args.objects;
    o.water = args.water;
    o.height_shade = args.height_shade;
    o.tune = a.get(&["--tune"]).unwrap_or("").to_string();
    o.data_dir = args.data_dir.clone().or_else(|| cabal_map_tools::settings::detect_data_dir(source));
    let (gen, notes) = mm::render_image(mcl, &o);
    for n in notes {
        eprintln!("note: {n}");
    }
    println!("original {}x{} {} mips {}; generated preset {}", oi.w, oi.h, oi.format, oi.mips, args.preset.name());
    println!("correlation (same layout, luminance): {:.3}", calibrate::correlate(&original, &gen));
    let (to, tg) = (calibrate::tone(&original), calibrate::tone(&gen));
    println!("tone  original mean {:.1} std {:.1} sat {:.2} | generated mean {:.1} std {:.1} sat {:.2}", to.mean, to.std, to.sat, tg.mean, tg.std, tg.sat);
    if a.has("--search") {
        let mut ro = cabal_minimap::raster::RenderOptions { water: args.water, objects: args.objects, ..Default::default() };
        ro.ppc = 2;
        let models = o.data_dir.as_ref().filter(|_| args.objects).map(|d| {
            let names: Vec<String> = mcl.stuffs.iter().map(|s| cabal_map::mcl::decode_cp949(&s.name)).collect();
            cabal_minimap::models::DirModels::load(d, &names, cabal_minimap::objects::threads())
        });
        let r = cabal_minimap::raster::render(mcl, models.as_ref().map(|m| m as &dyn cabal_minimap::models::ModelSource), &ro);
        let fits = calibrate::search(&original, &r);
        for (i, f) in fits.iter().enumerate() {
            println!("orientation {} ncc {:.3}{}", f.orient, f.ncc, if i == 0 { format!("  size {:.1}x{:.1} px at ({:.1}, {:.1}) of {}", f.sx, f.sy, f.ox, f.oy, original.w) } else { String::new() });
        }
    }
    if let Some(out) = a.get(&["--side-by-side"]) {
        let mut sbs = cabal_minimap::Canvas::new(original.w * 2, original.h);
        let (fo, fg) = (original.flattened([40, 40, 40]), gen.flattened([40, 40, 40]));
        for y in 0..original.h {
            for x in 0..original.w {
                sbs.set(x, y, fo.get(x, y));
                sbs.set(original.w + x, y, fg.get(x, y));
            }
        }
        std::fs::write(out, sbs.png()?).map_err(|e| format!("{out}: {e}"))?;
        println!("wrote {out}");
    }
    Ok(true)
}

/// `minimap --survey <Data dir>`: every `<N>_Max.dds` that has a `Map/world_NN.mcl`: file facts, correlation under the client
/// layout, optionally the free orientation search (`--search`) and the tone fit (`--fit-tone`).
pub fn survey(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--search", "--fit-tone", "--no-objects"]);
    let dir = PathBuf::from(a.get(&["--survey"]).ok_or("missing data dir")?);
    let only: Option<Vec<u32>> = a.get(&["--worlds"]).map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect());
    let mut files: Vec<(u32, PathBuf)> = std::fs::read_dir(dir.join("UI/Map"))
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.strip_suffix("_max.dds").and_then(|p| p.parse::<u32>().ok()).map(|w| (w, e.path()))
        })
        .collect();
    files.sort();
    let mut set = Vec::new();
    for (w, p) in files {
        if only.as_ref().map_or(false, |o| !o.contains(&w)) {
            continue;
        }
        let mp = dir.join(format!("Map/world_{w:02}.mcl"));
        if !mp.is_file() {
            println!("world {w:>3}: no map file");
            continue;
        }
        let raw = std::fs::read(&p).map_err(|e| e.to_string())?;
        let info = dds::info(&raw).ok_or("not DDS")?;
        let orig = dds::decode(&raw)?;
        let mcl = Mcl::load(&mp).map_err(|e| e.to_string())?;
        let mut o = ExportOptions::new(w);
        o.preset = Preset::Plain;
        o.size = orig.w;
        o.objects = !a.has("--no-objects");
        o.data_dir = Some(dir.clone());
        let (gen, _) = mm::render_image(&mcl, &o);
        let c = calibrate::correlate(&orig, &gen);
        let mut line = format!("world {w:>3} {:>10} {}x{} {:<6} mips {:>2} | layout correlation {:.3}", p.file_name().unwrap().to_string_lossy(), info.w, info.h, info.format, info.mips, c);
        if a.has("--search") {
            let ro = cabal_minimap::raster::RenderOptions { ppc: 2, objects: false, ..Default::default() };
            let r = cabal_minimap::raster::render(&mcl, None, &ro);
            let f = calibrate::search(&orig, &r);
            line += &format!(" | best orientation {} ncc {:.3}, next {} {:.3} | edge {:.1} px at ({:.1}, {:.1})", f[0].orient, f[0].ncc, f[1].orient, f[1].ncc, (f[0].sx + f[0].sy) / 2.0, f[0].ox, f[0].oy);
        }
        println!("{line}");
        set.push((orig, gen));
    }
    if a.has("--fit-tone") {
        let (g, c, s, cost) = calibrate::fit_tone(&set);
        println!("tone fit over {} worlds: brightness {g:.2} offset {c:.1} saturation {s:.2} (residual {cost:.3})", set.len());
    }
    Ok(true)
}
