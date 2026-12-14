//! `.ebs` billboard stuff. Layout: common header (38 B) | texname datastr | i32 len | image | f32 w | f32 h |
//! vec3 pos | vec3 rot (deg) | i8 style | D3DMATERIAL9 (68 B) | i32 row | i32 col | i32 num | u8 loop | f32 cycle.
use crate::tex::{self, TextureRgba};
use crate::{ss, AlphaMode, Error, ModelMesh, Result};
use std::path::Path;

pub const BS_CROSS: i8 = 1;
pub const BS_ASTERISK: i8 = 2;
pub const BS_CYLINDER: i8 = 3;
pub const BS_SPHERE: i8 = 4;
pub const BS_MAGICCIRCLE: i8 = 5;

#[derive(Debug, Clone)]
pub struct Billboard {
    pub styles: u32,
    pub vmin: [f32; 3],
    pub vmax: [f32; 3],
    pub tex_name: String,
    pub texture: Option<TextureRgba>,
    pub width: f32,
    pub height: f32,
    pub position: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub style: i8,
    pub rows: i32,
    pub cols: i32,
    pub frames: i32,
}

struct R<'a> {
    b: &'a [u8],
    p: usize,
}

impl R<'_> {
    fn take(&mut self, n: usize, what: &'static str) -> Result<&[u8]> {
        if self.p + n > self.b.len() {
            return Err(Error::Truncated { offset: self.p, what });
        }
        let s = &self.b[self.p..self.p + n];
        self.p += n;
        Ok(s)
    }
    fn u32(&mut self, w: &'static str) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4, w)?.try_into().unwrap()))
    }
    fn f32(&mut self, w: &'static str) -> Result<f32> {
        Ok(f32::from_bits(self.u32(w)?))
    }
    fn f3(&mut self, w: &'static str) -> Result<[f32; 3]> {
        Ok([self.f32(w)?, self.f32(w)?, self.f32(w)?])
    }
}

impl Billboard {
    pub fn load(path: impl AsRef<Path>) -> Result<Billboard> {
        let p = path.as_ref();
        let b = std::fs::read(p).map_err(|e| Error::Io(format!("{}: {e}", p.display())))?;
        Billboard::parse(&b)
    }

    pub fn parse(b: &[u8]) -> Result<Billboard> {
        let mut r = R { b, p: 0 };
        let sign = r.take(1, "sign")?[0];
        let version = r.u32("version")?;
        let stuff_type = r.take(1, "stuff type")?[0];
        if sign != 3 || stuff_type != 0 || version >= crate::parse::MIN_VERSION {
            return Err(Error::Corrupt { offset: 0, what: "not a billboard header (sign 3, type 0, old version)".into() });
        }
        let mut styles = r.u32("styles")?;
        let (vmin, vmax) = (r.f3("vmin")?, r.f3("vmax")?);
        r.u32("reserved")?;
        let n = u16::from_le_bytes(r.take(2, "texname len")?.try_into().unwrap()) as usize;
        let tex_name = encoding_rs::EUC_KR.decode(r.take(n, "texname")?).0.into_owned();
        if let Some(dot) = tex_name.rfind('.') {
            if dot >= 2 && tex_name[..dot].ends_with("_t") {
                styles |= ss::COLORKEYED;
            }
        }
        let len = r.u32("texture length")? as i32;
        let texture = if len > 0 { Some(tex::decode(r.take(len as usize, "texture")?)?) } else { None };
        let (width, height) = (r.f32("width")?, r.f32("height")?);
        let (position, rotation_deg) = (r.f3("position")?, r.f3("rotation")?);
        let style = r.take(1, "style")?[0] as i8;
        r.take(68, "material")?;
        let (rows, cols, frames) = (r.u32("rows")? as i32, r.u32("cols")? as i32, r.u32("frames")? as i32);
        Ok(Billboard { styles, vmin, vmax, tex_name, texture, width, height, position, rotation_deg, style, rows, cols, frames })
    }

