//! `cabal-map terrain-gen`: generate terrain into a map, or measure existing maps (`--survey`).
use super::{need, settings_from, Args};
use cabal_map::mcl::Mcl;
use cabal_map::validate::{validate, Severity};
use cabal_map_tools::terrain_gen::{preview_png, summary, Request};
use cabal_terraingen::survey;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "  terrain-gen <in.mcl> -o <out.mcl> [--preset NAME] [--seed N] [--plan plan.json] [--settings settings.json] [--region x0,z0,x1,z1]
              [--texture-stats <map.mcl>] [--no-shading] [--report out.json] [--preview out.png [--size N]] [--dry-run] [--overwrite]
  terrain-gen --new [--donor <map.mcl>] -o <out.mcl> ...   start from a new flat map (donor textures; their use in the donor picks the roles)
  terrain-gen --print-settings [--preset NAME]             the effective settings as JSON (edit and pass with --settings)
  terrain-gen --survey <Data dir> [--json] [--textures]     terrain statistics of every map (the basis of the presets)
  presets: snowy-valleys, desert-canyon, forest-hills, flat-arena-rim";

fn read_json(p: &str) -> Result<Value, String> {
    let t = std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))?;
    serde_json::from_str(&t).map_err(|e| format!("{p}: {e}"))
}

pub fn run(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--new", "--no-shading", "--dry-run", "--overwrite", "--print-settings"]);
    let mut req = json!({"preset": a.get(&["--preset"]).unwrap_or("forest-hills")});
    if let Some(s) = a.get(&["--seed"]) {
        req["seed"] = json!(s.parse::<u64>().map_err(|_| "bad --seed")?);
    }
    let mut settings = match a.get(&["--settings"]) {
        Some(p) => read_json(p)?,
        None => json!({}),
    };
    if a.has("--no-shading") {
        settings["shading"] = json!(false);
    }
    req["settings"] = settings;
    if let Some(p) = a.get(&["--plan"]) {
        req["plan"] = read_json(p)?;
    }
    if let Some(r) = a.get(&["--region"]) {
        let v: Result<Vec<i64>, _> = r.split(',').map(|x| x.trim().parse::<i64>()).collect();
        req["region"] = json!(v.map_err(|_| "bad --region, expected x0,z0,x1,z1")?);
    }
    let donor = a.get(&["--donor"]).map(PathBuf::from);
    if let Some(t) = a.get(&["--texture-stats"]).map(String::from).or_else(|| donor.as_ref().map(|d| d.to_string_lossy().into_owned())) {
        req["texture_stats_from"] = json!(t);
    }
    let r = Request::from_json(&req)?;
    if a.has("--print-settings") {
        println!("{}", serde_json::to_string_pretty(&r.settings.to_json()).unwrap());
        return Ok(true);
    }
    let src = if a.has("--new") {
        let n = cabal_map_tools::new_map::NewMapArgs { donor: donor.clone(), ..Default::default() };
        n.build()?
    } else {
        Mcl::load(need(&a, "<in.mcl>")?).map_err(|e| e.to_string())?
    };
    let out = r.run(&src)?;
    println!("{}", summary(&out));
    for n in &out.report.notes {
        println!("  note: {n}");
    }
    println!("  stages (ms): {}", out.report.ms.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "));
    println!("  textures: {}", (0..5).map(|i| format!("{} {} ({})", cabal_terraingen::textures::ROLE_NAMES[i], out.report.roles.tex[i], out.report.roles.why[i])).collect::<Vec<_>>().join(", "));
    if let Some(p) = a.get(&["--report"]) {
        std::fs::write(p, serde_json::to_string_pretty(&json!({"report": out.report, "settings": r.settings.to_json(), "plan": r.plan})).unwrap()).map_err(|e| format!("{p}: {e}"))?;
    }
    if let Some(p) = a.get(&["--preview"]) {
        let size = a.get(&["--size"]).and_then(|s| s.parse().ok()).unwrap_or(768);
        std::fs::write(p, preview_png(&out.mcl, &out, size)?).map_err(|e| format!("{p}: {e}"))?;
    }
    let errs = validate(&out.mcl, None, None).iter().filter(|i| i.severity == Severity::Error).count();
    println!("  validation errors: {errs}");
    if a.has("--dry-run") {
        return Ok(errs == 0 && out.report.connected);
    }
    let dst = PathBuf::from(a.get(&["--out", "-o"]).ok_or("missing -o <out.mcl>")?);
    let cfg = settings_from(&a).to_config(false);
    let mut protect: Vec<&Path> = Vec::new();
    if let Some(p) = a.pos.first() {
        protect.push(Path::new(p));
    }
    if let Some(d) = &donor {
        protect.push(d);
    }
    cabal_map_tools::check_write_target(&cfg, &dst, &protect)?;
    if dst.exists() && !a.has("--overwrite") {
        return Err(format!("{} exists (use --overwrite)", dst.display()));
    }
    out.mcl.save(&dst).map_err(|e| e.to_string())?;
    println!("wrote {}", dst.display());
    Ok(errs == 0 && out.report.connected)
}

pub fn survey_cmd(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--survey", "--json", "--textures"]);
    let dir = need(&a, "<Data dir or map folder>")?;
    let mut d = Path::new(dir).to_path_buf();
    if d.join("Map").is_dir() {
        d = d.join("Map");
    }
    let mut files: Vec<_> = std::fs::read_dir(&d).map_err(|e| format!("{}: {e}", d.display()))?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("mcl"))).collect();
    files.sort();
    let mut all = Vec::new();
    for f in files {
        let name = f.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        match Mcl::load(&f) {
            Ok(m) => {
                let s = survey::survey(&name, &m);
                if !a.has("--json") {
                    println!("{}", survey::line(&s));
                    if a.has("--textures") {
                        for t in &s.textures {
                            println!("    tex {:>3} base {:>5.1}% mean rise {:>5.0} walkable {:>4.0}% colour {:?}", t.0, t.1 * 100.0, t.2, t.3 * 100.0, survey::texture_colour(&m, t.0).unwrap_or_default());
                        }
                    }
                }
                all.push(s);
            }
            Err(e) => eprintln!("{name}: {e}"),
        }
    }
    if a.has("--json") {
        println!("{}", serde_json::to_string_pretty(&all).unwrap());
    }
    Ok(true)
}
