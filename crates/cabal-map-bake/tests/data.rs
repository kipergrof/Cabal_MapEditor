//! Tests against real client / original-editor files; skipped unless `CABAL_DATA` (and `CABAL_MAP_SAMPLES`) are set.
use cabal_map::mcl::Mcl;
use cabal_map::testdata::{data_dir, real_map, samples_dir, skipped};
use cabal_map_bake::apply::{prepare, BakeHistory, Job, Mode, RelightLimits, Scope};
use cabal_map_bake::*;
use cabal_mapfile::map::MapFile;

/// Terrain-only bake of an original `.map` (its own material and light) against the lightmap stored in it.
fn calibrate(n: u32) -> Option<(f64, f64)> {
    let dir = samples_dir()?;
    let m = MapFile::load(dir.join(format!("world_{n:02}.map"))).ok()?;
    let c = &m.cells[0];
    let hf = HeightField::new(&c.height);
    let p = BakeParams { sun: m.light.direction, ambient: m.material.ambient[0], diffuse: m.material.diffuse[0], softness: 0.0, samples: 1, sun_radius_deg: 0.0, object_shadows: false, ..Default::default() };
    let scene = Scene::build(&hf, &[], &TexelRect::WHOLE, &p);
    let l = bake(&hf, &scene, &p, TexelRect::WHOLE, &Control::default())?;
    let (mut sad, mut sx, mut sy, mut sxx, mut syy, mut sxy) = (0f64, 0f64, 0f64, 0f64, 0f64, 0f64);
    for j in 0..8 {
        for k in 0..8 {
            let blk = c.lightmap_block(j, k);
            for r in 0..256 {
                for col in 0..256 {
                    let o = ((blk[r * 256 + col] >> 8) & 0xFF) as f64;
                    let u = l.get(j * 256 + col, k * 256 + r).round() as f64;
                    sad += (o - u).abs();
                    sx += o;
                    sy += u;
                    sxx += o * o;
                    syy += u * u;
                    sxy += o * u;
                }
            }
        }
    }
    let n = (TEXELS * TEXELS) as f64;
    Some((sad / n, (n * sxy - sx * sy) / ((n * sxx - sx * sx).sqrt() * (n * syy - sy * sy).sqrt())))
}

#[test]
fn terrain_light_reproduces_original_lightmaps() {
    let (Some(_), Some(_)) = (data_dir(), samples_dir()) else { return skipped("CABAL_DATA + CABAL_MAP_SAMPLES: lightmap calibration") };
    let mut checked = 0;
    for n in [1u32, 25, 28, 29] {
        let Some((mad, corr)) = calibrate(n) else { continue };
        eprintln!("world {n}: mean abs diff {mad:.2}, correlation {corr:.4}");
        assert!(mad < 3.0 && corr > 0.95, "world {n}: mad {mad} corr {corr}");
        checked += 1;
    }
    assert!(checked > 0, "no sample map found");
}

#[test]
fn whole_map_bake_and_relight_of_a_real_map() {
    let Some(path) = real_map(1) else { return skipped("real map relight") };
    let data = data_dir().unwrap();
    let mcl = Mcl::load(&path).unwrap();
    let mut ed = cabal_map::Editor::new(mcl);
    let models = DirModels::new(&data);
    let mut p = BakeParams::default();
    if let Some(s) = BakeParams::sun_from_mcl(&ed.mcl) {
        p.sun = s;
    }
    // move the first entity 1500 units; the change scope must find it and touch few blocks
    let i = (0..ed.mcl.entities.len()).find(|&i| models.caster(&ed.mcl.stuff_name(ed.mcl.entities[i].stuff)).is_some()).expect("a mesh entity");
    let e0 = ed.mcl.entities[i].pos;
    ed.mcl.entities[i].pos = [(e0[0] + 1500.0).min(25000.0), e0[1], e0[2]];
    let hist = BakeHistory::default();
    let orig = ed.original().clone();
    let job = Job { mode: Mode::Relight, scope: Scope::Changes, params: p.clone(), before: &orig, before_objects: false, history: &hist.records, unlit: None, limits: RelightLimits::default() };
    let cur = ed.mcl.clone();
    let prep = prepare(&job, &cur, &models, &Control::default()).unwrap().expect("scope");
    assert!(prep.rect.w() * prep.rect.h() < TEXELS * TEXELS / 4, "scope should be local");
    let before = ed.mcl.color_maps.clone();
    let mut h2 = BakeHistory::default();
    let (_, st) = prep.commit(&mut ed, &mut h2).unwrap();
    assert!(st.blocks_touched <= 9, "{st:?}");
    let touched = (0..64).filter(|&j| before[j] != ed.mcl.color_maps[j]).count();
    assert_eq!(touched, st.blocks_touched);
    let errs: Vec<_> = cabal_map::validate::validate(&ed.mcl, None, None).into_iter().filter(|i| i.severity == cabal_map::validate::Severity::Error).collect();
    assert!(errs.is_empty(), "{errs:?}");
}
