//! The layout plan of map_generation_brief must give a real-map-like ground: one connected walkable area of flat
//! regions, ridges between them and a closed rim.
use cabal_map::mcl::ATTR_BLOCKED;
use cabal_map_tools::generation_brief::{layout, settings_overrides};
use cabal_map_tools::new_map::NewMapArgs;

fn components(walk: &[bool]) -> Vec<usize> {
    let mut seen = vec![false; 65536];
    let mut sizes = Vec::new();
    for s in 0..65536 {
        if !walk[s] || seen[s] {
            continue;
        }
        let (mut st, mut n) = (vec![s], 0);
        seen[s] = true;
        while let Some(k) = st.pop() {
            n += 1;
            let (x, z) = (k / 256, k % 256);
            for (dx, dz) in [(1i32, 0i32), (-1, 0), (0, 1), (0, -1)] {
                let (nx, nz) = (x as i32 + dx, z as i32 + dz);
                if (0..256).contains(&nx) && (0..256).contains(&nz) {
                    let j = nx as usize * 256 + nz as usize;
                    if walk[j] && !seen[j] {
                        seen[j] = true;
                        st.push(j);
                    }
                }
            }
        }
        sizes.push(n);
    }
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    sizes
}

#[test]
fn layout_is_valid_and_connected() {
    for (seed, n) in [(1, 6), (7, 8), (42, 4), (3, 9)] {
        let l = layout(seed, n, 9.0);
        assert_eq!(l.plan.open_areas.len(), n);
        l.plan.validate().unwrap();
        assert!(l.plan.paths.len() >= n - 1, "seed {seed}: {} paths for {n} regions", l.plan.paths.len());
        assert!(!l.plan.ridges.is_empty(), "seed {seed}: no ridges");
    }
}

#[test]
fn plan_gives_connected_flat_regions_with_ridges() {
    let src = NewMapArgs::default().build().unwrap();
    for seed in [1u64, 42] {
        let l = layout(seed, 6, 9.0);
        let base = cabal_terraingen::presets::preset("desert-canyon").unwrap();
        let s = cabal_terraingen::merge_settings(&base, &settings_overrides(9.0, 900.0)).unwrap();
        let out = cabal_terraingen::run(&src, &l.plan, &s, seed).unwrap();
        let walk: Vec<bool> = out.mcl.attr.iter().map(|a| a & ATTR_BLOCKED == 0).collect();
        let share = walk.iter().filter(|&&w| w).count() as f32 / 65536.0;
        let comps = components(&walk);
        let largest = comps[0] as f32 / walk.iter().filter(|&&w| w).count() as f32;
        // ridges: blocked cells inside the rim band, away from the map edge
        let inner_blocked = (20..236).flat_map(|x| (20..236).map(move |z| x * 256 + z)).filter(|&k| !walk[k]).count() as f32 / (216.0 * 216.0);
        eprintln!("seed {seed}: walkable {:.0}%, largest part {:.1}%, parts {}, inner blocked {:.0}%, connected {}", share * 100.0, largest * 100.0, comps.len(), inner_blocked * 100.0, out.report.connected);
        assert!(out.report.connected, "seed {seed}: {:?}", out.report.notes);
        assert!((0.45..0.85).contains(&share), "seed {seed}: walkable {share}");
        assert!(largest > 0.97, "seed {seed}: largest part {largest}");
        assert!(inner_blocked > 0.06, "seed {seed}: no ridges ({inner_blocked})");
    }
}
