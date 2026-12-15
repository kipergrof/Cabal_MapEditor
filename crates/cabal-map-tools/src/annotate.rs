//! Review overlays for map_view: `plan` (design-plan regions as numbered boxes, legend in the text) and `facing`
//! (a short tick from every object toward its front). Vision models misjudge orientation in plain renders; layout
//! studies (SceneWeaver, LayoutVLM) add labelled boxes and facing arrows for the review loop.
use super::design_plan::{self, DesignPlan};
use super::Session;
use cabal_map::edit::Rect;
use cabal_map::group::rotate_vec;
use cabal_map::mcl::CELL;
use cabal_map::render::Mark;
use cabal_terraingen::Shape;
use std::path::Path;

const COLOURS: [[u8; 3]; 8] = [[255, 210, 40], [80, 220, 255], [255, 120, 220], [140, 255, 110], [255, 150, 60], [170, 140, 255], [255, 255, 255], [60, 255, 200]];
/// Objects drawn with a facing tick at most (more would hide the ground).
const MAX_TICKS: usize = 600;

fn bbox(s: &Shape) -> [f32; 4] {
    match s {
        Shape::Circle { cx, cz, r } => [cx - r, cz - r, cx + r, cz + r],
        Shape::Rect { x0, z0, x1, z1 } => [*x0 as f32, *z0 as f32, *x1 as f32 + 1.0, *z1 as f32 + 1.0],
        Shape::Polygon { points } => [
            points.iter().map(|p| p[0]).fold(f32::MAX, f32::min),
            points.iter().map(|p| p[1]).fold(f32::MAX, f32::min),
            points.iter().map(|p| p[0]).fold(f32::MIN, f32::max),
            points.iter().map(|p| p[1]).fold(f32::MIN, f32::max),
        ],
    }
}

pub fn plan_marks(plan: &DesignPlan) -> (Vec<Mark>, String) {
    let mut marks = Vec::new();
    let mut legend = String::from("\nplan regions (box number = region): ");
    for (i, r) in plan.regions.iter().enumerate() {
        let b = bbox(&r.shape);
        marks.push(Mark { x0: b[0], z0: b[1], x1: b[2], z1: b[3], colour: COLOURS[i % COLOURS.len()], label: (i + 1).to_string(), dot: false });
        legend += &format!("{} = {} ({}){}", i + 1, r.name, r.theme, if i + 1 < plan.regions.len() { "; " } else { "" });
    }
    (marks, legend)
}

/// A tick of three dots from each object's origin toward its front (local +Z).
pub fn facing_marks(s: &Session, rect: Rect) -> (Vec<Mark>, String) {
    let m = &s.ed.mcl;
    let mut marks = Vec::new();
    let mut n = 0;
    for e in &m.entities {
        let (cx, cz) = (e.pos[0] / CELL, e.pos[2] / CELL);
        if cx < rect.x0 as f32 || cx > rect.x1 as f32 + 1.0 || cz < rect.z0 as f32 || cz > rect.z1 as f32 + 1.0 {
            continue;
        }
        n += 1;
        if n > MAX_TICKS {
            continue;
        }
        let len = m.stuffs.get(e.stuff as usize).map_or(100.0, |st| ((st.vmax[2] - st.vmin[2]).abs() * e.scale[2].abs() * 0.6).clamp(80.0, 600.0));
        let f = rotate_vec(e.rot, [0.0, 0.0, len]);
        for (k, t) in [0.35f32, 0.7, 1.0].iter().enumerate() {
            let (x, z) = (cx + f[0] * t / CELL, cz + f[2] * t / CELL);
            let c = if k == 2 { [255, 60, 60] } else { [255, 255, 255] };
            marks.push(Mark { x0: x, z0: z, x1: x, z1: z, colour: c, label: String::new(), dot: true });
        }
    }
    let note = if n > MAX_TICKS { format!("\nfacing ticks (white -> red tip = front, local +Z) on the first {MAX_TICKS} of {n} objects; zoom in for the rest") } else { format!("\nfacing ticks (white -> red tip = front, local +Z) on {n} objects") };
    (marks, note)
}

/// Takes `plan` and `facing` out of an overlay list; returns the rest, the marks and text to add.
pub fn split(s: &Session, workspace: &Path, ov: &str, rect: Rect) -> Result<(String, Vec<Mark>, String), String> {
    let (mut keep, mut marks, mut text) = (Vec::new(), Vec::new(), String::new());
    for o in ov.split(',').map(str::trim).filter(|o| !o.is_empty()) {
        match o {
            "plan" => {
                let plan = design_plan::plan_for(workspace, s).ok_or("overlay 'plan': no design plan for this map (map_design_plan action=set)")?;
                let (m, t) = plan_marks(&plan);
                marks.extend(m);
                text += &t;
            }
            "facing" => {
                let (m, t) = facing_marks(s, rect);
                marks.extend(m);
                text += &t;
            }
            x => keep.push(x),
        }
    }
    Ok((keep.join(","), marks, text))
}
