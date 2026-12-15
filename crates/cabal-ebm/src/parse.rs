//! Binary `.ebm` reader (see docs/ebm-format.md).
use crate::anim::{Clip, Track};
use crate::tex::{self, TextureRgba};
use crate::{ss, AlphaMode, Error, Layer2, Material, ModelMesh, Result};
use std::path::Path;

pub const SIG_MATERIAL: u32 = 0x4147_0201;
pub const SIG_MESH: u32 = 0x4147_0202;
pub const SIG_BONE: u32 = 0x4147_0203;
pub const SIG_ANIM: u32 = 0x4147_0204;
pub const SIG_SKIN: u32 = 0x4147_0205;

/// First version the client accepts.
pub const MIN_VERSION: u32 = 0x3ED;

#[derive(Debug, Clone, PartialEq)]
pub struct Header {
    pub sign: u8,
    pub version: u32,
    /// 1 = mesh (ST_MESH). Not checked by the client for .ebm.
    pub stuff_type: u8,
    pub styles: u32,
    pub vmin: [f32; 3],
    pub vmax: [f32; 3],
    /// Uniform scale in percent (0 or 100 = none), applied as a local transform.
    pub reserved: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawMaterial {
    pub diffuse: [f32; 4],
    pub ambient: [f32; 4],
    pub specular: [f32; 4],
    pub emissive: [f32; 4],
    pub power: f32,
    pub tex_name: String,
    /// Embedded image file (empty = none).
    pub tex_data: Vec<u8>,
    pub env0: u8,
    pub dx0: f32,
    pub dy0: f32,
    pub tex_index1: i32,
    pub env1: u8,
    pub dx1: f32,
    pub dy1: f32,
    pub operation: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bone {
    pub name: String,
    pub parent: i32,
    /// Row-major D3DXMATRIX (row vectors, translation in row 3).
    pub node_tm_inverse: [f32; 16],
    pub parent_tm: [f32; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Vertex {
    pub p: [f32; 3],
    pub n: [f32; 3],
    pub t: [f32; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skin {
    /// Per bone: (vertex indices, weights).
    pub influences: Vec<(Vec<u32>, Vec<f32>)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeshNode {
    pub name: String,
    pub node_tm_inverse: [f32; 16],
    pub parent_tm: [f32; 16],
    /// Index into bones+meshes, -1 = root.
    pub parent: i32,
    /// Raw file byte; 255 for dummy nodes without geometry.
    pub material_id: u8,
    pub vertices: Vec<Vertex>,
    pub indices: Vec<u16>,
    pub skin: Option<Skin>,
}

#[derive(Debug, Clone)]
pub struct Ebm {
    pub header: Header,
    pub raw_materials: Vec<RawMaterial>,
    pub bones: Vec<Bone>,
    pub nodes: Vec<MeshNode>,
    /// (animation name, node count) per animation block.
    pub animations: Vec<(String, u16)>,
    /// Decoded keys of the uncompressed animations (empty for 0x3EE blobs).
    pub clips: Vec<Clip>,
    /// 0x3EE stores animations as D3DX compressed blobs.
    pub compressed_anims: bool,
    /// Bytes left after the animation block (0 for a strict parse).
    pub trailing: usize,
    /// File size.
    pub len: usize,
}

pub(crate) struct R<'a> {
    pub(crate) b: &'a [u8],
    pub(crate) p: usize,
}

impl<'a> R<'a> {
    pub(crate) fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8]> {
        if self.p.checked_add(n).is_none_or(|e| e > self.b.len()) {
            return Err(Error::Truncated { offset: self.p, what });
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    pub(crate) fn u8(&mut self, w: &'static str) -> Result<u8> {
        Ok(self.take(1, w)?[0])
    }
    pub(crate) fn u16(&mut self, w: &'static str) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2, w)?.try_into().unwrap()))
    }
    pub(crate) fn u32(&mut self, w: &'static str) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4, w)?.try_into().unwrap()))
    }
    pub(crate) fn i32(&mut self, w: &'static str) -> Result<i32> {
        Ok(self.u32(w)? as i32)
    }
    pub(crate) fn f32(&mut self, w: &'static str) -> Result<f32> {
        Ok(f32::from_bits(self.u32(w)?))
    }
    pub(crate) fn f32s<const N: usize>(&mut self, w: &'static str) -> Result<[f32; N]> {
        let mut o = [0f32; N];
        for v in o.iter_mut() {
            *v = self.f32(w)?;
        }
        Ok(o)
    }
    /// u16 length + bytes (`datastr`), CP949.
    pub(crate) fn str(&mut self, w: &'static str) -> Result<String> {
        let n = self.u16(w)? as usize;
        let s = self.take(n, w)?;
        Ok(encoding_rs::EUC_KR.decode(s).0.into_owned())
    }
    fn magic(&mut self, want: u32, w: &'static str) -> Result<()> {
        let off = self.p;
        let got = self.u32(w)?;
        if got != want {
            return Err(Error::BadMagic { offset: off, what: w, got });
        }
        Ok(())
    }
}

impl Header {
    /// The 38-byte common header shared by all stuff kinds (`.ebm`, `.efx`, `.gls`, ...).
    pub fn parse(b: &[u8]) -> Result<Header> {
        let mut r = R { b, p: 0 };
        Header::read(&mut r)
    }

    pub(crate) fn read(r: &mut R) -> Result<Header> {
        Ok(Header {
            sign: r.u8("sign")?,
            version: r.u32("version")?,
            stuff_type: r.u8("stuff type")?,
            styles: r.u32("styles")?,
            vmin: r.f32s("vmin")?,
            vmax: r.f32s("vmax")?,
            reserved: r.u32("reserved")?,
        })
    }
}

impl Ebm {
    pub fn load(path: impl AsRef<Path>) -> Result<Ebm> {
        let p = path.as_ref();
        if let Some(k) = p.to_str().map(crate::StuffKind::from_path) {
            if k != crate::StuffKind::Mesh && k != crate::StuffKind::Unknown {
                return Err(Error::Unsupported(k));
            }
        }
        let b = std::fs::read(p).map_err(|e| Error::Io(format!("{}: {e}", p.display())))?;
        Ebm::parse(&b)
    }

    /// Strict: errors with `Trailing` unless the animation block ends exactly at EOF.
    pub fn parse(b: &[u8]) -> Result<Ebm> {
        let e = Ebm::parse_lenient(b)?;
        if e.trailing != 0 {
            return Err(Error::Trailing { pos: b.len() - e.trailing, len: b.len() });
        }
        Ok(e)
    }

    pub fn parse_lenient(b: &[u8]) -> Result<Ebm> {
        let mut r = R { b, p: 0 };
        let header = Header::read(&mut r)?;
        if header.version < MIN_VERSION {
            // .ebs billboards: sign 3, stuff type 0, version 0x3E8/0x3E9
            if header.sign == 3 && header.stuff_type == 0 {
                return Err(Error::Unsupported(crate::StuffKind::Billboard));
            }
            return Err(Error::UnsupportedVersion(header.version));
        }
        let ver = header.version;

        // materials
        r.magic(SIG_MATERIAL, "material")?;
        let nmat = r.u16("material count")? as usize;
        let mut raw_materials = Vec::with_capacity(nmat);
        for _ in 0..nmat {
            let diffuse = r.f32s("diffuse")?;
            let ambient = r.f32s("ambient")?;
            let specular = r.f32s("specular")?;
            let emissive = r.f32s("emissive")?;
            let power = r.f32("power")?;
            let tex_name = r.str("texture name")?;
            let tl = r.i32("texture length")?;
            let tex_data = if tl > 0 { r.take(tl as usize, "texture data")?.to_vec() } else { vec![] };
            raw_materials.push(RawMaterial {
                diffuse,
                ambient,
                specular,
                emissive,
                power,
                tex_name,
                tex_data,
                env0: r.u8("env0")?,
                dx0: r.f32("dx0")?,
                dy0: r.f32("dy0")?,
                tex_index1: r.i32("texIndex1")?,
                env1: r.u8("env1")?,
                dx1: r.f32("dx1")?,
                dy1: r.f32("dy1")?,
                operation: r.u32("operation")?,
            });
        }

        // bones
        r.magic(SIG_BONE, "bone")?;
        let nbone = r.u16("bone count")? as usize;
        let mut bones = Vec::with_capacity(nbone);
        for _ in 0..nbone {
            bones.push(Bone {
                name: r.str("bone name")?,
                parent: r.i32("bone parent")?,
                node_tm_inverse: r.f32s("bone nodeTMInv")?,
                parent_tm: r.f32s("bone parentTM")?,
            });
        }

        // meshes
        r.magic(SIG_MESH, "mesh")?;
        let nmesh = r.u16("mesh count")? as usize;
        let mut nodes = Vec::with_capacity(nmesh);
        for _ in 0..nmesh {
            let name = r.str("mesh name")?;
            let node_tm_inverse = r.f32s("mesh nodeTMInv")?;
            let parent_tm = r.f32s("mesh parentTM")?;
            let parent = r.i32("mesh parent")?;
            let material_id = r.u8("material id")?;
            let nv = r.u16("vertex count")? as usize;
            let nf = r.u16("face count")? as usize;
            if ver >= 0x3F1 {
                r.str("frame ext string")?; // empty in shipped files
            }
            let mut vertices = Vec::with_capacity(nv);
            let mut indices = Vec::new();
            let mut skin = None;
            if nv != 0 {
                for _ in 0..nv {
                    let v = r.f32s::<8>("vertex")?;
                    vertices.push(Vertex { p: [v[0], v[1], v[2]], n: [v[3], v[4], v[5]], t: [v[6], v[7]] });
                }
                let ib = r.take(nf * 6, "indices")?;
                indices = ib.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                let off = r.p;
                if let Some(&bad) = indices.iter().find(|&&i| i as usize >= nv) {
                    return Err(Error::Corrupt { offset: off, what: format!("index {bad} >= {nv} vertices in mesh '{name}'") });
                }
                // The skin block (sign + word) is only written for meshes with vertices
                // (observed in exporter output); the client reads it the same way.
                let sg = r.u32("skin sign")?;
                if sg != SIG_SKIN {
                    return Err(Error::BadMagic { offset: r.p - 4, what: "skin", got: sg });
                }
                if r.u16("skin flag")? != 0 {
                    let mut infl = Vec::with_capacity(nbone);
                    for _ in 0..nbone {
                        let n = r.i32("influence count")?;
                        if n <= 0 {
                            infl.push((vec![], vec![]));
                            continue;
                        }
                        let n = n as usize;
                        let vb = r.take(n * 4, "influence verts")?;
                        let wb = r.take(n * 4, "influence weights")?;
                        infl.push((
                            vb.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect(),
                            wb.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect(),
                        ));
                    }
                    skin = Some(Skin { influences: infl });
                }
            }
            nodes.push(MeshNode { name, node_tm_inverse, parent_tm, parent, material_id, vertices, indices, skin });
        }

        // animations
        r.magic(SIG_ANIM, "animation")?;
        let nanim = r.u16("animation count")? as usize;
        let mut animations = Vec::new();
        let mut clips = Vec::new();
        let compressed = ver == 0x3EE;
        // 0x3EE writes a trailing word (animated bone count) even with zero animations;
        // the client only reads it when the count is non-zero but shipped files have it.
        if compressed {
            r.u16("anim bone count")?;
        }
        if nanim != 0 {
            for _ in 0..nanim {
                let name = r.str("anim name")?;
                if compressed {
                    let n = r.i32("anim blob len")?;
                    r.take(n.max(0) as usize, "anim blob")?;
                    animations.push((name, 0));
                } else {
                    let nn = r.u16("anim node count")?;
                    let mut tracks = Vec::new();
                    for _ in 0..nn {
                        let tname = r.str("anim node name")?;
                        let np = r.i32("pos key count")?.max(0) as usize;
                        let pb = r.take(np.saturating_mul(16), "pos keys")?; // D3DXKEY_VECTOR3: time + xyz
                        let nr = r.i32("rot key count")?.max(0) as usize;
                        let rb = r.take(nr.saturating_mul(20), "rot keys")?; // D3DXKEY_QUATERNION: time + xyzw
                        let f = |c: &[u8]| f32::from_le_bytes(c.try_into().unwrap());
                        tracks.push(Track {
                            name: tname,
                            pos: pb.chunks_exact(16).map(|k| (f(&k[0..4]), [f(&k[4..8]), f(&k[8..12]), f(&k[12..16])])).collect(),
                            rot: rb.chunks_exact(20).map(|k| (f(&k[0..4]), [f(&k[4..8]), f(&k[8..12]), f(&k[12..16]), f(&k[16..20])])).collect(),
                        });
                    }
                    clips.push(Clip { name: name.clone(), tracks });
                    animations.push((name, nn));
                }
            }
        }
        Ok(Ebm {
            header,
            raw_materials,
            bones,
            nodes,
            animations,
            clips,
            compressed_anims: compressed && nanim != 0,
            trailing: b.len() - r.p,
            len: b.len(),
        })
    }

    /// Effective style bits: header styles plus COLORKEYED when a texture is named `*_t.ext`.
    pub fn styles(&self) -> u32 {
        let mut s = self.header.styles;
        for m in &self.raw_materials {
            if let Some(dot) = m.tex_name.rfind('.') {
                if dot >= 2 && m.tex_name.as_bytes()[dot - 1] == b't' && m.tex_name.as_bytes()[dot - 2] == b'_' {
                    s |= ss::COLORKEYED;
                }
            }
        }
        s
    }

    pub fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::from_styles(self.styles())
    }

    /// Uniform model scale from the header (`Reserved`/100), 1.0 when unset.
    pub fn scale(&self) -> f32 {
        match self.header.reserved {
            0 | 100 => 1.0,
            r => r as f32 / 100.0,
        }
    }

    /// Materials with their texture slot (`textures()` index == material index when it has data).
    pub fn materials(&self) -> Vec<Material> {
        let mode = self.alpha_mode();
        let tex_slot = self.texture_slots();
        self.raw_materials
            .iter()
            .enumerate()
            .map(|(i, m)| Material {
                diffuse: m.diffuse,
                alpha_mode: mode,
                two_sided: true,
                texture: tex_slot[i],
                env0: m.env0,
                scroll: [m.dx0, m.dy0],
                layer2: (m.tex_index1 >= 0 && (m.tex_index1 as usize) < tex_slot.len() && m.operation != 0).then(|| Layer2 {
                    texture: tex_slot[m.tex_index1 as usize],
                    operation: m.operation,
                    env_map: m.env1 != 0,
                    scroll: [m.dx1, m.dy1],
                }),
                texture_name: m.tex_name.clone(),
            })
            .collect()
    }

    fn texture_slots(&self) -> Vec<Option<usize>> {
        let mut n = 0;
        self.raw_materials
            .iter()
            .map(|m| {
                (!m.tex_data.is_empty()).then(|| {
                    n += 1;
                    n - 1
                })
            })
            .collect()
    }

    /// Decoded embedded textures; entries that fail to decode are returned as errors per slot.
    pub fn try_textures(&self) -> Vec<Result<TextureRgba>> {
        self.raw_materials.iter().filter(|m| !m.tex_data.is_empty()).map(|m| tex::decode(&m.tex_data)).collect()
    }

    /// Like `try_textures` but undecodable ones become a 1x1 magenta pixel so indices stay valid.
    pub fn textures(&self) -> Vec<TextureRgba> {
        self.try_textures()
            .into_iter()
            .map(|t| t.unwrap_or(TextureRgba { width: 1, height: 1, rgba: vec![255, 0, 255, 255] }))
            .collect()
    }

    /// Bind-pose geometry in model space. Vertices are stored already in model space
    /// (pivot already applied by the exporter), so no node transform is applied; the header scale is.
    pub fn static_meshes(&self) -> Vec<ModelMesh> {
        let sc = self.scale();
        let nmat = self.raw_materials.len();
        self.nodes
            .iter()
            .filter(|n| !n.vertices.is_empty() && !n.indices.is_empty())
            .map(|n| ModelMesh {
                name: n.name.clone(),
                positions: n.vertices.iter().map(|v| [v.p[0] * sc, v.p[1] * sc, v.p[2] * sc]).collect(),
                normals: n.vertices.iter().map(|v| v.n).collect(),
                uvs: n.vertices.iter().map(|v| v.t).collect(),
                indices: n.indices.iter().map(|&i| i as u32).collect(),
                material: ((n.material_id as usize) < nmat).then_some(n.material_id as usize),
            })
            .collect()
    }

    /// Bounds of the transformed vertices.
    pub fn computed_bounds(&self) -> Option<([f32; 3], [f32; 3])> {
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut any = false;
        for m in self.static_meshes() {
            for p in &m.positions {
                any = true;
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        any.then_some((lo, hi))
    }

    pub fn triangle_count(&self) -> usize {
        self.nodes.iter().map(|n| n.indices.len() / 3).sum()
    }
}
