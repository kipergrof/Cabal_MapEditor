use cabal_ebm::{obj, raster, tex, Ebm, Error, StuffKind};
use cabal_map::mcl::{decode_cp949, Mcl};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn usage() -> ! {
    eprintln!(
        "ebm info <file>\nebm index <Data dir> [--cache <file>]\nebm survey <dir>\nebm survey --maps <MapDir> --object-dir <ObjectDir>\n\
         ebm render <file> -o out.png [--size 512] [--yaw 30] [--pitch 25]\nebm export-obj <file> <out.obj>"
    );
    std::process::exit(2)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push(p);
            }
        }
    }
}

fn arg(args: &[String], key: &str) -> Option<String> {
    args.iter().position(|a| a == key).and_then(|i| args.get(i + 1).cloned())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("info") => info(args.get(1).unwrap_or_else(|| usage())),
        Some("survey") => survey(&args[1..]),
        Some("index") => {
            // scan timing; `--cache <file>` keeps the result for the next run
            let d = Path::new(args.get(1).unwrap_or_else(|| usage()));
            let cache = arg(&args, "--cache").map(PathBuf::from);
            let (idx, st) = cabal_ebm::index::scan(d, cache.as_deref(), None);
            let bad = idx.entries.iter().filter(|e| e.err.is_some()).count();
            println!("{} files, {} parsed, {} reused, {} removed, {} unreadable, {} ms", st.files, st.parsed, st.reused, st.removed, bad, st.ms);
        }
        Some("render") => {
            let f = args.get(1).unwrap_or_else(|| usage());
            let out = arg(&args, "-o").unwrap_or_else(|| usage());
            let size: u32 = arg(&args, "--size").and_then(|s| s.parse().ok()).unwrap_or(512);
            let yaw: f32 = arg(&args, "--yaw").and_then(|s| s.parse().ok()).unwrap_or(30.0);
            let pitch: f32 = arg(&args, "--pitch").and_then(|s| s.parse().ok()).unwrap_or(25.0);
            let e = Ebm::load(f).unwrap_or_else(|e| die(f, e));
            let img = raster::render(&e, size, yaw, pitch);
            tex::write_png(Path::new(&out), img.w, img.h, &img.rgba).expect("write png");
            println!("{out}");
        }
        Some("export-obj") => {
            let f = args.get(1).unwrap_or_else(|| usage());
            let o = args.get(2).unwrap_or_else(|| usage());
            let e = Ebm::load(f).unwrap_or_else(|e| die(f, e));
            let n = obj::export(&e, Path::new(o)).expect("export");
            println!("{o}: {n} triangles");
        }
        _ => usage(),
    }
}

fn die(f: &str, e: Error) -> ! {
    eprintln!("{f}: {e}");
    std::process::exit(1)
}

fn info(f: &str) {
    let e = Ebm::load(f).unwrap_or_else(|e| die(f, e));
    let h = &e.header;
    println!("file      {f} ({} bytes)", e.len);
    println!("version   0x{:x}  stuff_type {}  styles 0x{:x}  reserved(scale%) {}", h.version, h.stuff_type, h.styles, h.reserved);
    println!("styles    0x{:x} effective, alpha mode {:?}", e.styles(), e.alpha_mode());
    println!("hdr bound {:?} .. {:?}", h.vmin, h.vmax);
    match e.computed_bounds() {
        Some((lo, hi)) => println!("calc bound {lo:?} .. {hi:?}"),
        None => println!("calc bound (no geometry)"),
    }
    println!("materials {}  bones {}  mesh nodes {}  triangles {}  animations {} {}", e.raw_materials.len(), e.bones.len(), e.nodes.len(), e.triangle_count(), e.animations.len(), if e.compressed_anims { "(compressed)" } else { "" });
    for (i, m) in e.raw_materials.iter().enumerate() {
        println!(
            "  mat{i}: tex '{}' {}B {} env0={} scroll=({},{}) tex1={} op={} env1={}",
            m.tex_name, m.tex_data.len(), if m.tex_data.is_empty() { "-" } else { tex::sniff(&m.tex_data) }, m.env0, m.dx0, m.dy0, m.tex_index1, m.operation, m.env1
        );
    }
    for n in &e.nodes {
        println!("  node '{}' v={} f={} mat={} parent={} skin={}", n.name, n.vertices.len(), n.indices.len() / 3, n.material_id, n.parent, n.skin.is_some());
    }
    for (i, t) in e.try_textures().iter().enumerate() {
        match t {
            Ok(t) => println!("  tex{i}: {}x{}", t.width, t.height),
            Err(er) => println!("  tex{i}: {er}"),
        }
    }
}

#[derive(Default)]
struct Stats {
    ok: usize,
    fail: usize,
    reasons: BTreeMap<String, usize>,
    anim: usize,
    skinned: usize,
    tex_kinds: BTreeMap<String, usize>,
    tex_fail: usize,
    styles_seen: BTreeMap<u32, usize>,
    scaled: usize,
    hdr_vs_calc_ok: usize,
    hdr_vs_calc_bad: usize,
    no_geom: usize,
    dds_fmt: BTreeMap<String, usize>,
    mat_feat: BTreeMap<String, usize>,
}

