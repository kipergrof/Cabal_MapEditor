mod common;
use cabal_map::dxt::{self, Image};
use cabal_map::mcl::Mcl;
use cabal_map::tmap::Tmap;

#[test]
fn dxt_flat_and_gradient_blocks() {
    let mut px = [[0u8; 3]; 16];
    for p in px.iter_mut() {
        *p = [200, 100, 50];
    }
    let d = dxt::decode_block(&dxt::encode_block(&px));
    for p in d {
        for k in 0..3 {
            assert!((p[k] as i32 - [200, 100, 50][k]).abs() <= 8, "{:?}", p);
        }
    }
    for (i, p) in px.iter_mut().enumerate() {
        let v = 100 + (i * 4) as u8;
        *p = [v, v / 2, 255 - v];
    }
    let d = dxt::decode_block(&dxt::encode_block(&px));
    let err: i32 = px.iter().zip(d.iter()).map(|(a, b)| (0..3).map(|k| (a[k] as i32 - b[k] as i32).abs()).sum::<i32>()).sum::<i32>() / 48;
    assert!(err <= 6, "mean error {}", err);
}

#[test]
fn dxt_real_colormap_roundtrip_tolerance() {
    let m = common::sample().2;
    let dds = m.color_maps.iter().find(|c| c.len() > 128).unwrap();
    let a: Image = dxt::decode_dxt1(dds).unwrap();
    let re = dxt::encode_dxt1(&a, dds);
    assert_eq!(re.len(), dds.len());
    let b = dxt::decode_dxt1(&re).unwrap();
    let err: u64 = a.rgb.iter().zip(b.rgb.iter()).map(|(x, y)| (*x as i32 - *y as i32).unsigned_abs() as u64).sum::<u64>() / a.rgb.len() as u64;
    assert!(err <= 4, "mean abs error {} per channel", err);
}

#[test]
fn tmap_sync_sets_only_blocked_bit() {
    let mut m = common::sample().2;
    let mut t = cabal_map::testdata::tiny_tmap(&vec![0u32; 65536]);
    t.sync_from_attr(&m.attr);
    assert!(t.diff_blocked(&m.attr).is_empty());
    // flip a block of cells and sync: only the blocked bit may change
    let before: Vec<u32> = (0..65536).map(|i| t.dword(i / 256, i % 256)).collect();
    for cx in 100..110 {
        for cz in 100..110 {
            m.attr[cx * 256 + cz] ^= 1;
        }
    }
    let n = t.sync_from_attr(&m.attr);
    assert_eq!(n, 100);
    assert!(t.diff_blocked(&m.attr).is_empty());
    for i in 0..65536usize {
        let (a, b) = (before[i], t.dword(i / 256, i % 256));
        let (cx, cz) = (i / 256, i % 256);
        if (100..110).contains(&cx) && (100..110).contains(&cz) {
            // low byte follows the derived formula for fitted cells; the blocked bit must flip
            assert_ne!(a & 0x0100_0000, b & 0x0100_0000);
            assert_eq!(a & 0xFE00_0000, b & 0xFE00_0000);
        } else {
            assert_eq!(a, b);
        }
    }
    // reversing restores the original dwords
    for cx in 100..110 {
        for cz in 100..110 {
            m.attr[cx * 256 + cz] ^= 1;
        }
    }
    t.sync_from_attr(&m.attr);
    for i in 0..65536usize {
        assert_eq!(before[i], t.dword(i / 256, i % 256));
    }
    assert_eq!(t.bytes().len(), 1761288);
}
