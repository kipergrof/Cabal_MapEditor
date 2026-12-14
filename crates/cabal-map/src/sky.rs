//! Sky textures: one `Data\ENV\<map file stem>.dds` per map, a 1024x1024 "half cube" atlas (see docs/mcl-format.md, "Sky").
//! Layout: the up face is the centre 512x512 square; the four side faces are 512x256 strips around it whose outer edge is the horizon.
use crate::dxt::decode_block;
use crate::{Error, Result};
use std::path::{Path, PathBuf};

/// RGBA8, top mip only.
pub struct SkyImage {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

/// `<data>/ENV/<stem>.dds`, extension matched case-insensitively (`world_59.DDS` exists in one client).
pub fn sky_file(data: &Path, stem: &str) -> Option<PathBuf> {
    let dir = data.join("ENV");
    let want = format!("{stem}.dds").to_lowercase();
    std::fs::read_dir(dir).ok()?.flatten().find(|e| e.file_name().to_string_lossy().to_lowercase() == want).map(|e| e.path())
}

pub fn load_sky(data: &Path, stem: &str) -> Result<Option<SkyImage>> {
    match sky_file(data, stem) {
        Some(p) => decode_dds(&std::fs::read(p)?),
        None => Ok(None),
    }
}

/// `None` for the 1x1 placeholders that indoor maps ship (no sky).
pub fn decode_dds(b: &[u8]) -> Result<Option<SkyImage>> {
    if b.len() < 128 || &b[0..4] != b"DDS " {
        return Err(Error::new("not a DDS file"));
    }
    let u = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let (h, w) = (u(12) as usize, u(16) as usize);
    if w <= 1 && h <= 1 {
        return Ok(None);
    }
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return Err(Error::new("bad DDS size"));
    }
    let (pf_flags, fourcc, bpp) = (u(80), &b[84..88], u(88) as usize);
    let mut rgba = vec![255u8; w * h * 4];
    let data = &b[128..];
    if matches!(fourcc, b"DXT1" | b"DXT3" | b"DXT5") {
        let (bs, off) = if fourcc == b"DXT1" { (8, 0) } else { (16, 8) };
        if w % 4 != 0 || h % 4 != 0 || data.len() < w / 4 * (h / 4) * bs {
            return Err(Error::new("truncated or odd-sized DXT data"));
        }
        for by in 0..h / 4 {
            for bx in 0..w / 4 {
                let o = (by * (w / 4) + bx) * bs + off;
                for (i, c) in decode_block(&data[o..o + 8]).iter().enumerate() {
                    let p = ((by * 4 + i / 4) * w + bx * 4 + i % 4) * 4;
                    rgba[p..p + 3].copy_from_slice(c);
                }
            }
        }
    } else if pf_flags & 0x40 != 0 && (bpp == 24 || bpp == 32) {
        let by = bpp / 8;
        if data.len() < w * h * by {
            return Err(Error::new("truncated DDS pixel data"));
        }
        // 8-bit channels: the byte position follows from the mask
        let pos = |mask: u32| (mask.trailing_zeros() / 8) as usize;
        let (r, g, bl) = (pos(u(92)), pos(u(96)), pos(u(100)));
        for i in 0..w * h {
            let s = &data[i * by..i * by + by];
            rgba[i * 4..i * 4 + 3].copy_from_slice(&[s[r], s[g], s[bl]]);
        }
    } else {
        return Err(Error::new(format!("unsupported DDS format (fourcc {:?}, {bpp} bpp)", String::from_utf8_lossy(fourcc))));
    }
    Ok(Some(SkyImage { w, h, rgba }))
}

/// Lowest point of the sky box below the horizon plane; the skirt repeats the horizon row (texture clamp).
pub const SKY_FLOOR: f32 = -0.35;

