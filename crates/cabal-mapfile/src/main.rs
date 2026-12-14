use cabal_mapfile::*;
use std::path::{Path, PathBuf};

fn s(b: &[u8]) -> String {
    // CP949 names are mostly ASCII; escape the rest so output stays unambiguous
    b.iter().map(|&c| if c.is_ascii_graphic() || c == b' ' { (c as char).to_string() } else { format!("\\x{c:02x}") }).collect()
}

fn info(path: &Path) -> Result<()> {
    let m = MapFile::load(path)?;
    println!("{}: version {}", path.display(), m.version);
    println!("  light kind {} dir {:?} diffuse {:?} ambient {:?}", m.light.kind, m.light.direction, m.light.diffuse, m.light.ambient);
    println!("  material diffuse {:?} ambient {:?} emissive {:?}", m.material.diffuse, m.material.ambient, m.material.emissive);
    println!("  style {} view_range {} reflect {} fog {}..{} color {:#010x}", m.map_style, m.view_range, m.reflect_level, m.fog_start, m.fog_end, m.fog_color);
    println!("  water color {:#010x} op {} speed {} bump {}", m.water_color, m.water_operation, m.water_speed, m.water_bump);
    println!("  textures {} area_infos {} join_infos {}", m.textures.len(), m.area_infos.len(), m.join_infos.len());
    for c in &m.cells {
        let (mn, mx) = c.height.iter().fold((f32::MAX, f32::MIN), |a, &h| (a.0.min(h), a.1.max(h)));
        let blocked = c.attribute.iter().filter(|&&a| a & 1 != 0).count();
        println!("  cell ({},{}) height {mn}..{mx} blocked {blocked}/65536", c.index_x, c.index_z);
    }
    println!("  stuffs {} objects {}", m.stuffs.len(), m.objects.len());
    let te = m.type_entries.as_ref().map(|v| v.len());
    let (mut npc, mut step, mut warp, mut dynm) = (0, 0, 0, 0);
    for t in m.type_entries.iter().flatten() {
        npc += (t.types & GT_NPC != 0) as i32;
        step += (t.types & GT_STEPABLE != 0) as i32;
        warp += (t.types & GT_WARP != 0) as i32;
        dynm += (t.types & GT_DYNAMIC != 0) as i32;
    }
    println!("  type entries {te:?}: npc {npc} stepable {step} warp {warp} dynamic {dynm}");
    println!("  env objects {:?} trailing {} B", m.env_objects.as_ref().map(|v| v.len()), m.trailing.len());
    for ext in ["m", "ms", "msr"] {
        let p = path.with_extension(ext);
        if p.exists() {
            println!("  companion .{ext}: {} B", std::fs::metadata(&p)?.len());
        }
    }
    Ok(())
}

fn roundtrip_one(path: &Path) -> Result<bool> {
    let orig = std::fs::read(path)?;
    let m = MapFile::from_bytes(&orig)?;
    let out = m.to_bytes();
    let ok = out == orig;
    let mut extra = String::new();
    if !ok {
        let at = out.iter().zip(&orig).position(|(a, b)| a != b);
        extra = format!(" first diff at {at:?}, len {} vs {}", out.len(), orig.len());
    }
    // companions
    let mut notes = Vec::new();
    let mp = path.with_extension("m");
    if mp.exists() {
        let d = std::fs::read(&mp)?;
        let f = MFile::parse(&d)?;
        let same_attr = f.cells.len() == m.cells.len() && f.cells.iter().zip(&m.cells).all(|(a, b)| a.attribute == b.attribute && a.index_x == b.index_x && a.index_z == b.index_z);
        notes.push(format!(".m rt={} attr==map:{}", f.to_bytes() == d, same_attr));
    }
    let msp = path.with_extension("ms");
    if msp.exists() {
        let d = std::fs::read(&msp)?;
        match MsFile::parse(&d, m.cells.len()) {
            Ok(f) => notes.push(format!(".ms rt={} sets={}", f.to_bytes() == d, f.sets.len())),
            Err(e) => notes.push(format!(".ms ERR {e}")),
        }
    }
    let msrp = path.with_extension("msr");
    if msrp.exists() {
        let d = std::fs::read(&msrp)?;
        match MsrFile::parse(&d) {
            Ok(f) => notes.push(format!(".msr rt={} mobs={} npc={} warp={}", f.to_text().as_bytes() == d, f.mobs.len(), f.npcs.len(), f.warps.len())),
            Err(e) => notes.push(format!(".msr ERR {e}")),
        }
    }
    println!("{} {} v{} {}{}", if ok { "OK  " } else { "FAIL" }, path.file_name().unwrap().to_string_lossy(), m.version, notes.join(" | "), extra);
    Ok(ok)
}

