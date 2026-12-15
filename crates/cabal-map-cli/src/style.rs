//! `cabal-map style`: model colours, roles and themes, map colour schemes, theme contact sheets and the checks.
use super::{settings_from, Args};
use cabal_map::mcl::Mcl;
use cabal_map_tools::style_tools::call_db;
use cabal_map_tools::{modeldb, Out};
use cabal_style::db::StyleDb;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const USAGE: &str = "cabal-map style <sub> [--data-dir <Data>]
  model <path>... [--json]                       role, themes, colours of models (paths as models_search gives them)
  find [--theme T] [--role R] [--colour C] [--size S] [--kind mesh|billboard] [--fits <map>|<file.mcl>] [--rect x0,z0,x1,z1] [--limit N] [--json]
  map <map name | file.mcl> [--rect x0,z0,x1,z1 | --block N] [--misfits [--threshold F]] [--json]
  themes [--query Q] [--sheets <dir>] [--per-sheet N] [--groups]   list themes; --sheets writes theme_NN.png + .txt contact sheets
  eval [--labels <tsv: path, role>] [--folds N]  role accuracy against hand labels, held-out map agreement of the themes
  stats                                          build times and counts (first run analyses the client, later runs use the cache)";

fn out(r: Result<Vec<Out>, String>, json_too: bool) -> Result<(), String> {
    for o in r? {
        match o {
            Out::Text(t) => print!("{t}{}", if t.ends_with('\n') { "" } else { "\n" }),
            Out::Structured(v) if json_too => println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default()),
            _ => {}
        }
    }
    Ok(())
}

fn rect_json(a: &Args, v: &mut Value) -> Result<(), String> {
    if let Some(r) = a.get(&["--rect"]) {
        let n: Vec<u64> = r.split(',').map(|x| x.trim().parse::<u64>().map_err(|_| format!("bad --rect '{r}'"))).collect::<Result<_, _>>()?;
        if n.len() != 4 {
            return Err("--rect needs x0,z0,x1,z1".into());
        }
        v["rect"] = json!(n);
    }
    if let Some(b) = a.get(&["--block"]) {
        v["block"] = json!(b.parse::<u64>().map_err(|_| "bad --block")?);
    }
    Ok(())
}

fn load_map(arg: &str) -> Result<Option<(String, Mcl)>, String> {
    let p = Path::new(arg);
    if !p.is_file() {
        return Ok(None);
    }
    let m = Mcl::load(p).map_err(|e| e.to_string())?;
    Ok(Some((p.file_stem().map_or(String::new(), |s| s.to_string_lossy().to_string()), m)))
}

pub fn run(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--json", "--misfits", "--groups"]);
    let Some(sub) = a.pos.first().cloned() else {
        println!("{USAGE}");
        return Ok(false);
    };
    let st = settings_from(&a);
    let data = st.data_dir.clone().or_else(|| a.pos.get(1).and_then(|p| cabal_map_tools::settings::detect_data_dir(Path::new(p)))).ok_or("no game Data folder: --data-dir, CABAL_DATA or data_dir in the config")?;
    if !data.join("Object").is_dir() {
        return Err(format!("{} has no Object folder", data.display()));
    }
    let t0 = std::time::Instant::now();
    let idx = modeldb::shared_index(&data, Duration::from_secs(3600));
    let t_idx = t0.elapsed().as_millis();
    let db = StyleDb::build(&idx, Some(&modeldb::cache_dir()), None);
    let js = a.has("--json");
    let detail = json!({"detail": js});
    match sub.as_str() {
        "stats" => {
            let s = &db.stats;
            println!("Data folder {}: {} models ({} skipped as unreadable), {} maps ({} families, {} skipped), {} themes", data.display(), s.facts.models, s.facts.skipped, s.maps, s.map_families, s.maps_skipped, s.themes);
            println!("index {t_idx} ms; facts {} ms ({} analysed, {} from cache, {} texture decodes, {} decodes saved by sharing, {} threads); maps {} ms ({} from cache); roles + themes {} ms; total {} ms", s.ms_facts, s.facts.analysed, s.facts.reused, s.facts.texture_decodes, s.facts.texture_reuses, s.facts.threads, s.ms_maps, s.maps_reused, s.ms_roles_themes, s.ms_total);
            let with = db.themes.member.iter().filter(|m| !m.is_empty()).count();
            let inferred = db.themes.member.iter().filter(|m| m.first().is_some_and(|x| x.inferred)).count();
            println!("models with a theme: {with} of {} ({inferred} inferred from similar models)", db.facts.len());
            println!("cache folder: {}", modeldb::cache_dir().display());
        }
        "model" => {
            for p in &a.pos[1..] {
                let mut v = detail.clone();
                v["path"] = json!(p);
                out(call_db("model_describe", &v, &db, None), js)?;
            }
        }
        "find" => {
            let mut v = detail.clone();
            for (flag, key) in [("--theme", "theme"), ("--role", "role"), ("--colour", "colour"), ("--color", "colour"), ("--size", "size"), ("--kind", "kind")] {
                if let Some(x) = a.get(&[flag]) {
                    v[key] = json!(x);
                }
            }
            if let Some(n) = a.get(&["--limit"]) {
                v["limit"] = json!(n.parse::<u64>().map_err(|_| "bad --limit")?);
            }
            rect_json(&a, &mut v)?;
            let file = a.get(&["--fits"]).map(load_map).transpose()?.flatten();
            if let Some(f) = a.get(&["--fits"]) {
                v["fits"] = json!(if file.is_some() { "open" } else { f });
            }
            out(call_db("models_find_style", &v, &db, file.as_ref().map(|(n, m)| (n.as_str(), m))), js)?;
        }
        "map" => {
            let target = a.pos.get(1).ok_or("give a map name (world_03) or a .mcl file")?;
            let file = load_map(target)?;
            let mut v = detail.clone();
            if file.is_none() {
                v["map_name"] = json!(target);
            }
            rect_json(&a, &mut v)?;
            let m = file.as_ref().map(|(n, m)| (n.as_str(), m));
            out(call_db("map_colour_scheme", &v, &db, m), js)?;
            if a.has("--misfits") {
                if let Some(t) = a.get(&["--threshold"]) {
                    v["threshold"] = json!(t.parse::<f64>().map_err(|_| "bad --threshold")?);
                }
                v["limit"] = json!(40);
                out(call_db("map_misfits", &v, &db, m), js)?;
            }
        }
        "themes" => {
            let mut v = detail.clone();
            if let Some(q) = a.get(&["--query"]) {
                v["query"] = json!(q);
            }
            out(call_db("style_themes", &v, &db, None), js)?;
            if a.has("--groups") {
                println!("recurring colour schemes (map families with similar ground, object and sky colours):");
                for (words, maps) in db.scheme_groups() {
                    println!("  {}: {}", words.join("; "), maps.join(" "));
                }
            }
            if let Some(dir) = a.get(&["--sheets"]) {
                let n: usize = a.get(&["--per-sheet"]).map_or(Ok(40), |x| x.parse().map_err(|_| "bad --per-sheet"))?;
                let dir = PathBuf::from(dir);
                std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                let ids: Vec<u32> = match a.get(&["--query"]) {
                    Some(q) => db.theme_by_name(q),
                    None => db.themes.themes.iter().map(|t| t.id).collect(),
                };
                for id in ids {
                    let t = &db.themes.themes[id as usize];
                    let top = db.theme_models(id, n);
                    let items: Vec<&cabal_style::model::ModelFacts> = top.iter().map(|x| &db.facts[x.0]).collect();
                    let sheet = cabal_style::sheet::render(&idx, &items, 8, 128, 0);
                    let png = dir.join(format!("theme_{id:02}.png"));
                    cabal_style::sheet::write_png(&png, &sheet).map_err(|e| e.to_string())?;
                    let mut leg = format!("{}\n", t.short());
                    for (k, (i, c)) in top.iter().enumerate() {
                        leg += &format!("{k}\t{c:.2}\t{}\t{}\n", db.facts[*i].rel, db.roles[*i].as_ref().map_or("", |r| r.role.name()));
                    }
                    std::fs::write(png.with_extension("txt"), leg).map_err(|e| e.to_string())?;
                }
                println!("contact sheets written to {} (renders of your own game files: do not share them)", dir.display());
            }
        }
        "eval" => eval(&a, &db)?,
        _ => {
            println!("{USAGE}");
            return Ok(false);
        }
    }
    Ok(true)
}

