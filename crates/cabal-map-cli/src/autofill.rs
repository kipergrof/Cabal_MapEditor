//! `cabal-map autofill`: propose / apply blocked cells from model footprints, and calibrate against existing cells.
use super::{need, settings_from, Args};
use cabal_map::edit::{Editor, Rect};
use cabal_map::mcl::{Mcl, A_DIM};
use cabal_map_tools::autofill::{apply, preview, Mode, ModelStore, Params, Scope};
use cabal_map_tools::autofill_eval::{per_model, preview_png, region_for, score, sweep, RegionKind};
use cabal_map_tools::settings;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "  autofill <mcl> [--rect x0,z0,x1,z1 | --block N | --entities id,id,..] [--mode add|replace] [--band lo,hi] [--min-cover F] [--fill N]
           [--include pat]... [--exclude pat]... [--no-default-exclude] [--skip-blend] [--skip-additive] [--skip-alpha-test] [-o out.mcl] [--render prefix [--size N]]
           without -o only the preview is printed; --compare [--near N] [--per-model] prints precision/recall against the map's own blocked cells;
           --sweep tries band x cover combinations";

fn multi(a: &Args, name: &str) -> Vec<String> {
    a.opts.iter().filter(|(k, _)| k == name).filter_map(|(_, v)| v.clone()).collect()
}

fn params(a: &Args) -> Result<Params, String> {
    let mut p = Params::default();
    if let Some(b) = a.get(&["--band"]) {
        let v: Result<Vec<f32>, _> = b.split(',').map(|x| x.trim().parse::<f32>()).collect();
        match v {
            Ok(v) if v.len() == 2 => (p.band_lo, p.band_hi) = (v[0], v[1]),
            _ => return Err("bad --band, expected lo,hi".into()),
        }
    }
    if let Some(c) = a.get(&["--min-cover"]) {
        p.min_cover = c.parse().map_err(|_| "bad --min-cover")?;
    }
    if let Some(f) = a.get(&["--fill"]) {
        p.fill_max = f.parse().map_err(|_| "bad --fill")?;
    }
    p.skip_blend = a.has("--skip-blend");
    p.skip_additive = a.has("--skip-additive");
    p.skip_alpha_test = a.has("--skip-alpha-test");
    p.include = multi(a, "--include");
    if a.has("--no-default-exclude") {
        p.exclude.clear();
    }
    p.exclude.extend(multi(a, "--exclude"));
    p.validate().map_err(|e| e.to_string())?;
    Ok(p)
}

