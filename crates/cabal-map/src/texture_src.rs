//! Terrain texture sources for new maps: PNG / BMP / DXT1 DDS files -> the map's DXT1 DDS (128-byte header, full mip chain).
use crate::dxt::{self, Image, DDS_HEADER};
use crate::{Error, Result};
use std::path::Path;

/// A caller-supplied ground texture.
#[derive(Clone, Debug)]
pub enum TextureSource {
    /// DXT1 DDS, used as is.
    Dds(Vec<u8>),
    /// PNG or BMP file bytes (`name` is only used in messages).
    Image { name: String, bytes: Vec<u8> },
}

impl TextureSource {
    pub fn from_file(path: impl AsRef<Path>) -> Result<TextureSource> {
        let p = path.as_ref();
        let bytes = std::fs::read(p).map_err(|e| Error::new(format!("{}: {}", p.display(), e)))?;
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Ok(if bytes.starts_with(b"DDS ") { TextureSource::Dds(bytes) } else { TextureSource::Image { name, bytes } })
    }

    /// `size` = edge length of the result (power of two, 16..=512); default = the image size rounded to a power of two.
    pub fn to_dds(&self, size: Option<usize>) -> Result<Vec<u8>> {
        match self {
            TextureSource::Dds(d) => {
                match dxt::dds_info(d) {
                    Some((w, h, cc)) if &cc == b"DXT1" && w >= 4 && h >= 4 => {}
                    Some((_, _, cc)) => return Err(Error::new(format!("DDS texture must be DXT1, found {:?}", String::from_utf8_lossy(&cc)))),
                    None => return Err(Error::new("not a DDS file")),
                }
                Ok(d.clone())
            }
            TextureSource::Image { name, bytes } => {
                let img = decode_image(bytes).map_err(|e| Error::new(format!("{name}: {e}")))?;
                let target = size.unwrap_or_else(|| pow2_near(img.w.max(img.h)));
                if !target.is_power_of_two() || !(16..=512).contains(&target) {
                    return Err(Error::new("texture size must be a power of two between 16 and 512"));
                }
                Ok(dds_dxt1_mips(&resample(&img, target, target)))
            }
        }
    }
}

fn pow2_near(n: usize) -> usize {
    let hi = n.next_power_of_two();
    let lo = hi / 2;
    (if n - lo.min(n) < hi - n { lo } else { hi }).clamp(16, 512)
}

fn decode_image(b: &[u8]) -> std::result::Result<Image, String> {
    if b.starts_with(&[0x89, b'P', b'N', b'G']) {
        decode_png(b)
    } else if b.starts_with(b"BM") {
        decode_bmp(b)
    } else {
        Err("unsupported image format (use PNG, BMP or DXT1 DDS)".into())
    }
}

fn decode_png(b: &[u8]) -> std::result::Result<Image, String> {
    let mut dec = png::Decoder::new(b);
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut rd = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; rd.output_buffer_size()];
    let info = rd.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width as usize, info.height as usize);
    let ch = info.color_type.samples();
    let mut img = Image::new(w, h);
    for i in 0..w * h {
        let p = &buf[i * ch..i * ch + ch];
        let rgb = match ch {
            1 | 2 => [p[0]; 3],
            _ => [p[0], p[1], p[2]],
        };
        img.rgb[i * 3..i * 3 + 3].copy_from_slice(&rgb);
    }
    Ok(img)
}