/// Role accuracy against a hand-labelled list and held-out map agreement of the themes.
fn eval(a: &Args, db: &StyleDb) -> Result<(), String> {
    if let Some(f) = a.get(&["--labels"]) {
        let text = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
        let (mut ok, mut n) = (0, 0);
        let mut conf: std::collections::BTreeMap<(String, String), u32> = Default::default();
        for l in text.lines().filter(|l| !l.trim().is_empty()) {
            let c: Vec<&str> = l.split('\t').collect();
            let (Some(p), Some(want)) = (c.first(), c.get(1)) else { continue };
            let Some(i) = db.find(p) else {
                println!("not in the index: {p}");
                continue;
            };
            let want = cabal_style::roles::Role::parse(want).map_or(want.to_string(), |r| r.name().to_string());
            let got = db.roles[i].as_ref().map_or("unreadable", |r| r.role.name()).to_string();
            n += 1;
            if got == want {
                ok += 1;
            } else {
                *conf.entry((want, got)).or_default() += 1;
            }
        }
        println!("roles: {ok} of {n} correct ({:.1} %)", ok as f32 * 100.0 / n.max(1) as f32);
        let mut v: Vec<_> = conf.into_iter().collect();
        v.sort_by(|x, y| y.1.cmp(&x.1));
        for ((w, g), c) in v.iter().take(10) {
            println!("  {w} labelled, {g} guessed: {c}");
        }
    }
    let folds: usize = a.get(&["--folds"]).map_or(Ok(5), |x| x.parse().map_err(|_| "bad --folds"))?;
    let (models, maps) = db.theme_input();
    let reps: Vec<usize> = (0..maps.len()).filter(|&i| db.family[i] == i).collect();
    let ext: Vec<f32> = db.facts.iter().map(|f| f.extent()[0].max(f.extent()[2])).collect();
    let (mut sh, mut sb) = (0.0, 0.0);
    for k in 0..folds.max(2) {
        let held: Vec<usize> = reps.iter().enumerate().filter(|(j, _)| j % folds.max(2) == k).map(|(_, &r)| r).collect();
        let train: Vec<usize> = reps.iter().copied().filter(|r| !held.contains(r)).collect();
        let t = cabal_style::themes::build(&models, &maps, &train, &ext);
        let (n, hit, base) = cabal_style::themes::holdout_agreement(&t, &maps, &held, &models);
        sh += hit;
        sb += base;
        println!("fold {k}: {} held-out map families, {} themes from the rest; {n} model pairs sharing a held-out area: same theme {:.1} %, random pairs {:.1} %", held.len(), t.themes.len(), hit * 100.0, base * 100.0);
    }
    let f = folds.max(2) as f32;
    println!("themes: held-out areas agree {:.1} % vs {:.1} % by chance (lift {:.2})", sh / f * 100.0, sb / f * 100.0, sh / sb.max(1e-6));
    Ok(())
}
