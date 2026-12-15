//! The open document: tool sessions (shared with the MCP code), GPU texture caches and derived draw data.
use crate::util::*;
use cabal_map::dxt;
use cabal_map::ground::{self, Combine, Ground};
use cabal_map::edit::Editor;
use cabal_map::mcl::*;
use cabal_map::surface::Surface;
use cabal_map_tools::{call_tool, Config, Sessions};
use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub struct EntFoot {
    pub id: usize,
    /// Footprint polygon (convex hull of the rotated model box) in cell coordinates.
    pub poly: Vec<[f32; 2]>,
    pub min: [f32; 2],
    pub max: [f32; 2],
    pub area: f32,
    pub col: [u8; 3],
}

#[derive(Default)]
struct Hashes {
    color: Vec<u64>,
    attr: u64,
    height: u64,
    ents: u64,
}

pub struct Doc {
    pub sess: Sessions,
    pub id: String,
    pub path: PathBuf,
    pub name: String,
    pub modified: bool,
    /// generated map that has never been written to disk: counts as modified until saved
    pub unsaved: bool,
    pub changed: bool,
    pub ver: u64,
    hashes: Hashes,
    pub block_tex: Vec<Option<TextureHandle>>,
    /// composed ground look per block for the 2D map (built on demand)
    pub ground_tex: Vec<Option<TextureHandle>>,
    ground_cpu: Option<Ground>,
    ground_keys: Vec<u64>,
    ground_tex_hash: u64,
    pub attr_tex: Option<TextureHandle>,
    pub shade_tex: Option<TextureHandle>,
    pub feet: Vec<EntFoot>,
    diff_stale: bool,
    /// visual ground heights (mesh vertex Y), refreshed with the document
    surface: Surface,
    /// cells (cx, cz) with a corner whose step layer is above the visual surface
    pub step_cells: Vec<(u8, u8)>,
    pub stuff_names: Vec<String>,
    pub thumbs: Vec<Option<TextureHandle>>,
}

pub fn world_number(name: &str) -> Option<u32> {
    let stem = name.rsplit(['\\', '/']).next()?.to_lowercase();
    stem.strip_prefix("world_")?.strip_suffix(".mcl")?.parse().ok()
}

impl Doc {
    pub fn open(path: &Path, cfg: Config, ctx: &egui::Context) -> Result<Doc, String> {
        let mut sess = Sessions::new(cfg);
        let args = json!({"path": path.to_string_lossy()});
        call_tool("map_open", &args, &mut sess)?;
        if cabal_map_tools::import::is_map_file(path) {
            // imported from a .map: named like the .mcl it will be saved as, and never "clean" until it is saved
            let mut d = Doc::from_session(sess, path.to_path_buf(), cabal_map_tools::import::mcl_name(path), ctx)?;
            d.unsaved = true;
            d.modified = true;
            return Ok(d);
        }
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Doc::from_session(sess, path.to_path_buf(), name, ctx)
    }

    /// A freshly generated map (`map_new` arguments); it has no file until Save As.
    pub fn new_map(args: &Value, cfg: Config, ctx: &egui::Context) -> Result<Doc, String> {
        let mut sess = Sessions::new(cfg);
        call_tool("map_new", args, &mut sess)?;
        let mut d = Doc::from_session(sess, PathBuf::from(cabal_map_tools::new_map::NEW_MAP_SOURCE), "new_map.mcl".into(), ctx)?;
        d.unsaved = true;
        d.modified = true;
        Ok(d)
    }

    /// A recovered copy as an unsaved document with its original name. When the original file is still there the
    /// document is opened from it, so Changes and Save As compare against it; the original is never written.
    pub fn recovered(original: &Path, name: &str, mcl: Mcl, cfg: Config, ctx: &egui::Context) -> Result<Doc, String> {
        let opened = if original.is_file() { Doc::open(original, cfg.clone(), ctx).ok() } else { None };
        let from_original = opened.is_some();
        let mut d = match opened {
            Some(d) => d,
            None => {
                let mut sess = Sessions::new(cfg);
                sess.open_recovered(mcl.clone(), original.to_path_buf());
                Doc::from_session(sess, original.to_path_buf(), name.to_string(), ctx)?
            }
        };
        let mut mcl = mcl;
        // the header md5 field is recomputed for the name the map is saved under
        mcl.loaded_digest = if from_original { d.ed().mcl.loaded_digest } else { None };
        d.ed_mut().mcl = mcl;
        d.name = name.to_string();
        d.unsaved = true;
        d.modified = true;
        d.changed = true;
        d.refresh(ctx);
        d.modified = true;
        Ok(d)
    }

