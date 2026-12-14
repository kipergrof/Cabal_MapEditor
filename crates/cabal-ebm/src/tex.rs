//! Embedded texture decoding: DDS (DXT1/3/5 + uncompressed), BMP, TGA, PNG.
use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq)]
pub struct TextureRgba {
    pub width: u32,
    pub height: u32,
    /// Row-major, top row first, RGBA8.
    pub rgba: Vec<u8>,
}

impl TextureRgba {
    pub fn px(&self, x: u32, y: u32) -> [u8; 4] {
        let o = ((y * self.width + x) * 4) as usize;
        [self.rgba[o], self.rgba[o + 1], self.rgba[o + 2], self.rgba[o + 3]]
    }
}

fn err<T>(s: impl Into<String>) -> Result<T> {
    Err(Error::Texture(s.into()))
}

/// Short tag for survey tables.
pub fn sniff(b: &[u8]) -> &'static str {
    if b.starts_with(b"DDS ") {
        "dds"
    } else if b.starts_with(b"BM") {
        "bmp"
    } else if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        "png"
    } else if b.starts_with(&[0xff, 0xd8]) {
        "jpg"
    } else {
        "tga?"
    }
}

pub fn decode(b: &[u8]) -> Result<TextureRgba> {
    match sniff(b) {
        "dds" => decode_dds(b),
        "bmp" => decode_bmp(b),
        "png" => decode_png(b),
        "jpg" => err("jpeg not supported"),
        _ => decode_tga(b),
    }
}

fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn rgb565(c: u16) -> [u8; 3] {
    let (r, g, bl) = ((c >> 11) & 31, (c >> 5) & 63, c & 31);
    [((r * 255 + 15) / 31) as u8, ((g * 255 + 31) / 63) as u8, ((bl * 255 + 15) / 31) as u8]
}

