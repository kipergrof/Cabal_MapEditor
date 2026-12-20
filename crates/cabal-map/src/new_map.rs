//! `Mcl::new_empty`: a valid, empty, flat map. What each field is set to and why: docs/mcl-format.md ("New maps").
use crate::dxt::{self, DDS_HEADER};
use crate::mcl::*;
use crate::terrain_mesh::{build_blocks, TerrainLayers};
use crate::texture_src::{dds_header, default_ground, TextureSource};
use crate::{Error, Result};

/// DXT1 colour of one pixel that the client's texture stage leaves unchanged (RGB565 0x8410 = (131,129,131) decoded).
/// The colour map is multiplied with the texture and scaled x2, so the neutral value is half-range, not white.
pub const NEUTRAL_565: u16 = 0x8410;

/// Settings borrowed from another map.
pub struct Donor<'a> {
    pub map: &'a Mcl,
    /// Texture ids of the donor to take (in this order, after the NULL entry); `None` = its whole table unchanged.
    pub textures: Option<Vec<usize>>,
    /// Also take light, fog, reflect level, map style and water settings.
    pub environment: bool,
}

pub struct NewMapOptions<'a> {
    /// 0x3ED, 0x3EE or 0x3EF.
    pub version: u32,
    /// Terrain height of the whole map.
    pub height: f32,
    /// Block the outermost cell ring.
    pub border: bool,
    /// Caller textures, appended after the donor's. With neither these nor a donor a procedural ground is used.
    pub textures: Vec<TextureSource>,
    /// Edge length of converted image textures (power of two, 16..=512); `None` = from the image.
    pub texture_size: Option<usize>,
    pub donor: Option<Donor<'a>>,
    /// Texture id of the base layer; `None` = the first non-empty texture.
    pub base_texture: Option<usize>,
}

impl Default for NewMapOptions<'_> {
    fn default() -> Self {
        NewMapOptions { version: V_ENTITY_EX, height: 0.0, border: false, textures: Vec::new(), texture_size: None, donor: None, base_texture: None }
    }
}

/// 256x256 DXT1 colour map (no mips) filled with the neutral colour.
pub fn neutral_color_map() -> Vec<u8> {
    let mut d = dds_header(256, 256, 1);
    for _ in 0..64 * 64 {
        d.extend(NEUTRAL_565.to_le_bytes());
        d.extend(NEUTRAL_565.to_le_bytes());
        d.extend([0u8; 4]);
    }
    d
}

