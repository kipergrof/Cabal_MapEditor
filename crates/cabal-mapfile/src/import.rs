//! `.map` -> `Mcl`: opens a source map in the editor's in-memory model (rules and defaults: docs/map-format.md, section 7).
//! Terrain meshes come from the tile layers via `cabal_map::terrain_mesh`, colour maps are merged (colour x light).
use crate::companion::{MFile, MsFile, MsrFile};
use crate::forward::{map_to_mcl_sections, terrain_blocks, ForwardAux};
use crate::io::{Error, Result, Writer};
use crate::map::*;
use crate::texture::load_rgb;
use cabal_map::dxt::{self, Image};
use cabal_map::mcl::{self, Mcl, Placed, Stuff, Warp};
use cabal_map::texture_src::{dds_dxt1_mips, dds_header, resample};
use std::path::{Path, PathBuf};

/// Model path (relative to `Data\Object`) -> bounding box (min, max); `None` = model file not found.
pub type BoundsFn<'a> = &'a dyn Fn(&[u8]) -> Option<([f32; 3], [f32; 3])>;

/// `.m` / `.ms` / `.msr` found next to the `.map`.
#[derive(Default)]
pub struct Companions {
    pub m: Option<MFile>,
    pub ms: Option<MsFile>,
    pub msr: Option<MsrFile>,
    pub warnings: Vec<String>,
}

impl Companions {
    /// Reads whichever of `<stem>.m/.ms/.msr` exist; an unreadable companion is skipped with a warning (the `.map` stays usable).
    pub fn load_beside(map_path: &Path) -> Companions {
        let mut c = Companions::default();
        let read = |ext: &str| std::fs::read(map_path.with_extension(ext)).ok();
        if let Some(d) = read("m") {
            match MFile::parse(&d) {
                Ok(m) => c.m = Some(m),
                Err(e) => c.warnings.push(format!(".m ignored: {e}")),
            }
        }
        if let Some(d) = read("ms") {
            match MsFile::parse(&d, 1) {
                Ok(m) => c.ms = Some(m),
                Err(e) => c.warnings.push(format!(".ms ignored: {e}")),
            }
        }
        if let Some(d) = read("msr") {
            match MsrFile::parse(&d) {
                Ok(m) => c.msr = Some(m),
                Err(e) => c.warnings.push(format!(".msr ignored: {e}")),
            }
        }
        c
    }
}

pub struct ImportOptions<'a> {
    /// `.mcl` version to write (0x3ED..=0x3EF). The `.map` carries none of the later fields; default 0x3ED (what the original editor writes).
    pub version: u32,
    /// Folders searched in order for the texture images (`Data\MapTexture`); first hit wins.
    pub texture_dirs: Vec<PathBuf>,
    pub companions: Companions,
    pub bounds: Option<BoundsFn<'a>>,
    /// File name the header md5 field is computed for (the editor formula; the client ignores it), e.g. `world_01.mcl`.
    pub file_name: String,
}

impl Default for ImportOptions<'_> {
    fn default() -> Self {
        ImportOptions { version: mcl::V_KOR, texture_dirs: Vec::new(), companions: Companions::default(), bounds: None, file_name: "world.mcl".into() }
    }
}

pub struct Imported {
    pub mcl: Mcl,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

impl Imported {
    pub fn summary(&self) -> String {
        let mut s = String::new();
        for n in &self.notes {
            s += &format!("{n}\n");
        }
        for w in &self.warnings {
            s += &format!("warning: {w}\n");
        }
        s
    }
}

fn bad(s: impl Into<String>) -> Error {
    Error::Invalid(s.into())
}

/// Case-insensitive file lookup below `dir` (the originals are Windows paths with arbitrary case).
fn find_file(dir: &Path, rel: &str) -> Option<PathBuf> {
    let direct = dir.join(rel.replace('\\', "/"));
    if direct.is_file() {
        return Some(direct);
    }
    let mut cur = dir.to_path_buf();
    for part in rel.split(['\\', '/']).filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            return None;
        }
        let hit = std::fs::read_dir(&cur).ok()?.filter_map(|e| e.ok()).find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?;
        cur = hit.path();
    }
    cur.is_file().then_some(cur)
}

