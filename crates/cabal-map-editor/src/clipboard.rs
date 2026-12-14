//! Entity clipboard as small JSON text (system clipboard friendly, works between maps and editor instances).
//! Positions are stored relative to the group pivot in x/z; Y stays as stored in the map (relative to the terrain), so a
//! pasted group keeps its heights above ground wherever it lands.
use cabal_map::edit::{Editor, NewEntity};
use cabal_map::mcl::{Mcl, A_DIM, CELL};
use serde_json::{json, Value};

pub const FORMAT: &str = "cabal-map-editor/entities";
const VERSION: u64 = 1;
const MAX_ITEMS: usize = 200_000;

#[derive(Clone, Debug, PartialEq)]
pub struct ClipItem {
    /// Model table name (relative to `Data\Object`), exactly as stored in the source map.
    pub model: String,
    /// x, y (relative to terrain), z; x and z relative to the pivot.
    pub pos: [f32; 3],
    pub rot: [f32; 4],
    pub scale: [f32; 3],
    pub bounds: Option<([f32; 3], [f32; 3])>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    /// World x/z of the pivot at copy time (for "paste in place").
    pub origin: [f32; 2],
    pub items: Vec<ClipItem>,
}

/// Copies `ids` out of the map; the pivot is the x/z centroid.
pub fn from_selection(m: &Mcl, ids: &[usize]) -> Clip {
    let n = ids.len().max(1) as f32;
    let (mut cx, mut cz) = (0.0, 0.0);
    for &i in ids {
        cx += m.entities[i].pos[0] / n;
        cz += m.entities[i].pos[2] / n;
    }
    let items = ids
        .iter()
        .map(|&i| {
            let e = &m.entities[i];
            let bounds = usize::try_from(e.stuff).ok().and_then(|s| m.stuffs.get(s)).map(|s| (s.vmin, s.vmax));
            ClipItem { model: m.stuff_name(e.stuff), pos: [e.pos[0] - cx, e.pos[1], e.pos[2] - cz], rot: e.rot, scale: e.scale, bounds }
        })
        .collect();
    Clip { origin: [cx, cz], items }
}

pub fn to_text(c: &Clip) -> String {
    let items: Vec<Value> = c
        .items
        .iter()
        .map(|i| {
            let mut v = json!({"model": i.model, "pos": i.pos, "rot": i.rot, "scale": i.scale});
            if let Some((lo, hi)) = i.bounds {
                v["bounds"] = json!([lo, hi]);
            }
            v
        })
        .collect();
    json!({"format": FORMAT, "version": VERSION, "origin": c.origin, "items": items}).to_string()
}

fn nums<const N: usize>(v: Option<&Value>) -> Option<[f32; N]> {
    let a = v?.as_array()?;
    if a.len() != N {
        return None;
    }
    let mut out = [0.0f32; N];
    for (o, x) in out.iter_mut().zip(a) {
        let f = x.as_f64()? as f32;
        if !f.is_finite() || f.abs() > 1.0e7 {
            return None;
        }
        *o = f;
    }
    Some(out)
}

/// Parses clipboard text; anything that is not an entity clip is an error (the clipboard may hold arbitrary text).
pub fn parse(text: &str) -> Result<Clip, String> {
    let t = text.trim();
    if !t.starts_with('{') {
        return Err("the clipboard does not hold copied entities".into());
    }
    let v: Value = serde_json::from_str(t).map_err(|_| "the clipboard does not hold copied entities".to_string())?;
    if v.get("format").and_then(|f| f.as_str()) != Some(FORMAT) {
        return Err("the clipboard does not hold copied entities".into());
    }
    if v.get("version").and_then(|f| f.as_u64()) != Some(VERSION) {
        return Err("copied entities have an unsupported version".into());
    }
    let arr = v.get("items").and_then(|a| a.as_array()).ok_or("copied entities have no item list")?;
    if arr.is_empty() || arr.len() > MAX_ITEMS {
        return Err(format!("copied entities: {} items (1..{} allowed)", arr.len(), MAX_ITEMS));
    }
    let origin = nums::<2>(v.get("origin")).unwrap_or([0.0; 2]);
    let mut items = Vec::with_capacity(arr.len());
    for (k, it) in arr.iter().enumerate() {
        let bad = |what: &str| format!("copied entity {}: bad {}", k, what);
        let model = it.get("model").and_then(|m| m.as_str()).filter(|m| !m.trim().is_empty() && m.len() < 512).ok_or_else(|| bad("model"))?.to_string();
        let pos = nums::<3>(it.get("pos")).ok_or_else(|| bad("pos"))?;
        let rot = nums::<4>(it.get("rot")).ok_or_else(|| bad("rot"))?;
        let scale = nums::<3>(it.get("scale")).filter(|s| s.iter().all(|x| *x > 0.0 && *x <= 1000.0)).ok_or_else(|| bad("scale"))?;
        let bounds = match it.get("bounds").and_then(|b| b.as_array()) {
            Some(b) if b.len() == 2 => Some((nums::<3>(b.first()).ok_or_else(|| bad("bounds"))?, nums::<3>(b.get(1)).ok_or_else(|| bad("bounds"))?)),
            _ => None,
        };
        items.push(ClipItem { model, pos, rot, scale, bounds });
    }
    Ok(Clip { origin, items })
}