fn default_light() -> [u8; LIGHT_SIZE] {
    // D3DLIGHT9: type, diffuse, specular, ambient, position, direction, range, falloff, attenuation x3, theta, phi
    let f: [f32; 26] = [
        f32::from_bits(3), // D3DLIGHT_DIRECTIONAL
        1.0, 1.0, 1.0, 1.0, // diffuse
        1.0, 1.0, 1.0, 1.0, // specular
        1.0, 1.0, 1.0, 1.0, // ambient
        0.0, 0.0, 0.0, // position (unused for a directional light)
        0.410_781_2, -0.911_734, 0.0, // direction
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
    ];
    let mut o = [0u8; LIGHT_SIZE];
    for (i, v) in f.iter().enumerate() {
        o[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    o
}

impl Mcl {
    pub fn new_empty(o: &NewMapOptions) -> Result<Mcl> {
        if !(V_KOR..=V_ENTITY_EX).contains(&o.version) {
            return Err(Error::new(format!("unsupported version 0x{:x} (0x3ED..0x3EF)", o.version)));
        }
        if !o.height.is_finite() {
            return Err(Error::new("height must be a finite number"));
        }
        let mut textures: Vec<Vec<u8>> = match &o.donor {
            Some(d) => match &d.textures {
                None => d.map.textures.clone(),
                Some(ids) => {
                    let mut t = vec![Vec::new()];
                    for &i in ids {
                        t.push(d.map.textures.get(i).filter(|b| !b.is_empty()).ok_or_else(|| Error::new(format!("donor has no texture {i}")))?.clone());
                    }
                    t
                }
            },
            None => vec![Vec::new()],
        };
        for s in &o.textures {
            textures.push(s.to_dds(o.texture_size)?);
        }
        if textures.iter().all(|t| t.is_empty()) {
            textures.push(default_ground());
        }
        let base = match o.base_texture {
            Some(b) => b,
            None => textures.iter().position(|t| !t.is_empty()).unwrap(),
        };
        if textures.get(base).map_or(true, |t| t.is_empty()) {
            return Err(Error::new(format!("base texture {base} does not exist or is a NULL texture")));
        }
        if base > 255 || textures.len() > 255 {
            return Err(Error::new("at most 255 textures"));
        }
        if !matches!(dxt::dds_info(&textures[base]), Some((_, _, cc)) if &cc == b"DXT1") {
            return Err(Error::new(format!("base texture {base} is not a DXT1 DDS")));
        }

        let env = o.donor.as_ref().filter(|d| d.environment).map(|d| &d.map.header);
        let header = Header {
            version: o.version,
            md5: 0,
            map_style: env.map_or(0, |h| h.map_style),
            env_flag: (o.version >= V_ENV_EX).then(|| env.and_then(|h| h.env_flag).unwrap_or(0)),
            reflect_level: env.map_or(o.height - 50.0, |h| h.reflect_level),
            light: env.map_or_else(default_light, |h| h.light),
            fog_start: env.map_or(0.0, |h| h.fog_start),
            fog_end: env.map_or(0.0, |h| h.fog_end),
            fog_color: env.map_or(0xFFC2_ECFA, |h| h.fog_color),
        };

        let heights = vec![o.height; H_DIM * H_DIM];
        let layers = TerrainLayers::uniform(base as u8);
        let mut attr = vec![0u32; A_DIM * A_DIM];
        if o.border {
            for i in 0..A_DIM {
                for (x, z) in [(0, i), (A_DIM - 1, i), (i, 0), (i, A_DIM - 1)] {
                    attr[x * A_DIM + z] = ATTR_BLOCKED;
                }
            }
        }
        let water = o.donor.as_ref().filter(|d| d.environment).map_or((4, 0, 0.1, 0.04), |d| d.map.water);
        let mcl = Mcl {
            header,
            env_objects: vec![EnvObject { name: Vec::new(), min_time: 0.0, max_time: 0.0, frequency: 1, auto_intensity: 0 }],
            textures,
            terrain_count: 1,
            index_x: 0,
            index_z: 0,
            height: heights.clone(),
            attr,
            color_maps: vec![neutral_color_map(); BLOCKS],
            blocks: build_blocks(&layers, &heights, (0, 0)),
            stuffs: Vec::new(),
            npcs: Vec::new(),
            stepables: Vec::new(),
            warps: Vec::new(),
            entities: Vec::new(),
            mobs: Vec::new(),
            sound_map: vec![0; A_DIM * A_DIM],
            ambience_map: vec![0; A_DIM * A_DIM],
            ambience_sets: Vec::new(),
            water,
            trailing: Vec::new(),
            sections: Vec::new(),
            loaded_digest: None,
        };
        // parse our own bytes: fills the section table and proves the output is readable
        let mut m = Mcl::parse(&mcl.serialize())?;
        m.loaded_digest = None; // header md5 is computed on save, from the file name
        debug_assert_eq!(m.color_maps[0].len(), DDS_HEADER + 32768);
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::validate::{validate, Severity};

    fn errors(m: &Mcl) -> Vec<String> {
        validate(m, None, None).into_iter().filter(|i| i.severity == Severity::Error).map(|i| i.message).collect()
    }

    #[test]
    fn default_map_is_valid_and_roundtrips() {
        for v in [V_KOR, V_ENV_EX, V_ENTITY_EX] {
            let m = Mcl::new_empty(&NewMapOptions { version: v, height: 12.5, ..Default::default() }).unwrap();
            assert_eq!(m.header.version, v);
            assert_eq!(m.header.env_flag.is_some(), v >= V_ENV_EX);
            assert!(errors(&m).is_empty(), "{:?}", errors(&m));
            let bytes = m.to_bytes("world_99.mcl");
            let back = Mcl::parse(&bytes).unwrap();
            assert_eq!(back.serialize(), bytes);
            assert_eq!(back.to_bytes("world_99.mcl"), bytes);
            assert_eq!(back.blocks, m.blocks);
            assert_eq!(back.textures, m.textures);
            assert_eq!(back.color_maps, m.color_maps);
            assert!(back.height.iter().all(|h| *h == 12.5));
            assert_eq!(back.header.md5, md5_field(&bytes, "world_99.mcl"));
        }
    }

    #[test]
    fn neutral_color_map_is_a_valid_dxt1_image() {
        let img = dxt::decode_dxt1(&neutral_color_map()).unwrap();
        assert_eq!((img.w, img.h), (256, 256));
        assert_eq!(img.get(7, 9), [131, 129, 131]);
        assert_eq!(neutral_color_map().len(), 32896);
    }

    #[test]
    fn border_textures_and_donor() {
        let donor = crate::testdata::tiny_mcl();
        let m = Mcl::new_empty(&NewMapOptions {
            border: true,
            donor: Some(Donor { map: &donor, textures: Some(vec![2]), environment: true }),
            textures: vec![TextureSource::Dds(crate::testdata::dds_dxt1(128, 128, [9, 9, 9]))],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(m.textures.len(), 3);
        assert!(m.textures[0].is_empty());
        assert_eq!(m.textures[1], donor.textures[2]);
        assert_eq!(m.header.fog_color, donor.header.fog_color);
        assert_eq!(m.blocks[0].mesh2.tex_index, vec![1]);
        let blocked = m.attr.iter().filter(|a| **a & 1 != 0).count();
        assert_eq!(blocked, 4 * 256 - 4);
        assert_eq!(m.aget(0, 100), 1);
        assert_eq!(m.aget(100, 100), 0);
        // an explicit base texture
        let m2 = Mcl::new_empty(&NewMapOptions { base_texture: Some(2), donor: Some(Donor { map: &donor, textures: None, environment: false }), ..Default::default() }).unwrap();
        assert_eq!(m2.blocks[5].mesh2.tex_index, vec![2]);
        assert!(errors(&m2).is_empty());
    }

    #[test]
    fn bad_inputs_are_rejected() {
        assert!(Mcl::new_empty(&NewMapOptions { version: 0x3F0, ..Default::default() }).is_err());
        assert!(Mcl::new_empty(&NewMapOptions { height: f32::NAN, ..Default::default() }).is_err());
        assert!(Mcl::new_empty(&NewMapOptions { base_texture: Some(0), ..Default::default() }).is_err());
        assert!(Mcl::new_empty(&NewMapOptions { textures: vec![TextureSource::Dds(vec![1, 2, 3])], ..Default::default() }).is_err());
    }
}