fn reason_key(e: &Error) -> String {
    match e {
        Error::Truncated { what, .. } => format!("truncated:{what}"),
        Error::BadMagic { what, .. } => format!("bad-magic:{what}"),
        Error::Trailing { .. } => "trailing-bytes".into(),
        Error::Corrupt { .. } => "corrupt".into(),
        o => o.to_string(),
    }
}

fn close(a: [f32; 3], b: [f32; 3]) -> bool {
    (0..3).all(|k| (a[k] - b[k]).abs() <= 0.5 + 0.001 * a[k].abs().max(b[k].abs()))
}

fn account(st: &mut BTreeMap<u32, Stats>, path: &Path, show_fail: bool) -> Option<Ebm> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            return None;
        }
    };
    let ver = if bytes.len() >= 5 { u32::from_le_bytes(bytes[1..5].try_into().unwrap()) } else { 0 };
    let s = st.entry(ver).or_default();
    match Ebm::parse(&bytes) {
        Ok(e) => {
            s.ok += 1;
            if !e.animations.is_empty() {
                s.anim += 1;
            }
            if e.nodes.iter().any(|n| n.skin.is_some()) {
                s.skinned += 1;
            }
            *s.styles_seen.entry(e.header.styles).or_default() += 1;
            if e.scale() != 1.0 {
                s.scaled += 1;
                if let Some((lo, hi)) = e.computed_bounds() {
                    println!("SCALED {} x{}: hdr {:?}..{:?} calc(scaled) {lo:?}..{hi:?}", path.display(), e.scale(), e.header.vmin, e.header.vmax);
                }
            }
            for m in &e.raw_materials {
                if m.tex_data.len() > 88 && m.tex_data.starts_with(b"DDS ") {
                    let pf = u32::from_le_bytes(m.tex_data[80..84].try_into().unwrap());
                    let f = if pf & 4 != 0 { String::from_utf8_lossy(&m.tex_data[84..88]).into_owned() } else { format!("raw{}bpp", u32::from_le_bytes(m.tex_data[88..92].try_into().unwrap())) };
                    *s.dds_fmt.entry(f).or_default() += 1;
                }
                for (k, on) in [("env0=1", m.env0 == 1), ("env0=2", m.env0 == 2), ("tex1>=0", m.tex_index1 >= 0), ("tex1=-1", m.tex_index1 == -1), ("scroll", m.dx0 != 0.0 || m.dy0 != 0.0), ("env1", m.env1 != 0), ("no-texture", m.tex_data.is_empty())] {
                    if on {
                        *s.mat_feat.entry(k.into()).or_default() += 1;
                    }
                }
            }
            for n in &e.nodes {
                if !n.vertices.is_empty() && n.material_id as usize >= e.raw_materials.len() {
                    *s.mat_feat.entry("mesh-material-out-of-range".into()).or_default() += 1;
                }
            }
            for m in e.raw_materials.iter().filter(|m| !m.tex_data.is_empty()) {
                *s.tex_kinds.entry(tex::sniff(&m.tex_data).into()).or_default() += 1;
            }
            s.tex_fail += e.try_textures().iter().filter(|t| t.is_err()).count();
            match e.computed_bounds() {
                Some((lo, hi)) if close(lo, e.header.vmin) && close(hi, e.header.vmax) => s.hdr_vs_calc_ok += 1,
                Some(_) => s.hdr_vs_calc_bad += 1,
                None => s.no_geom += 1,
            }
            Some(e)
        }
        Err(er) => {
            s.fail += 1;
            *s.reasons.entry(reason_key(&er)).or_default() += 1;
            if show_fail {
                println!("FAIL {}: {er}", path.display());
            }
            None
        }
    }
}

fn print_stats(title: &str, st: &BTreeMap<u32, Stats>) {
    println!("== {title}");
    let (mut ok, mut fail) = (0, 0);
    for (v, s) in st {
        println!(
            "version 0x{v:x}: ok {} fail {} | anim {} skinned {} scaled {} | hdr-bounds==calc {} differ {} nogeom {}",
            s.ok, s.fail, s.anim, s.skinned, s.scaled, s.hdr_vs_calc_ok, s.hdr_vs_calc_bad, s.no_geom
        );
        println!("    textures {:?}, undecodable {}, dds formats {:?}", s.tex_kinds, s.tex_fail, s.dds_fmt);
        println!("    material features {:?}", s.mat_feat);
        println!("    styles {:?}", s.styles_seen.iter().map(|(k, v)| format!("0x{k:x}:{v}")).collect::<Vec<_>>());
        if !s.reasons.is_empty() {
            println!("    failures {:?}", s.reasons);
        }
        ok += s.ok;
        fail += s.fail;
    }
    let tot = ok + fail;
    println!("TOTAL {title}: {ok}/{tot} parsed to EOF ({:.2}%)", if tot == 0 { 0.0 } else { 100.0 * ok as f64 / tot as f64 });
}

