//! Structural checks. Errors mean the file would not load or would corrupt; warnings are risks; infos are facts.
use crate::mcl::*;
use crate::tmap::Tmap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub severity: Severity,
    pub message: String,
}

impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self.severity {
            Severity::Error => "ERROR",
            Severity::Warning => "WARN",
            Severity::Info => "INFO",
        };
        write!(f, "{}: {}", s, self.message)
    }
}

/// `original` = bytes of the file as opened; the client block [40,552) is compared against the serialized current state.
pub fn validate(mcl: &Mcl, tmap: Option<&Tmap>, original: Option<&[u8]>) -> Vec<Issue> {
    let mut v = Vec::new();
    let mut add = |s: Severity, m: String| v.push(Issue { severity: s, message: m });
    use Severity::*;
    let sizes = [("height", mcl.height.len(), H_DIM * H_DIM), ("attr", mcl.attr.len(), A_DIM * A_DIM), ("colour maps", mcl.color_maps.len(), BLOCKS), ("terrain blocks", mcl.blocks.len(), BLOCKS), ("sound map", mcl.sound_map.len(), A_DIM * A_DIM), ("ambience map", mcl.ambience_map.len(), A_DIM * A_DIM)];
    for (n, got, want) in sizes {
        if got != want {
            add(Error, format!("{} has {} entries, expected {}", n, got, want));
        }
    }
    if mcl.terrain_count != 1 {
        add(Warning, format!("terrain count {} (client asserts 1)", mcl.terrain_count));
    }
    let nan = mcl.height.iter().filter(|h| !h.is_finite()).count();
    if nan > 0 {
        add(Error, format!("{} non-finite height values", nan));
    }
    let nt = mcl.textures.len() as i64;
    let (mut y_off, mut y_total) = (0usize, 0usize);
    for (j, b) in mcl.blocks.iter().enumerate() {
        for (name, m) in [("mesh1", &b.mesh1), ("mesh2", &b.mesh2)] {
            if !m.exists() {
                continue;
            }
            let nv = m.num_verts();
            if m.verts.len() % m.stride() != 0 || m.indices.len() != 3 * m.num_faces() {
                add(Error, format!("block {} {}: vertex/index/face counts inconsistent", j, name));
                continue;
            }
            if let Some(bad) = m.indices.iter().find(|i| **i as usize >= nv) {
                add(Error, format!("block {} {}: index {} >= {} vertices", j, name, bad, nv));
            }
            if m.face_attr.iter().any(|a| *a as i64 >= nt) {
                add(Error, format!("block {} {}: face texture id out of range (textures: {})", j, name, nt));
            }
            if m.tex_index.iter().any(|t| *t < 0 || *t as i64 >= nt) {
                add(Error, format!("block {} {}: texIdx entry out of range", j, name));
            }
            let listed: std::collections::HashSet<i32> = m.tex_index.iter().copied().collect();
            if m.face_attr.iter().any(|a| !listed.contains(&(*a as i32))) {
                add(Warning, format!("block {} {}: faces use textures missing from texIdx", j, name));
            }
            for i in 0..nv {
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
    add(if y_off > 0 { Info } else { Info }, format!("terrain mesh vertices on grid points: {}, Y differs from the height grid: {} (some exist in the original files)", y_total, y_off));
    for (what, list) in [("entity", &mcl.entities), ("stepable", &mcl.stepables)] {
        let bad = list.iter().filter(|e| e.stuff < 0 || e.stuff as usize >= mcl.stuffs.len()).count();
        if bad > 0 {
            add(Error, format!("{} {}(s) reference a stuff index outside the table ({} entries)", bad, what, mcl.stuffs.len()));
        }
        let off = list.iter().filter(|e| !e.pos.iter().all(|p| p.is_finite())).count();
        if off > 0 {
            add(Error, format!("{} {}(s) have non-finite positions", off, what));
        }
    }
    let bad = mcl.npcs.iter().filter(|n| n.stuff >= mcl.stuffs.len() as i32).count();
    if bad > 0 {
        add(Error, format!("{} NPC(s) reference a stuff index outside the table", bad));
    }
    let outside = mcl.entities.iter().filter(|e| Mcl::block_of_pos(e.pos[0], e.pos[2]).is_none()).count();
    if outside > 0 {
        add(Warning, format!("{} entities lie outside the 256x256-cell map", outside));
    }
    let bad_cm = mcl.color_maps.iter().filter(|c| c.len() != 32896).count();
    if bad_cm > 0 {
        add(Warning, format!("{} colour maps are not 256x256 DXT1 (32896 B)", bad_cm));
    }
    if let Some(t) = tmap {
        let d = t.diff_blocked(&mcl.attr);
        if d.is_empty() {
            add(Info, "tmap blocked bit matches attr bit 0x01 on all cells".into());
        } else {
            add(Warning, format!("tmap and attr disagree on {} cells (first: cx {} cz {}); export a synced tmap", d.len(), d[0].0, d[0].1));
        }
    }
    if let Some(orig) = original {
        let now = mcl.to_bytes("validate.mcl");
        if client_block_md5(orig) != client_block_md5(&now) {
            add(Warning, "bytes [40,552) changed against the original: regenerate the checksum of this block that the client verifies (xdata.enc), or the client rejects the map".into());
        } else {
            add(Info, format!("bytes [40,552) unchanged (xdata.enc md5 {} stays valid)", client_block_md5(orig)));
        }
    }
    v
}