/// 4 palette colours of a BC1 colour block; `punch` = index 3 is transparent (DXT1 only, c0 <= c1).
fn bc1_palette(c0: u16, c1: u16, allow_punch: bool) -> ([[u8; 3]; 4], bool) {
    let (p0, p1) = (rgb565(c0), rgb565(c1));
    let mix = |a: [u8; 3], b: [u8; 3], wa: u32, wb: u32, d: u32| {
        [0, 1, 2].map(|i| ((a[i] as u32 * wa + b[i] as u32 * wb) / d) as u8)
    };
    if c0 > c1 || !allow_punch {
        ([p0, p1, mix(p0, p1, 2, 1, 3), mix(p0, p1, 1, 2, 3)], false)
    } else {
        ([p0, p1, mix(p0, p1, 1, 1, 2), [0, 0, 0]], true)
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Bc {
    Bc1,
    Bc2,
    Bc3,
}

/// Decode a block-compressed top mip (`data` starts right after the DDS header).
pub fn decode_bc(kind: Bc, w: usize, h: usize, data: &[u8]) -> Result<TextureRgba> {
    let bs = if kind == Bc::Bc1 { 8 } else { 16 };
    let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
    if data.len() < bw * bh * bs {
        return err(format!("dxt data {} < {}", data.len(), bw * bh * bs));
    }
    let mut out = vec![0u8; w * h * 4];
    for by in 0..bh {
        for bx in 0..bw {
            let blk = &data[(by * bw + bx) * bs..][..bs];
            let (cb, ab) = if kind == Bc::Bc1 { (&blk[0..8], None) } else { (&blk[8..16], Some(&blk[0..8])) };
            let c0 = u16::from_le_bytes([cb[0], cb[1]]);
            let c1 = u16::from_le_bytes([cb[2], cb[3]]);
            let (pal, _) = bc1_palette(c0, c1, kind == Bc::Bc1);
            let idx = u32::from_le_bytes([cb[4], cb[5], cb[6], cb[7]]);
            let mut alpha = [255u8; 16];
            match kind {
                Bc::Bc1 => {
                    if c0 <= c1 {
                        for (i, a) in alpha.iter_mut().enumerate() {
                            if (idx >> (2 * i)) & 3 == 3 {
                                *a = 0;
                            }
                        }
                    }
                }
                Bc::Bc2 => {
                    let ab = ab.unwrap();
                    for (i, a) in alpha.iter_mut().enumerate() {
                        let n = (ab[i / 2] >> (4 * (i & 1))) & 15;
                        *a = n * 17;
                    }
                }
                Bc::Bc3 => {
                    let ab = ab.unwrap();
                    let (a0, a1) = (ab[0] as u32, ab[1] as u32);
                    let mut ap = [0u32; 8];
                    ap[0] = a0;
                    ap[1] = a1;
                    if a0 > a1 {
                        for i in 1..7 {
                            ap[i + 1] = ((7 - i as u32) * a0 + i as u32 * a1) / 7;
                        }
                    } else {
                        for i in 1..5 {
                            ap[i + 1] = ((5 - i as u32) * a0 + i as u32 * a1) / 5;
                        }
                        ap[6] = 0;
                        ap[7] = 255;
                    }
                    let mut bits = 0u64;
                    for (i, v) in ab[2..8].iter().enumerate() {
                        bits |= (*v as u64) << (8 * i);
                    }
                    for (i, a) in alpha.iter_mut().enumerate() {
                        *a = ap[((bits >> (3 * i)) & 7) as usize] as u8;
                    }
                }
            }
            for py in 0..4 {
                for px in 0..4 {
                    let (x, y) = (bx * 4 + px, by * 4 + py);
                    if x >= w || y >= h {
                        continue;
                    }
                    let i = py * 4 + px;
                    let c = pal[((idx >> (2 * i)) & 3) as usize];
                    let o = (y * w + x) * 4;
                    out[o..o + 4].copy_from_slice(&[c[0], c[1], c[2], alpha[i]]);
                }
            }
        }
    }
    Ok(TextureRgba { width: w as u32, height: h as u32, rgba: out })
}

pub fn decode_dds(b: &[u8]) -> Result<TextureRgba> {
    if b.len() < 128 {
        return err("dds too short");
    }
    let (h, w) = (u32le(b, 12) as usize, u32le(b, 16) as usize);
    let (pf_flags, fourcc, bits) = (u32le(b, 80), &b[84..88], u32le(b, 88));
    let (rm, gm, bm, am) = (u32le(b, 92), u32le(b, 96), u32le(b, 100), u32le(b, 104));
    if w == 0 || h == 0 || w > 8192 || h > 8192 {
        return err(format!("dds size {w}x{h}"));
    }
    let data = &b[128..];
    if pf_flags & 4 != 0 {
        return match fourcc {
            b"DXT1" => decode_bc(Bc::Bc1, w, h, data),
            b"DXT2" | b"DXT3" => decode_bc(Bc::Bc2, w, h, data),
            b"DXT4" | b"DXT5" => decode_bc(Bc::Bc3, w, h, data),
            f => err(format!("dds fourcc {:?}", String::from_utf8_lossy(f))),
        };
    }
    // uncompressed: generic masked read, 8..32 bpp
    let bpp = (bits / 8) as usize;
    if bpp == 0 || bpp > 4 || data.len() < w * h * bpp {
        return err(format!("dds {bits}bpp len {}", data.len()));
    }
    let chan = |v: u32, m: u32| -> u8 {
        if m == 0 {
            return 255;
        }
        let sh = m.trailing_zeros();
        let max = m >> sh;
        (((v & m) >> sh) * 255 / max) as u8
    };
    let lum = pf_flags & 0x20000 != 0;
    let mut out = vec![0u8; w * h * 4];
    for i in 0..w * h {
        let mut v = 0u32;
        for k in 0..bpp {
            v |= (data[i * bpp + k] as u32) << (8 * k);
        }
        let a = if pf_flags & 1 != 0 { chan(v, am) } else { 255 };
        let px = if lum {
            let l = chan(v, rm);
            [l, l, l, a]
        } else if pf_flags & 0x40 != 0 || pf_flags & 0x2 == 0 {
            [chan(v, rm), chan(v, gm), chan(v, bm), a]
        } else {
            [0, 0, 0, chan(v, am)] // alpha-only
        };
        out[i * 4..i * 4 + 4].copy_from_slice(&px);
    }
    Ok(TextureRgba { width: w as u32, height: h as u32, rgba: out })
}

fn decode_bmp(b: &[u8]) -> Result<TextureRgba> {
    if b.len() < 54 {
        return err("bmp too short");
    }
    let off = u32le(b, 10) as usize;
    let w = u32le(b, 18) as i32;
    let hraw = u32le(b, 22) as i32;
    let bpp = u16::from_le_bytes([b[28], b[29]]) as usize;
    let comp = u32le(b, 30);
    let (h, top_down) = (hraw.unsigned_abs() as usize, hraw < 0);
    let w = w as usize;
    if comp != 0 && comp != 3 || w == 0 || h == 0 || w > 8192 || h > 8192 {
        return err(format!("bmp comp {comp} {w}x{h}"));
    }
    let hdr = u32le(b, 14) as usize;
    let pal_off = 14 + hdr;
    let ncol = match u32le(b, 46) {
        0 if bpp <= 8 => 1usize << bpp,
        n => n as usize,
    };
    let stride = (w * bpp).div_ceil(32) * 4;
    if b.len() < off + stride * h {
        return err("bmp data short");
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let sy = if top_down { y } else { h - 1 - y };
        let row = &b[off + sy * stride..];
        for x in 0..w {
            let px = match bpp {
                8 | 4 | 1 => {
                    let idx = match bpp {
                        8 => row[x] as usize,
                        4 => ((row[x / 2] >> (if x & 1 == 0 { 4 } else { 0 })) & 15) as usize,
                        _ => ((row[x / 8] >> (7 - (x & 7))) & 1) as usize,
                    };
                    if idx >= ncol || pal_off + idx * 4 + 3 > b.len() {
                        [0, 0, 0, 255]
                    } else {
                        let p = &b[pal_off + idx * 4..];
                        [p[2], p[1], p[0], 255]
                    }
                }
                24 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
                32 => [row[x * 4 + 2], row[x * 4 + 1], row[x * 4], row[x * 4 + 3]],
                _ => return err(format!("bmp {bpp}bpp")),
            };
            out[(y * w + x) * 4..][..4].copy_from_slice(&px);
        }
    }
    Ok(TextureRgba { width: w as u32, height: h as u32, rgba: out })
}

fn decode_tga(b: &[u8]) -> Result<TextureRgba> {
    if b.len() < 18 {
        return err("tga too short");
    }
    let (idlen, cmtype, ityp) = (b[0] as usize, b[1], b[2]);
    let cmlen = u16::from_le_bytes([b[5], b[6]]) as usize;
    let cmbits = b[7] as usize;
    let (w, h) = (u16::from_le_bytes([b[12], b[13]]) as usize, u16::from_le_bytes([b[14], b[15]]) as usize);
    let (bpp, desc) = (b[16] as usize, b[17]);
    if !matches!(ityp, 1 | 2 | 3 | 9 | 10 | 11) || w == 0 || h == 0 || w > 8192 || h > 8192 {
        return err(format!("not a texture (tga type {ityp}, {w}x{h})"));
    }
    let mut p = 18 + idlen;
    let palette = if cmtype == 1 {
        let n = cmlen * cmbits.div_ceil(8);
        let pal = b.get(p..p + n).ok_or(Error::Texture("tga palette".into()))?.to_vec();
        p += n;
        pal
    } else {
        vec![]
    };
    let pb = bpp.div_ceil(8);
    let mut raw = Vec::with_capacity(w * h * pb);
    if ityp >= 9 {
        while raw.len() < w * h * pb {
            let c = *b.get(p).ok_or(Error::Texture("tga rle".into()))?;
            p += 1;
            let n = (c & 127) as usize + 1;
            if c & 128 != 0 {
                let px = b.get(p..p + pb).ok_or(Error::Texture("tga rle".into()))?;
                p += pb;
                for _ in 0..n {
                    raw.extend_from_slice(px);
                }
            } else {
                raw.extend_from_slice(b.get(p..p + n * pb).ok_or(Error::Texture("tga rle".into()))?);
                p += n * pb;
            }
        }
        raw.truncate(w * h * pb);
    } else {
        raw.extend_from_slice(b.get(p..p + w * h * pb).ok_or(Error::Texture("tga data".into()))?);
    }
    let mut out = vec![0u8; w * h * 4];
    let top = desc & 0x20 != 0;
    for y in 0..h {
        let dy = if top { y } else { h - 1 - y };
        for x in 0..w {
            let s = &raw[(y * w + x) * pb..][..pb];
            let px = match (ityp & 7, bpp) {
                (1, 8) => {
                    let eb = cmbits.div_ceil(8);
                    let e = palette.get(s[0] as usize * eb..s[0] as usize * eb + eb).unwrap_or(&[0, 0, 0, 0]);
                    if eb >= 3 {
                        [e[2], e[1], e[0], if eb == 4 { e[3] } else { 255 }]
                    } else {
                        [0, 0, 0, 255]
                    }
                }
                (3, 8) => [s[0], s[0], s[0], 255],
                (2, 24) => [s[2], s[1], s[0], 255],
                (2, 32) => [s[2], s[1], s[0], s[3]],
                (2, 16) => {
                    let v = u16::from_le_bytes([s[0], s[1]]);
                    let c = |sh: u16| (((v >> sh) & 31) * 255 / 31) as u8;
                    [c(10), c(5), c(0), if v & 0x8000 != 0 { 255 } else { 0 }]
                }
                _ => return err(format!("tga {bpp}bpp type {ityp}")),
            };
            out[(dy * w + x) * 4..][..4].copy_from_slice(&px);
        }
    }
    Ok(TextureRgba { width: w as u32, height: h as u32, rgba: out })
}

fn decode_png(b: &[u8]) -> Result<TextureRgba> {
    let mut dec = png::Decoder::new(b);
    dec.set_transformations(png::Transformations::EXPAND);
    let mut rd = dec.read_info().map_err(|e| Error::Texture(e.to_string()))?;
    let mut buf = vec![0; rd.output_buffer_size()];
    let info = rd.next_frame(&mut buf).map_err(|e| Error::Texture(e.to_string()))?;
    let (w, h) = (info.width as usize, info.height as usize);
    let mut out = vec![255u8; w * h * 4];
    let n = info.color_type.samples();
    for i in 0..w * h {
        let s = &buf[i * n..];
        let px = match info.color_type {
            png::ColorType::Rgba => [s[0], s[1], s[2], s[3]],
            png::ColorType::Rgb => [s[0], s[1], s[2], 255],
            png::ColorType::Grayscale => [s[0], s[0], s[0], 255],
            png::ColorType::GrayscaleAlpha => [s[0], s[0], s[0], s[1]],
            _ => return err("png indexed after expand"),
        };
        out[i * 4..i * 4 + 4].copy_from_slice(&px);
    }
    Ok(TextureRgba { width: w as u32, height: h as u32, rgba: out })
}

pub fn write_png(path: &std::path::Path, w: u32, h: u32, rgba: &[u8]) -> std::io::Result<()> {
    let f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(f, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().map_err(std::io::Error::other)?;
    wr.write_image_data(rgba).map_err(std::io::Error::other)
}