/// Image file -> DXT1 DDS with a full mip chain, edge lengths rounded to a power of two in 4..=512 (the client's texture sizes).
fn texture_dds(path: &Path) -> Result<Vec<u8>> {
    let img = load_rgb(path)?;
    if img.w == 0 || img.h == 0 {
        return Err(bad(format!("{}: empty image", path.display())));
    }
    let near = |n: usize| {
        let hi = n.next_power_of_two();
        (if n - hi / 2 < hi - n { hi / 2 } else { hi }).clamp(4, 512)
    };
    let (w, h) = (near(img.w), near(img.h));
    Ok(dds_dxt1_mips(&if (w, h) == (img.w, img.h) { img } else { resample(&img, w, h) }))
}

fn light_bytes(l: &Light) -> [u8; mcl::LIGHT_SIZE] {
    let mut w = Writer::with_capacity(mcl::LIGHT_SIZE);
    l.write(&mut w);
    w.buf.try_into().expect("D3DLIGHT9 is 104 bytes")
}

fn rotate(q: [f32; 4], v: [f32; 3]) -> [f32; 3] {
    let (u, w) = ([q[0], q[1], q[2]], q[3]);
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let t = cross(u, v).map(|c| 2.0 * c);
    let c = cross(u, t);
    [v[0] + w * t[0] + c[0], v[1] + w * t[1] + c[1], v[2] + w * t[2] + c[2]]
}

/// World rectangle (cells) of a warp object: floor of the transformed model box / 100 (rule of the original export).
fn warp_rect(o: &GameObject, bounds: Option<([f32; 3], [f32; 3])>) -> [i32; 4] {
    let (vmin, vmax) = bounds.unwrap_or(([0.0; 3], [0.0; 3]));
    let q = crate::convert::quat_from_rot_deg(o.rot);
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for c in 0..8 {
        let p = [0, 1, 2].map(|a| (if c >> a & 1 == 1 { vmax[a] } else { vmin[a] }) * o.scale[a] as f32 / 100.0);
        let r = rotate(q, p);
        for a in 0..3 {
            lo[a] = lo[a].min(r[a] + o.pos[a] as f32);
            hi[a] = hi[a].max(r[a] + o.pos[a] as f32);
        }
    }
    let cell = |v: f32| (v / mcl::CELL).floor() as i32;
    [cell(lo[0]), cell(lo[2]), cell(hi[0]), cell(hi[2])]
}

fn check_shape(map: &MapFile) -> Result<()> {
    if map.cells.len() != 1 {
        return Err(bad(format!("{} terrain cells (only maps with exactly 1 are supported)", map.cells.len())));
    }
    let c = &map.cells[0];
    let sizes = [(c.height.len(), HEIGHT_N), (c.tile1.len(), CELLS_SIZE), (c.tile2.len(), CELLS_SIZE), (c.alpha.len(), HEIGHT_N), (c.attribute.len(), CELLS_SIZE), (c.colormap.len(), 64 * BLOCK_N), (c.lightmap.len(), 64 * BLOCK_N)];
    if sizes.iter().any(|(a, b)| a != b) {
        return Err(bad("terrain cell arrays have the wrong size"));
    }
    if c.height.iter().any(|h| !h.is_finite()) {
        return Err(bad("non-finite terrain height"));
    }
    if map.textures.len() > 256 {
        return Err(bad(format!("{} textures (at most 256)", map.textures.len())));
    }
    for (i, o) in map.objects.iter().enumerate() {
        if usize::try_from(o.stuff_index).map_or(true, |s| s >= map.stuffs.len()) {
            return Err(bad(format!("object {i}: stuff index {} outside the stuff table ({})", o.stuff_index, map.stuffs.len())));
        }
    }
    Ok(())
}

