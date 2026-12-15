//! Data-dependent checks of the animation reader: skipped without `CABAL_DATA`.
use cabal_ebm::{Animator, Ebm, Error};
use std::path::{Path, PathBuf};

fn data() -> Option<PathBuf> {
    cabal_map::testdata::data_dir().filter(|d| d.join("Object").is_dir())
}

fn ebm_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            ebm_files(&p, out);
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("ebm")) {
            out.push(p);
        }
    }
}

/// Every model in the tree parses (zeroed / truncated files and billboards excepted), animated ones evaluate to finite vertices.
#[test]
fn every_model_parses_and_animated_ones_pose_finitely() {
    let Some(d) = data() else {
        cabal_map::testdata::skipped("needs the client Data folder");
        return;
    };
    let mut files = Vec::new();
    ebm_files(&d.join("Object"), &mut files);
    assert!(!files.is_empty());
    let (mut ok, mut skipped, mut animated, mut skinned, mut clips) = (0, 0, 0, 0, 0);
    let mut bad = Vec::new();
    for p in &files {
        let e = match Ebm::load(p) {
            Ok(e) => e,
            Err(Error::UnsupportedVersion(_) | Error::Unsupported(_)) => {
                skipped += 1;
                continue;
            }
            Err(e) => {
                bad.push(format!("{}: {e}", p.display()));
                continue;
            }
        };
        ok += 1;
        clips += e.clips.len();
        let Some(a) = Animator::new(&e) else { continue };
        animated += 1;
        skinned += e.nodes.iter().any(|n| n.skin.is_some()) as usize;
        let (mut pos, mut nrm) = (Vec::new(), Vec::new());
        // a few shipped files store NaN vertices; those stay NaN, every other vertex must stay finite
        let rest: Vec<[f32; 3]> = e.static_meshes().into_iter().flat_map(|m| m.positions).collect();
        for t in [0.0, a.duration() * 0.37, a.duration() * 0.99, a.duration() * 5.3] {
            a.pose(t, &mut pos, &mut nrm);
            assert_eq!(pos.len(), a.vertex_count(), "{}", p.display());
            assert_eq!(pos.len(), rest.len(), "{}", p.display());
            assert!(pos.iter().zip(&rest).all(|(v, r)| !r.iter().all(|c| c.is_finite()) || v.iter().all(|c| c.is_finite())), "{} t={t}", p.display());
        }
    }
    eprintln!("{} files: {ok} parsed, {skipped} unsupported/zeroed, {animated} animated ({skinned} skinned), {clips} clips, {} errors", files.len(), bad.len());
    // known defects of the shipped data: a truncated file, and three EP39 files whose bone block is missing (unreferenced)
    bad.retain(|b| !["ple_rock03.ebm", "lost_1_floor"].iter().any(|k| b.to_lowercase().contains(k)));
    assert!(bad.is_empty(), "{bad:#?}");
    assert!(animated > 0, "no animated model found");
}

/// Documented rule: at clip time 0 a rigid node's transform is (nearly) the identity in most of map objects.
#[test]
fn rigid_animated_objects_start_in_their_bind_pose() {
    let Some(d) = data() else {
        cabal_map::testdata::skipped("needs the client Data folder");
        return;
    };
    let mut files = Vec::new();
    ebm_files(&d.join("Object"), &mut files);
    let (mut n, mut near) = (0, 0);
    for p in &files {
        let Ok(e) = Ebm::load(p) else { continue };
        if !e.bones.is_empty() {
            continue;
        }
        let Some(a) = Animator::new(&e) else { continue };
        for m in a.rig_matrices(0.0) {
            n += 1;
            let dev = (0..16).map(|i| (m[i] - cabal_ebm::anim::IDENTITY[i]).abs()).fold(0.0, f32::max);
            near += (dev < 0.5) as usize;
        }
    }
    assert!(n > 0, "no rigid animated nodes");
    assert!(near * 100 >= n * 85, "only {near} of {n} rigid nodes start at identity");
}
