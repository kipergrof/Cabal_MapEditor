//! DXT1 (BC1) codec for the 256x256 colour maps and the 128x128 map textures. DDS header = 128 bytes.
use crate::{Error, Result};

pub const DDS_HEADER: usize = 128;

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<u8>,
}

impl Image {
    pub fn new(w: usize, h: usize) -> Image {
        Image { w, h, rgb: vec![0; w * h * 3] }
    }
    pub fn get(&self, x: usize, y: usize) -> [u8; 3] {
        let o = (y * self.w + x) * 3;
        [self.rgb[o], self.rgb[o + 1], self.rgb[o + 2]]
    }
    pub fn set(&mut self, x: usize, y: usize, c: [u8; 3]) {
        let o = (y * self.w + x) * 3;
        self.rgb[o..o + 3].copy_from_slice(&c);
    }
}

/// (width, height, fourcc) of a DDS blob.
pub fn dds_info(dds: &[u8]) -> Option<(usize, usize, [u8; 4])> {
    if dds.len() < DDS_HEADER || &dds[0..4] != b"DDS " {
        return None;
    }
    let u = |o: usize| u32::from_le_bytes(dds[o..o + 4].try_into().unwrap()) as usize;
    Some((u(16), u(12), dds[84..88].try_into().unwrap()))
}

fn expand565(c: u16) -> [i32; 3] {
    [((c >> 11) & 31) as i32 * 255 / 31, ((c >> 5) & 63) as i32 * 255 / 63, (c & 31) as i32 * 255 / 31]
}

fn palette(c0: u16, c1: u16) -> [[i32; 3]; 4] {
    let (p0, p1) = (expand565(c0), expand565(c1));
    let mix = |a: i32, b: i32, wa: i32, wb: i32, d: i32| (a * wa + b * wb) / d;
    let (p2, p3) = if c0 > c1 {
        (
            [mix(p0[0], p1[0], 2, 1, 3), mix(p0[1], p1[1], 2, 1, 3), mix(p0[2], p1[2], 2, 1, 3)],
            [mix(p0[0], p1[0], 1, 2, 3), mix(p0[1], p1[1], 1, 2, 3), mix(p0[2], p1[2], 1, 2, 3)],
        )
    } else {
        ([mix(p0[0], p1[0], 1, 1, 2), mix(p0[1], p1[1], 1, 1, 2), mix(p0[2], p1[2], 1, 1, 2)], [0, 0, 0])
    };
    [p0, p1, p2, p3]
}

/// 8-byte block -> 16 pixels, row-major.
pub fn decode_block(b: &[u8]) -> [[u8; 3]; 16] {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let pal = palette(c0, c1);
    let bits = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    let mut out = [[0u8; 3]; 16];
    for (i, px) in out.iter_mut().enumerate() {
        let p = pal[((bits >> (2 * i)) & 3) as usize];
        *px = [p[0] as u8, p[1] as u8, p[2] as u8];
    }
    out
}

pub fn decode_dxt1(dds: &[u8]) -> Result<Image> {
    let (w, h, cc) = dds_info(dds).ok_or_else(|| Error::new("not a DDS blob"))?;
    if &cc != b"DXT1" {
        return Err(Error::new(format!("unsupported DDS format {:?}", String::from_utf8_lossy(&cc))));
    }
    if w % 4 != 0 || h % 4 != 0 || dds.len() < DDS_HEADER + w / 4 * (h / 4) * 8 {
        return Err(Error::new("truncated or odd-sized DXT1 data"));
    }
    let mut img = Image::new(w, h);
    for by in 0..h / 4 {
        for bx in 0..w / 4 {
            let o = DDS_HEADER + (by * (w / 4) + bx) * 8;
            for (i, c) in decode_block(&dds[o..o + 8]).iter().enumerate() {
                img.set(bx * 4 + i % 4, by * 4 + i / 4, *c);
            }
        }
    }
    Ok(img)
}

fn to565(c: [f32; 3]) -> u16 {
    let q = |v: f32, m: f32| ((v.clamp(0.0, 255.0) * m + 127.5) / 255.0).floor().min(m) as u16;
    q(c[0], 31.0) << 11 | q(c[1], 63.0) << 5 | q(c[2], 31.0)
}

