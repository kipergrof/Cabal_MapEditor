//! Tool state and the brush operations. Everything goes through `Editor`, so undo/redo and the journal apply.
use cabal_map::edit::{Editor, FlattenTarget, HeightOp, Layer, Rect};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    Select,
    Add,
    Walk,
    Height,
    Floor,
    Paint,
    CloneColor,
    Texture,
    Scatter,
}

/// Hotkey of every tool (checked for duplicates and clashes by the test below).
pub const TOOL_KEYS: [(eframe::egui::Key, Tool); 9] = {
    use eframe::egui::Key;
    [(Key::V, Tool::Select), (Key::A, Tool::Add), (Key::S, Tool::Scatter), (Key::B, Tool::Walk), (Key::H, Tool::Height), (Key::T, Tool::Floor), (Key::P, Tool::Texture), (Key::C, Tool::Paint), (Key::K, Tool::CloneColor)]
};

impl Tool {
    pub const ALL: [Tool; 9] = [Tool::Select, Tool::Add, Tool::Scatter, Tool::Walk, Tool::Height, Tool::Floor, Tool::Texture, Tool::Paint, Tool::CloneColor];
    pub fn label(self) -> &'static str {
        match self {
            Tool::Select => "Select (V)",
            Tool::Add => "Add entity (A)",
            Tool::Walk => "Walkable brush (B)",
            Tool::Height => "Height brush (H)",
            Tool::Floor => "Floor texture (T)",
            Tool::Paint => "Colour paint (C)",
            Tool::CloneColor => "Colour clone (K)",
            Tool::Texture => "Texture brush (P)",
            Tool::Scatter => "Scatter models (S)",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Tool::Select => "Select",
            Tool::Add => "Add",
            Tool::Walk => "Walk",
            Tool::Height => "Height",
            Tool::Floor => "Floor",
            Tool::Paint => "Paint",
            Tool::CloneColor => "Clone",
            Tool::Texture => "Texture",
            Tool::Scatter => "Scatter",
        }
    }
    pub fn is_brush(self) -> bool {
        matches!(self, Tool::Walk | Tool::Height | Tool::Floor | Tool::Texture | Tool::Paint)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HeightMode {
    Raise,
    Lower,
    Flatten,
    Smooth,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CloneMode {
    PickSource,
    Paste,
}

#[derive(Clone)]
pub struct ToolState {
    pub tool: Tool,
    pub size: i32,
    pub circle: bool,
    pub rect_mode: bool,
    pub walk_blocked: bool,
    pub attr_bit: u32,
    pub height_mode: HeightMode,
    pub strength: f32,
    pub flatten_to: Option<f32>,
    pub tex_id: u32,
    pub layer: Layer,
    pub color: [u8; 3],
    pub opacity: f32,
    pub eyedropper: bool,
    pub clone_mode: CloneMode,
    pub clone_src: Option<Rect>,
    pub add_model: String,
    pub add_yaw: f32,
    pub add_scale: f32,
    pub tex: crate::texbrush::TexBrush,
}

impl Default for ToolState {
    fn default() -> Self {
        ToolState {
            tool: Tool::Select,
            size: 3,
            circle: true,
            rect_mode: false,
            walk_blocked: true,
            attr_bit: 1,
            height_mode: HeightMode::Raise,
            strength: 20.0,
            flatten_to: None,
            tex_id: 0,
            layer: Layer::Base,
            color: [180, 160, 120],
            opacity: 0.8,
            eyedropper: false,
            clone_mode: CloneMode::PickSource,
            clone_src: None,
            add_model: String::new(),
            add_yaw: 0.0,
            add_scale: 1.0,
            tex: Default::default(),
        }
    }
}

fn clamp_rect(x0: i32, z0: i32, x1: i32, z1: i32) -> Option<Rect> {
    let r = Rect::new(x0.max(0), z0.max(0), x1.min(255), z1.min(255));
    if r.x0 > r.x1 || r.z0 > r.z1 {
        None
    } else {
        Some(r)
    }
}

/// Footprint of a dab at `c` as row rects (circle) or a single square, clipped to the map.
pub fn dab_rects(c: (i32, i32), size: i32, circle: bool) -> Vec<Rect> {
    let r = (size - 1) / 2;
    if !circle || size <= 2 {
        let (a, b) = (size / 2, size - 1 - size / 2);
        return clamp_rect(c.0 - a, c.1 - a, c.0 + b, c.1 + b).into_iter().collect();
    }
    let rad = size as f32 / 2.0;
    let mut out = Vec::new();
    for dz in -(r + 1)..=(r + 1) {
        let y = dz as f32;
        if y.abs() > rad - 0.5 {
            continue;
        }
        let half = ((rad * rad - y * y).max(0.0)).sqrt().floor() as i32;
        let half = (half - if size % 2 == 0 { 1 } else { 0 }).max(0);
        if let Some(rc) = clamp_rect(c.0 - half, c.1 + dz, c.0 + half, c.1 + dz) {
            out.push(rc);
        }
    }
    out
}

pub fn bbox(rs: &[Rect]) -> Option<Rect> {
    let mut it = rs.iter();
    let f = it.next()?;
    Some(it.fold(*f, |a, r| Rect::new(a.x0.min(r.x0), a.z0.min(r.z0), a.x1.max(r.x1), a.z1.max(r.z1))))
}

/// Applies one brush dab / rect fill. Returns a short description when something was done.
pub fn apply(ed: &mut Editor, st: &ToolState, rects: &[Rect]) -> Result<String, String> {
    if rects.is_empty() {
        return Err("outside the map".into());
    }
    let e2s = |e: cabal_map::Error| e.0;
    match st.tool {
        Tool::Walk => {
            for r in rects {
                ed.set_attr_bit(*r, st.attr_bit, st.walk_blocked).map_err(e2s)?;
            }
            Ok(format!("attr bit 0x{:02x} {}", st.attr_bit, if st.walk_blocked { "set" } else { "cleared" }))
        }
        Tool::Height => match st.height_mode {
            HeightMode::Raise | HeightMode::Lower => {
                let d = if st.height_mode == HeightMode::Raise { st.strength } else { -st.strength };
                // row rects would share vertex rows and double-apply: one op on the bounding square
                ed.set_height(bbox(rects).unwrap(), HeightOp::Delta(d)).map_err(e2s)?;
                Ok(format!("height {:+}", d))
            }
            HeightMode::Flatten => {
                let t = st.flatten_to.map(FlattenTarget::Value).unwrap_or(FlattenTarget::Average);
                ed.flatten(bbox(rects).unwrap(), t).map_err(e2s)?;
                Ok("flatten".into())
            }
            HeightMode::Smooth => {
                let b = bbox(rects).unwrap();
                ed.smooth(b, 1).map_err(e2s)?;
                Ok("smooth".into())
            }
        },
        Tool::Floor => {
            for r in rects {
                ed.set_face_texture(*r, st.tex_id, st.layer).map_err(e2s)?;
            }
            Ok(format!("floor texture {}", st.tex_id))
        }
        Tool::Texture => crate::texbrush::apply(ed, st, rects),
        Tool::Paint => {
            let b = bbox(rects).unwrap();
            ed.paint_colormap(b, st.color, st.opacity).map_err(e2s)?;
            Ok("colour painted".into())
        }
        _ => Err("not a brush tool".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::Key;

    #[test]
    fn tool_hotkeys_are_unique_and_free() {
        // plain keys other features listen to: grid G, focus F, models M, rotate R (held), Home, Delete, End, Esc, walk F8, Enter, paging, arrows
        let taken = [Key::G, Key::F, Key::M, Key::R, Key::Home, Key::Delete, Key::End, Key::Escape, Key::F8, Key::Enter, Key::PageUp, Key::PageDown, Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight];
        for (i, (k, t)) in TOOL_KEYS.iter().enumerate() {
            assert!(!taken.contains(k), "{:?} clashes with another shortcut", k);
            assert!(TOOL_KEYS[i + 1..].iter().all(|(o, _)| o != k), "{:?} is bound twice", k);
            assert!(t.label().contains(&format!("({:?})", k)), "label of {:?} should name its key", t);
        }
        assert!(Tool::ALL.iter().all(|t| TOOL_KEYS.iter().any(|(_, u)| u == t)), "every tool has a key");
        assert_eq!(TOOL_KEYS.iter().find(|(_, t)| *t == Tool::Scatter).map(|x| x.0), Some(Key::S));
    }
}