fn raw<T: Copy>(v: &[T], f: impl Fn(T) -> Vec<u8>) -> Vec<u8> {
    v.iter().flat_map(|&x| f(x)).collect()
}

/// Dump raw sections for external comparison tools.
fn export(path: &Path, out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let m = MapFile::load(path)?;
    let w = |n: &str, b: Vec<u8>| std::fs::write(out.join(n), b);
    let mut meta = String::new();
    meta += &format!("version={}\nmap_style={}\nreflect={}\nfog_start={}\nfog_end={}\nfog_color={}\n", m.version, m.map_style, m.reflect_level, m.fog_start, m.fog_end, m.fog_color);
    meta += &format!("water_op={}\nwater_color={}\nwater_bump={}\nwater_speed={}\ncells={}\n", m.water_operation, m.water_color, m.water_bump, m.water_speed, m.cells.len());
    let l = &m.light;
    meta += &format!("light={}|{:?}|{:?}|{:?}|{:?}|{:?}\n", l.kind, l.diffuse, l.specular, l.ambient, l.direction, l.range);
    w("meta.txt", meta.into_bytes())?;
    let mut tex = String::new();
    for t in &m.textures {
        tex += &format!("{},{},{},{},{}\n", t.index, s(&t.filename), t.coord_size, t.sound_type, t.area_texture);
    }
    w("textures.csv", tex.into_bytes())?;
    w("stuffs.txt", m.stuffs.iter().map(|x| s(x) + "\n").collect::<String>().into_bytes())?;
    let mut ob = String::new();
    for (i, o) in m.objects.iter().enumerate() {
        let t = m.type_of(i);
        ob += &format!(
            "{i},{},{:?},{:?},{:?},{},{},{},{},{}\n",
            s(&o.name), o.pos, o.rot, o.scale, o.visible, o.stuff_index,
            t.map(|t| t.types).unwrap_or(0), t.map(|t| t.npc_type).unwrap_or(0), t.map(|t| t.id).unwrap_or(0)
        );
    }
    w("objects.csv", ob.into_bytes())?;
    if let Some(eo) = &m.env_objects {
        let mut e = String::new();
        for x in eo {
            e += &format!("{},{},{},{},{}\n", s(&x.model), x.min_time, x.max_time, x.frequency, x.auto_intensity);
        }
        w("env.csv", e.into_bytes())?;
    }
    for (i, c) in m.cells.iter().enumerate() {
        let p = |n: &str| format!("cell{i}_{n}");
        w(&p("height.f32"), raw(&c.height, |x| x.to_le_bytes().to_vec()))?;
        w(&p("attr.u32"), raw(&c.attribute, |x| x.to_le_bytes().to_vec()))?;
        w(&p("tile1.u8"), c.tile1.clone())?;
        w(&p("tile2.u8"), c.tile2.clone())?;
        w(&p("alpha.u8"), c.alpha.clone())?;
        w(&p("color_small.u32"), raw(&c.colormap_small, |x| x.to_le_bytes().to_vec()))?;
        w(&p("light_small.u32"), raw(&c.lightmap_small, |x| x.to_le_bytes().to_vec()))?;
        w(&p("color.u32"), raw(&c.colormap, |x| x.to_le_bytes().to_vec()))?;
        w(&p("light.u32"), raw(&c.lightmap, |x| x.to_le_bytes().to_vec()))?;
    }
    Ok(())
}

fn arg_val(a: &[String], key: &str) -> Option<String> {
    a.iter().position(|x| x == key).and_then(|i| a.get(i + 1)).cloned()
}

