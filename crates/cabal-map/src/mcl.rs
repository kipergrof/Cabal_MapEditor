//! Lossless `.mcl` model. Layout: see docs/mcl-format.md.
//! Grids are x-major: `height[x*257+z]`, `attr[cx*256+cz]`. All little-endian.
use crate::{Error, Result};
use std::path::Path;

pub const V_KOR: u32 = 0x3ED;
pub const V_ENV_EX: u32 = 0x3EE; // + u32 after MapStyle
pub const V_ENTITY_EX: u32 = 0x3EF; // + u8 per entity
pub const H_DIM: usize = 257;
pub const A_DIM: usize = 256;
pub const BLOCKS: usize = 64;
pub const BLOCK_CELLS: usize = 32;
pub const CELL: f32 = 100.0;
pub const LIGHT_SIZE: usize = 104; // sizeof(D3DLIGHT9)
pub const VERT_PCT: usize = 24; // xyz, diffuse, uv
pub const VERT_PT: usize = 20; // xyz, uv
/// Longest tail accepted after the water block; more means the file was misread.
pub const MAX_TRAILING: usize = 16;
pub const ATTR_BLOCKED: u32 = 0x01; // CELL_MOVEDSABLE

#[derive(Clone, Debug, PartialEq)]
pub struct Header {
    pub version: u32,
    /// Editor-written field at +4; the client reads and discards it.
    pub md5: u32,
    pub map_style: i32,
    pub env_flag: Option<u32>,
    pub reflect_level: f32,
    pub light: [u8; LIGHT_SIZE],
    pub fog_start: f32,
    pub fog_end: f32,
    pub fog_color: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EnvObject {
    pub name: Vec<u8>,
    pub min_time: f32,
    pub max_time: f32,
    pub frequency: i32,
    pub auto_intensity: u32,
}

/// One terrain mesh layer. Vertex positions are world-absolute; Y of grid vertices equals the height grid.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Mesh {
    /// Raw `exists` dword (kept verbatim for exact round-trip).
    pub exists_raw: u32,
    /// PCT (24 B stride) when true, PT (20 B) otherwise.
    pub pct: bool,
    pub verts: Vec<u8>,
    pub indices: Vec<u16>,
    pub face_attr: Vec<u32>,
    pub tex_index: Vec<i32>,
}

