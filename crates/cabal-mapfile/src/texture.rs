//! Ground-texture sources (`Data\MapTexture`), content matching against `.mcl` DXT1 textures, and the
//! texture metadata (CoordSize / SoundType) lookup built from real `.map` files.
use crate::io::{Error, Reader, Result};
use cabal_map::dxt::{self, Image};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub const IMAGE_EXTS: [&str; 5] = ["bmp", "jpg", "jpeg", "tga", "png"];

fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut v: Vec<_> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    v.sort();
    for p in v {
        if p.is_dir() {
            walk(&p, base, out);
        } else if p.extension().and_then(|e| e.to_str()).map_or(false, |e| IMAGE_EXTS.contains(&e.to_ascii_lowercase().as_str())) {
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('/', "\\");
            out.push((rel, p));
        }
    }
}

/// Decoded source image plus a tiny thumbnail for the cheap first match pass.
pub struct Source {
    pub rel: String,
    pub path: PathBuf,
    pub img: Image,
    thumb: Vec<f32>,
}

pub struct TextureLibrary {
    pub sources: Vec<Source>,
    pub failed: Vec<String>,
}

const THUMB: usize = 8;

pub fn load_rgb(path: &Path) -> Result<Image> {
    let im = image::open(path).map_err(|e| Error::Invalid(format!("{}: {e}", path.display())))?.to_rgb8();
    Ok(Image { w: im.width() as usize, h: im.height() as usize, rgb: im.into_raw() })
}

/// Area-average resize (exact box filter for integer ratios, nearest when enlarging).
pub fn resize(img: &Image, w: usize, h: usize) -> Image {
    if img.w == w && img.h == h {
        return img.clone();
    }
    let mut out = Image::new(w, h);
    for y in 0..h {
        let (y0, y1) = (y * img.h / h, ((y + 1) * img.h).div_ceil(h).max(y * img.h / h + 1));
        for x in 0..w {
            let (x0, x1) = (x * img.w / w, ((x + 1) * img.w).div_ceil(w).max(x * img.w / w + 1));
            let mut acc = [0u32; 3];
            let mut n = 0u32;
            for sy in y0..y1.min(img.h) {
                for sx in x0..x1.min(img.w) {
                    let p = img.get(sx, sy);
                    for k in 0..3 {
                        acc[k] += p[k] as u32;
                    }
                    n += 1;
                }
            }
            let n = n.max(1);
            out.set(x, y, [(acc[0] / n) as u8, (acc[1] / n) as u8, (acc[2] / n) as u8]);
        }
    }
    out
}

fn thumb_of(img: &Image) -> Vec<f32> {
    let t = resize(img, THUMB, THUMB);
    t.rgb.iter().map(|&v| v as f32).collect()
}

pub fn mean_abs_err(a: &Image, b: &Image) -> f64 {
    let s: u64 = a.rgb.iter().zip(&b.rgb).map(|(&x, &y)| (x as i32 - y as i32).unsigned_abs() as u64).sum();
    s as f64 / a.rgb.len().max(1) as f64
}

#[derive(Clone, Debug)]
pub struct TexMatch {
    pub source: usize,
    /// mean abs error (0-255) between the decoded DXT1 level 0 and the source resized to the same size
    pub score: f64,
    /// DXT1 round-trip error of the chosen source itself (our encoder): a true match scores about this value
    pub noise: f64,
    /// best score among sources that are NOT near-identical to the chosen one
    pub second_best: f64,
    /// other sources with (almost) the same score = duplicate images under another name
    pub duplicates: Vec<usize>,
}

impl TextureLibrary {
    pub fn scan(dir: &Path) -> TextureLibrary {
        let mut files = Vec::new();
        walk(dir, dir, &mut files);
        let mut sources = Vec::new();
        let mut failed = Vec::new();
        for (rel, path) in files {
            match load_rgb(&path) {
                Ok(img) => {
                    let thumb = thumb_of(&img);
                    sources.push(Source { rel, path, img, thumb });
                }
                Err(e) => failed.push(format!("{rel}: {e}")),
            }
        }
        TextureLibrary { sources, failed }
    }

    pub fn find(&self, rel: &str) -> Option<usize> {
        let k = rel.to_ascii_lowercase().replace('/', "\\");
        self.sources.iter().position(|s| s.rel.to_ascii_lowercase() == k)
    }