fn world_of(path: &Path) -> u32 {
    let stem = path.file_stem().unwrap().to_string_lossy().to_string();
    stem.rsplit('_').next().and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// `from-mcl <world.mcl> --out <dir> --textures <MapTexture> [--samples <dir>] [--object-dir <dir>] [--keep-shop] [--heights h2]`
fn from_mcl(a: &[String]) -> Result<()> {
    use cabal_mapfile::convert::*;
    use cabal_mapfile::forward::*;
    use cabal_mapfile::texture::*;
    let mcl_path = PathBuf::from(&a[2]);
    let out = PathBuf::from(arg_val(a, "--out").ok_or_else(|| Error::Invalid("--out missing".into()))?);
    let mcl = cabal_map::Mcl::load(&mcl_path)?;
    let lib = arg_val(a, "--textures").map(|d| TextureLibrary::scan(Path::new(&d)));
    let samples = arg_val(a, "--samples").map(|d| SampleLookup::scan(Path::new(&d)));
    let world = world_of(&mcl_path);
    let mut opts = Options::new(world);
    opts.textures = lib.as_ref();
    opts.samples = samples.as_ref();
    opts.keep_runtime_npc = a.iter().any(|x| x == "--keep-shop");
    if arg_val(a, "--heights").as_deref() == Some("h2") {
        opts.heights = HeightSource::Heightmap2;
    }
    let conv = mcl_to_map(&mcl, &opts)?;
    std::fs::create_dir_all(&out)?;
    let base = format!("world_{world:02}");
    conv.map.save(out.join(format!("{base}.map")))?;
    std::fs::write(out.join(format!("{base}.m")), conv.m.to_bytes())?;
    std::fs::write(out.join(format!("{base}.ms")), conv.ms.to_bytes())?;
    std::fs::write(out.join(format!("{base}.msr")), conv.msr.to_text().into_bytes())?;
    for t in &conv.new_textures {
        let p = out.join("MapTexture").join(t.rel.replace('\\', "/"));
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(p, &t.bmp)?;
    }
    // closed loop: forward model of the converted map vs the source .mcl
    let fwd = map_to_mcl_sections(&conv.map, &ForwardAux { heights2: Some(&mcl.height), ms: Some(&conv.ms), msr: Some(&conv.msr), m: Some(&conv.m) })?;
    let cmp = compare_with_mcl(&fwd, &mcl);
    let mut rep = format!("world {world}: {} -> {base}.map\n\n{}\n== closed loop: forward(converted) vs source .mcl ==\n{}", mcl_path.display(), conv.report.to_text(), cmp.to_text());
    let object_dir = arg_val(a, "--object-dir");
    if let Some(dir) = arg_val(a, "--data").or_else(|| object_dir.as_ref().and_then(|o| Path::new(o).parent().map(|p| p.to_string_lossy().to_string()))) {
        let mut paths = cabal_mapfile::validate::DataPaths::from_data(Path::new(&dir));
        paths.extra_texture = Some(out.join("MapTexture"));
        if let Some(o) = &object_dir {
            paths.object = PathBuf::from(o);
        }
        if let Some(t) = arg_val(a, "--textures") {
            paths.map_texture = PathBuf::from(t);
        }
        let issues = cabal_mapfile::validate::check_with_paths(&out.join(format!("{base}.map")), &paths)?;
        rep += &format!("\n== open check (data {dir}, textures {}, objects {}) ==\n{}", paths.map_texture.display(), paths.object.display(), cabal_mapfile::validate::issues_text(&issues));
    }
    std::fs::write(out.join("conversion-report.txt"), &rep)?;
    println!("{rep}");
    Ok(())
}

fn check(a: &[String]) -> Result<()> {
    let data = arg_val(a, "--data").ok_or_else(|| Error::Invalid("--data missing".into()))?;
    let issues = cabal_mapfile::validate::check_files(Path::new(&a[2]), Path::new(&data), None)?;
    print!("{}", cabal_mapfile::validate::issues_text(&issues));
    if issues.iter().any(|i| i.severity == cabal_mapfile::validate::Severity::Error) {
        std::process::exit(1);
    }
    Ok(())
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let usage = || -> ! {
        eprintln!("usage: mapfile info <file.map> | roundtrip <file.map...|--all <dir>> | export <file.map> <outdir> | from-mcl <world.mcl> --out <dir> --textures <MapTexture> [--samples <dir>] [--data <Data dir>] [--object-dir <Data\\Object>] | check <world.map> --data <Data dir>");
        std::process::exit(2)
    };
    if a.len() < 3 {
        usage();
    }
    let r: Result<()> = (|| match a[1].as_str() {
        "info" => info(Path::new(&a[2])),
        "from-mcl" => from_mcl(&a),
        "check" => check(&a),
        "export" if a.len() >= 4 => export(Path::new(&a[2]), Path::new(&a[3])),
        "roundtrip" => {
            let files: Vec<PathBuf> = if a[2] == "--all" {
                let dir = a.get(3).map(PathBuf::from).unwrap_or_else(|| usage());
                let mut v: Vec<PathBuf> = std::fs::read_dir(dir)?.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map_or(false, |x| x == "map")).collect();
                v.sort();
                v
            } else {
                a[2..].iter().map(PathBuf::from).collect()
            };
            let (mut ok, mut n) = (0, 0);
            for f in &files {
                n += 1;
                match roundtrip_one(f) {
                    Ok(true) => ok += 1,
                    Ok(false) => {}
                    Err(e) => println!("ERR  {}: {e}", f.display()),
                }
            }
            println!("{ok}/{n} byte-exact");
            if ok != n {
                std::process::exit(1);
            }
            Ok(())
        }
        _ => usage(),
    })();
    if let Err(e) = r {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
