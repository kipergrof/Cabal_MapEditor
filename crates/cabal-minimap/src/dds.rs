//! DDS writer for the minimap formats (A8R8G8B8, DXT1, DXT3) with optional mip chains; header layout as the client's files.
use crate::Canvas;
use cabal_map::dxt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Uncompressed 32-bit BGRA, no mips (what the plain-ARGB originals use).
    Argb8888,
    /// BC1 colour, alpha is dropped.
    Dxt1,
    /// BC2: explicit 4-bit alpha (what most originals use).
    Dxt3,
}

impl Format {
    pub fn parse(s: &str) -> Option<Format> {
        match s.to_ascii_lowercase().as_str() {
            "argb" | "argb8888" | "a8r8g8b8" => Some(Format::Argb8888),
            "dxt1" => Some(Format::Dxt1),
            "dxt3" => Some(Format::Dxt3),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Format::Argb8888 => "argb8888",
            Format::Dxt1 => "dxt1",
            Format::Dxt3 => "dxt3",
        }
    }
}

fn mip_count(w: usize, h: usize) -> usize {
    (w.max(h).max(1)).ilog2() as usize + 1
}

/// Box-filtered half-size copy (alpha-weighted colour so transparent black does not bleed into the edge).
fn halve(c: &Canvas) -> Canvas {
    let (nw, nh) = ((c.w / 2).max(1), (c.h / 2).max(1));
    let mut o = Canvas::new(nw, nh);
    for y in 0..nh {
        for x in 0..nw {
            let (mut acc, mut asum) = ([0u32; 3], 0u32);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = c.get((x * 2 + dx).min(c.w - 1), (y * 2 + dy).min(c.h - 1));
                for k in 0..3 {
                    acc[k] += p[k] as u32 * p[3] as u32;
                }
                asum += p[3] as u32;
            }
            let rgb = if asum == 0 { [0, 0, 0] } else { [0, 1, 2].map(|k| ((acc[k] + asum / 2) / asum) as u8) };
            let mut a = 0u32;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                a += c.get((x * 2 + dx).min(c.w - 1), (y * 2 + dy).min(c.h - 1))[3] as u32;
            }
            o.set(x, y, [rgb[0], rgb[1], rgb[2], ((a + 2) / 4) as u8]);
        }
    }
    o
}

/// Mip chain down to 1x1.
pub fn mip_chain(base: &Canvas) -> Vec<Canvas> {
    let mut v = vec![base.clone()];
    while v.last().map_or(false, |c| c.w > 1 || c.h > 1) {
        let n = halve(v.last().unwrap());
        v.push(n);
    }
    v
}

fn header(w: usize, h: usize, fmt: Format, mips: usize) -> Vec<u8> {
    let mut d = vec![0u8; 128];
    let mut put = |o: usize, v: u32| d[o..o + 4].copy_from_slice(&v.to_le_bytes());
    put(0, u32::from_le_bytes(*b"DDS "));
    put(4, 124);
    // CAPS | HEIGHT | WIDTH | PIXELFORMAT | LINEARSIZE (| MIPMAPCOUNT)
    put(8, 0x81007 | if mips > 1 { 0x20000 } else { 0 });
    put(12, h as u32);
    put(16, w as u32);
    let top = match fmt {
        Format::Argb8888 => w * h * 4,
        Format::Dxt1 => w.div_ceil(4) * h.div_ceil(4) * 8,
        Format::Dxt3 => w.div_ceil(4) * h.div_ceil(4) * 16,
    };
    put(20, top as u32);
    put(28, if mips > 1 { mips as u32 } else { 0 });
    put(76, 32);
    match fmt {
        Format::Argb8888 => {
            put(80, 0x41);
            put(88, 32);
            put(92, 0x00ff_0000);
            put(96, 0x0000_ff00);
            put(100, 0x0000_00ff);
            put(104, 0xff00_0000);
        }
        Format::Dxt1 | Format::Dxt3 => {
            put(80, 4);
            put(84, u32::from_le_bytes(if fmt == Format::Dxt1 { *b"DXT1" } else { *b"DXT3" }));
        }
    }
    put(108, if mips > 1 { 0x0040_1008 } else { 0x1000 });
    d
}

fn block_rgb(c: &Canvas, bx: usize, by: usize) -> [[u8; 3]; 16] {
    let mut px = [[0u8; 3]; 16];
    for (i, p) in px.iter_mut().enumerate() {
        let (x, y) = ((bx * 4 + i % 4).min(c.w - 1), (by * 4 + i / 4).min(c.h - 1));
        let q = c.get(x, y);
        *p = [q[0], q[1], q[2]];
    }
    px
}

fn encode_level(c: &Canvas, fmt: Format, out: &mut Vec<u8>) {
    match fmt {
        Format::Argb8888 => {
            for y in 0..c.h {
                for x in 0..c.w {
                    let p = c.get(x, y);
                    out.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
                }
            }
        }
        Format::Dxt1 | Format::Dxt3 => {
            for by in 0..c.h.div_ceil(4) {
                for bx in 0..c.w.div_ceil(4) {
                    if fmt == Format::Dxt3 {
                        let mut a = [0u8; 8];
                        for i in 0..16 {
                            let (x, y) = ((bx * 4 + i % 4).min(c.w - 1), (by * 4 + i / 4).min(c.h - 1));
                            let v = (c.get(x, y)[3] as u32 * 15 + 127) / 255;
                            a[i / 2] |= (v as u8) << (4 * (i % 2));
                        }
                        out.extend_from_slice(&a);
                    }
                    out.extend_from_slice(&dxt::encode_block(&block_rgb(c, bx, by)));
                }
            }
        }
    }
}

/// Encodes `img` (RGBA, straight alpha) as a DDS file; `mips` adds the full chain.
pub fn encode(img: &Canvas, fmt: Format, mips: bool) -> Vec<u8> {
    let chain = if mips { mip_chain(img) } else { vec![img.clone()] };
    debug_assert_eq!(chain.len(), if mips { mip_count(img.w, img.h) } else { 1 });
    let mut out = header(img.w, img.h, fmt, chain.len());
    for c in &chain {
        encode_level(c, fmt, &mut out);
    }
    out
}

/// Header facts of a DDS blob (for reports and tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub w: usize,
    pub h: usize,
    pub mips: usize,
    pub format: String,
    pub size: usize,
}

pub fn info(dds: &[u8]) -> Option<Info> {
    if dds.len() < 128 || &dds[0..4] != b"DDS " {
        return None;
    }
    let u = |o: usize| u32::from_le_bytes(dds[o..o + 4].try_into().unwrap()) as usize;
    let format = if u(80) & 4 != 0 { String::from_utf8_lossy(&dds[84..88]).to_string() } else { format!("rgb{}", u(88)) };
    Some(Info { w: u(16), h: u(12), mips: u(28).max(1), format, size: dds.len() })
}

/// Decodes the top mip of any DDS the client uses (DXT1/3/5, 16/24/32-bit) to RGBA.
pub fn decode(dds: &[u8]) -> Result<Canvas, String> {
    let t = cabal_ebm::tex::decode(dds).map_err(|e| e.to_string())?;
    Ok(Canvas { w: t.width as usize, h: t.height as usize, rgba: t.rgba })
}
