//! Map environment: the header's light / fog fields and the env-object list, with the heuristics that decide which stored
//! values are usable (field survey: docs/mcl-format.md, "Environment").
use crate::edit::{Editor, Report};
use crate::mcl::*;
use crate::{Error, Result};

pub const LIGHT_DIRECTIONAL: u32 = 3;

/// D3DLIGHT9 as stored in the header (104 bytes, little endian).
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    pub kind: u32,
    pub diffuse: [f32; 4],
    pub specular: [f32; 4],
    pub ambient: [f32; 4],
    pub position: [f32; 3],
    pub direction: [f32; 3],
    pub range: f32,
    pub falloff: f32,
    pub attenuation: [f32; 3],
    pub theta: f32,
    pub phi: f32,
}

impl Light {
    pub fn parse(b: &[u8; LIGHT_SIZE]) -> Light {
        let f = |o: usize| f32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let f3 = |o: usize| [f(o), f(o + 4), f(o + 8)];
        let f4 = |o: usize| [f(o), f(o + 4), f(o + 8), f(o + 12)];
        Light {
            kind: u32::from_le_bytes(b[0..4].try_into().unwrap()),
            diffuse: f4(4),
            specular: f4(20),
            ambient: f4(36),
            position: f3(52),
            direction: f3(64),
            range: f(76),
            falloff: f(80),
            attenuation: f3(84),
            theta: f(96),
            phi: f(100),
        }
    }

    pub fn to_bytes(&self) -> [u8; LIGHT_SIZE] {
        let mut o = Vec::with_capacity(LIGHT_SIZE);
        o.extend(self.kind.to_le_bytes());
        for v in self.diffuse.iter().chain(&self.specular).chain(&self.ambient).chain(&self.position).chain(&self.direction) {
            o.extend(v.to_le_bytes());
        }
        for v in [self.range, self.falloff].iter().chain(&self.attenuation).chain([self.theta, self.phi].iter()) {
            o.extend(v.to_le_bytes());
        }
        o.try_into().unwrap()
    }
}

/// Everything environmental the header and the env-object section store.
#[derive(Clone, Debug, PartialEq)]
pub struct Environment {
    pub map_style: i32,
    /// Only in versions >= 0x3EE.
    pub env_flag: Option<u32>,
    pub light: Light,
    pub fog_start: f32,
    pub fog_end: f32,
    /// `0xAARRGGBB`; the alpha byte is not meaningful (see `Look::fog_color`).
    pub fog_color: u32,
    pub objects: Vec<EnvObject>,
}

impl Environment {
    pub fn of(m: &Mcl) -> Environment {
        let h = &m.header;
        Environment { map_style: h.map_style, env_flag: h.env_flag, light: Light::parse(&h.light), fog_start: h.fog_start, fog_end: h.fog_end, fog_color: h.fog_color, objects: m.env_objects.clone() }
    }

    pub fn apply(&self, m: &mut Mcl) {
        let h = &mut m.header;
        h.map_style = self.map_style;
        if h.env_flag.is_some() {
            h.env_flag = self.env_flag;
        }
        // keep the stored bytes verbatim unless the light really changed
        if Light::parse(&h.light) != self.light {
            h.light = self.light.to_bytes();
        }
        h.fog_start = self.fog_start;
        h.fog_end = self.fog_end;
        h.fog_color = self.fog_color;
        m.env_objects = self.objects.clone();
    }

