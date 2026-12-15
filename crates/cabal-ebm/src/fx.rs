//! Effect and glass stuff kinds (`.efx`, `.eps`, `.els`, `.egs`, `.efk`, `.mfx`, `.gls`): only what a static,
//! translucent stand-in needs. The animated parameters (keys, emitters) are not decoded; see docs/ebm-format.md.
use crate::parse::{Header, R};
use crate::tex::{self, TextureRgba};
use crate::{AlphaMode, Error, Result, StuffKind};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Fx {
    pub kind: StuffKind,
    pub header: Header,
    /// Referenced `.ebm` / `.ebs` / ... files, relative to the Data folder, main one first.
    pub refs: Vec<String>,
    /// Embedded texture of particles (`.eps`) and light maps (`.els`).
    pub texture: Option<TextureRgba>,
    /// Glass plate size (x, z).
    pub glass_size: Option<[f32; 2]>,
}

const EXTS: [&str; 8] = [".ebm", ".ebs", ".ebd", ".eps", ".els", ".efx", ".egs", ".mfx"];

/// True for the kinds this module reads.
pub fn is_effect_kind(k: StuffKind) -> bool {
    matches!(k, StuffKind::Fx | StuffKind::Particle | StuffKind::Lightmap | StuffKind::Group | StuffKind::Flock | StuffKind::MeshFx | StuffKind::Glass)
}

/// Length-prefixed ASCII strings that end in a known file extension, in file order. The group and flock
/// files carry their member list in structs this crate does not decode, so those are found by scanning.
pub fn scan_paths(b: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 2 < b.len() {
        let n = u16::from_le_bytes([b[i], b[i + 1]]) as usize;
        if (5..=240).contains(&n) && i + 2 + n <= b.len() {
            let s = &b[i + 2..i + 2 + n];
            if s.iter().all(|c| (0x20..0x7f).contains(c)) {
                let t = String::from_utf8_lossy(s).into_owned();
                let l = t.to_ascii_lowercase();
                if EXTS.iter().any(|e| l.ends_with(e)) {
                    out.push(t);
                    i += 2 + n;
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

impl Fx {
    pub fn load(path: impl AsRef<Path>) -> Result<Fx> {
        let p = path.as_ref();
        let b = std::fs::read(p).map_err(|e| Error::Io(format!("{}: {e}", p.display())))?;
        Fx::parse(crate::StuffKind::from_path(&p.to_string_lossy()), &b)
    }

    pub fn parse(kind: StuffKind, b: &[u8]) -> Result<Fx> {
        if !is_effect_kind(kind) {
            return Err(Error::Unsupported(kind));
        }
        let mut r = R { b, p: 0 };
        let header = Header::read(&mut r)?;
        let mut fx = Fx { kind, header, refs: Vec::new(), texture: None, glass_size: None };
        match kind {
            StuffKind::Glass => fx.glass_size = Some([r.f32("glass width")?, r.f32("glass depth")?]),
            StuffKind::Particle | StuffKind::Lightmap => {
                r.str("texture name")?;
                let n = r.i32("texture length")?;
                if n > 0 {
                    fx.texture = Some(tex::decode(r.take(n as usize, "texture data")?)?);
                }
            }
            StuffKind::Fx => {
                // f32 | datastr (empty for map objects) | 12 B | u16 key count | datastr main file | key structs (not decoded)
                r.f32("fx time")?;
                r.str("fx base")?;
                r.take(12, "fx params")?;
                r.u16("fx key count")?;
                let main = r.str("fx file")?;
                if !main.is_empty() {
                    fx.refs.push(main);
                }
            }
            StuffKind::MeshFx => {
                let m = r.str("mfx mesh")?;
                if !m.is_empty() {
                    fx.refs.push(m);
                }
            }
            _ => fx.refs = scan_paths(&b[r.p..]),
        }
        Ok(fx)
    }

    /// Blend mode of the header styles (`Opaque` when no blend bit is set).
    pub fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::from_styles(self.header.styles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(styles: u32) -> Vec<u8> {
        let mut b = vec![3u8];
        b.extend_from_slice(&0x3EBu32.to_le_bytes());
        b.push(6);
        b.extend_from_slice(&styles.to_le_bytes());
        for v in [-50.0f32, 0.0, -50.0, 50.0, 100.0, 50.0] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.extend_from_slice(&0u32.to_le_bytes());
        b
    }

    fn st(b: &mut Vec<u8>, t: &str) {
        b.extend_from_slice(&(t.len() as u16).to_le_bytes());
        b.extend_from_slice(t.as_bytes());
    }

    #[test]
    fn glass_has_a_size() {
        let mut b = header(2);
        b.extend_from_slice(&1000.0f32.to_le_bytes());
        b.extend_from_slice(&800.0f32.to_le_bytes());
        b.extend_from_slice(&[0, 0, 0, 0x2a]);
        let f = Fx::parse(StuffKind::Glass, &b).unwrap();
        assert_eq!(f.glass_size, Some([1000.0, 800.0]));
        assert_eq!(f.alpha_mode(), AlphaMode::Blend);
        assert!(matches!(Fx::parse(StuffKind::Glass, &b[..44]), Err(Error::Truncated { .. })));
    }

    #[test]
    fn fx_main_file_and_blend_mode() {
        let mut b = header(0x10CC);
        b.extend_from_slice(&2.0f32.to_le_bytes());
        st(&mut b, "");
        b.extend_from_slice(&[0u8; 12]);
        b.extend_from_slice(&7u16.to_le_bytes());
        st(&mut b, "object\\object\\object_fx\\x\\flame.ebm");
        b.extend_from_slice(&[0u8; 40]);
        let f = Fx::parse(StuffKind::Fx, &b).unwrap();
        assert_eq!(f.refs, vec!["object\\object\\object_fx\\x\\flame.ebm".to_string()]);
        assert_eq!(f.alpha_mode(), AlphaMode::Additive);
        for cut in 0..60 {
            let _ = Fx::parse(StuffKind::Fx, &b[..cut]); // never panics
        }
    }

    #[test]
    fn particle_texture_is_decoded() {
        let mut b = header(0x2F6);
        st(&mut b, "fire.dds");
        let t = cabal_map::testdata::dds_dxt1(16, 16, [250, 120, 20]);
        b.extend_from_slice(&(t.len() as i32).to_le_bytes());
        b.extend_from_slice(&t);
        let f = Fx::parse(StuffKind::Particle, &b).unwrap();
        assert_eq!(f.texture.as_ref().map(|t| (t.width, t.height)), Some((16, 16)));
        assert_eq!(f.alpha_mode(), AlphaMode::Additive);
    }

    #[test]
    fn group_members_are_found_by_scanning() {
        let mut b = header(0);
        b.extend_from_slice(&[9, 9, 9, 9]);
        st(&mut b, "root");
        b.extend_from_slice(&[0u8; 20]);
        st(&mut b, "fx\\src\\ebs\\blur.ebs");
        b.extend_from_slice(&[1, 2, 3]);
        st(&mut b, "fx\\src\\ebd\\band.ebd");
        let f = Fx::parse(StuffKind::Group, &b).unwrap();
        assert_eq!(f.refs, vec!["fx\\src\\ebs\\blur.ebs".to_string(), "fx\\src\\ebd\\band.ebd".to_string()]);
        assert!(Fx::parse(StuffKind::Mesh, &b).is_err());
    }
}