/// Triangles `(position, uv)` of the sky box around the origin: x and z in -1..1, y from `SKY_FLOOR` to 1 (top).
/// Which compass side each strip is, and whether the image is mirrored, is not recoverable from the data; the unfolding is
/// continuous across every edge, which is all that can be checked.
pub fn sky_box() -> Vec<([f32; 3], [f32; 2])> {
    let ys = [SKY_FLOOR, 1.0];
    let mut v = Vec::new();
    let mut quad = |p: [([f32; 3], [f32; 2]); 4]| v.extend([p[0], p[1], p[2], p[0], p[2], p[3]]);
    let up = |x: f32, z: f32| ([x, 1.0, z], [0.5 + 0.25 * x, 0.5 - 0.25 * z]);
    quad([up(-1.0, -1.0), up(1.0, -1.0), up(1.0, 1.0), up(-1.0, 1.0)]);
    // strip coordinates run along the face (s = -1..1) and up the face (y)
    let sides: [&dyn Fn(f32, f32) -> ([f32; 3], [f32; 2]); 4] = [
        &|s, y| ([s, y, 1.0], [0.5 + 0.25 * s, 0.25 * y]),
        &|s, y| ([s, y, -1.0], [0.5 + 0.25 * s, 1.0 - 0.25 * y]),
        &|s, y| ([-1.0, y, s], [0.25 * y, 0.5 - 0.25 * s]),
        &|s, y| ([1.0, y, s], [1.0 - 0.25 * y, 0.5 - 0.25 * s]),
    ];
    for f in sides {
        quad([f(-1.0, ys[0]), f(1.0, ys[0]), f(1.0, ys[1]), f(-1.0, ys[1])]);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(w: u32, h: u32, flags: u32, fourcc: &[u8; 4], bpp: u32, masks: [u32; 3]) -> Vec<u8> {
        let mut d = vec![0u8; 128];
        d[0..4].copy_from_slice(b"DDS ");
        d[12..16].copy_from_slice(&h.to_le_bytes());
        d[16..20].copy_from_slice(&w.to_le_bytes());
        d[80..84].copy_from_slice(&flags.to_le_bytes());
        d[84..88].copy_from_slice(fourcc);
        d[88..92].copy_from_slice(&bpp.to_le_bytes());
        for (i, m) in masks.iter().enumerate() {
            d[92 + 4 * i..96 + 4 * i].copy_from_slice(&m.to_le_bytes());
        }
        d
    }

    #[test]
    fn placeholder_is_no_sky() {
        let d = header(1, 1, 0x40, &[0; 4], 24, [0xff0000, 0xff00, 0xff]);
        assert!(decode_dds(&d).unwrap().is_none());
    }

    #[test]
    fn raw_bgr24_and_bgra32() {
        let mut d = header(2, 2, 0x40, &[0; 4], 24, [0xff0000, 0xff00, 0xff]);
        d.extend([10, 20, 30].repeat(4)); // B, G, R
        let s = decode_dds(&d).unwrap().unwrap();
        assert_eq!((s.w, s.h, &s.rgba[0..4]), (2, 2, &[30, 20, 10, 255][..]));
        let mut d = header(2, 2, 0x41, &[0; 4], 32, [0xff0000, 0xff00, 0xff]);
        d.extend([1, 2, 3, 4].repeat(4));
        let s = decode_dds(&d).unwrap().unwrap();
        assert_eq!(&s.rgba[0..3], &[3, 2, 1]);
    }

    #[test]
    fn dxt1_and_dxt3_decode_the_colour_block() {
        let mut d = crate::testdata::dds_dxt1(8, 8, [200, 100, 50]);
        let s = decode_dds(&d).unwrap().unwrap();
        assert!((s.rgba[0] as i32 - 200).abs() < 9 && (s.rgba[2] as i32 - 50).abs() < 9);
        // DXT3: 8 alpha bytes in front of the same colour block
        let blocks: Vec<u8> = d.drain(128..).collect();
        d[84..88].copy_from_slice(b"DXT3");
        for c in blocks.chunks(8) {
            d.extend([0xff; 8]);
            d.extend(c);
        }
        let s3 = decode_dds(&d).unwrap().unwrap();
        assert_eq!(s3.rgba, s.rgba);
        d.truncate(150);
        assert!(decode_dds(&d).is_err());
    }

    #[test]
    fn rejects_garbage() {
        assert!(decode_dds(b"nope").is_err());
        let d = header(4, 4, 0, b"ATI2", 0, [0; 3]);
        assert!(decode_dds(&d).is_err());
    }

    #[test]
    fn sky_box_is_continuous_and_inside_the_atlas() {
        let v = sky_box();
        assert_eq!(v.len(), 5 * 6);
        for (p, uv) in &v {
            // only the skirt below the horizon may leave the atlas (clamped to the horizon row)
            if p[1] >= 0.0 {
                assert!(uv.iter().all(|c| (0.0..=1.0).contains(c)), "{p:?} {uv:?}");
            }
        }
        // every cube corner at the top is shared by the up face and two strips: the texture coordinates must agree
        for (p, uv) in v.iter().filter(|(p, _)| p[1] == 1.0) {
            assert!(v.iter().filter(|(q, _)| q == p).all(|(_, w)| w == uv), "{p:?} has two different uvs");
        }
    }

    #[test]
    fn sky_file_matches_case_insensitively() {
        let dir = std::env::temp_dir().join(format!("cabal_sky_test_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("ENV")).unwrap();
        std::fs::write(dir.join("ENV").join("world_59.DDS"), b"x").unwrap();
        assert!(sky_file(&dir, "world_59").is_some());
        assert!(sky_file(&dir, "world_60").is_none());
        std::fs::remove_dir_all(&dir).ok();
    }
}