impl Mesh {
    pub fn exists(&self) -> bool {
        self.exists_raw != 0
    }
    pub fn stride(&self) -> usize {
        if self.pct { VERT_PCT } else { VERT_PT }
    }
    pub fn num_verts(&self) -> usize {
        self.verts.len() / self.stride()
    }
    pub fn num_faces(&self) -> usize {
        self.face_attr.len()
    }
    pub fn vert_pos(&self, i: usize) -> [f32; 3] {
        let o = i * self.stride();
        [f32_at(&self.verts, o), f32_at(&self.verts, o + 4), f32_at(&self.verts, o + 8)]
    }
    pub fn set_vert_y(&mut self, i: usize, y: f32) {
        let o = i * self.stride() + 4;
        self.verts[o..o + 4].copy_from_slice(&y.to_le_bytes());
    }
    /// Cell (cx, cz) of a face from its centroid, as the client's grid sees it.
    pub fn face_cell(&self, f: usize) -> (i32, i32) {
        let (mut sx, mut sz) = (0.0f32, 0.0f32);
        for k in 0..3 {
            let p = self.vert_pos(self.indices[f * 3 + k] as usize);
            sx += p[0];
            sz += p[2];
        }
        ((sx / 3.0 / CELL).floor() as i32, (sz / 3.0 / CELL).floor() as i32)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerrainBlock {
    pub vmin: [f32; 3],
    pub vmax: [f32; 3],
    /// PCT layer (sparse detail).
    pub mesh1: Mesh,
    /// PT layer (base, covers all cells).
    pub mesh2: Mesh,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Stuff {
    /// CP949 path relative to `Data\Object\`, e.g. `Object\boss\x.EBM` (file `Data\Object\Object\boss\x.EBM`).
    pub name: Vec<u8>,
    pub vmin: [f32; 3],
    pub vmax: [f32; 3],
}

/// Entity / stepable instance. `flag` exists only for version >= 0x3EF entities (always 0 in data).
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub pos: [f32; 3],
    /// Quaternion x, y, z, w.
    pub rot: [f32; 4],
    pub scale: [f32; 3],
    pub stuff: i32,
    pub flag: Option<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Npc {
    pub name: Vec<u8>,
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 3],
    pub stuff: i32,
    pub npc_type: u32,
    pub tag: i32,
    pub npc_id: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Warp {
    /// RECT left, top, right, bottom.
    pub rect: [i32; 4],
    /// Low 16 bits target world, high 16 warp index.
    pub target: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Section {
    pub name: &'static str,
    pub offset: usize,
    pub size: usize,
    pub count: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct Mcl {
    pub header: Header,
    pub env_objects: Vec<EnvObject>,
    /// DDS blobs (empty = NULL texture).
    pub textures: Vec<Vec<u8>>,
    pub terrain_count: i32,
    pub index_x: i32,
    pub index_z: i32,
    pub height: Vec<f32>,
    pub attr: Vec<u32>,
    /// 64 DDS blobs, index bx*8+bz.
    pub color_maps: Vec<Vec<u8>>,
    pub blocks: Vec<TerrainBlock>,
    pub stuffs: Vec<Stuff>,
    pub npcs: Vec<Npc>,
    pub stepables: Vec<Placed>,
    pub warps: Vec<Warp>,
    pub entities: Vec<Placed>,
    pub mobs: Vec<i32>,
    pub sound_map: Vec<u8>,
    pub ambience_map: Vec<u8>,
    pub ambience_sets: Vec<Vec<(Vec<u8>, f32)>>,
    pub water: (u32, u32, f32, f32),
    /// Bytes after the water block (reported by a user, origin unknown); kept verbatim, the 2011 client never reads them.
    pub trailing: Vec<u8>,
    pub sections: Vec<Section>,
    /// MD5 of the loaded file; unchanged re-serialization keeps the header md5 field as is.
    pub loaded_digest: Option<[u8; 16]>,
}

pub fn f32_at(b: &[u8], o: usize) -> f32 {
    f32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> R<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if self.p.checked_add(n).map_or(true, |e| e > self.b.len()) {
            return Err(Error::new(format!("read past end at 0x{:x} (+{})", self.p, n)));
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn i32(&mut self) -> Result<i32> {
        Ok(self.u32()? as i32)
    }
    fn f32(&mut self) -> Result<f32> {
        Ok(f32::from_bits(self.u32()?))
    }
    fn f3(&mut self) -> Result<[f32; 3]> {
        Ok([self.f32()?, self.f32()?, self.f32()?])
    }
    fn f4(&mut self) -> Result<[f32; 4]> {
        Ok([self.f32()?, self.f32()?, self.f32()?, self.f32()?])
    }
    fn s(&mut self) -> Result<Vec<u8>> {
        let n = self.u16()? as usize;
        Ok(self.take(n)?.to_vec())
    }
    /// Signed element count, bounded by the bytes left (guards corrupt files).
    fn count(&mut self, min_elem: usize) -> Result<usize> {
        let n = self.i32()?;
        if n < 0 || (n as usize).saturating_mul(min_elem) > self.b.len() - self.p {
            return Err(Error::new(format!("bad count {} at 0x{:x}", n, self.p - 4)));
        }
        Ok(n as usize)
    }
    fn f32s(&mut self, n: usize) -> Result<Vec<f32>> {
        Ok(self.take(4 * n)?.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect())
    }
    fn u32s(&mut self, n: usize) -> Result<Vec<u32>> {
        Ok(self.take(4 * n)?.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect())
    }
}

fn read_mesh(r: &mut R, pct: bool) -> Result<Mesh> {
    let mut m = Mesh { exists_raw: r.u32()?, pct, ..Default::default() };
    if m.exists_raw != 0 {
        let faces = r.i32()?;
        let verts = r.i32()?;
        if faces < 0 || verts < 0 {
            return Err(Error::new("negative mesh counts"));
        }
        m.verts = r.take(m.stride() * verts as usize)?.to_vec();
        m.indices = r.take(6 * faces as usize)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        m.face_attr = r.u32s(faces as usize)?;
        let n = r.count(4)?;
        m.tex_index = r.u32s(n)?.into_iter().map(|v| v as i32).collect();
    }
    Ok(m)
}

impl Mcl {
    pub fn load(path: impl AsRef<Path>) -> Result<Mcl> {
        let p = path.as_ref();
        let b = std::fs::read(p).map_err(|e| Error::new(format!("{}: {}", p.display(), e)))?;
        Mcl::parse(&b)
    }

    pub fn parse(b: &[u8]) -> Result<Mcl> {
        let mut r = R { b, p: 0 };
        let mut sections = Vec::new();
        let mut mark = |name: &'static str, start: usize, end: usize, count: Option<usize>| {
            sections.push(Section { name, offset: start, size: end - start, count });
        };
        let version = r.u32()?;
        if !(V_KOR..=V_ENTITY_EX).contains(&version) {
            return Err(Error::new(format!("unsupported version 0x{:x}", version)));
        }
        let md5 = r.u32()?;
        let map_style = r.i32()?;
        let env_flag = if version >= V_ENV_EX { Some(r.u32()?) } else { None };
        let reflect_level = r.f32()?;
        let light: [u8; LIGHT_SIZE] = r.take(LIGHT_SIZE)?.try_into().unwrap();
        let header = Header {
            version,
            md5,
            map_style,
            env_flag,
            reflect_level,
            light,
            fog_start: r.f32()?,
            fog_end: r.f32()?,
            fog_color: r.u32()?,
        };
        mark("header", 0, r.p, None);

        let s = r.p;
        let n = r.count(18)?;
        let mut env_objects = Vec::with_capacity(n);
        for _ in 0..n {
            env_objects.push(EnvObject { name: r.s()?, min_time: r.f32()?, max_time: r.f32()?, frequency: r.i32()?, auto_intensity: r.u32()? });
        }
        mark("env_objects", s, r.p, Some(n));

        let s = r.p;
        let n = r.count(4)?;
        let mut textures = Vec::with_capacity(n);
        for _ in 0..n {
            let sz = r.count(1)?;
            textures.push(r.take(sz)?.to_vec());
        }
        mark("textures", s, r.p, Some(n));

        let s = r.p;
        let terrain_count = r.i32()?;
        let index_x = r.i32()?;
        let index_z = r.i32()?;
        let height = r.f32s(H_DIM * H_DIM)?;
        mark("height_257x257", s, r.p, None);
        let s = r.p;
        let attr = r.u32s(A_DIM * A_DIM)?;
        mark("attr_256x256", s, r.p, None);

        let s = r.p;
        let mut color_maps = Vec::with_capacity(BLOCKS);
        for _ in 0..BLOCKS {
            let sz = r.count(1)?;
            color_maps.push(r.take(sz)?.to_vec());
        }
        mark("color_maps_64", s, r.p, Some(BLOCKS));

        let s = r.p;
        let mut blocks = Vec::with_capacity(BLOCKS);
        for _ in 0..BLOCKS {
            let vmin = r.f3()?;
            let vmax = r.f3()?;
            let mesh1 = read_mesh(&mut r, true)?;
            let mesh2 = read_mesh(&mut r, false)?;
            blocks.push(TerrainBlock { vmin, vmax, mesh1, mesh2 });
        }
        mark("terrain_meshes_64", s, r.p, Some(BLOCKS));

        let s = r.p;
        let n = r.count(26)?;
        let mut stuffs = Vec::with_capacity(n);
        for _ in 0..n {
            stuffs.push(Stuff { name: r.s()?, vmin: r.f3()?, vmax: r.f3()? });
        }
        mark("stuffs", s, r.p, Some(n));

        let s = r.p;
        let n = r.count(48)?;
        let mut npcs = Vec::with_capacity(n);
        for _ in 0..n {
            npcs.push(Npc {
                name: r.s()?,
                pos: r.f3()?,
                rot: r.f4()?,
                scale: r.f3()?,
                stuff: r.i32()?,
                npc_type: r.u32()?,
                tag: r.i32()?,
                npc_id: r.i32()?,
            });
        }
        mark("npcs", s, r.p, Some(n));

        let s = r.p;
        let n = r.count(44)?;
        let mut stepables = Vec::with_capacity(n);
        for _ in 0..n {
            stepables.push(Placed { pos: r.f3()?, rot: r.f4()?, scale: r.f3()?, stuff: r.i32()?, flag: None });
        }
        mark("stepables", s, r.p, Some(n));

        let s = r.p;
        let n = r.count(20)?;
        let mut warps = Vec::with_capacity(n);
        for _ in 0..n {
            warps.push(Warp { rect: [r.i32()?, r.i32()?, r.i32()?, r.i32()?], target: r.i32()? });
        }
        mark("warps", s, r.p, Some(n));

        let s = r.p;
        let ex = version >= V_ENTITY_EX;
        let n = r.count(44)?;
        let mut entities = Vec::with_capacity(n);
        for _ in 0..n {
            let (pos, rot, scale, stuff) = (r.f3()?, r.f4()?, r.f3()?, r.i32()?);
            let flag = if ex { Some(r.u8()?) } else { None };
            entities.push(Placed { pos, rot, scale, stuff, flag });
        }
        mark("entities", s, r.p, Some(n));

        let s = r.p;
        let n = r.count(4)?;
        let mobs = r.u32s(n)?.into_iter().map(|v| v as i32).collect();
        mark("mobs", s, r.p, Some(n));

        let s = r.p;
        let sound_map = r.take(A_DIM * A_DIM)?.to_vec();
        mark("sound_map", s, r.p, None);
        let s = r.p;
        let ambience_map = r.take(A_DIM * A_DIM)?.to_vec();
        mark("ambience_map", s, r.p, None);

        let s = r.p;
        let n = r.count(4)?;
        let mut ambience_sets = Vec::with_capacity(n);
        for _ in 0..n {
            let m = r.count(6)?;
            let mut set = Vec::with_capacity(m);
            for _ in 0..m {
                set.push((r.s()?, r.f32()?));
            }
            ambience_sets.push(set);
        }
        mark("ambience_sets", s, r.p, Some(n));

        let s = r.p;
        let water = (r.u32()?, r.u32()?, r.f32()?, r.f32()?);
        mark("water", s, r.p, None);
        let s = r.p;
        let trailing = b[s..].to_vec();
        if trailing.len() > MAX_TRAILING {
            return Err(Error::new(format!("{} trailing bytes after water block", trailing.len())));
        }
        if !trailing.is_empty() {
            mark("trailing", s, b.len(), None);
        }
        Ok(Mcl {
            header,
            env_objects,
            textures,
            terrain_count,
            index_x,
            index_z,
            height,
            attr,
            color_maps,
            blocks,
            stuffs,
            npcs,
            stepables,
            warps,
            entities,
            mobs,
            sound_map,
            ambience_map,
            ambience_sets,
            water,
            trailing,
            sections,
            loaded_digest: Some(md5::compute(b).0),
        })
    }

    /// Plain serialization; the header md5 field is written as stored.
    pub fn serialize(&self) -> Vec<u8> {
        let mut o: Vec<u8> = Vec::with_capacity(8 << 20);
        let h = &self.header;
        o.extend(h.version.to_le_bytes());
        o.extend(h.md5.to_le_bytes());
        o.extend(h.map_style.to_le_bytes());
        if h.version >= V_ENV_EX {
            o.extend(h.env_flag.unwrap_or(0).to_le_bytes());
        }
        o.extend(h.reflect_level.to_le_bytes());
        o.extend(h.light);
        o.extend(h.fog_start.to_le_bytes());
        o.extend(h.fog_end.to_le_bytes());
        o.extend(h.fog_color.to_le_bytes());
        w_i32(&mut o, self.env_objects.len() as i32);
        for e in &self.env_objects {
            w_str(&mut o, &e.name);
            o.extend(e.min_time.to_le_bytes());
            o.extend(e.max_time.to_le_bytes());
            w_i32(&mut o, e.frequency);
            o.extend(e.auto_intensity.to_le_bytes());
        }
        w_i32(&mut o, self.textures.len() as i32);
        for t in &self.textures {
            w_i32(&mut o, t.len() as i32);
            o.extend(t);
        }
        w_i32(&mut o, self.terrain_count);
        w_i32(&mut o, self.index_x);
        w_i32(&mut o, self.index_z);
        for v in &self.height {
            o.extend(v.to_le_bytes());
        }
        for v in &self.attr {
            o.extend(v.to_le_bytes());
        }
        for c in &self.color_maps {
            w_i32(&mut o, c.len() as i32);
            o.extend(c);
        }
        for b in &self.blocks {
            for v in b.vmin.iter().chain(b.vmax.iter()) {
                o.extend(v.to_le_bytes());
            }
            w_mesh(&mut o, &b.mesh1);
            w_mesh(&mut o, &b.mesh2);
        }
        w_i32(&mut o, self.stuffs.len() as i32);
        for s in &self.stuffs {
            w_str(&mut o, &s.name);
            w_f(&mut o, &s.vmin);
            w_f(&mut o, &s.vmax);
        }
        w_i32(&mut o, self.npcs.len() as i32);
        for n in &self.npcs {
            w_str(&mut o, &n.name);
            w_f(&mut o, &n.pos);
            w_f(&mut o, &n.rot);
            w_f(&mut o, &n.scale);
            w_i32(&mut o, n.stuff);
            o.extend(n.npc_type.to_le_bytes());
            w_i32(&mut o, n.tag);
            w_i32(&mut o, n.npc_id);
        }
        w_i32(&mut o, self.stepables.len() as i32);
        for e in &self.stepables {
            w_placed(&mut o, e, false);
        }
        w_i32(&mut o, self.warps.len() as i32);
        for w in &self.warps {
            for v in w.rect {
                w_i32(&mut o, v);
            }
            w_i32(&mut o, w.target);
        }
        w_i32(&mut o, self.entities.len() as i32);
        let ex = h.version >= V_ENTITY_EX;
        for e in &self.entities {
            w_placed(&mut o, e, ex);
        }
        w_i32(&mut o, self.mobs.len() as i32);
        for m in &self.mobs {
            w_i32(&mut o, *m);
        }
        o.extend(&self.sound_map);
        o.extend(&self.ambience_map);
        w_i32(&mut o, self.ambience_sets.len() as i32);
        for set in &self.ambience_sets {
            w_i32(&mut o, set.len() as i32);
            for (name, ratio) in set {
                w_str(&mut o, name);
                o.extend(ratio.to_le_bytes());
            }
        }
        o.extend(self.water.0.to_le_bytes());
        o.extend(self.water.1.to_le_bytes());
        o.extend(self.water.2.to_le_bytes());
        o.extend(self.water.3.to_le_bytes());
        o.extend(&self.trailing);
        o
    }

    /// File bytes to write: identical to the source when nothing changed, otherwise with the header md5
    /// field recomputed for `file_name` (the editor formula; the client does not check it).
    pub fn to_bytes(&self, file_name: &str) -> Vec<u8> {
        let mut data = self.serialize();
        if self.loaded_digest == Some(md5::compute(&data).0) {
            return data;
        }
        let f = md5_field(&data, file_name);
        data[4..8].copy_from_slice(&f.to_le_bytes());
        data
    }

    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let p = path.as_ref();
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        std::fs::write(p, self.to_bytes(&name)).map_err(|e| Error::new(format!("{}: {}", p.display(), e)))
    }

    pub fn hget(&self, x: usize, z: usize) -> f32 {
        self.height[x * H_DIM + z]
    }
    pub fn aget(&self, cx: usize, cz: usize) -> u32 {
        self.attr[cx * A_DIM + cz]
    }
    pub fn stuff_name(&self, i: i32) -> String {
        match usize::try_from(i).ok().and_then(|i| self.stuffs.get(i)) {
            Some(s) => decode_cp949(&s.name),
            None => format!("<stuff {}>", i),
        }
    }
    /// Block index (bx*8+bz) of a world position, if inside the map.
    pub fn block_of_pos(x: f32, z: f32) -> Option<usize> {
        let w = CELL * BLOCK_CELLS as f32;
        if !(x >= 0.0 && z >= 0.0 && x < w * 8.0 && z < w * 8.0) {
            return None;
        }
        Some((x / w) as usize * 8 + (z / w) as usize)
    }
}

fn w_i32(o: &mut Vec<u8>, v: i32) {
    o.extend(v.to_le_bytes());
}
fn w_f(o: &mut Vec<u8>, v: &[f32]) {
    for x in v {
        o.extend(x.to_le_bytes());
    }
}
fn w_str(o: &mut Vec<u8>, s: &[u8]) {
    o.extend((s.len() as u16).to_le_bytes());
    o.extend(s);
}
fn w_placed(o: &mut Vec<u8>, e: &Placed, ex: bool) {
    w_f(o, &e.pos);
    w_f(o, &e.rot);
    w_f(o, &e.scale);
    w_i32(o, e.stuff);
    if ex {
        o.push(e.flag.unwrap_or(0));
    }
}
fn w_mesh(o: &mut Vec<u8>, m: &Mesh) {
    o.extend(m.exists_raw.to_le_bytes());
    if m.exists_raw != 0 {
        w_i32(o, m.num_faces() as i32);
        w_i32(o, m.num_verts() as i32);
        o.extend(&m.verts);
        for i in &m.indices {
            o.extend(i.to_le_bytes());
        }
        for a in &m.face_attr {
            o.extend(a.to_le_bytes());
        }
        w_i32(o, m.tex_index.len() as i32);
        for t in &m.tex_index {
            w_i32(o, *t);
        }
    }
}

/// Original editor's formula: xor of the md5 words of the file (field zeroed) and of the lowercase file name.
pub fn md5_field(data: &[u8], file_name: &str) -> u32 {
    let mut z = data.to_vec();
    z[4..8].fill(0);
    let words = |d: [u8; 16]| d.chunks_exact(4).fold(0u32, |a, c| a ^ u32::from_le_bytes(c.try_into().unwrap()));
    words(md5::compute(&z).0) ^ words(md5::compute(file_name.to_lowercase().as_bytes()).0)
}

/// What the client verifies against xdata.enc: md5 of file bytes [40, 552).
pub fn client_block_md5(data: &[u8]) -> String {
    let end = data.len().min(552);
    format!("{:x}", md5::compute(&data[40.min(end)..end]))
}

pub fn decode_cp949(b: &[u8]) -> String {
    encoding_rs::EUC_KR.decode_without_bom_handling(b).0.into_owned()
}

pub fn encode_cp949(s: &str) -> Vec<u8> {
    encoding_rs::EUC_KR.encode(s).0.into_owned()
}