    /// Values the renderer should use, with the fallback for every field the survey found unusable.
    pub fn look(&self) -> Look {
        let l = &self.light;
        let mut notes = Vec::new();
        let dir_ok = light_direction_valid(l);
        let to_light = if dir_ok { norm3([-l.direction[0], -l.direction[1], -l.direction[2]]) } else { DEFAULT_TO_LIGHT };
        if !dir_ok {
            notes.push(format!("light direction unusable (type {}, direction {:?}): default sun used", l.kind, l.direction));
        }
        let dif_ok = colour_valid(&l.diffuse);
        let dif = if dif_ok { [l.diffuse[0], l.diffuse[1], l.diffuse[2]] } else { [1.0; 3] };
        if !dif_ok {
            notes.push("light diffuse unusable: white used".into());
        }
        let amb_ok = ambient_informative(l);
        let amb = if amb_ok { [l.ambient[0].min(1.0), l.ambient[1].min(1.0), l.ambient[2].min(1.0)] } else { [DEFAULT_AMBIENT; 3] };
        if !amb_ok {
            notes.push(format!("light ambient {:.2} is the all-maps placeholder: default ambient {DEFAULT_AMBIENT} used", l.ambient[0]));
        }
        let amb_mean = (amb[0] + amb[1] + amb[2]) / 3.0;
        // full sun on a surface facing it adds up to 1.0
        let diffuse = [dif[0] * (1.0 - amb_mean), dif[1] * (1.0 - amb_mean), dif[2] * (1.0 - amb_mean)];
        let fog = fog_range_valid(self.fog_start, self.fog_end);
        if fog.is_none() {
            notes.push(format!("no usable fog range ({} .. {}): distance fog off", self.fog_start, self.fog_end));
        }
        let fog_color_ok = self.fog_color != 0;
        let c = self.fog_color;
        let fog_color = if fog_color_ok { [((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0] } else { DEFAULT_FOG_COLOR };
        if !fog_color_ok {
            notes.push("fog colour 0x00000000 = unset: dark default used".into());
        }
        Look { to_light, diffuse, ambient: amb, fog_color, fog, light_defaulted: !dir_ok, ambient_defaulted: !amb_ok, fog_color_defaulted: !fog_color_ok, notes }
    }
}

/// Unit vector from the surface towards the sun: the editor's own light.
pub const DEFAULT_TO_LIGHT: [f32; 3] = [0.4467, 0.8437, 0.2978];
pub const DEFAULT_AMBIENT: f32 = 0.5;
pub const DEFAULT_FOG_COLOR: [f32; 3] = [0.10, 0.12, 0.17];

/// The effective look: stored values where usable, defaults elsewhere (`notes` says what was replaced).
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub to_light: [f32; 3],
    /// Already scaled so that ambient + diffuse = 1 on a surface facing the light.
    pub diffuse: [f32; 3],
    pub ambient: [f32; 3],
    pub fog_color: [f32; 3],
    pub fog: Option<(f32, f32)>,
    pub light_defaulted: bool,
    pub ambient_defaulted: bool,
    pub fog_color_defaulted: bool,
    pub notes: Vec<String>,
}

fn norm3(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if l > 1e-6 { [v[0] / l, v[1] / l, v[2] / l] } else { DEFAULT_TO_LIGHT }
}

/// All maps of both surveyed clients: directional light, unit direction pointing down. Anything else is uninitialised memory.
pub fn light_direction_valid(l: &Light) -> bool {
    let n = (l.direction[0] * l.direction[0] + l.direction[1] * l.direction[1] + l.direction[2] * l.direction[2]).sqrt();
    l.kind == LIGHT_DIRECTIONAL && l.direction.iter().all(|v| v.is_finite()) && (0.9..=1.1).contains(&n) && l.direction[1] < -0.05
}

fn colour_valid(c: &[f32; 4]) -> bool {
    c.iter().all(|v| v.is_finite() && (0.0..=8.0).contains(v)) && c[0] + c[1] + c[2] > 0.05
}

/// Ambient is 1.0 (the type's "full" placeholder) on 96 of 98 / 30 of 31 maps and 0.97..0.99 on the rest: no information.
pub fn ambient_informative(l: &Light) -> bool {
    colour_valid(&l.ambient) && l.ambient[..3].iter().any(|v| *v < 0.9)
}

/// `(start, end)` when the map has a usable linear fog; 0/0 (78 of 98 maps) means off.
pub fn fog_range_valid(start: f32, end: f32) -> Option<(f32, f32)> {
    (start.is_finite() && end.is_finite() && start >= 0.0 && end > start && end <= 1.0e6).then_some((start, end))
}

/// Partial edit of the environment; absent fields stay.
#[derive(Clone, Debug, Default)]
pub struct EnvPatch {
    pub map_style: Option<i32>,
    pub env_flag: Option<u32>,
    pub light_kind: Option<u32>,
    /// Normalised on apply.
    pub direction: Option<[f32; 3]>,
    pub diffuse: Option<[f32; 4]>,
    pub specular: Option<[f32; 4]>,
    pub ambient: Option<[f32; 4]>,
    pub fog_start: Option<f32>,
    pub fog_end: Option<f32>,
    pub fog_color: Option<u32>,
    /// Replaces the whole list.
    pub objects: Option<Vec<EnvObject>>,
}

fn finite(what: &str, v: &[f32], lim: f32) -> Result<()> {
    if v.iter().all(|x| x.is_finite() && x.abs() <= lim) {
        Ok(())
    } else {
        Err(Error::new(format!("{what} {v:?} must be finite and within +-{lim}")))
    }
}

impl Editor {
    /// One undo step; none when nothing changes.
    pub fn set_environment(&mut self, p: &EnvPatch) -> Result<Report> {
        let mut e = Environment::of(&self.mcl);
        let before = e.clone();
        if let Some(v) = p.map_style {
            e.map_style = v;
        }
        if let Some(v) = p.env_flag {
            if e.env_flag.is_none() {
                return Err(Error::new("this map version (0x3ED) has no env flag field"));
            }
            e.env_flag = Some(v);
        }
        if let Some(v) = p.light_kind {
            e.light.kind = v;
        }
        if let Some(d) = p.direction {
            finite("light direction", &d, 1.0e6)?;
            if d.iter().all(|v| v.abs() < 1e-6) {
                return Err(Error::new("light direction must not be the zero vector"));
            }
            e.light.direction = norm3(d);
        }
        for (n, src, dst) in [("diffuse", p.diffuse, &mut e.light.diffuse), ("specular", p.specular, &mut e.light.specular), ("ambient", p.ambient, &mut e.light.ambient)] {
            if let Some(c) = src {
                finite(n, &c, 16.0)?;
                *dst = c;
            }
        }
        for (n, src, dst) in [("fog start", p.fog_start, &mut e.fog_start), ("fog end", p.fog_end, &mut e.fog_end)] {
            if let Some(v) = src {
                finite(n, &[v], 1.0e7)?;
                *dst = v;
            }
        }
        if let Some(c) = p.fog_color {
            e.fog_color = c;
        }
        if let Some(o) = &p.objects {
            if o.len() > 1024 || o.iter().any(|x| x.name.len() > 255) {
                return Err(Error::new("at most 1024 env objects with names up to 255 bytes"));
            }
            for x in o {
                finite("env object times", &[x.min_time, x.max_time], 1.0e6)?;
            }
            e.objects = o.clone();
        }
        if e == before {
            return Ok(Report { summary: "environment unchanged".into(), changed: 0 });
        }
        self.begin_pub();
        e.apply(&mut self.mcl);
        let n = (e.map_style != before.map_style) as usize + (e.env_flag != before.env_flag) as usize + (e.light != before.light) as usize + (e.fog_start != before.fog_start || e.fog_end != before.fog_end || e.fog_color != before.fog_color) as usize + (e.objects != before.objects) as usize;
        Ok(Report { summary: format!("environment: fog {} .. {} colour 0x{:08x}, light direction {:?}, {} env objects", e.fog_start, e.fog_end, e.fog_color, e.light.direction, e.objects.len()), changed: n })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdata::tiny_mcl;

    fn sun() -> Light {
        Light { kind: 3, diffuse: [1.0; 4], specular: [1.0, 1.0, 1.0, 0.0], ambient: [1.0; 4], position: [0.0; 3], direction: [0.0, -0.93, 0.36], range: 0.0, falloff: 0.0, attenuation: [0.0; 3], theta: 0.0, phi: 0.0 }
    }

    #[test]
    fn light_roundtrip_is_byte_exact() {
        let l = sun();
        assert_eq!(Light::parse(&l.to_bytes()), l);
        let raw: [u8; LIGHT_SIZE] = std::array::from_fn(|i| (i * 7 + 3) as u8);
        assert_eq!(Light::parse(&raw).to_bytes(), raw);
    }

    #[test]
    fn garbage_light_falls_back() {
        // the synthetic fixture's light is all zeros (type 0): uninitialised
        let m = tiny_mcl();
        let look = Environment::of(&m).look();
        assert!(look.light_defaulted && look.ambient_defaulted);
        assert_eq!(look.to_light, DEFAULT_TO_LIGHT);
        assert!(look.notes.len() >= 2);
        let mut l = sun();
        l.direction = [f32::NAN, -1.0, 0.0];
        assert!(!light_direction_valid(&l));
        l.direction = [0.0, 0.93, 0.36];
        assert!(!light_direction_valid(&l), "pointing up");
        l.direction = [0.0, -3.0, 0.0];
        assert!(!light_direction_valid(&l), "not a unit vector");
        l.direction = [0.0, -0.93, 0.36];
        assert!(light_direction_valid(&l));
        l.kind = 1;
        assert!(!light_direction_valid(&l));
    }

    #[test]
    fn placeholder_ambient_and_fog_heuristics() {
        let mut l = sun();
        assert!(!ambient_informative(&l), "1.0 everywhere carries no information");
        l.ambient = [0.99, 0.99, 1.0, 1.0];
        assert!(!ambient_informative(&l));
        l.ambient = [0.4, 0.45, 0.5, 1.0];
        assert!(ambient_informative(&l));
        l.ambient = [f32::INFINITY, 0.1, 0.1, 1.0];
        assert!(!ambient_informative(&l));
        assert_eq!(fog_range_valid(0.0, 0.0), None);
        assert_eq!(fog_range_valid(1000.0, 19000.0), Some((1000.0, 19000.0)));
        assert_eq!(fog_range_valid(100.0, 0.0), None);
        assert_eq!(fog_range_valid(f32::NAN, 100.0), None);
        assert_eq!(fog_range_valid(0.0, 1.0e9), None);
    }

    #[test]
    fn look_uses_stored_values_and_ignores_fog_alpha() {
        let mut m = tiny_mcl();
        m.header.light = sun().to_bytes();
        m.header.fog_color = 0x00C0A475;
        let look = Environment::of(&m).look();
        assert!(!look.light_defaulted && look.ambient_defaulted);
        assert!((look.to_light[1] - 0.93).abs() < 5e-3, "to_light is the negated direction");
        assert_eq!(look.fog, Some((3000.0, 9000.0)));
        assert!((look.fog_color[0] - 0xC0 as f32 / 255.0).abs() < 1e-6 && !look.fog_color_defaulted);
        m.header.fog_color = 0;
        assert!(Environment::of(&m).look().fog_color_defaulted);
    }

    #[test]
    fn environment_edit_roundtrip_and_undo() {
        let mut ed = Editor::new(tiny_mcl());
        let orig = Environment::of(&ed.mcl);
        let r = ed
            .set_environment(&EnvPatch {
                fog_start: Some(1000.0),
                fog_end: Some(12000.0),
                fog_color: Some(0xFF102030),
                direction: Some([1.0, -2.0, 0.0]),
                ambient: Some([0.3, 0.3, 0.3, 1.0]),
                objects: Some(vec![EnvObject { name: b"Object\\fx\\snow.efx".to_vec(), min_time: 1.0, max_time: 2.0, frequency: 3, auto_intensity: 0 }]),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(r.changed, 3);
        let e = Environment::of(&ed.mcl);
        assert_eq!((e.fog_start, e.fog_end, e.fog_color), (1000.0, 12000.0, 0xFF102030));
        assert!((e.light.direction[0] * e.light.direction[0] + e.light.direction[1] * e.light.direction[1] - 1.0).abs() < 1e-5, "direction is normalised");
        assert_eq!(e.objects.len(), 1);
        // survives a save / load
        let again = Mcl::parse(&ed.mcl.to_bytes("world_01.mcl")).unwrap();
        assert_eq!(Environment::of(&again), e);
        ed.undo().unwrap();
        assert_eq!(Environment::of(&ed.mcl), orig);
        ed.redo().unwrap();
        assert_eq!(Environment::of(&ed.mcl), e);
        // an identical patch adds no undo step
        let depth = ed.undo_depth();
        ed.set_environment(&EnvPatch { fog_start: Some(1000.0), ..Default::default() }).unwrap();
        assert_eq!(ed.undo_depth(), depth);
    }

    #[test]
    fn invalid_edits_are_rejected_without_a_step() {
        let mut ed = Editor::new(tiny_mcl());
        let depth = ed.undo_depth();
        assert!(ed.set_environment(&EnvPatch { direction: Some([0.0; 3]), ..Default::default() }).is_err());
        assert!(ed.set_environment(&EnvPatch { fog_end: Some(f32::NAN), ..Default::default() }).is_err());
        assert!(ed.set_environment(&EnvPatch { diffuse: Some([1.0, 1.0, 1e9, 1.0]), ..Default::default() }).is_err());
        assert_eq!(ed.undo_depth(), depth);
    }

    #[test]
    fn untouched_light_bytes_stay_verbatim() {
        let mut m = tiny_mcl();
        m.header.light = std::array::from_fn(|i| (i * 13) as u8);
        let before = m.header.light;
        let mut e = Environment::of(&m);
        e.fog_end = 5.0;
        e.apply(&mut m);
        assert_eq!(m.header.light, before);
    }
}
