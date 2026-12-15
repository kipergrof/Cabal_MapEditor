//! CABAL Online `.ebm` mesh loader. Format spec: `tools/map_editor/docs/ebm-format.md`.
pub mod anim;
pub mod billboard;
pub mod fx;
pub mod index;
pub mod obj;
pub mod parse;
pub mod probe;
pub mod raster;
pub mod testdata;
pub mod tex;

pub use anim::{Animator, Clip, Track};
pub use fx::Fx;
pub use parse::{Bone, Ebm, Header, MeshNode, RawMaterial, Skin, Vertex};
pub use billboard::Billboard;
pub use tex::TextureRgba;

use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    Io(String),
    /// Read past the end at `offset` while parsing `what`.
    Truncated { offset: usize, what: &'static str },
    BadMagic { offset: usize, what: &'static str, got: u32 },
    /// Version below 0x3ED is rejected by the client too.
    UnsupportedVersion(u32),
    /// Parsed cleanly but `pos != len`.
    Trailing { pos: usize, len: usize },
    Corrupt { offset: usize, what: String },
    /// A non-mesh stuff kind (`.ebs`, `.ech`, ...); client picks the class by extension.
    Unsupported(StuffKind),
    Texture(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(s) => write!(f, "io: {s}"),
            Error::Truncated { offset, what } => write!(f, "truncated at 0x{offset:x} reading {what}"),
            Error::BadMagic { offset, what, got } => write!(f, "bad {what} signature 0x{got:08x} at 0x{offset:x}"),
            Error::UnsupportedVersion(v) => write!(f, "unsupported version 0x{v:x}"),
            Error::Trailing { pos, len } => write!(f, "parse stopped at 0x{pos:x}, file is 0x{len:x} bytes"),
            Error::Corrupt { offset, what } => write!(f, "corrupt at 0x{offset:x}: {what}"),
            Error::Unsupported(k) => write!(f, "unsupported stuff kind {k:?}"),
            Error::Texture(s) => write!(f, "texture: {s}"),
        }
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

/// Stuff class by file extension (the client picks the loader by extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StuffKind {
    Mesh,       // .ebm
    Billboard,  // .ebs
    Character,  // .ech
    Water,      // .ewt
    Particle,   // .eps
    Band,       // .ebd
    Group,      // .egs
    Fx,         // .efx
    Flock,      // .efk
    Lightmap,   // .els
    Lightning,  // .elt
    Distort,    // .edt
    Glass,      // .gls
    MeshFx,     // .mfx
    Unknown,
}

impl StuffKind {
    pub fn from_path(p: &str) -> StuffKind {
        let ext = p.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "ebm" => StuffKind::Mesh,
            "ebs" => StuffKind::Billboard,
            "ech" => StuffKind::Character,
            "ewt" => StuffKind::Water,
            "eps" => StuffKind::Particle,
            "ebd" => StuffKind::Band,
            "egs" => StuffKind::Group,
            "efx" => StuffKind::Fx,
            "efk" => StuffKind::Flock,
            "els" => StuffKind::Lightmap,
            "elt" => StuffKind::Lightning,
            "edt" => StuffKind::Distort,
            "gls" => StuffKind::Glass,
            "mfx" => StuffKind::MeshFx,
            _ => StuffKind::Unknown,
        }
    }
}

/// `SS_*` style bits in the common header.
pub mod ss {
    pub const DYNAMIC: u32 = 1 << 0;
    pub const ALPHA: u32 = 1 << 1;
    pub const RADIATING: u32 = 1 << 2;
    pub const CASTSHADOW: u32 = 1 << 3;
    pub const TWOSIDED: u32 = 1 << 4;
    pub const CENTERFLOOR: u32 = 1 << 5;
    pub const LIGHTEFFECTED: u32 = 1 << 6;
    pub const COLOREFFECTED: u32 = 1 << 7;
    pub const COLORKEYED: u32 = 1 << 10;
    pub const ALPHATEST: u32 = 1 << 15;
    pub const MAPOBJECT: u32 = 1 << 17;
    pub const ALPHA2: u32 = 1 << 19;
    pub const NOZBUFF: u32 = 1 << 20;
    pub const ALWAYSANIMATION: u32 = 1 << 21;
}

/// How the client blends a material.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaMode {
    /// Alpha test off.
    Opaque,
    /// COLORKEYED/ALPHATEST: D3DRS_ALPHAREF 200 while drawing, texture alpha >= 200 passes.
    AlphaTest,
    /// SS_ALPHA: SRCALPHA / INVSRCALPHA.
    Blend,
    /// SS_RADIATING: SRCALPHA / ONE, no z-write.
    Additive,
    /// SS_ALPHA2: SRCCOLOR / INVSRCALPHA, no z-write.
    BlendColor,
}

impl AlphaMode {
    /// Client rule on the effective `SS_*` bits (first match wins), shared by every stuff kind.
    pub fn from_styles(s: u32) -> AlphaMode {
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
}

/// Second texture layer (`TextureIndex1`/`Operation`) and special env flags.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer2 {
    /// Material index whose texture feeds stage 1.
    pub texture: Option<usize>,
    /// D3DTEXTUREOP of stage 1 (e.g. 4 = MODULATE, 7 = ADDSIGNED2X is 8).
    pub operation: u32,
    pub env_map: bool,
    pub scroll: [f32; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Material {
    /// D3DMATERIAL9 diffuse RGBA (lighting is off for most map objects; white in practice).
    pub diffuse: [f32; 4],
    pub alpha_mode: AlphaMode,
    /// The client draws everything with D3DCULL_NONE, so this is always true.
    pub two_sided: bool,
    /// Index into `Ebm::textures()`.
    pub texture: Option<usize>,
    /// Stage 0 sphere-env mapping (iEnv0==1) / screen-distort (iEnv0==2).
    pub env0: u8,
    /// UV scroll per second (dx0, dy0).
    pub scroll: [f32; 2],
    pub layer2: Option<Layer2>,
    pub texture_name: String,
}

/// Render-ready mesh in model space (bind pose, left-handed Y-up, see docs).
#[derive(Debug, Clone, PartialEq)]
pub struct ModelMesh {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
    /// D3D convention: v = 0 at the top row of the image.
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u32>,
    /// Index into `Ebm::materials()`; `None` when the file's id is out of range.
    pub material: Option<usize>,
}