    /// Best content match for a decoded DXT1 image. `prefer` ranks duplicates (lower = better, e.g. used by a real map).
    pub fn best_match(&self, dec: &Image, prefer: &dyn Fn(&str) -> u32) -> Option<TexMatch> {
        let t = thumb_of(dec);
        let mut cand: Vec<(f32, usize)> = self
            .sources
            .iter()
            .enumerate()
            .map(|(i, s)| (s.thumb.iter().zip(&t).map(|(a, b)| (a - b).abs()).sum::<f32>(), i))
            .collect();
        cand.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let mut scored: Vec<(f64, usize)> = cand
            .iter()
            .take(24)
            .map(|&(_, i)| (mean_abs_err(dec, &resize(&self.sources[i].img, dec.w, dec.h)), i))
            .collect();
        scored.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let best = scored.first()?.0;
        // duplicates: same content under other names (score within DXT/JPEG noise of the best)
        let mut dups: Vec<usize> = scored.iter().filter(|s| s.0 <= best + 0.35).map(|s| s.1).collect();
        dups.sort_by_key(|&i| (prefer(&self.sources[i].rel), self.sources[i].rel.len(), self.sources[i].rel.clone()));
        let source = dups[0];
        let second = scored.iter().filter(|s| !dups.contains(&s.1)).map(|s| s.0).fold(f64::MAX, f64::min);
        dups.remove(0);
        let sc = resize(&self.sources[source].img, dec.w, dec.h);
        let noise = dxt::decode_dxt1(&dxt::encode_dxt1(&sc, &dds_header(dec.w, dec.h))).map(|r| mean_abs_err(&sc, &r)).unwrap_or(0.0);
        Some(TexMatch { source, score: scored.iter().find(|s| s.1 == source).unwrap().0, noise, second_best: second, duplicates: dups })
    }
}

/// CoordSize / SoundType per texture file name, collected from real `.map` texture tables.
#[derive(Default, Debug, Clone)]
pub struct SampleLookup {
    pub entries: HashMap<String, SampleTex>,
    pub maps_read: usize,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SampleTex {
    pub coord_size: u8,
    pub sound_type: i32,
    pub area_texture: u8,
    pub uses: u32,
    /// distinct (coord_size, sound_type) combos seen; >1 means the samples disagree
    pub variants: u32,
}

/// Reads only the head of a `.map` (up to the texture table); the table sits before the 35 MB cell.
pub fn read_texture_table(path: &Path) -> Result<Vec<crate::map::TerrainTexture>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    f.by_ref().take(2 << 20).read_to_end(&mut buf)?; // 480 B header + table (<= a few KB)
    let mut r = Reader::new(&buf);
    let version = r.u32()?;
    if version != 2 && version != 3 {
        return Err(Error::BadVersion(version));
    }
    r.bytes(4 * 3 * 2 + 4 * 3 * 20 + 104 + 68 + 16 + 24)?;
    let n = r.i32()?;
    if !(0..100_000).contains(&n) {
        return Err(Error::Invalid("texture count".into()));
    }
    let mut v = Vec::new();
    for _ in 0..n {
        let index = r.i32()?;
        let filename = r.string()?;
        let reserved: [u8; 8] = r.bytes(8)?.try_into().unwrap();
        let coord_size = r.u8()?;
        let sound_type = r.i32()?;
        let area_texture = if version == 3 { r.u8()? } else { 0 };
        v.push(crate::map::TerrainTexture { index, filename, reserved, coord_size, sound_type, area_texture });
    }
    Ok(v)
}

impl SampleLookup {
    pub fn scan(dir: &Path) -> SampleLookup {
        let mut l = SampleLookup::default();
        let Ok(rd) = std::fs::read_dir(dir) else { return l };
        let mut files: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map_or(false, |e| e == "map")).collect();
        files.sort();
        for p in files {
            let Ok(t) = read_texture_table(&p) else { continue };
            l.maps_read += 1;
            for (i, tt) in t.iter().enumerate() {
                if i == 0 || tt.filename.is_empty() {
                    continue;
                }
                let key = key_of(&tt.filename);
                let e = l.entries.entry(key).or_insert(SampleTex { coord_size: tt.coord_size, sound_type: tt.sound_type, area_texture: tt.area_texture, uses: 0, variants: 1 });
                if (e.coord_size, e.sound_type) != (tt.coord_size, tt.sound_type) {
                    e.variants += 1;
                }
                e.uses += 1;
            }
        }
        l
    }
    pub fn get(&self, rel: &str) -> Option<&SampleTex> {
        self.entries.get(&rel.to_ascii_lowercase().replace('/', "\\"))
    }
}

fn key_of(b: &[u8]) -> String {
    cabal_map::mcl::decode_cp949(b).to_ascii_lowercase().replace('/', "\\")
}

pub fn decode_level0(dds: &[u8]) -> Result<Image> {
    Ok(dxt::decode_dxt1(dds)?)
}

pub fn bmp_bytes(img: &Image) -> Vec<u8> {
    let im = image::RgbImage::from_raw(img.w as u32, img.h as u32, img.rgb.clone()).expect("rgb size");
    let mut c = std::io::Cursor::new(Vec::new());
    im.write_to(&mut c, image::ImageFormat::Bmp).expect("bmp encode");
    c.into_inner()
}

/// Minimal DXT1 DDS header (no mips) for round-trip noise estimates.
fn dds_header(w: usize, h: usize) -> Vec<u8> {
    let mut hd = vec![0u8; dxt::DDS_HEADER];
    hd[0..4].copy_from_slice(b"DDS ");
    hd[4..8].copy_from_slice(&124u32.to_le_bytes());
    hd[12..16].copy_from_slice(&(h as u32).to_le_bytes());
    hd[16..20].copy_from_slice(&(w as u32).to_le_bytes());
    hd[84..88].copy_from_slice(b"DXT1");
    hd
}