/// Uncompressed 8-bit palette, 24-bit and 32-bit BMP.
fn decode_bmp(b: &[u8]) -> std::result::Result<Image, String> {
    let u32_at = |o: usize| b.get(o..o + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap())).ok_or("truncated BMP");
    let off = u32_at(10)? as usize;
    let hdr = u32_at(14)? as usize;
    if hdr < 40 {
        return Err("unsupported BMP header".into());
    }
    let (w, hraw) = (u32_at(18)? as i32, u32_at(22)? as i32);
    let bpp = u16::from_le_bytes([b[28], b[29]]) as usize;
    if u32_at(30)? != 0 && !(u32_at(30)? == 3 && bpp == 32) {
        return Err("compressed BMP is not supported".into());
    }
    let (w, h, top_down) = (w as usize, hraw.unsigned_abs() as usize, hraw < 0);
    if w == 0 || h == 0 || w > 8192 || h > 8192 || !matches!(bpp, 8 | 24 | 32) {
        return Err(format!("unsupported BMP ({bpp} bpp)"));
    }
    let stride = (w * bpp).div_ceil(32) * 4;
    let pal_off = 14 + hdr;
    let mut img = Image::new(w, h);
    for y in 0..h {
        let row = off + (if top_down { y } else { h - 1 - y }) * stride;
        for x in 0..w {
            let px = match bpp {
                8 => {
                    let i = *b.get(row + x).ok_or("truncated BMP")? as usize;
                    let p = b.get(pal_off + i * 4..pal_off + i * 4 + 3).ok_or("truncated BMP palette")?;
                    [p[2], p[1], p[0]]
                }
                _ => {
                    let o = row + x * bpp / 8;
                    let p = b.get(o..o + 3).ok_or("truncated BMP")?;
                    [p[2], p[1], p[0]]
                }
            };
            img.set(x, y, px);
        }
    }
    Ok(img)
}

/// Area-average resample (box filter; nearest when enlarging).
pub fn resample(src: &Image, tw: usize, th: usize) -> Image {
    let mut out = Image::new(tw, th);
    for y in 0..th {
        let (y0, y1) = (y * src.h / th, ((y + 1) * src.h).div_ceil(th).max(y * src.h / th + 1).min(src.h));
        for x in 0..tw {
            let (x0, x1) = (x * src.w / tw, ((x + 1) * src.w).div_ceil(tw).max(x * src.w / tw + 1).min(src.w));
            let (mut s, mut n) = ([0u32; 3], 0u32);
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = src.get(xx, yy);
                    for k in 0..3 {
                        s[k] += p[k] as u32;
                    }
                    n += 1;
                }
            }
            out.set(x, y, [(s[0] / n) as u8, (s[1] / n) as u8, (s[2] / n) as u8]);
        }
    }
    out
}

/// DDS header as found in the shipped maps: colour maps carry no mips (flags 0x1007), textures a full chain.
pub fn dds_header(w: usize, h: usize, mips: usize) -> Vec<u8> {
    let mut d = vec![0u8; DDS_HEADER];
    d[0..4].copy_from_slice(b"DDS ");
    let put = |d: &mut Vec<u8>, o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put(&mut d, 4, 124);
    put(&mut d, 8, 0x1007 | if mips > 1 { 0x2_0000 } else { 0 }); // CAPS|HEIGHT|WIDTH|PIXELFORMAT [|MIPMAPCOUNT]
    put(&mut d, 12, h as u32);
    put(&mut d, 16, w as u32);
    if mips > 1 {
        put(&mut d, 28, mips as u32);
    }
    put(&mut d, 76, 32);
    put(&mut d, 80, 4); // DDPF_FOURCC
    d[84..88].copy_from_slice(b"DXT1");
    put(&mut d, 108, if mips > 1 { 0x0040_1008 } else { 0x1000 }); // TEXTURE [| COMPLEX | MIPMAP]
    d
}

fn encode_level(img: &Image) -> Vec<u8> {
    let (bw, bh) = (img.w.div_ceil(4), img.h.div_ceil(4));
    let mut out = Vec::with_capacity(bw * bh * 8);
    for by in 0..bh {
        for bx in 0..bw {
            let mut px = [[0u8; 3]; 16];
            for (i, p) in px.iter_mut().enumerate() {
                *p = img.get((bx * 4 + i % 4).min(img.w - 1), (by * 4 + i / 4).min(img.h - 1));
            }
            out.extend(dxt::encode_block(&px));
        }
    }
    out
}

/// DXT1 DDS with a full mip chain down to 1x1 (2x2 box downsampling).
pub fn dds_dxt1_mips(img: &Image) -> Vec<u8> {
    let mut levels = vec![img.clone()];
    while levels.last().unwrap().w > 1 || levels.last().unwrap().h > 1 {
        let l = levels.last().unwrap();
        let (nw, nh) = ((l.w / 2).max(1), (l.h / 2).max(1));
        levels.push(resample(l, nw, nh));
    }
    let mut d = dds_header(img.w, img.h, levels.len());
    for l in &levels {
        d.extend(encode_level(l));
    }
    d
}

