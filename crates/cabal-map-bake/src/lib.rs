//! Shadow / lightmap baker for CABAL `.mcl` maps.
//!
//! The colour maps of an `.mcl` hold colour x light, merged. This crate computes the light (sun direction, slope
//! shading, terrain and object shadows) and re-applies it: `apply::relight` swaps the old light for a new one on the
//! current colour map, `apply::full_bake` multiplies a known unlit colour map by the light.
pub mod apply;
pub mod bvh;
pub mod light;
pub mod model;

pub use light::{bake, TEXEL, TEXELS, BakeParams, Control, HeightField, LightLayer, Scene, TexelRect};
pub use model::{box_caster, Caster, DirModels, Instance, Models, StaticModels};
