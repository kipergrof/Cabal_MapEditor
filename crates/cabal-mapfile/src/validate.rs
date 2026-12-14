//! Offline re-implementation of the checks and file accesses the original editor performs when it opens a `.map`
//! (+ the `.m` / `.ms` / `.msr` companions), so a `.map` can be judged without the editor.
//! Severity: Error = the editor aborts, crashes or silently drops data while opening; Warning = the editor shows a
//! dialog, or breaks later (model/texture missing at Prepare/render/export); Info = harmless / ignored by the editor.
use crate::companion::*;
use crate::io::Result;
use crate::map::*;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub severity: Severity,
    pub area: &'static str,
    pub message: String,
}

pub fn issues_text(v: &[Issue]) -> String {
    let (e, w, i) = counts(v);
    let mut s = format!("{e} error(s), {w} warning(s), {i} info\n");
    for x in v {
        s += &format!("{:?} [{}] {}\n", x.severity, x.area, x.message);
    }
    s
}

pub fn counts(v: &[Issue]) -> (usize, usize, usize) {
    let c = |s| v.iter().filter(|i| i.severity == s).count();
    (c(Severity::Error), c(Severity::Warning), c(Severity::Info))
}

/// Folder layout the editor reads from (`Data\`).
#[derive(Clone, Debug)]
pub struct DataPaths {
    pub data: PathBuf,
    pub map_texture: PathBuf,
    /// extra folder searched for textures (new `w<NN>_` files before they are copied in)
    pub extra_texture: Option<PathBuf>,
    pub object: PathBuf,
    pub monster_dat: PathBuf,
    pub env: PathBuf,
}

impl DataPaths {
    pub fn from_data(data: &Path) -> Self {
        DataPaths {
            data: data.to_path_buf(),
            map_texture: data.join("MapTexture"),
            extra_texture: None,
            object: data.join("Object"),
            monster_dat: data.join("Monster").join("mob.dat"),
            env: data.join("Env"),
        }
    }
}

fn cp(b: &[u8]) -> String {
    cabal_map::mcl::decode_cp949(b)
}

/// Case-insensitive path resolution (Windows semantics) below `base`; `rel` uses `\` or `/`.
pub fn find_ci(base: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = base.to_path_buf();
    for part in rel.split(['\\', '/']).filter(|p| !p.is_empty() && *p != ".") {
        let want = part.to_ascii_lowercase();
        let direct = cur.join(part);
        if direct.exists() {
            cur = direct;
            continue;
        }
        let found = std::fs::read_dir(&cur).ok()?.filter_map(|e| e.ok()).find(|e| e.file_name().to_string_lossy().to_ascii_lowercase() == want)?;
        cur = found.path();
    }
    if cur == base { None } else { Some(cur) }
}

const MODEL_EXTS: [&str; 15] = ["ebm", "ebs", "efx", "eps", "egs", "ewt", "gls", "ech", "els", "ebd", "elt", "efk", "edt", "mfx", "esd"];
const IMAGE_EXTS: [&str; 5] = ["bmp", "jpg", "jpeg", "tga", "png"];

/// Number of combo-box entries the editor builds from `Monster\mob.dat` (loop quirk: one extra empty entry at EOF).
pub fn mob_combo_count(len: u64) -> u64 {
    let mut k = 0;
    while 164 * k + 60 < len {
        k += 1;
    }
    k + 1
}

pub fn open_check(map: &MapFile, data_dir: &Path) -> Vec<Issue> {
    open_check_paths(map, &DataPaths::from_data(data_dir))
}

