//! `cabal-map patterns`: learn placement patterns from the maps of a Data folder, profile, search and score maps.
use super::{settings_from, Args};
use cabal_patterns::api::{self, Library};
use cabal_patterns::cache::{self, analyse_file};
use cabal_patterns::profile::clean_json;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "cabal-map patterns <scan|profile|similar|score|validate> ...
  scan [--maps <dir>] [--only a,b*] [--threads N] [--force] [--exclude a,b*] [--out merged.json] [--detail]
      analyse every map of the client Data folder (or --maps dir), cached; print scan times and the merged style profile
  profile <map.mcl> [--out profile.json] [--overlays <dir>]   one map's profile (JSON with --out) and PNG overlays
  similar <map.mcl> --rect x0,z0,x1,z1 [--top N]   most similar places in the learned maps
  score <map.mcl> [--rect x0,z0,x1,z1] [--json] [--findings N]   score against the merged profile + copy guard
  validate [--styles file] [--noise N]   leave-one-out check of the profile and the score
Learning set: the maps of --maps / the Data folder, minus --exclude, the list in %APPDATA%/cabal-map-editor/patterns-exclude.txt
(one name or * pattern per line), CABAL_PATTERNS_EXCLUDE (; separated), empty maps and near-identical duplicates.
--only limits the set (e.g. the field maps of one style); every subcommand that learns takes --maps, --only, --exclude.
Cache: %LOCALAPPDATA%/cabal-map-editor/patterns (keyed by path, size and time; --force recomputes).";

fn library(a: &Args) -> Result<Library, String> {
    let st = settings_from(a);
    let dir = a.get(&["--maps"]).map(PathBuf::from).or(st.data_dir.clone()).ok_or("no maps: give --maps <dir> or set the client Data folder (--data-dir, CABAL_DATA)")?;
    let threads: usize = a.get(&["--threads"]).map(|t| t.parse().map_err(|_| "bad --threads".to_string())).transpose()?.unwrap_or(cache::DEFAULT_THREADS);
    let ex: Vec<String> = a.get(&["--exclude"]).map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    let only: Vec<String> = a.get(&["--only"]).map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    let lib = api::library_for(&dir, st.server_data_dir.clone(), threads, &ex, &only, a.has("--force"))?;
    eprintln!("{}", lib.report.text());
    Ok(lib)
}

fn map_arg(a: &Args) -> Result<PathBuf, String> {
    a.pos.get(1).map(PathBuf::from).ok_or_else(|| format!("give a map file\n{USAGE}"))
}

fn write(path: &Path, text: &str) -> Result<(), String> {
    std::fs::write(path, text).map_err(|e| format!("{}: {}", path.display(), e))
}

