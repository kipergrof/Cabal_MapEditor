//! CABAL `.mcl` map model, editing operations, rendering and validation.
pub mod arrange;
pub mod check;
pub mod dxt;
pub mod edit;
pub mod fixes;
pub mod env;
pub mod font;
pub mod ground;
pub mod group;
pub mod mcl;
pub mod place;
pub mod surface;
pub mod new_map;
pub mod paint_tex;
pub mod render;
pub mod scatter;
pub mod terrain_mesh;
pub mod texture_src;
pub mod sky;
pub mod testdata;
pub mod tmap;
pub mod validate;
pub mod walk;
pub mod walk_cam;
pub mod water;

pub use edit::{Editor, Rect, Report};
pub use mcl::Mcl;
pub use tmap::Tmap;

#[derive(Debug, Clone)]
pub struct Error(pub String);

impl Error {
    pub fn new(s: impl Into<String>) -> Error {
        Error(s.into())
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;
