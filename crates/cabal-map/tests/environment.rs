//! Environment survey over the real maps (skipped without CABAL_DATA): the claims in docs/mcl-format.md must hold.
mod common;
use cabal_map::env::*;
use cabal_map::mcl::{Mcl, LIGHT_SIZE};
use cabal_map::{sky, testdata};

#[test]
fn survey_claims_hold_on_real_maps() {
    let Some(dir) = common::map_dir() else { return testdata::skipped("environment survey") };
    let (mut n, mut fog_on, mut fog_colour_set, mut ambient_info) = (0, 0, 0, 0);
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.extension().map_or(true, |x| x != "mcl") {
            continue;
        }
        let m = Mcl::parse(&std::fs::read(&p).unwrap()).unwrap();
        let env = Environment::of(&m);
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        // the light struct round-trips and is a unit directional light pointing down on every shipped map
        let bytes: [u8; LIGHT_SIZE] = m.header.light;
        assert_eq!(env.light.to_bytes(), bytes, "{name}");
        assert!(light_direction_valid(&env.light), "{name}: {:?}", env.light);
        // position / range / attenuation / cone are uninitialised (zero or denormal garbage) in a directional light
        let tiny = |v: f32| v.abs() < 1e-30;
        let l = &env.light;
        assert!(l.position.iter().chain(&l.attenuation).chain(&[l.range, l.falloff, l.theta, l.phi, l.specular[3]]).all(|v| tiny(*v)), "{name}: {l:?}");
        let look = env.look();
        assert!(!look.light_defaulted, "{name}");
        n += 1;
        fog_on += look.fog.is_some() as usize;
        fog_colour_set += !look.fog_color_defaulted as usize;
        ambient_info += !look.ambient_defaulted as usize;
        // applying the unchanged environment leaves the file byte-identical
        let mut c = m.clone();
        env.apply(&mut c);
        assert_eq!(c.to_bytes(&name), m.to_bytes(&name), "{name}");
    }
    assert!(n > 0);
    // fog range is the exception, ambient carries no information on (almost) any map
    assert!(fog_on * 2 < n && ambient_info * 20 < n, "{fog_on} fog / {ambient_info} ambient of {n}");
    assert!(fog_colour_set * 10 > n * 7, "{fog_colour_set} of {n} maps have a fog colour");
}

#[test]
fn sky_textures_of_real_maps_decode() {
    let Some(data) = testdata::data_dir() else { return testdata::skipped("sky textures") };
    let (mut with, mut without) = (0, 0);
    for e in std::fs::read_dir(data.join("Map")).unwrap().flatten() {
        let Some(stem) = e.path().file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
        if !e.path().extension().is_some_and(|x| x == "mcl") {
            continue;
        }
        match sky::load_sky(&data, &stem).unwrap_or_else(|er| panic!("{stem}: {er}")) {
            Some(s) => {
                assert_eq!((s.w, s.h), (1024, 1024), "{stem}");
                with += 1;
            }
            None => without += 1,
        }
    }
    eprintln!("sky textures: {with} maps with a sky, {without} without");
    assert!(with > 0);
}