    fn from_session(sess: Sessions, path: PathBuf, name: String, ctx: &egui::Context) -> Result<Doc, String> {
        let id = sess.last.clone().ok_or("open failed")?;
        let mut d = Doc {
            sess,
            id,
            path,
            name,
            modified: false,
            unsaved: false,
            changed: true,
            ver: 0,
            hashes: Hashes { color: vec![0; BLOCKS], ..Default::default() },
            block_tex: (0..BLOCKS).map(|_| None).collect(),
            ground_tex: (0..BLOCKS).map(|_| None).collect(),
            ground_cpu: None,
            ground_keys: vec![u64::MAX; BLOCKS],
            ground_tex_hash: 0,
            attr_tex: None,
            shade_tex: None,
            feet: Vec::new(),
            diff_stale: false,
            surface: Surface { h: Vec::new() },
            step_cells: Vec::new(),
            stuff_names: Vec::new(),
            thumbs: Vec::new(),
        };
        d.refresh(ctx);
        d.modified = false;
        Ok(d)
    }

    pub fn ed(&self) -> &Editor {
        &self.sess.sessions[&self.id].ed
    }
    pub fn ed_mut(&mut self) -> &mut Editor {
        &mut self.sess.sessions.get_mut(&self.id).unwrap().ed
    }
    pub fn mcl(&self) -> &Mcl {
        &self.ed().mcl
    }
    pub fn orig_bytes(&self) -> &[u8] {
        &self.sess.sessions[&self.id].orig_bytes
    }

    /// Calls a shared MCP tool on this document and marks it changed.
    pub fn tool(&mut self, name: &str, args: Value) -> cabal_map_tools::ToolResult {
        let mut a = args;
        if let Some(o) = a.as_object_mut() {
            o.remove("map");
        }
        let r = call_tool(name, &a, &mut self.sess);
        self.changed = true;
        r
    }