    /// Same selection as meshes: RADIATING / ALPHA2 / ALPHA blend, COLORKEYED/ALPHATEST test.
    pub fn alpha_mode(&self) -> AlphaMode {
        let s = self.styles;
        if s & ss::RADIATING != 0 {
            AlphaMode::Additive
        } else if s & ss::ALPHA2 != 0 {
            AlphaMode::BlendColor
        } else if s & ss::ALPHA != 0 {
            AlphaMode::Blend
        } else if s & (ss::COLORKEYED | ss::ALPHATEST) != 0 {
            AlphaMode::AlphaTest
        } else {
            AlphaMode::Opaque
        }
    }

    /// True for styles the client turns to face the camera every frame (cylinder / sphere).
    pub fn faces_camera(&self) -> bool {
        self.style == BS_CYLINDER || self.style == BS_SPHERE
    }

    /// Quad set in model space: unit quad x -0.5..0.5, y 0..1, local TM =
    /// T(pos + (0, dy, 0)) * S(w, h, w) * R(yaw, pitch, roll) (translate first, then scale).
    /// Cross = 2 quads 90 degrees apart, asterisk = 3 quads 60 degrees apart, the rest 1 quad (frame 0 of the atlas).
    pub fn mesh(&self) -> ModelMesh {
        let dy = if self.styles & ss::CENTERFLOOR != 0 && self.style != BS_MAGICCIRCLE { 0.0 } else { -0.5 };
        let rad = std::f32::consts::PI / 180.0;
        let pitch_extra = if self.style == BS_MAGICCIRCLE { std::f32::consts::FRAC_PI_2 } else { 0.0 };
        let rot = ypr_matrix(self.rotation_deg[1] * rad, self.rotation_deg[0] * rad + pitch_extra, self.rotation_deg[2] * rad);
        let quads = match self.style {
            BS_CROSS => 2,
            BS_ASTERISK => 3,
            _ => 1,
        };
        let step = match self.style {
            BS_CROSS => std::f32::consts::FRAC_PI_2,
            BS_ASTERISK => std::f32::consts::FRAC_PI_3,
            _ => 0.0,
        };
        let (cols, rows) = (self.cols.max(1) as f32, self.rows.max(1) as f32);
        let (mut positions, mut normals, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for q in 0..quads {
            // quad k is rotated about Y BEFORE the local TM: TM = matRotate * TM
            let (sa, ca) = (step * q as f32).sin_cos();
            let base = positions.len() as u32;
            for (x, y, u, v) in [(-0.5f32, 0.0f32, 0.0f32, 1.0f32), (-0.5, 1.0, 0.0, 0.0), (0.5, 0.0, 1.0, 1.0), (0.5, 1.0, 1.0, 0.0)] {
                // D3DXMatrixRotationY on a row vector: x' = x cos + z sin, z' = -x sin + z cos (z = 0 here)
                let (rx, rz) = (x * ca, -x * sa);
                let p = [(rx + self.position[0]) * self.width, (y + self.position[1] + dy) * self.height, (rz + self.position[2]) * self.width];
                let p = mul_row(&rot, p);
                positions.push(p);
                normals.push([0.0, 0.0, 1.0]);
                uvs.push([u / cols, v / rows]);
            }
            indices.extend_from_slice(&[base, base + 1, base + 2, base + 2, base + 1, base + 3]);
        }
        ModelMesh { name: self.tex_name.clone(), positions, normals, uvs, indices, material: Some(0) }
    }
}

/// D3DXMatrixRotationYawPitchRoll as rows: roll about Z, then pitch about X, then yaw about Y (row vectors).
fn ypr_matrix(yaw: f32, pitch: f32, roll: f32) -> [[f32; 3]; 3] {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    let (sr, cr) = roll.sin_cos();
    [
        [cr * cy + sr * sp * sy, sr * cp, -cr * sy + sr * sp * cy],
        [-sr * cy + cr * sp * sy, cr * cp, sr * sy + cr * sp * cy],
        [cp * sy, -sp, cp * cy],
    ]
}

fn mul_row(m: &[[f32; 3]; 3], v: [f32; 3]) -> [f32; 3] {
    [
        v[0] * m[0][0] + v[1] * m[1][0] + v[2] * m[2][0],
        v[0] * m[0][1] + v[1] * m[1][1] + v[2] * m[2][1],
        v[0] * m[0][2] + v[1] * m[1][2] + v[2] * m[2][2],
    ]
}