/// Range-fit encoder: endpoints = extremes along the block's principal colour axis, 4-colour mode.
pub fn encode_block(px: &[[u8; 3]; 16]) -> [u8; 8] {
    let f: Vec<[f32; 3]> = px.iter().map(|p| [p[0] as f32, p[1] as f32, p[2] as f32]).collect();
    let mut mean = [0.0f32; 3];
    for p in &f {
        for k in 0..3 {
            mean[k] += p[k] / 16.0;
        }
    }
    let mut cov = [[0.0f32; 3]; 3];
    for p in &f {
        let d = [p[0] - mean[0], p[1] - mean[1], p[2] - mean[2]];
        for i in 0..3 {
            for j in 0..3 {
                cov[i][j] += d[i] * d[j];
            }
        }
    }
    let mut axis = [1.0f32, 1.0, 1.0];
    for _ in 0..8 {
        let n = [
            cov[0][0] * axis[0] + cov[0][1] * axis[1] + cov[0][2] * axis[2],
            cov[1][0] * axis[0] + cov[1][1] * axis[1] + cov[1][2] * axis[2],
            cov[2][0] * axis[0] + cov[2][1] * axis[1] + cov[2][2] * axis[2],
        ];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if l < 1e-6 {
            break;
        }
        axis = [n[0] / l, n[1] / l, n[2] / l];
    }
    let (mut tmin, mut tmax) = (f32::MAX, f32::MIN);
    for p in &f {
        let t = (p[0] - mean[0]) * axis[0] + (p[1] - mean[1]) * axis[1] + (p[2] - mean[2]) * axis[2];
        tmin = tmin.min(t);
        tmax = tmax.max(t);
    }
    let end = |t: f32| [mean[0] + axis[0] * t, mean[1] + axis[1] * t, mean[2] + axis[2] * t];
    let (mut c0, mut c1) = (to565(end(tmax)), to565(end(tmin)));
    if c0 < c1 {
        std::mem::swap(&mut c0, &mut c1);
    }
    let mut bits = 0u32;
    if c0 != c1 {
        let pal = palette(c0, c1);
        for (i, p) in f.iter().enumerate() {
            let best = (0..4)
                .min_by_key(|&k| {
                    let d: f32 = (0..3).map(|c| (p[c] - pal[k][c] as f32).powi(2)).sum();
                    (d * 16.0) as i64
                })
                .unwrap();
            bits |= (best as u32) << (2 * i);
        }
    }
    let mut out = [0u8; 8];
    out[0..2].copy_from_slice(&c0.to_le_bytes());
    out[2..4].copy_from_slice(&c1.to_le_bytes());
    out[4..8].copy_from_slice(&bits.to_le_bytes());
    out
}

/// Whole image -> DDS bytes reusing `header` (128 bytes).
pub fn encode_dxt1(img: &Image, header: &[u8]) -> Vec<u8> {
    let mut out = header[..DDS_HEADER].to_vec();
    for by in 0..img.h / 4 {
        for bx in 0..img.w / 4 {
            out.extend(encode_block(&block_px(img, bx, by)));
        }
    }
    out
}

pub fn block_px(img: &Image, bx: usize, by: usize) -> [[u8; 3]; 16] {
    let mut px = [[0u8; 3]; 16];
    for (i, p) in px.iter_mut().enumerate() {
        *p = img.get(bx * 4 + i % 4, by * 4 + i / 4);
    }
    px
}

/// Re-encodes only the 4x4 blocks overlapping pixel rect [x0,x1) x [y0,y1) from `img` into `dds` (others stay byte-identical).
pub fn encode_region(dds: &mut [u8], img: &Image, x0: usize, y0: usize, x1: usize, y1: usize) {
    for by in y0 / 4..(y1 + 3) / 4 {
        for bx in x0 / 4..(x1 + 3) / 4 {
            let o = DDS_HEADER + (by * (img.w / 4) + bx) * 8;
            dds[o..o + 8].copy_from_slice(&encode_block(&block_px(img, bx, by)));
        }
    }
}
