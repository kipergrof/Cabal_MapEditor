//! Server walk map `worldN-tmap.bin`: 256 tiles of 16x16 cells, one dword per cell (blocked flag = bit 24).
use crate::edit::Rect;
use crate::{Error, Result};
use std::path::Path;

const CTX: usize = 24; // TILECONTEXT
const LST: usize = 5832; // TILELISTEX
const ATTR: usize = 1024; // 256 DWORD, 16x16 cells
const REC: usize = CTX + LST + ATTR;
pub const SIZE: usize = 8 + 256 * REC;
/// MASK_MOVEDSABLE: client cell bit 0x01 shifted into the high byte.
pub const BLOCKED: u32 = 0x0100_0000;

#[derive(Clone)]
pub struct Tmap {
    data: Vec<u8>,
    /// Byte offset of the dword of cell `[cx*256+cz]`.
    off: Vec<u32>,
}

/// Low byte of a cell dword derived from the cell value (fitted on all known map/tmap pairs).
pub fn low_byte(v: u32) -> u32 {
    0x10 * (v & 7).count_ones()
}

impl Tmap {
    pub fn load(path: impl AsRef<Path>) -> Result<Tmap> {
        let p = path.as_ref();
        Tmap::from_bytes(std::fs::read(p).map_err(|e| Error::new(format!("{}: {}", p.display(), e)))?)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Tmap> {
        let rd = |o: usize| i32::from_le_bytes(data[o..o + 4].try_into().unwrap());
        if data.len() != SIZE || rd(0) != 1 || rd(4) != 256 {
            return Err(Error::new(format!("not a tmap ({} bytes, expected {})", data.len(), SIZE)));
        }
        let mut off = vec![u32::MAX; 65536];
        for i in 0..256 {
            let (tx, ty) = (rd(8 + i * REC + 8), rd(8 + i * REC + 12));
            if !(0..16).contains(&tx) || !(0..16).contains(&ty) {
                return Err(Error::new(format!("tile {} position out of range", i)));
            }
            let o = 8 + i * REC + CTX + LST;
            for k in 0..256usize {
                let cell = (tx as usize * 16 + (k & 15)) * 256 + ty as usize * 16 + (k >> 4);
                off[cell] = (o + 4 * k) as u32;
            }
        }
        if off.contains(&u32::MAX) {
            return Err(Error::new("tile grid does not cover all cells"));
        }
        Ok(Tmap { data, off })
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let p = path.as_ref();
        std::fs::write(p, &self.data).map_err(|e| Error::new(format!("{}: {}", p.display(), e)))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    pub fn dword(&self, cx: usize, cz: usize) -> u32 {
        let o = self.off[cx * 256 + cz] as usize;
        u32::from_le_bytes(self.data[o..o + 4].try_into().unwrap())
    }

    fn set_dword(&mut self, cx: usize, cz: usize, d: u32) {
        let o = self.off[cx * 256 + cz] as usize;
        self.data[o..o + 4].copy_from_slice(&d.to_le_bytes());
    }

    pub fn is_blocked(&self, cx: usize, cz: usize) -> bool {
        self.dword(cx, cz) & BLOCKED != 0
    }

    /// Cells whose blocked state differs from the `.mcl` attribute grid (`[cx*256+cz]`).
    pub fn diff_blocked(&self, attr: &[u32]) -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        for cx in 0..256 {
            for cz in 0..256 {
                if self.is_blocked(cx, cz) != (attr[cx * 256 + cz] & 1 != 0) {
                    v.push((cx, cz));
                }
            }
        }
        v
    }

    /// Like `diff_blocked`, limited to `rect` (cell rect, inclusive; `None` = whole grid).
    pub fn diff_blocked_in(&self, attr: &[u32], rect: Option<Rect>) -> Vec<(usize, usize)> {
        let (x0, z0, x1, z1) = Self::span(rect);
        let mut v = Vec::new();
        for cx in x0..=x1 {
            for cz in z0..=z1 {
                if self.is_blocked(cx, cz) != (attr[cx * 256 + cz] & 1 != 0) {
                    v.push((cx, cz));
                }
            }
        }
        v
    }

    fn span(rect: Option<Rect>) -> (usize, usize, usize, usize) {
        match rect {
            Some(r) => (r.x0.clamp(0, 255) as usize, r.z0.clamp(0, 255) as usize, r.x1.clamp(0, 255) as usize, r.z1.clamp(0, 255) as usize),
            None => (0, 0, 255, 255),
        }
    }

    /// Sets/clears only the blocked bit. When the dword matches `(v<<24)|low_byte(v)` it is re-derived, so the low byte
    /// stays consistent; otherwise just bit 0x01000000 flips. All other bits are kept. Returns dwords written.
    pub fn sync_from_attr(&mut self, attr: &[u32]) -> usize {
        self.sync_from_attr_in(attr, None)
    }

    /// `sync_from_attr` restricted to `rect` (cell rect, inclusive; `None` = whole grid): cells outside keep the base value.
    pub fn sync_from_attr_in(&mut self, attr: &[u32], rect: Option<Rect>) -> usize {
        let (x0, z0, x1, z1) = Self::span(rect);
        let mut n = 0;
        for cx in x0..=x1 {
            for cz in z0..=z1 {
                let want = attr[cx * 256 + cz] & 1 != 0;
                let d = self.dword(cx, cz);
                if (d & BLOCKED != 0) == want {
                    continue;
                }
                let v = d >> 24;
                let nd = if d == (v << 24 | low_byte(v)) {
                    let nv = if want { v | 1 } else { v & !1 };
                    nv << 24 | low_byte(nv)
                } else if want {
                    d | BLOCKED
                } else {
                    d & !BLOCKED
                };
                self.set_dword(cx, cz, nd);
                n += 1;
            }
        }
        n
    }
}