pub fn run(rest: &[String]) -> Result<bool, String> {
    let a = Args::parse(rest, &["--no-default-exclude", "--skip-blend", "--skip-additive", "--skip-alpha-test", "--compare", "--per-model", "--sweep"]);
    let path = need(&a, "<mcl>")?;
    let mcl = Mcl::load(path).map_err(|e| e.to_string())?;
    let st = settings_from(&a);
    let data = st.data_dir.clone().or_else(|| settings::detect_data_dir(Path::new(path)));
    let data = match (a.get(&["--data-dir"]), settings::detect_data_dir(Path::new(path))) {
        (None, Some(d)) => Some(d),
        _ => data,
    };
    let Some(data) = data else { return Err("no Data folder: open a map from ...\\Data\\Map or pass --data-dir".into()) };
    let mut store = ModelStore::new(Some(data));
    let p = params(&a)?;
    let mode = match a.get(&["--mode"]).unwrap_or("add") {
        "add" => Mode::AddOnly,
        "replace" => Mode::Replace,
        m => return Err(format!("unknown --mode '{m}' (add, replace)")),
    };
    let near: usize = a.get(&["--near"]).map(|n| n.parse().map_err(|_| "bad --near")).transpose()?.unwrap_or(2);

    let kind = match a.get(&["--region"]).unwrap_or("band") {
        "band" => RegionKind::Band,
        "touch" => RegionKind::Touch,
        "flat" => RegionKind::Flat,
        r => return Err(format!("unknown --region '{r}' (band, touch, flat)")),
    };
    if a.has("--sweep") {
        let bands: Vec<(f32, f32)> = [(0.0, 250.0), (0.0, 400.0), (0.0, 600.0), (20.0, 250.0), (20.0, 400.0), (20.0, 600.0), (20.0, 1000.0), (50.0, 400.0), (50.0, 600.0), (100.0, 600.0)].to_vec();
        let covers = [0.05, 0.1, 0.25, 0.4];
        let fills = [0u32, 30, 100];
        let (cells, rows) = {
            let region = region_for(&mcl, &mut store, &p, kind, near);
            sweep(&mcl, &mut store, &p, &bands, &covers, &fills, &region)
        };
        println!("region ({kind:?} +{near} cells): {cells} cells");
        println!("band_lo band_hi cover fill | precision recall f1 | tp fp fn");
        for r in rows {
            println!("{:>7} {:>7} {:>5.2} {:>4} | {:.3} {:.3} {:.3} | {} {} {}", r.lo, r.hi, r.cover, r.fill, r.score.precision(), r.score.recall(), r.score.f1(), r.score.tp, r.score.fp, r.score.fn_);
        }
        return Ok(true);
    }
    if a.has("--compare") {
        let ras = cabal_map_tools::autofill::raster(&mcl, &mut store, &p, None, None);
        let region = region_for(&mcl, &mut store, &p, kind, near);
        let n = region.iter().filter(|b| **b).count();
        let s = score(&mcl, &ras, &region, &p);
        println!(
            "{} entities rasterised; region {n} cells ({kind:?} region +{near}); tp {} fp {} fn {} tn {}; precision {:.3} recall {:.3} f1 {:.3}",
            ras.entities_used, s.tp, s.fp, s.fn_, s.tn, s.precision(), s.recall(), s.f1()
        );
        for (why, ex, c) in ras.skipped.iter().take(8) {
            println!("  skipped {c} entities: {why} (e.g. {ex})");
        }
        if let Some(prefix) = a.get(&["--render"]) {
            // yellow = proposed but open in the map, blue = blocked in the map without a proposal, red = agreement
            let prop = ras.proposal(&p);
            let mut pv = cabal_map_tools::autofill::Preview::default();
            for c in (0..A_DIM * A_DIM).filter(|&c| region[c]) {
                let blocked = mcl.attr[c] & 1 != 0;
                match (prop[c], blocked) {
                    (true, false) => pv.would_block.push(c as u32),
                    (false, true) => pv.would_unblock.push(c as u32),
                    _ => {}
                }
            }
            let rect = a.get(&["--rect"]).map(Rect::parse).transpose().map_err(|e| e.to_string())?.unwrap_or(Rect::new(0, 0, 255, 255));
            let size: u32 = a.get(&["--size"]).map(|s| s.parse().map_err(|_| "bad --size")).transpose()?.unwrap_or(1024);
            let f = format!("{prefix}-diff.png");
            std::fs::write(&f, preview_png(&mcl, rect, size, &pv)?).map_err(|e| format!("{f}: {e}"))?;
            println!("wrote {f}");
        }
        if a.has("--per-model") {
            let (models, folders) = per_model(&mcl, &mut store, &p, &region);
            println!("per folder: instances own_agree own_extra missed_touching");
            let mut f = folders;
            f.sort_by_key(|r| std::cmp::Reverse(r.own_extra + r.missed_touching));
            for r in f.iter().take(12) {
                println!("  {} {} {} {} {}", r.name, r.instances, r.own_agree, r.own_extra, r.missed_touching);
            }
            let mut m = models;
            m.sort_by_key(|r| std::cmp::Reverse(r.own_extra));
            println!("worst false-positive models:");
            for r in m.iter().take(8) {
                println!("  {} x{} agree {} extra {} missed {}", r.name, r.instances, r.own_agree, r.own_extra, r.missed_touching);
            }
            m.sort_by_key(|r| std::cmp::Reverse(r.missed_touching));
            println!("worst missed models:");
            for r in m.iter().take(8) {
                println!("  {} x{} agree {} extra {} missed {}", r.name, r.instances, r.own_agree, r.own_extra, r.missed_touching);
            }
        }
        return Ok(true);
    }

    let scope = if let Some(r) = a.get(&["--rect"]) {
        Scope::Rect(Rect::parse(r).map_err(|e| e.to_string())?)
    } else if let Some(b) = a.get(&["--block"]) {
        Scope::Rect(Rect::block(b.parse().map_err(|_| "bad --block")?).map_err(|e| e.to_string())?)
    } else if let Some(e) = a.get(&["--entities"]) {
        Scope::Entities(e.split(',').map(|x| x.trim().parse::<usize>().map_err(|_| "bad --entities".to_string())).collect::<Result<_, _>>()?)
    } else {
        Scope::Map
    };
    let pv = preview(&mcl, &mut store, &p, &scope, mode).map_err(|e| e.to_string())?;
    println!("{}", pv.summary());
    if let Some(prefix) = a.get(&["--render"]) {
        let size: u32 = a.get(&["--size"]).map(|s| s.parse().map_err(|_| "bad --size")).transpose()?.unwrap_or(1024);
        let rect = match &scope {
            Scope::Rect(r) => *r,
            _ => {
                let cells: Vec<u32> = pv.would_block.iter().chain(pv.would_unblock.iter()).copied().collect();
                if cells.is_empty() {
                    Rect::new(0, 0, A_DIM as i32 - 1, A_DIM as i32 - 1)
                } else {
                    let (xs, zs): (Vec<i32>, Vec<i32>) = cells.iter().map(|&c| ((c as usize / A_DIM) as i32, (c as usize % A_DIM) as i32)).unzip();
                    let m = 4;
                    Rect::new((xs.iter().min().unwrap() - m).max(0), (zs.iter().min().unwrap() - m).max(0), (xs.iter().max().unwrap() + m).min(A_DIM as i32 - 1), (zs.iter().max().unwrap() + m).min(A_DIM as i32 - 1))
                }
            }
        };
        let blank = cabal_map_tools::autofill::Preview::default();
        let before = preview_png(&mcl, rect, size, &blank)?;
        let after = preview_png(&mcl, rect, size, &pv)?;
        for (n, b) in [("before", before), ("after", after)] {
            let f = format!("{prefix}-{n}.png");
            std::fs::write(&f, b).map_err(|e| format!("{f}: {e}"))?;
            println!("wrote {f}");
        }
    }
    if let Some(out) = a.get(&["-o"]) {
        if same(Path::new(out), Path::new(path)) {
            return Err("refusing to overwrite the opened file".into());
        }
        let mut ed = Editor::new(mcl);
        let r = apply(&mut ed, &pv).map_err(|e| e.to_string())?;
        ed.mcl.save(out).map_err(|e| e.to_string())?;
        println!("{}; wrote {out}", r.summary);
    }
    Ok(true)
}

fn same(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| std::path::absolute(p).unwrap_or_else(|_| PathBuf::from(p)).to_string_lossy().to_lowercase();
    n(a) == n(b)
}