/// Procedural fallback ground texture (grass-like noise, 128x128), so a map can be made without any image.
pub fn default_ground() -> Vec<u8> {
    let mut img = Image::new(128, 128);
    for y in 0..128usize {
        for x in 0..128usize {
            let mut h = (x as u32).wrapping_mul(0x9E37_79B1) ^ (y as u32).wrapping_mul(0x85EB_CA6B);
            h ^= h >> 15;
            h = h.wrapping_mul(0x2C1B_3C6D);
            h ^= h >> 12;
            let n = (h & 31) as i32 - 16;
            let c = |b: i32| (b + n).clamp(0, 255) as u8;
            img.set(x, y, [c(78), c(122), c(58)]);
        }
    }
    dds_dxt1_mips(&img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_bytes(w: u32, h: u32, rgba: bool) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut e = png::Encoder::new(&mut out, w, h);
            e.set_color(if rgba { png::ColorType::Rgba } else { png::ColorType::Rgb });
            e.set_depth(png::BitDepth::Eight);
            let mut wr = e.write_header().unwrap();
            let ch = if rgba { 4 } else { 3 };
            let data: Vec<u8> = (0..w * h).flat_map(|i| [(i % 251) as u8, 90, 200, 255].into_iter().take(ch)).collect();
            wr.write_image_data(&data).unwrap();
        }
        out
    }

    #[test]
    fn mip_chain_sizes_match_shipped_textures() {
        let d = TextureSource::Image { name: "t".into(), bytes: png_bytes(128, 128, false) }.to_dds(None).unwrap();
        assert_eq!(d.len(), 11064); // same size as the 128x128 DXT1 textures of the shipped maps
        assert_eq!(dxt::dds_info(&d), Some((128, 128, *b"DXT1")));
        assert_eq!(u32::from_le_bytes(d[28..32].try_into().unwrap()), 8);
        let d64 = TextureSource::Image { name: "t".into(), bytes: png_bytes(64, 64, true) }.to_dds(None).unwrap();
        assert_eq!(d64.len(), 2872);
    }

    #[test]
    fn odd_sizes_are_resampled() {
        let d = TextureSource::Image { name: "t".into(), bytes: png_bytes(100, 90, false) }.to_dds(None).unwrap();
        assert_eq!(dxt::dds_info(&d).unwrap().0, 128);
        assert!(TextureSource::Image { name: "t".into(), bytes: png_bytes(8, 8, false) }.to_dds(Some(100)).is_err());
    }

    #[test]
    fn bmp_24bit() {
        let (w, h) = (4usize, 4usize);
        let mut b = vec![0u8; 54];
        b[0..2].copy_from_slice(b"BM");
        b[10..14].copy_from_slice(&54u32.to_le_bytes());
        b[14..18].copy_from_slice(&40u32.to_le_bytes());
        b[18..22].copy_from_slice(&(w as u32).to_le_bytes());
        b[22..26].copy_from_slice(&(h as u32).to_le_bytes());
        b[26..28].copy_from_slice(&1u16.to_le_bytes());
        b[28..30].copy_from_slice(&24u16.to_le_bytes());
        for _ in 0..w * h {
            b.extend([10, 20, 30]); // BGR
        }
        let img = decode_bmp(&b).unwrap();
        assert_eq!(img.get(1, 1), [30, 20, 10]);
    }

    #[test]
    fn dds_passthrough_and_default() {
        let d = crate::testdata::dds_dxt1(128, 128, [1, 2, 3]);
        assert_eq!(TextureSource::Dds(d.clone()).to_dds(None).unwrap(), d);
        assert!(TextureSource::Dds(vec![0; 200]).to_dds(None).is_err());
        let g = default_ground();
        assert_eq!(g.len(), 11064);
        assert!(dxt::decode_dxt1(&g).is_ok());
    }
}