pub fn run(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--force", "--json", "--detail"]);
    let sub = a.pos.first().map(String::as_str).unwrap_or("");
    let st = settings_from(&a);
    match sub {
        "scan" => {
            let lib = library(&a)?;
            let out = a.get(&["--out"]).map(PathBuf::from).unwrap_or_else(|| lib.report.cache_dir.join("merged.json"));
            write(&out, &serde_json::to_string_pretty(&clean_json(&lib.merged)).unwrap())?;
            println!("{}", api::merged_text(&lib.merged, a.has("--detail")));
            println!("merged profile: {}", out.display());
            Ok(true)
        }
        "profile" => {
            let p = map_arg(&a)?;
            let an = analyse_file(&p, st.server_data_dir.as_deref())?;
            let lib = if a.get(&["--overlays"]).is_some() || st.data_dir.is_some() || a.get(&["--maps"]).is_some() { library(&a).ok() } else { None };
            let m = lib.as_ref().map(|l| &l.merged);
            let mut j = clean_json(&an.profile);
            if let Some(m) = m {
                j["templates"] = serde_json::to_value(cabal_patterns::merged::template_shares(m, &an.windows)).unwrap();
            }
            if let Some(o) = a.get(&["--out"]) {
                write(Path::new(o), &serde_json::to_string_pretty(&j).unwrap())?;
                println!("profile: {o}");
            }
            print!("{}", api::map_text(&an.profile, m));
            if let Some(d) = a.get(&["--overlays"]) {
                for f in api::write_overlays(&an, m, Path::new(d))? {
                    println!("overlay: {}", f.display());
                }
            }
            Ok(true)
        }
        "similar" => {
            let p = map_arg(&a)?;
            let rect = api::parse_rect(a.get(&["--rect"]).ok_or("give --rect x0,z0,x1,z1")?)?;
            let n: usize = a.get(&["--top"]).map(|t| t.parse().map_err(|_| "bad --top".to_string())).transpose()?.unwrap_or(10);
            let lib = library(&a)?;
            let an = analyse_file(&p, st.server_data_dir.as_deref())?;
            let sc = cabal_patterns::score::score_area(&api::area_features(&an, rect), &lib.merged);
            println!("area [{},{},{},{}] of {}: template {}", rect[0], rect[1], rect[2], rect[3], an.data.name, sc.groups.first().map(|g| format!("#{} {} ({})", g.0, g.1, g.2)).unwrap_or_default());
            for pl in lib.similar(&an, rect, n, true) {
                println!("  {:3}  {} [{},{},{},{}]  features {} layout {}  {}", pl.score, pl.map, pl.rect[0], pl.rect[1], pl.rect[2], pl.rect[3], pl.feature_score, pl.layout_score.map_or("-".into(), |v| v.to_string()), pl.group.unwrap_or_default());
            }
            Ok(true)
        }
        "score" => {
            let p = map_arg(&a)?;
            let lib = library(&a)?;
            let an = analyse_file(&p, st.server_data_dir.as_deref())?;
            let nf: usize = a.get(&["--findings"]).map(|t| t.parse().map_err(|_| "bad --findings".to_string())).transpose()?.unwrap_or(12);
            if let Some(r) = a.get(&["--rect"]) {
                let rect = api::parse_rect(r)?;
                let sc = cabal_patterns::score::score_area(&api::area_features(&an, rect), &lib.merged);
                if a.has("--json") {
                    println!("{}", serde_json::to_string_pretty(&clean_json(&sc)).unwrap());
                } else {
                    println!("area [{},{},{},{}]: {} / 100, nearest templates: {}", rect[0], rect[1], rect[2], rect[3], sc.score, sc.groups.iter().map(|g| format!("#{} {} {}", g.0, g.1, g.2)).collect::<Vec<_>>().join("; "));
                    for f in &sc.findings {
                        println!("  - {f}");
                    }
                }
                return Ok(true);
            }
            let r = cabal_patterns::score::score_map(&an.profile, &lib.merged);
            let copies = lib.copy_index().check(&an.data.walk, &an.terrain.hc, &[an.data.name.as_str()]);
            if a.has("--json") {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"score": clean_json(&r), "copies": clean_json(&copies)})).unwrap());
            } else {
                print!("{}", api::score_text(&r, &copies, nf));
            }
            Ok(true)
        }
        "validate" => {
            let lib = library(&a)?;
            let mut styles = std::collections::BTreeMap::new();
            if let Some(f) = a.get(&["--styles"]) {
                for l in std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?.lines() {
                    if let Some((m, s)) = l.split_once(['=', '\t', ' ']) {
                        styles.insert(m.trim().to_string(), s.trim().to_string());
                    }
                }
            }
            let noise: usize = a.get(&["--noise"]).map(|t| t.parse().map_err(|_| "bad --noise".to_string())).transpose()?.unwrap_or(5);
            let threads: usize = a.get(&["--threads"]).map(|t| t.parse().map_err(|_| "bad --threads".to_string())).transpose()?.unwrap_or(cache::DEFAULT_THREADS);
            print!("{}", cabal_patterns::validate::run(&lib, &cabal_patterns::validate::Options { threads, server_dir: st.server_data_dir.clone(), styles, noise_maps: noise }));
            Ok(true)
        }
        _ => {
            println!("{USAGE}");
            Ok(sub == "--help" || sub == "help")
        }
    }
}
