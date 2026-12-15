//! `map_new` / `cabal-map new`: argument handling shared by the CLI, the MCP tool and the GUI dialog.
use crate::{info_text, Out, Session, Sessions, ToolResult, A};
use cabal_map::edit::Editor;
use cabal_map::mcl::Mcl;
use cabal_map::new_map::{Donor, NewMapOptions};
use cabal_map::texture_src::TextureSource;
use serde_json::Value;
use std::path::PathBuf;

/// Shown instead of a file name for documents that were never on disk.
pub const NEW_MAP_SOURCE: &str = "<new map>";

#[derive(Clone, Debug)]
pub struct NewMapArgs {
    pub version: u32,
    pub height: f32,
    pub border: bool,
    /// PNG / BMP / DXT1 DDS files, appended after the donor textures.
    pub textures: Vec<PathBuf>,
    pub texture_size: Option<usize>,
    pub donor: Option<PathBuf>,
    /// Donor texture ids to take; `None` = the donor's whole texture table.
    pub donor_textures: Option<Vec<usize>>,
    /// Also copy the donor's light, fog, reflect level, map style and water.
    pub donor_env: bool,
    pub base_texture: Option<usize>,
}

impl Default for NewMapArgs {
    fn default() -> Self {
        NewMapArgs { version: 0x3EF, height: 0.0, border: false, textures: Vec::new(), texture_size: None, donor: None, donor_textures: None, donor_env: true, base_texture: None }
    }
}

pub fn parse_version(s: &str) -> Result<u32, String> {
    let t = s.trim();
    let v = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16),
        None => t.parse::<u32>().or_else(|_| u32::from_str_radix(t, 16)),
    };
    v.map_err(|_| format!("bad version '{s}' (0x3ED, 0x3EE or 0x3EF)"))
}

pub fn parse_id_list(s: &str) -> Result<Vec<usize>, String> {
    s.split(',').filter(|x| !x.trim().is_empty()).map(|x| x.trim().parse().map_err(|_| format!("bad texture id '{x}'"))).collect()
}

impl NewMapArgs {
    pub fn from_json(v: &Value) -> Result<NewMapArgs, String> {
        let a = A(v);
        let mut o = NewMapArgs::default();
        if let Some(x) = v.get("version") {
            o.version = match x {
                Value::String(s) => parse_version(s)?,
                Value::Number(n) => n.as_u64().ok_or("bad version")? as u32,
                _ => return Err("bad version".into()),
            };
        }
        o.height = a.f("height")?.unwrap_or(0.0);
        o.border = a.bool("border", false);
        o.texture_size = a.u("texture_size")?;
        o.base_texture = a.u("base_texture")?;
        o.donor = a.str("donor").map(PathBuf::from);
        o.donor_env = a.bool("donor_environment", true);
        match v.get("textures") {
            None | Some(Value::Null) => {}
            Some(Value::Array(l)) => {
                for t in l {
                    o.textures.push(PathBuf::from(t.as_str().ok_or("'textures' must be an array of file paths")?));
                }
            }
            _ => return Err("'textures' must be an array of file paths".into()),
        }
        match v.get("donor_textures") {
            None | Some(Value::Null) => {}
            Some(Value::Array(l)) => o.donor_textures = Some(l.iter().map(|t| t.as_u64().map(|n| n as usize).ok_or("'donor_textures' must be an array of integers")).collect::<Result<_, _>>()?),
            Some(Value::String(s)) => o.donor_textures = Some(parse_id_list(s)?),
            _ => return Err("'donor_textures' must be an array of integers".into()),
        }
        Ok(o)
    }

    pub fn build(&self) -> Result<Mcl, String> {
        let donor = match &self.donor {
            Some(p) => Some(Mcl::load(p).map_err(|e| e.0)?),
            None => None,
        };
        let textures = self.textures.iter().map(TextureSource::from_file).collect::<Result<Vec<_>, _>>().map_err(|e| e.0)?;
        let opts = NewMapOptions {
            version: self.version,
            height: self.height,
            border: self.border,
            textures,
            texture_size: self.texture_size,
            donor: donor.as_ref().map(|m| Donor { map: m, textures: self.donor_textures.clone(), environment: self.donor_env }),
            base_texture: self.base_texture,
        };
        Mcl::new_empty(&opts).map_err(|e| e.0)
    }
}

pub const CAVEAT: &str = "generated map: not loaded in the real client; its xdata.enc block checksum entry [40,552) must be created for the client to accept it";

impl Sessions {
    /// `map_new`: builds the map and opens it as the current session.
    pub(crate) fn new_map(&mut self, a: &A) -> ToolResult {
        let mcl = NewMapArgs::from_json(a.0)?.build()?;
        let orig_bytes = mcl.to_bytes("new_map.mcl");
        let mut ed = Editor::new(Mcl::parse(&orig_bytes).map_err(|e| e.0)?);
        ed.data_dir = self.cfg.data_dir.clone();
        self.counter += 1;
        let id = format!("m{}", self.counter);
        let sess = Session { ed, source: PathBuf::from(NEW_MAP_SOURCE), orig_bytes, server: None, bake: Default::default(), plan: None };
        let s = format!("created new map as session '{}'\n{}\n{}", id, info_text(&sess), CAVEAT);
        self.sessions.insert(id.clone(), sess);
        self.last = Some(id);
        Ok(vec![Out::Text(s)])
    }
}
