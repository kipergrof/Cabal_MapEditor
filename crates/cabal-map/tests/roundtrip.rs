mod common;
use cabal_map::mcl::Mcl;

#[test]
fn synthetic_map_roundtrips_byte_exact() {
    let raw = cabal_map::testdata::tiny_mcl_bytes();
    let m = Mcl::parse(&raw).unwrap();
    assert!(m.serialize() == raw && m.to_bytes("world_01.mcl") == raw);
}

#[test]
fn short_tail_after_water_is_kept_long_tail_is_an_error() {
    let mut raw = cabal_map::testdata::tiny_mcl_bytes();
    raw.push(0xA5);
    let mut m = Mcl::parse(&raw).unwrap();
    assert_eq!(m.trailing, [0xA5]);
    assert!(m.to_bytes("world_01.mcl") == raw);
    m.attr[0] ^= 1;
    let edited = m.to_bytes("world_01.mcl");
    assert_eq!((edited.len(), edited.last()), (raw.len(), Some(&0xA5)));
    raw.extend([0; cabal_map::mcl::MAX_TRAILING]);
    assert!(Mcl::parse(&raw).is_err());
}

#[test]
fn all_maps_roundtrip_byte_exact() {
    let Some(dir) = common::map_dir() else {
        cabal_map::testdata::skipped("round-trip of all maps");
        return;
    };
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.extension().map_or(true, |x| x != "mcl") {
            continue;
        }
        let raw = std::fs::read(&p).unwrap();
        let m = Mcl::parse(&raw).unwrap_or_else(|e| panic!("{}: {}", p.display(), e));
        assert!(m.serialize() == raw, "serialize differs: {}", p.display());
        assert!(m.to_bytes(p.file_name().unwrap().to_str().unwrap()) == raw, "to_bytes differs: {}", p.display());
        n += 1;
    }
    eprintln!("{} maps byte-identical", n);
    assert!(n >= 1, "no .mcl found");
}

#[test]
fn md5_field_matches_stored_value() {
    let Some(p) = common::map_file(13) else { return cabal_map::testdata::skipped("md5 field of world_13") };
    let raw = std::fs::read(&p).unwrap();
    let stored = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    assert_eq!(cabal_map::mcl::md5_field(&raw, "world_13.mcl"), stored);
}

#[test]
fn changed_map_gets_new_md5_field_untouched_does_not() {
    let (name, raw, mut m) = common::sample();
    assert_eq!(m.to_bytes(&name), raw);
    m.attr[0] ^= 1;
    let out = m.to_bytes(&name);
    assert_ne!(out, raw);
    let f = u32::from_le_bytes(out[4..8].try_into().unwrap());
    assert_eq!(f, cabal_map::mcl::md5_field(&out, &name));
}