pub fn open_check_paths(map: &MapFile, p: &DataPaths) -> Vec<Issue> {
    let mut v = Vec::new();
    let mut add = |severity, area, message: String| v.push(Issue { severity, area, message });
    use Severity::*;

    if map.version != 2 && map.version != 3 {
        add(Error, "version", format!("version {} (editor accepts 2 and 3)", map.version));
    }
    if !map.trailing.is_empty() {
        add(Info, "layout", format!("{} trailing bytes after the env objects are ignored", map.trailing.len()));
    }
    for (name, vals) in [("eye", &map.eye[..]), ("lookat", &map.lookat[..]), ("reflect/fog", &[map.reflect_level, map.fog_start, map.fog_end][..])] {
        if vals.iter().any(|f| !f.is_finite()) {
            add(Error, "header", format!("{name} not finite"));
        }
    }
    if map.light.kind != 3 {
        add(Info, "light", format!("light type {} (directional = 3)", map.light.kind));
    }

    // textures
    let nt = map.textures.len();
    if nt == 0 {
        add(Error, "textures", "empty texture table (TextureManager[0] is read unconditionally)".into());
    }
    for (i, t) in map.textures.iter().enumerate() {
        if t.index != i as i32 {
            add(Warning, "textures", format!("entry {i}: index field {} != position", t.index));
        }
        if !(1..=2).contains(&t.coord_size) {
            add(Error, "textures", format!("entry {i}: CoordSize {} (export indexes bExist[CoordSize-1], only 1/2 valid)", t.coord_size));
        }
        if t.area_texture > 1 {
            add(Info, "textures", format!("entry {i}: bAreaTexture byte {}", t.area_texture));
        }
        let name = cp(&t.filename);
        if i == 0 {
            if name != "NULL" {
                add(Warning, "textures", format!("entry 0 is {name:?}, the editor expects the NULL placeholder"));
            }
            continue;
        }
        if name.is_empty() {
            add(Warning, "textures", format!("entry {i}: empty file name (open dialog is shown)"));
            continue;
        }
        let found = find_ci(&p.map_texture, &name).filter(|f| f.is_file()).or_else(|| p.extra_texture.as_ref().and_then(|d| find_ci(d, &name)).filter(|f| f.is_file()));
        let Some(file) = found else {
            add(Warning, "textures", format!("entry {i}: MapTexture\\{name} not found (open dialog is shown, entry kept)"));
            continue;
        };
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if !IMAGE_EXTS.contains(&ext.as_str()) {
            add(Warning, "textures", format!("entry {i}: {name}: extension .{ext} not a D3DX-loadable image here"));
            continue;
        }
        match image::open(&file) {
            Ok(im) => {
                let (w, h) = (im.width(), im.height());
                if !w.is_power_of_two() || !h.is_power_of_two() {
                    add(Warning, "textures", format!("entry {i}: {name} is {w}x{h}, not a power of two"));
                }
                if w > 2048 || h > 2048 {
                    add(Warning, "textures", format!("entry {i}: {name} is {w}x{h}, larger than 2048"));
                }
            }
            Err(e) => add(Error, "textures", format!("entry {i}: {name} cannot be decoded: {e}")),
        }
    }

    // area / join tables
    if map.area_infos.len() > 100_000 {
        add(Info, "area", format!("area table has {} entries (> 100000: editor skips it as the 2005 bug)", map.area_infos.len()));
    } else if map.version == 3 {
        let bad = map.area_infos.iter().filter(|a| a.iter().any(|&x| x < 0 || x as usize >= nt)).count();
        if bad > 0 {
            add(Info, "area", format!("{bad} area entries reference textures outside the table (junk of the 2005 bug; real samples have up to 321k, the editor tolerates it)"));
        }
    }
    let bad = map.join_infos.iter().filter(|a| a.iter().any(|&x| x < 0 || x as usize >= nt)).count();
    if bad > 0 {
        add(Warning, "area", format!("{bad} join entries reference textures outside the table"));
    }

    // terrain cells
    if map.cells.is_empty() {
        add(Error, "cells", "no terrain cell (TerrainList[0] is used throughout)".into());
    }
    for (ci, c) in map.cells.iter().enumerate() {
        if c.height.len() != HEIGHT_N || c.tile1.len() != CELLS_SIZE || c.tile2.len() != CELLS_SIZE || c.alpha.len() != HEIGHT_N || c.attribute.len() != CELLS_SIZE || c.colormap.len() != 64 * BLOCK_N || c.lightmap.len() != 64 * BLOCK_N {
            add(Error, "cells", format!("cell {ci}: array sizes wrong"));
            continue;
        }
        if map.cells.iter().take(ci).any(|o| o.index_x == c.index_x && o.index_z == c.index_z) {
            add(Warning, "cells", format!("cell {ci}: duplicate index ({},{})", c.index_x, c.index_z));
        }
        if c.index_x < 0 || c.index_z < 0 {
            add(Warning, "cells", format!("cell {ci}: negative index ({},{})", c.index_x, c.index_z));
        }
        let nan = c.height.iter().filter(|h| !h.is_finite()).count();
        if nan > 0 {
            add(Error, "cells", format!("cell {ci}: {nan} non-finite heights"));
        }
        let low = c.height.iter().filter(|&&h| h < -200.0).count();
        if low > 0 {
            add(Info, "cells", format!("cell {ci}: {low} heights below -200 are clamped on load"));
        }
        let big1 = c.tile1.iter().filter(|&&t| t as usize >= nt).count();
        let big2 = c.tile2.iter().filter(|&&t| t as usize >= nt).count();
        if big1 + big2 > 0 {
            add(Warning, "cells", format!("cell {ci}: {big1} tile1 / {big2} tile2 values >= texture count {nt} (export maps them to 0, rendering indexes out of range)"));
        }
    }

    // stuffs
    for (i, s) in map.stuffs.iter().enumerate() {
        let name = cp(s);
        if name.is_empty() {
            add(Error, "stuffs", format!("stuff {i}: empty path"));
            continue;
        }
        let ext = name.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
        let is_model = MODEL_EXTS.contains(&ext.as_str());
        if find_ci(&p.object, &name).filter(|f| f.is_file()).is_none() && !Path::new(&name).is_file() {
            add(Warning, "stuffs", format!("stuff {i}: Object\\{name} not found (breaks at Prepare/render and in SaveMCL){}", if is_model { "" } else { " [unknown extension: billboard texture]" }));
        }
    }
    let ns = map.stuffs.len();
    let mut bad_obj = 0;
    for (i, o) in map.objects.iter().enumerate() {
        if o.stuff_index < 0 || o.stuff_index as usize >= ns {
            bad_obj += 1;
            if bad_obj <= 5 {
                add(Error, "objects", format!("object {i}: stuff index {} outside 0..{ns} (StuffManager[index] raises)", o.stuff_index));
            }
        }
        // negative scale = mirrored model, legal (real samples have hundreds); zero collapses the model
        if o.scale.iter().any(|&s| s == 0) {
            add(Warning, "objects", format!("object {i}: scale {:?} has a zero axis", o.scale));
        }
    }
    if bad_obj > 5 {
        add(Error, "objects", format!("... {bad_obj} objects with a bad stuff index in total"));
    }
    match &map.type_entries {
        None => add(Info, "types", "no type-entry section (editor skips it, all objects plain)".into()),
        Some(te) => {
            let mut seen = std::collections::HashSet::new();
            for t in te {
                if t.object_index < 0 || t.object_index as usize >= map.objects.len() {
                    add(Error, "types", format!("type entry for object {} outside 0..{} (ObjectManager[index] raises)", t.object_index, map.objects.len()));
                    continue;
                }
                if !seen.insert(t.object_index) {
                    add(Warning, "types", format!("object {} has two type entries (last wins)", t.object_index));
                }
                if t.types & 0x00FF_FFFF & !0x1E != 0 {
                    add(Warning, "types", format!("object {}: unknown type bits {:#x}", t.object_index, t.types & 0x00FF_FFFF));
                }
            }
        }
    }
    match &map.env_objects {
        None => add(Info, "env", "no env-object section".into()),
        Some(eo) => {
            for (i, e) in eo.iter().enumerate() {
                let name = cp(&e.model);
                if name.is_empty() {
                    continue;
                }
                if !Path::new(&name).is_file() && find_ci(&p.data, &name).filter(|f| f.is_file()).is_none() {
                    add(Warning, "env", format!("env object {i}: Data\\{name} not found"));
                }
            }
        }
    }
    v
}

