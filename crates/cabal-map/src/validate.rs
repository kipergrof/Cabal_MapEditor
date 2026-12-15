//! Text-oriented wrapper around [`crate::check`]: the structured findings plus a few informational facts.
use crate::check::{check, CheckOptions, Finding};
use crate::mcl::*;
use crate::tmap::Tmap;

pub use crate::check::Severity;
/// A validation issue is a structured finding; `Display` gives the classic "ERROR: ..." line.
pub type Issue = Finding;

/// `original` = bytes of the file as opened; the client block [40,552) is compared against the serialized current state.
pub fn validate(mcl: &Mcl, tmap: Option<&Tmap>, original: Option<&[u8]>) -> Vec<Issue> {
    validate_with(mcl, &CheckOptions { tmap, original, probe: None, extra: None })
}

/// Findings of [`check`] followed by informational fact lines (code `fact`).
pub fn validate_with(mcl: &Mcl, opts: &CheckOptions) -> Vec<Issue> {
    let mut v = check(mcl, opts);
    let fact = |m: String| Finding { severity: Severity::Info, code: "fact", message: m, location: None };
    if mcl.height.len() == H_DIM * H_DIM {
        let (mut y_off, mut y_total) = (0usize, 0usize);
        for b in &mcl.blocks {
            for m in [&b.mesh1, &b.mesh2] {
                if !m.exists() || m.verts.len() % m.stride() != 0 {
                    continue;
                }
                for i in 0..m.num_verts() {
                    let p = m.vert_pos(i);
                    let (gx, gz) = ((p[0] / CELL).round(), (p[2] / CELL).round());
                    if (p[0] - gx * CELL).abs() < 0.01 && (p[2] - gz * CELL).abs() < 0.01 && gx >= 0.0 && gz >= 0.0 && (gx as usize) < H_DIM && (gz as usize) < H_DIM {
                        y_total += 1;
                        if (p[1] - mcl.hget(gx as usize, gz as usize)).abs() > 0.01 {
                            y_off += 1;
                        }
                    }
                }
            }
        }
        v.push(fact(format!("terrain mesh vertices on grid points: {}, Y differs from the stored step-layer grid: {} (stepable raise, see docs/mcl-format.md)", y_total, y_off)));
    }
    if let Some(t) = opts.tmap {
        if mcl.attr.len() == A_DIM * A_DIM && t.diff_blocked(&mcl.attr).is_empty() {
            v.push(fact("tmap blocked bit matches attr bit 0x01 on all cells".into()));
        }
    }
    if let Some(orig) = opts.original {
        if client_block_md5(orig) == client_block_md5(&mcl.to_bytes("validate.mcl")) {
            v.push(fact(format!("bytes [40,552) unchanged (xdata.enc md5 {} stays valid)", client_block_md5(orig))));
        }
    }
    v
}