/// Entities to add for a paste whose pivot lands on world (x, z); items that would leave the map are dropped (second value).
pub fn place(c: &Clip, target: [f32; 2]) -> (Vec<NewEntity>, usize) {
    let world = CELL * A_DIM as f32;
    let mut out = Vec::with_capacity(c.items.len());
    let mut dropped = 0;
    for i in &c.items {
        let (x, z) = (target[0] + i.pos[0], target[1] + i.pos[2]);
        if x < 0.0 || z < 0.0 || x >= world || z >= world {
            dropped += 1;
            continue;
        }
        out.push(NewEntity { model: i.model.clone(), pos: [x, i.pos[1], z], rot: i.rot, scale: i.scale, bounds: i.bounds });
    }
    (out, dropped)
}

/// Pastes as one undo step. Models missing from the table are added once. Returns the new ids and the dropped count.
pub fn paste(ed: &mut Editor, c: &Clip, target: [f32; 2]) -> Result<(Vec<usize>, usize), String> {
    let (items, dropped) = place(c, target);
    if items.is_empty() {
        return Err("nothing to paste: every copied entity would land outside the map".into());
    }
    let first = ed.mcl.entities.len();
    ed.add_entities(&items).map_err(|e| e.0)?;
    Ok(((first..first + items.len()).collect(), dropped))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cabal_map::mcl::decode_cp949;
    use cabal_map::testdata::tiny_mcl;

    #[test]
    fn text_round_trip_keeps_relative_layout_and_heights() {
        let m = tiny_mcl();
        let clip = from_selection(&m, &[0, 1, 5]);
        let back = parse(&to_text(&clip)).unwrap();
        assert_eq!(clip, back);
        // x/z are relative to the centroid and sum to zero; y is the stored (relative) value
        let (sx, sz): (f32, f32) = back.items.iter().fold((0.0, 0.0), |a, i| (a.0 + i.pos[0], a.1 + i.pos[2]));
        assert!(sx.abs() < 0.01 && sz.abs() < 0.01);
        assert_eq!(back.items[1].pos[1], m.entities[1].pos[1]);
        assert_eq!(back.items[0].model, m.stuff_name(m.entities[0].stuff));
        assert!(back.items[0].bounds.is_some());
    }

    #[test]
    fn foreign_or_garbage_clipboard_text_is_refused() {
        for t in [
            "",
            "hello world",
            "{",
            "[1,2,3]",
            "{\"format\": \"something else\", \"version\": 1, \"items\": []}",
            "{\"format\": \"cabal-map-editor/entities\", \"version\": 2, \"items\": []}",
            "{\"format\": \"cabal-map-editor/entities\", \"version\": 1, \"items\": []}",
            "{\"format\": \"cabal-map-editor/entities\", \"version\": 1, \"items\": [{\"model\": \"a.EBM\"}]}",
            "{\"format\": \"cabal-map-editor/entities\", \"version\": 1, \"items\": [{\"model\": \"\", \"pos\": [0,0,0], \"rot\": [0,0,0,1], \"scale\": [1,1,1]}]}",
            "{\"format\": \"cabal-map-editor/entities\", \"version\": 1, \"items\": [{\"model\": \"a\", \"pos\": [0,0,1e30], \"rot\": [0,0,0,1], \"scale\": [1,1,1]}]}",
            "{\"format\": \"cabal-map-editor/entities\", \"version\": 1, \"items\": [{\"model\": \"a\", \"pos\": [0,0,0], \"rot\": [0,0,0,1], \"scale\": [0,1,1]}]}",
            "{\"format\": \"cabal-map-editor/entities\", \"version\": 1, \"items\": [{\"model\": \"a\", \"pos\": [0,0], \"rot\": [0,0,0,1], \"scale\": [1,1,1]}]}",
            "{\"format\": \"cabal-map-editor/entities\", \"version\": 1, \"items\": [{\"model\": \"a\", \"pos\": [\"x\",0,0], \"rot\": [0,0,0,1], \"scale\": [1,1,1]}]}",
        ] {
            assert!(parse(t).is_err(), "{t:?} must be refused");
        }
        // a well-formed one parses; unknown extra keys are ignored
        let ok = "{\"format\": \"cabal-map-editor/entities\", \"version\": 1, \"extra\": 5, \"items\": [{\"model\": \"a.EBM\", \"pos\": [0,0,0], \"rot\": [0,0,0,1], \"scale\": [1,1,1]}]}";
        assert_eq!(parse(ok).unwrap().items.len(), 1);
    }

    #[test]
    fn paste_places_relative_to_the_target_and_is_one_undo_step() {
        let m = tiny_mcl();
        let clip = from_selection(&m, &[0, 1, 2]);
        let mut ed = Editor::new(tiny_mcl());
        let n = ed.mcl.entities.len();
        let (ids, dropped) = paste(&mut ed, &clip, [10_000.0, 12_000.0]).unwrap();
        assert_eq!((ids.clone(), dropped), ((n..n + 3).collect::<Vec<_>>(), 0));
        assert_eq!(ed.undo_depth(), (1, 0));
        for (k, &i) in ids.iter().enumerate() {
            let (a, b) = (&ed.mcl.entities[i], &clip.items[k]);
            assert_eq!(a.pos, [10_000.0 + b.pos[0], b.pos[1], 12_000.0 + b.pos[2]]);
            assert_eq!(a.stuff, m.entities[k].stuff, "same model table entry, no duplicates");
        }
        assert_eq!(ed.mcl.stuffs.len(), m.stuffs.len());
        ed.undo().unwrap();
        assert_eq!(ed.mcl.entities.len(), n);
        // in place = the copy origin
        let (ids, _) = paste(&mut ed, &clip, clip.origin).unwrap();
        for (k, &i) in ids.iter().enumerate() {
            assert!((ed.mcl.entities[i].pos[0] - m.entities[k].pos[0]).abs() < 0.01);
        }
    }

    #[test]
    fn paste_into_another_map_adds_missing_models_once() {
        let src = tiny_mcl();
        let clip = from_selection(&src, &[0, 3, 6, 9, 1]);
        // target map without models or entities
        let mut ed = Editor::new(tiny_mcl());
        ed.clear(&["entities", "npcs", "stepables"]).unwrap();
        ed.prune_models().unwrap();
        assert!(ed.mcl.stuffs.is_empty());
        let (ids, _) = paste(&mut ed, &clip, [5000.0, 5000.0]).unwrap();
        assert_eq!(ids.len(), 5);
        // house (x4) and tree (x1): two entries, in the form the source used
        let names: Vec<String> = ed.mcl.stuffs.iter().map(|s| decode_cp949(&s.name)).collect();
        assert_eq!(names, vec!["Object\\test\\house.EBM", "Object\\test\\tree.EBM"]);
        assert_eq!(ed.mcl.stuffs[0].vmax, src.stuffs[0].vmax);
        // pasting again reuses the entries
        paste(&mut ed, &clip, [8000.0, 8000.0]).unwrap();
        assert_eq!(ed.mcl.stuffs.len(), 2);
        assert_eq!(ed.mcl.entities.len(), 10);
    }

    #[test]
    fn paste_near_the_map_edge_drops_what_does_not_fit() {
        let m = tiny_mcl();
        let clip = from_selection(&m, &[0, 3]);
        let (items, dropped) = place(&clip, [25_550.0, 2000.0]);
        // the two items are 3000 apart in x: the one on the far side leaves the map
        assert_eq!((items.len(), dropped), (1, 1));
        let mut ed = Editor::new(tiny_mcl());
        let before = ed.mcl.entities.len();
        assert!(paste(&mut ed, &clip, [-1.0e6, 0.0]).is_err());
        assert_eq!(ed.mcl.entities.len(), before);
        assert_eq!(ed.undo_depth(), (0, 0));
    }
}