/// Everything around the `.map` file on disk: companion files, mob codes, sky.
pub fn check_files(map_path: &Path, data_dir: &Path, extra_textures: Option<&Path>) -> Result<Vec<Issue>> {
    let map = MapFile::load(map_path)?;
    let mut paths = DataPaths::from_data(data_dir);
    paths.extra_texture = extra_textures.map(|p| p.to_path_buf());
    let mut v = open_check_paths(&map, &paths);
    v.extend(check_companions(&map, map_path, &paths));
    Ok(v)
}

/// Same as `check_files` with explicit folder overrides.
pub fn check_with_paths(map_path: &Path, paths: &DataPaths) -> Result<Vec<Issue>> {
    let map = MapFile::load(map_path)?;
    let mut v = open_check_paths(&map, paths);
    v.extend(check_companions(&map, map_path, paths));
    Ok(v)
}

pub fn check_companions(map: &MapFile, map_path: &Path, paths: &DataPaths) -> Vec<Issue> {
    let mut v = Vec::new();
    let mut add = |severity, area, message: String| v.push(Issue { severity, area, message });
    use Severity::*;
    let stem = map_path.file_stem().unwrap().to_string_lossy().to_string();
    if !stem.to_ascii_lowercase().starts_with("world_") || stem[6..].parse::<u32>().is_err() {
        add(Info, "name", format!("{stem}: the editor's server-map step derives the world number from `world_NN`"));
    }
    let sky = paths.env.join(format!("{stem}.dds"));
    if !sky.exists() {
        add(Info, "sky", format!("{} missing (sky texture load result is ignored)", sky.display()));
    }

    // .msr (optional): only the mob part is read by OpenFile
    let msr_p = map_path.with_extension("msr");
    if msr_p.exists() {
        match std::fs::read(&msr_p).map_err(crate::io::Error::from).and_then(|d| MsrFile::parse(&d)) {
            Ok(msr) => {
                match std::fs::metadata(&paths.monster_dat) {
                    Ok(md) => {
                        let n = mob_combo_count(md.len());
                        for g in &msr.mobs {
                            if g.code < 0 || g.code as u64 >= n {
                                add(Error, "msr", format!("mob code {} outside the mob combo box (0..{n}): cbMobList.Items[code] raises while opening", g.code));
                            }
                        }
                    }
                    Err(_) => {
                        if !msr.mobs.is_empty() {
                            add(Warning, "msr", format!("{} not found: mob combo box is empty, any mob code raises", paths.monster_dat.display()));
                        }
                    }
                }
                let (npcs, warps) = MsrFile::npcs_warps_from_map(map);
                if npcs != msr.npcs || warps != msr.warps {
                    add(Warning, "msr", "NPC/WARP lines differ from what the editor derives from the .map objects".into());
                }
                for g in &msr.mobs {
                    if g.declared_ranges.is_some() {
                        add(Warning, "msr", format!("mob {} declares more ranges than present (swallows the NPC header)", g.code));
                    }
                }
            }
            Err(e) => add(Warning, "msr", format!("not parseable by the strict reader: {e}")),
        }
    } else {
        add(Info, "msr", "absent: editor skips mob areas, SaveMSR writes it later".into());
    }

    // .m overrides the attribute
    let m_p = map_path.with_extension("m");
    if m_p.exists() {
        match std::fs::read(&m_p).map_err(crate::io::Error::from).and_then(|d| MFile::parse(&d)) {
            Ok(m) => {
                if m.cells.len() < map.cells.len() {
                    add(Error, "m", format!(".m has {} cells, map {} (short read leaves attributes unset)", m.cells.len(), map.cells.len()));
                }
                for (i, c) in map.cells.iter().enumerate() {
                    match m.cells.get(i) {
                        Some(mc) if mc.index_x != c.index_x || mc.index_z != c.index_z => add(Error, "m", format!("cell {i}: .m index ({},{}) != map ({},{}) -> warning dialog, attributes not loaded", mc.index_x, mc.index_z, c.index_x, c.index_z)),
                        Some(mc) if mc.attribute != c.attribute => add(Info, "m", format!("cell {i}: .m attributes differ from the .map ones in {} cells (.m wins)", mc.attribute.iter().zip(&c.attribute).filter(|(a, b)| a != b).count())),
                        _ => {}
                    }
                }
            }
            Err(e) => add(Error, "m", format!("not parseable: {e}")),
        }
    } else {
        add(Info, "m", "absent: map attributes are used".into());
    }

    // .ms: silently ignored when the first block is short
    let ms_p = map_path.with_extension("ms");
    if ms_p.exists() {
        match std::fs::read(&ms_p) {
            Ok(d) => {
                if (d.len() as usize) < map.cells.len() * CELLS_SIZE {
                    add(Warning, "ms", "shorter than one 65536-byte block per cell: editor stops silently, no ambience loaded".into());
                } else if let Err(e) = MsFile::parse(&d, map.cells.len()) {
                    add(Warning, "ms", format!("set list not parseable: {e}"));
                }
            }
            Err(e) => add(Error, "ms", format!("{e}")),
        }
    } else {
        add(Info, "ms", "absent: no ambience".into());
    }
    v
}