fn survey(args: &[String]) {
    if let Some(maps) = arg(args, "--maps") {
        let objdir = PathBuf::from(arg(args, "--object-dir").unwrap_or_else(|| usage()));
        let mut files = vec![];
        walk(Path::new(&maps), &mut files);
        files.retain(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mcl")));
        files.sort();
        let mut names: BTreeSet<String> = BTreeSet::new();
        let mut kinds: BTreeMap<StuffKind, (usize, usize)> = BTreeMap::new(); // (table entries, placed instances)
        let mut mismatch_hdr = 0;
        let mut mismatch_calc = 0;
        let mut compared = 0;
        let mut first_bad = vec![];
        let mut calc_kinds: BTreeMap<String, usize> = BTreeMap::new();
        let mut calc_samples = vec![];
        let mut missing = BTreeSet::new();
        let mut per_map: Vec<(String, usize, usize)> = vec![];
        let mut st = BTreeMap::new();
        let mut stuff_bounds: BTreeMap<String, ([f32; 3], [f32; 3])> = BTreeMap::new();
        for f in &files {
            let m = match Mcl::load(f) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("{}: {}", f.display(), e.0);
                    continue;
                }
            };
            let mut inst = vec![0usize; m.stuffs.len()];
            for p in m.entities.iter().chain(m.stepables.iter()) {
                if let Some(c) = usize::try_from(p.stuff).ok().and_then(|i| inst.get_mut(i)) {
                    *c += 1;
                }
            }
            for n in &m.npcs {
                if let Some(c) = usize::try_from(n.stuff).ok().and_then(|i| inst.get_mut(i)) {
                    *c += 1;
                }
            }
            for (i, s) in m.stuffs.iter().enumerate() {
                let name = decode_cp949(&s.name);
                let k = StuffKind::from_path(&name);
                let e = kinds.entry(k).or_default();
                e.0 += 1;
                e.1 += inst[i];
                if k == StuffKind::Mesh {
                    names.insert(name.clone());
                    stuff_bounds.entry(name).or_insert((s.vmin, s.vmax));
                }
            }
            per_map.push((f.file_name().unwrap().to_string_lossy().into(), m.stuffs.len(), m.entities.len()));
        }
        println!("maps: {}", files.len());
        println!("stuff kinds (table entries summed over maps, placed instances): {kinds:?}");
        println!("unique .ebm referenced: {}", names.len());
        for name in &names {
            let rel = name.replace('\\', "/");
            let p = objdir.join(&rel); // the client prefixes Data\Object\
            if !p.exists() {
                missing.insert(name.clone());
                continue;
            }
            if let Some(e) = account(&mut st, &p, true) {
                let (mn, mx) = stuff_bounds[name];
                compared += 1;
                let (h0, h1) = (e.header.vmin, e.header.vmax);
                if !close(mn, h0) || !close(mx, h1) {
                    mismatch_hdr += 1;
                    if first_bad.len() < 30 {
                        first_bad.push(format!("{name}: mcl {mn:?}..{mx:?} hdr {h0:?}..{h1:?}"));
                    }
                }
                if let Some((lo, hi)) = e.computed_bounds() {
                    if !close(mn, lo) || !close(mx, hi) {
                        mismatch_calc += 1;
                        let hdr_eq = close(mn, h0) && close(mx, h1);
                        let k = format!("{} anim={} scale={}", if hdr_eq { "mcl==hdr!=calc" } else { "mcl!=hdr,calc" }, !e.animations.is_empty(), e.scale());
                        *calc_kinds.entry(k).or_default() += 1;
                        if calc_samples.len() < 12 && e.animations.is_empty() {
                            calc_samples.push(format!("{name}: mcl {mn:?}..{mx:?} calc {lo:?}..{hi:?}"));
                        }
                    }
                }
            }
        }
        println!("missing on disk: {} {:?}", missing.len(), missing.iter().take(10).collect::<Vec<_>>());
        print_stats("map-referenced .ebm", &st);
        println!("bounds: compared {compared}; mcl vs header differ {mismatch_hdr}; mcl vs computed differ {mismatch_calc}");
        for l in first_bad {
            println!("  mcl!=hdr: {l}");
        }
        println!("mcl vs computed differences by kind: {calc_kinds:?}");
        for l in calc_samples {
            println!("  e.g. {l}");
        }
    } else {
        let dir = args.first().unwrap_or_else(|| usage());
        let mut files = vec![];
        walk(Path::new(dir), &mut files);
        files.sort();
        let mut st = BTreeMap::new();
        let mut other: BTreeMap<String, usize> = BTreeMap::new();
        for f in &files {
            let ext = f.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
            if ext == "ebm" {
                account(&mut st, f, true);
            } else {
                *other.entry(ext).or_default() += 1;
            }
        }
        print_stats(dir, &st);
        println!("other extensions: {other:?}");
    }
}