/// Opens `map` as an `Mcl`. Never panics on a malformed `MapFile`; problems are errors or warnings.
pub fn map_to_mcl(map: &MapFile, opts: &ImportOptions) -> Result<Imported> {
    check_shape(map)?;
    if !(mcl::V_KOR..=mcl::V_ENTITY_EX).contains(&opts.version) {
        return Err(bad(format!("unsupported .mcl version {:#x}", opts.version)));
    }
    let (mut warnings, mut notes) = (opts.companions.warnings.clone(), Vec::new());
    let c = &map.cells[0];

    // companions that do not fit this cell are ignored like the editor does (it aborts reading them)
    let m = opts.companions.m.as_ref().filter(|m| {
        let ok = m.cells.len() == 1 && m.cells[0].index_x == c.index_x && m.cells[0].index_z == c.index_z && m.cells[0].attribute.len() == CELLS_SIZE;
        if !ok {
            warnings.push(".m does not match the cell, attributes taken from the .map".into());
        }
        ok
    });
    let ms = opts.companions.ms.as_ref().filter(|m| m.amb_maps.first().map_or(false, |a| a.len() == CELLS_SIZE));
    let fwd = map_to_mcl_sections(map, &ForwardAux { heights2: None, ms, msr: opts.companions.msr.as_ref(), m })?;

    // textures: image files of the table (index 0 = NULL placeholder)
    let mut textures = Vec::with_capacity(map.textures.len());
    let mut missing = 0;
    for (i, t) in map.textures.iter().enumerate() {
        let name = mcl::decode_cp949(&t.filename);
        if i == 0 || name.is_empty() || name.eq_ignore_ascii_case("null") {
            textures.push(Vec::new());
            continue;
        }
        let blob = opts.texture_dirs.iter().find_map(|d| find_file(d, &name)).map(|p| texture_dds(&p));
        match blob {
            Some(Ok(b)) => textures.push(b),
            Some(Err(e)) => {
                warnings.push(format!("texture {i} ({name}): {e}; left empty"));
                missing += 1;
                textures.push(Vec::new());
            }
            None => {
                warnings.push(format!("texture {i} ({name}) not found in the texture folders; left empty"));
                missing += 1;
                textures.push(Vec::new());
            }
        }
    }
    if opts.texture_dirs.is_empty() && map.textures.len() > 1 {
        notes.push("no texture folder given: all ground textures are empty (set --textures / Data\\MapTexture)".into());
    }

    // colour maps: colour x lightmap, DXT1 without mips as the client expects
    let color_maps = fwd
        .colour
        .iter()
        .map(|px| {
            let mut img = Image::new(256, 256);
            for (k, p) in px.iter().enumerate() {
                img.set(k % 256, k / 256, *p);
            }
            dxt::encode_dxt1(&img, &dds_header(256, 256, 1))
        })
        .collect();

    // stuff table with model bounds (not stored in the .map)
    let mut unknown_bounds = 0;
    let stuffs: Vec<Stuff> = map
        .stuffs
        .iter()
        .map(|name| {
            let b = opts.bounds.and_then(|f| f(name));
            unknown_bounds += b.is_none() as usize;
            let (vmin, vmax) = b.unwrap_or(([0.0; 3], [0.0; 3]));
            Stuff { name: name.clone(), vmin, vmax }
        })
        .collect();
    if unknown_bounds > 0 {
        warnings.push(format!("{unknown_bounds} model(s) without a readable file: bounding box set to zero (needs the client Data\\Object folder)"));
    }

    // warps: rectangle of each warp object, full m_dwID as target
    let mut warps = Vec::new();
    for (i, o) in map.objects.iter().enumerate() {
        if let Some(t) = map.type_of(i).filter(|t| t.types & GT_WARP != 0) {
            let st = &stuffs[o.stuff_index as usize];
            warps.push(Warp { rect: warp_rect(o, (st.vmax != [0.0; 3]).then_some((st.vmin, st.vmax))), target: t.id as i32 });
        }
    }
    if map.type_entries.as_ref().map_or(false, |t| t.iter().any(|t| usize::try_from(t.object_index).map_or(true, |i| i >= map.objects.len()))) {
        warnings.push("type entry for a non-existing object ignored".into());
    }

    let flag = (opts.version >= mcl::V_ENTITY_EX).then_some(0u8);
    let with_flag = |v: Vec<Placed>| v.into_iter().map(|p| Placed { flag, ..p }).collect::<Vec<_>>();
    // the editor inserts one null env object when the list is empty
    let env_objects = match map.env_objects.as_deref() {
        Some(v) if !v.is_empty() => v.iter().map(|e| mcl::EnvObject { name: e.model.clone(), min_time: e.min_time, max_time: e.max_time, frequency: e.frequency, auto_intensity: e.auto_intensity as u32 }).collect(),
        _ => vec![mcl::EnvObject { name: Vec::new(), min_time: 0.0, max_time: 0.0, frequency: 1, auto_intensity: 0 }],
    };

    let out = Mcl {
        header: mcl::Header {
            version: opts.version,
            md5: 0,
            map_style: map.map_style,
            env_flag: (opts.version >= mcl::V_ENV_EX).then_some(0),
            reflect_level: map.reflect_level,
            light: light_bytes(&map.light),
            fog_start: map.fog_start,
            fog_end: map.fog_end,
            fog_color: map.fog_color,
        },
        env_objects,
        textures,
        terrain_count: 1,
        index_x: c.index_x,
        index_z: c.index_z,
        height: fwd.heights.clone(), // Heightmap2 = Heightmap1: the stepable raise needs the model meshes
        attr: fwd.attr.clone(),
        color_maps,
        blocks: terrain_blocks(&fwd, (c.index_x, c.index_z)),
        stuffs,
        npcs: fwd.npcs.clone(),
        stepables: fwd.stepables.clone(),
        warps,
        entities: with_flag(fwd.entities.clone()),
        mobs: fwd.mobs.clone(),
        sound_map: fwd.sound_map.clone(),
        ambience_map: fwd.amb_map.clone(),
        ambience_sets: fwd.amb_sets.clone(),
        water: (map.water_operation, map.water_color, map.water_bump, map.water_speed),
        trailing: Vec::new(),
        sections: Vec::new(),
        loaded_digest: None,
    };
    // through the writer and reader: fills the section table and proves the result is a readable map
    let parsed = Mcl::parse(&out.to_bytes(&opts.file_name)).map_err(|e| bad(format!("generated .mcl is unreadable: {}", e.0)))?;

    notes.push(format!(
        "imported .map v{}: {} textures ({} without image), {} objects ({} entities, {} NPCs, {} stepables, {} warps), {} mob codes",
        map.version,
        map.textures.len(),
        missing,
        map.objects.len(),
        parsed.entities.len(),
        parsed.npcs.len(),
        parsed.stepables.len(),
        parsed.warps.len(),
        parsed.mobs.len()
    ));
    notes.push("Heightmap2 = editor heights (stepable raise not applied), lightmap merged into the colour map".into());
    if opts.companions.m.is_none() && opts.companions.ms.is_none() && opts.companions.msr.is_none() {
        notes.push("no .m/.ms/.msr beside the .map: no mob codes, ambience or attribute override".into());
    }
    Ok(Imported { mcl: parsed, warnings, notes })
}

/// Reads `path` (+ companions beside it) and imports it. Parse errors are returned, never panics.
pub fn load_map_as_mcl(path: &Path, opts: &mut ImportOptions) -> Result<Imported> {
    let map = MapFile::load(path)?;
    if opts.companions.m.is_none() && opts.companions.ms.is_none() && opts.companions.msr.is_none() {
        opts.companions = Companions::load_beside(path);
    }
    map_to_mcl(&map, opts)
}