    /// Re-derives textures/overlays for whatever changed since the last call (cheap hashes decide).
    pub fn refresh(&mut self, ctx: &egui::Context) {
        if !self.changed {
            // the diff is skipped during a stroke (it clones nothing but walks every entity), so catch up after it
            if self.diff_stale && !self.sess.sessions[&self.id].ed.in_stroke() {
                self.diff_stale = false;
                self.modified = self.unsaved || !self.sess.sessions[&self.id].ed.diff().is_empty();
            }
            return;
        }
        self.changed = false;
        self.ver += 1;
        let mcl = &self.sess.sessions[&self.id].ed.mcl;
        self.surface = Surface::of(mcl);
        self.step_cells.clear();
        for cx in 0..A_DIM {
            for cz in 0..A_DIM {
                let up = |x: usize, z: usize| mcl.hget(x, z) - self.surface.at(x, z) > 1.0;
                if up(cx, cz) || up(cx + 1, cz) || up(cx, cz + 1) || up(cx + 1, cz + 1) {
                    self.step_cells.push((cx as u8, cz as u8));
                }
            }
        }
        for j in 0..BLOCKS {
            let h = hash_bytes(&mcl.color_maps[j]);
            if h != self.hashes.color[j] || self.block_tex[j].is_none() {
                self.hashes.color[j] = h;
                let img = match dxt::decode_dxt1(&mcl.color_maps[j]) {
                    Ok(i) => ColorImage::from_rgb([i.w, i.h], &i.rgb),
                    Err(_) => ColorImage::filled([8, 8], egui::Color32::from_gray(50)),
                };
                match &mut self.block_tex[j] {
                    Some(t) => t.set(img, TextureOptions::LINEAR),
                    None => self.block_tex[j] = Some(ctx.load_texture(format!("cm{}", j), img, TextureOptions::LINEAR)),
                }
            }
        }
        let ah = hash_u32s(&mcl.attr);
        if ah != self.hashes.attr || self.attr_tex.is_none() {
            self.hashes.attr = ah;
            let mut px = vec![egui::Color32::TRANSPARENT; A_DIM * A_DIM];
            for cz in 0..A_DIM {
                for cx in 0..A_DIM {
                    let a = mcl.aget(cx, cz);
                    px[cz * A_DIM + cx] = if a & 1 != 0 {
                        egui::Color32::from_rgba_unmultiplied(230, 30, 30, 80)
                    } else if a & 0x04 != 0 {
                        egui::Color32::from_rgba_unmultiplied(240, 220, 40, 55)
                    } else if a & 0x02 != 0 {
                        egui::Color32::from_rgba_unmultiplied(60, 120, 255, 55)
                    } else if a & 0x18 != 0 {
                        egui::Color32::from_rgba_unmultiplied(255, 150, 30, 55)
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                }
            }
            let img = ColorImage::new([A_DIM, A_DIM], px);
            match &mut self.attr_tex {
                Some(t) => t.set(img, TextureOptions::NEAREST),
                None => self.attr_tex = Some(ctx.load_texture("attr", img, TextureOptions::NEAREST)),
            }
        }
        let hh = hash_f32s(&self.surface.h);
        if hh != self.hashes.height || self.shade_tex.is_none() {
            self.hashes.height = hh;
            // hillshade from the height gradient along the (1,1) diagonal; 0.5 = flat
            let mut px = vec![egui::Color32::TRANSPARENT; A_DIM * A_DIM];
            for cz in 0..A_DIM {
                for cx in 0..A_DIM {
                    let sf = &self.surface;
                    let d = sf.at(cx, cz) - sf.at(cx + 1, cz + 1) + 0.5 * (sf.at(cx + 1, cz) - sf.at(cx, cz + 1));
                    let s = (0.5 + d / 160.0).clamp(0.0, 1.0);
                    let v = (s * 255.0) as u8;
                    px[cz * A_DIM + cx] = egui::Color32::from_rgba_unmultiplied(v, v, v, 255);
                }
            }
            let img = ColorImage::new([A_DIM, A_DIM], px);
            match &mut self.shade_tex {
                Some(t) => t.set(img, TextureOptions::LINEAR),
                None => self.shade_tex = Some(ctx.load_texture("shade", img, TextureOptions::LINEAR)),
            }
        }
        let mut eh: u64 = hash_f32s(&mcl.entities.iter().flat_map(|e| e.pos.into_iter().chain(e.rot).chain(e.scale)).collect::<Vec<_>>());
        eh ^= mcl.entities.iter().fold(0u64, |a, e| a.wrapping_mul(31).wrapping_add(e.stuff as u64));
        eh ^= (mcl.stuffs.len() as u64) << 40;
        if eh != self.hashes.ents || self.feet.len() != mcl.entities.len() {
            self.hashes.ents = eh;
            self.stuff_names = mcl.stuffs.iter().map(|s| decode_cp949(&s.name)).collect();
            self.feet = mcl.entities.iter().enumerate().map(|(i, e)| foot(mcl, i, e, &self.stuff_names)).collect();
        }
        let ed = &self.sess.sessions[&self.id].ed;
        if ed.in_stroke() {
            self.diff_stale = true;
            self.modified = true;
        } else {
            self.diff_stale = false;
            self.modified = self.unsaved || !ed.diff().is_empty();
        }
    }

    /// Brings the composed 2D ground images in line with the document; at most `budget` blocks per call.
    /// Returns true while blocks are still stale.
    pub fn refresh_ground2d(&mut self, ctx: &egui::Context, budget: usize) -> bool {
        let mcl = &self.sess.sessions[&self.id].ed.mcl;
        let mut th: u64 = mcl.textures.len() as u64;
        for t in &mcl.textures {
            th = th.rotate_left(13) ^ hash_bytes(t);
        }
        if self.ground_cpu.is_none() || th != self.ground_tex_hash {
            self.ground_cpu = Some(Ground::build(mcl));
            self.ground_tex_hash = th;
            self.ground_keys = vec![u64::MAX; BLOCKS];
        }
        let g = self.ground_cpu.as_mut().unwrap();
        let mut done = 0;
        for j in 0..BLOCKS {
            let key = ground::block_key(mcl, j) ^ hash_bytes(&mcl.color_maps[j]).rotate_left(17);
            if key == self.ground_keys[j] {
                continue;
            }
            if done >= budget {
                return true;
            }
            done += 1;
            g.refresh_block(mcl, j);
            self.ground_keys[j] = key;
            if let Some(img) = g.block_image(mcl, j, Combine::Modulate2x) {
                let ci = ColorImage::from_rgb([img.w, img.h], &img.rgb);
                match &mut self.ground_tex[j] {
                    Some(t) => t.set(ci, TextureOptions::LINEAR),
                    None => self.ground_tex[j] = Some(ctx.load_texture(format!("gr{}", j), ci, TextureOptions::LINEAR)),
                }
            }
        }
        false
    }

    pub fn thumb(&mut self, ctx: &egui::Context, i: usize) -> Option<TextureHandle> {
        let n = self.mcl().textures.len();
        if self.thumbs.len() != n {
            self.thumbs = (0..n).map(|_| None).collect();
        }
        if self.thumbs[i].is_none() {
            let img = dxt::decode_dxt1(&self.mcl().textures[i]).ok()?;
            let ci = ColorImage::from_rgb([img.w, img.h], &img.rgb);
            self.thumbs[i] = Some(ctx.load_texture(format!("tex{}", i), ci, TextureOptions::LINEAR));
        }
        self.thumbs[i].clone()
    }

    /// Step-layer height under world (x, z): what the client adds to an entity's Y and what characters stand on.
    pub fn ground(&self, x: f32, z: f32) -> f32 {
        ground_height(self.mcl(), x, z)
    }

    /// Visual ground (see `cabal_map::surface`): the surface that is drawn, picked and measured.
    pub fn surface(&self) -> &Surface {
        &self.surface
    }
}

/// Step-layer height as the client computes it (walking, entity base). The drawn ground is `Doc::surface`.
pub fn ground_height(m: &Mcl, x: f32, z: f32) -> f32 {
    crate::xform::client_height(m, x, z)
}

pub fn box_corners(mcl: &Mcl, e: &Placed) -> [[f32; 3]; 8] {
    let (lo, hi) = match usize::try_from(e.stuff).ok().and_then(|i| mcl.stuffs.get(i)) {
        Some(s) => (s.vmin, s.vmax),
        None => ([-50.0, 0.0, -50.0], [50.0, 100.0, 50.0]),
    };
    let mut out = [[0.0; 3]; 8];
    for (k, o) in out.iter_mut().enumerate() {
        let v = [
            if k & 1 == 0 { lo[0] } else { hi[0] } * e.scale[0],
            if k & 2 == 0 { lo[1] } else { hi[1] } * e.scale[1],
            if k & 4 == 0 { lo[2] } else { hi[2] } * e.scale[2],
        ];
        let r = rotate(e.rot, v);
        *o = [r[0] + e.pos[0], r[1] + e.pos[1], r[2] + e.pos[2]];
    }
    out
}

fn foot(mcl: &Mcl, id: usize, e: &Placed, names: &[String]) -> EntFoot {
    let pts: Vec<[f32; 2]> = box_corners(mcl, e).iter().map(|c| [c[0] / CELL, c[2] / CELL]).collect();
    let mut poly = hull(pts);
    if poly.len() < 3 {
        let (x, z) = (e.pos[0] / CELL, e.pos[2] / CELL);
        poly = vec![[x - 0.25, z - 0.25], [x + 0.25, z - 0.25], [x + 0.25, z + 0.25], [x - 0.25, z + 0.25]];
    }
    let (mut mn, mut mx) = ([f32::MAX; 2], [f32::MIN; 2]);
    for p in &poly {
        for k in 0..2 {
            mn[k] = mn[k].min(p[k]);
            mx[k] = mx[k].max(p[k]);
        }
    }
    let name = usize::try_from(e.stuff).ok().and_then(|i| names.get(i)).map(|s| s.as_str()).unwrap_or("");
    EntFoot { id, area: poly_area(&poly), poly, min: mn, max: mx, col: model_colour(name) }
}
