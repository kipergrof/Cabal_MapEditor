//! Contact sheets: numbered software-rendered thumbnails with a palette strip under each, so a person can check
//! groups and colours. The numbers refer to a text legend written next to the PNG.
use crate::model::ModelFacts;
use cabal_ebm::index::Index;
use cabal_ebm::{Billboard, Ebm};

pub struct Sheet {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// 5x7 digits for the cell numbers.
const DIGITS: [[u8; 7]; 10] = [
    [0x0e, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0e],
    [0x04, 0x0c, 0x04, 0x04, 0x04, 0x04, 0x0e],
    [0x0e, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1f],
    [0x1f, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0e],
    [0x02, 0x06, 0x0a, 0x12, 0x1f, 0x02, 0x02],
    [0x1f, 0x10, 0x1e, 0x01, 0x01, 0x11, 0x0e],
    [0x06, 0x08, 0x10, 0x1e, 0x11, 0x11, 0x0e],
    [0x1f, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0e, 0x11, 0x11, 0x0e, 0x11, 0x11, 0x0e],
    [0x0e, 0x11, 0x11, 0x0f, 0x01, 0x02, 0x0c],
];

fn put(s: &mut Sheet, x: u32, y: u32, c: [u8; 4]) {
    if x < s.w && y < s.h {
        let o = ((y * s.w + x) * 4) as usize;
        s.rgba[o..o + 4].copy_from_slice(&c);
    }
}

fn number(s: &mut Sheet, x: u32, y: u32, n: usize) {
    let txt = n.to_string();
    for (k, ch) in txt.bytes().enumerate() {
        let g = DIGITS[(ch - b'0') as usize];
        for (r, bits) in g.iter().enumerate() {
            for c in 0..5 {
                if bits & (0x10 >> c) != 0 {
                    for d in 0..4 {
                        put(s, x + k as u32 * 12 + c * 2 + d % 2, y + r as u32 * 2 + d / 2, [255, 255, 255, 255]);
                    }
                }
            }
        }
    }
}

/// Thumbnail of one model (meshes: 3/4 view; billboards: frame 0 of the texture), `None` when unreadable.
pub fn thumbnail(idx: &Index, rel: &str, px: u32) -> Option<Vec<u8>> {
    let e = idx.find(rel)?;
    let path = idx.path_of(e);
    if let Ok(m) = Ebm::load(&path) {
        return Some(cabal_ebm::raster::render(&m, px, 30.0, 25.0).rgba);
    }
    let b = Billboard::load(&path).ok()?;
    let t = b.texture?;
    let (fw, fh) = (t.width / b.cols.max(1) as u32, t.height / b.rows.max(1) as u32);
    let mut out = vec![0u8; (px * px * 4) as usize];
    for y in 0..px {
        for x in 0..px {
            let p = t.px((x * fw.max(1) / px).min(t.width - 1), (y * fh.max(1) / px).min(t.height - 1));
            let a = p[3] as f32 / 255.0;
            let bg = 80.0;
            let o = ((y * px + x) * 4) as usize;
            for k in 0..3 {
                out[o + k] = (p[k] as f32 * a + bg * (1.0 - a)) as u8;
            }
            out[o + 3] = 255;
        }
    }
    Some(out)
}

/// Grid of `items` (cell = thumbnail + palette strip), numbered from `first`.
pub fn render(idx: &Index, items: &[&ModelFacts], cols: u32, px: u32, first: usize) -> Sheet {
    let cols = cols.max(1);
    let rows = (items.len() as u32).div_ceil(cols).max(1);
    let (cw, ch) = (px + 4, px + 18);
    let mut s = Sheet { w: cols * cw, h: rows * ch, rgba: vec![0; (cols * cw * rows * ch * 4) as usize] };
    for p in s.rgba.chunks_exact_mut(4) {
        p.copy_from_slice(&[24, 24, 26, 255]);
    }
    let thumbs: Vec<Option<Vec<u8>>> = std::thread::scope(|sc| {
        let chunk = items.len().div_ceil(crate::scan::worker_count()).max(1);
        let hs: Vec<_> = items.chunks(chunk).map(|c| sc.spawn(move || c.iter().map(|f| thumbnail(idx, &f.rel, px)).collect::<Vec<_>>())).collect();
        hs.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    for (i, f) in items.iter().enumerate() {
        let (cx, cy) = ((i as u32 % cols) * cw + 2, (i as u32 / cols) * ch + 2);
        if let Some(t) = &thumbs[i] {
            for y in 0..px {
                for x in 0..px {
                    let o = ((y * px + x) * 4) as usize;
                    put(&mut s, cx + x, cy + y, [t[o], t[o + 1], t[o + 2], 255]);
                }
            }
        }
        number(&mut s, cx + 3, cy + 3, first + i);
        let mut x0 = cx;
        for sw in &f.palette {
            let wpx = (sw.share * px as f32).round() as u32;
            for x in x0..(x0 + wpx).min(cx + px) {
                for y in cy + px + 2..cy + px + 14 {
                    put(&mut s, x, y, [sw.rgb[0], sw.rgb[1], sw.rgb[2], 255]);
                }
            }
            x0 += wpx;
        }
    }
    s
}

pub fn write_png(path: &std::path::Path, s: &Sheet) -> std::io::Result<()> {
    cabal_ebm::tex::write_png(path, s.w, s.h, &s.rgba)
}
