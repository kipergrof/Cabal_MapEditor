//! Lossless reader/writer for the server-side world text files (`.scp`): monster spawns (`worldN-mmap.scp`), NPCs and their
//! warp lists (`worldN-npc.scp`), warp destinations (`Warp.scp`) and species facts (`Mobs.scp`).
pub mod scp;
pub mod tables;
pub mod world;

pub use scp::Scp;
pub use tables::{MobInfo, Mobs, NpcPos, NpcWarp, Spawn, Warp};
pub use world::{Issue, Item, NpcPatch, ServerFile, ServerWorld, Severity, SpawnPatch, WarpPatch};

/// `world_NN.mcl` / `worldNN.mcl` file name to the world number.
pub fn world_from_map_name(name: &str) -> Option<u32> {
    let stem = name.rsplit(['\\', '/']).next()?.to_lowercase();
    let stem = stem.strip_suffix(".mcl")?;
    stem.strip_prefix("world_").or_else(|| stem.strip_prefix("world"))?.parse().ok()
}
