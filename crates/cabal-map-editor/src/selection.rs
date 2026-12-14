//! Entity selection set (pure logic): click / add / toggle, box hit test, select-same-model, name patterns.
use cabal_map::mcl::Mcl;
use std::collections::BTreeSet;

pub type P3 = [f32; 3];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SelMode {
    Replace,
    Add,
    Toggle,
}

impl SelMode {
    /// Shift = add, Ctrl = toggle (Ctrl wins when both are held).
    pub fn from_mods(shift: bool, ctrl: bool) -> SelMode {
        if ctrl {
            SelMode::Toggle
        } else if shift {
            SelMode::Add
        } else {
            SelMode::Replace
        }
    }
}

/// The set of selected entity ids plus the "last selected" one (the primary: properties panel, optional pivot).
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Selection {
    set: BTreeSet<usize>,
    last: Option<usize>,
}

impl Selection {
    pub fn len(&self) -> usize {
        self.set.len()
    }
    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }
    pub fn contains(&self, id: usize) -> bool {
        self.set.contains(&id)
    }
    /// Last selected entity (falls back to the highest id when that one was toggled off).
    pub fn primary(&self) -> Option<usize> {
        self.last.filter(|i| self.set.contains(i)).or_else(|| self.set.iter().next_back().copied())
    }
    /// Ids in ascending order.
    pub fn ids(&self) -> Vec<usize> {
        self.set.iter().copied().collect()
    }
    pub fn clear(&mut self) {
        self.set.clear();
        self.last = None;
    }
    pub fn set_single(&mut self, id: usize) {
        self.set.clear();
        self.set.insert(id);
        self.last = Some(id);
    }
    pub fn add(&mut self, id: usize) {
        self.set.insert(id);
        self.last = Some(id);
    }
    pub fn toggle(&mut self, id: usize) {
        if !self.set.remove(&id) {
            self.set.insert(id);
            self.last = Some(id);
        }
    }
    /// Applies a list of ids (e.g. a box result) in the given mode; the last id becomes the primary.
    pub fn apply(&mut self, mode: SelMode, ids: &[usize]) {
        if mode == SelMode::Replace {
            self.clear();
        }
        for &i in ids {
            match mode {
                SelMode::Toggle => self.toggle(i),
                _ => self.add(i),
            }
        }
    }
    /// Everything in `0..n` accepted by `keep` that is not selected now.
    pub fn invert(&mut self, n: usize, keep: impl Fn(usize) -> bool) {
        let next: BTreeSet<usize> = (0..n).filter(|&i| keep(i) && !self.set.contains(&i)).collect();
        self.last = next.iter().next_back().copied();
        self.set = next;
    }
    /// Drops ids that no longer exist.
    pub fn retain_below(&mut self, n: usize) {
        self.set.retain(|&i| i < n);
    }
}

/// Case-insensitive match. No wildcard: substring. `*` = any run, `?` = any character; the whole text must match, tried
/// against the full model path and its file name.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.to_lowercase(), text.to_lowercase());
    if p.is_empty() {
        return false;
    }
    if !p.contains(['*', '?']) {
        return t.contains(&p);
    }
    fn go(p: &[char], t: &[char]) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some(('*', rest)) => (0..=t.len()).any(|k| go(rest, &t[k..])),
            Some(('?', rest)) => !t.is_empty() && go(rest, &t[1..]),
            Some((c, rest)) => t.first() == Some(c) && go(rest, &t[1..]),
        }
    }
    let pc: Vec<char> = p.chars().collect();
    let name = t.rsplit(['\\', '/']).next().unwrap_or(&t);
    go(&pc, &t.chars().collect::<Vec<_>>()) || go(&pc, &name.chars().collect::<Vec<_>>())
}

/// Entities whose model path matches `pattern` and that pass `keep`.
pub fn by_pattern(m: &Mcl, pattern: &str, keep: impl Fn(usize) -> bool) -> Vec<usize> {
    let mut cache: std::collections::HashMap<i32, bool> = std::collections::HashMap::new();
    (0..m.entities.len())
        .filter(|&i| keep(i))
        .filter(|&i| {
            let s = m.entities[i].stuff;
            *cache.entry(s).or_insert_with(|| glob_match(pattern, &m.stuff_name(s)))
        })
        .collect()
}

/// Entities that use any model of the selected entities.
pub fn same_model(m: &Mcl, sel: &Selection, keep: impl Fn(usize) -> bool) -> Vec<usize> {
    let stuffs: BTreeSet<i32> = sel.set.iter().filter_map(|&i| m.entities.get(i)).map(|e| e.stuff).collect();
    (0..m.entities.len()).filter(|&i| keep(i) && stuffs.contains(&m.entities[i].stuff)).collect()
}

/// Screen-space box test. `items` = (id, 8 world corners of the entity's bounds box); `project` maps a world point to
/// screen coordinates (None = behind the camera); `rect` = [x0, y0, x1, y1] with x0 <= x1, y0 <= y1.
/// An entity is hit when its projected centre or any projected corner lies inside the rectangle.
pub fn box_hits(items: impl Iterator<Item = (usize, [P3; 8])>, project: &dyn Fn(P3) -> Option<[f32; 2]>, rect: [f32; 4]) -> Vec<usize> {
    let inside = |p: [f32; 2]| p[0] >= rect[0] && p[0] <= rect[2] && p[1] >= rect[1] && p[1] <= rect[3];
    items
        .filter(|(_, c)| {
            let mut mid = [0.0f32; 3];
            for p in c {
                for k in 0..3 {
                    mid[k] += p[k] / 8.0;
                }
            }
            project(mid).map_or(false, inside) || c.iter().any(|p| project(*p).map_or(false, inside))
        })
        .map(|(i, _)| i)
        .collect()
}

/// Cell-rectangle test for the 2D view: entities whose origin lies in the rect (cell units, fractional).
pub fn cell_hits(m: &Mcl, rect: [f32; 4], keep: impl Fn(usize) -> bool) -> Vec<usize> {
    use cabal_map::mcl::CELL;
    (0..m.entities.len())
        .filter(|&i| keep(i))
        .filter(|&i| {
            let e = &m.entities[i];
            let (x, z) = (e.pos[0] / CELL, e.pos[2] / CELL);
            x >= rect[0] && x <= rect[2] && z >= rect[1] && z <= rect[3]
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cabal_map::testdata::tiny_mcl;

    #[test]
    fn click_add_toggle_and_primary() {
        let mut s = Selection::default();
        s.set_single(3);
        assert_eq!((s.len(), s.primary()), (1, Some(3)));
        s.apply(SelMode::from_mods(true, false), &[5]);
        assert_eq!(s.ids(), vec![3, 5]);
        assert_eq!(s.primary(), Some(5));
        s.apply(SelMode::from_mods(false, true), &[5, 7]);
        // 5 toggled off, 7 on
        assert_eq!(s.ids(), vec![3, 7]);
        assert_eq!(s.primary(), Some(7));
        s.toggle(7);
        assert_eq!(s.primary(), Some(3));
        s.apply(SelMode::Replace, &[1, 2]);
        assert_eq!(s.ids(), vec![1, 2]);
        assert_eq!(SelMode::from_mods(true, true), SelMode::Toggle);
        s.clear();
        assert!(s.is_empty() && s.primary().is_none());
    }

    #[test]
    fn invert_all_and_retain() {
        let mut s = Selection::default();
        s.apply(SelMode::Replace, &[0, 2, 4]);
        s.invert(6, |_| true);
        assert_eq!(s.ids(), vec![1, 3, 5]);
        // hidden entities are never selected by invert
        s.invert(6, |i| i != 1);
        assert_eq!(s.ids(), vec![0, 2, 4]);
        s.retain_below(3);
        assert_eq!(s.ids(), vec![0, 2]);
    }

    #[test]
    fn glob_patterns() {
        let p = "Object\\Test\\House01.EBM";
        assert!(glob_match("house", p));
        assert!(glob_match("HOUSE*", p), "file name anchored");
        assert!(glob_match("*house??.ebm", p));
        assert!(glob_match("object\\test\\*", p));
        assert!(!glob_match("tree*", p));
        assert!(!glob_match("house", "Object\\tree.EBM"));
        assert!(!glob_match("", p));
        assert!(!glob_match("h?use", "Object\\hoouse.EBM"));
    }

    #[test]
    fn same_model_and_pattern_on_the_synthetic_map() {
        let m = tiny_mcl();
        let mut s = Selection::default();
        s.set_single(0);
        let same = same_model(&m, &s, |_| true);
        // models cycle 0,1,2 over the 12 entities
        assert_eq!(same, vec![0, 3, 6, 9]);
        assert_eq!(same_model(&m, &s, |i| i != 3), vec![0, 6, 9]);
        assert_eq!(by_pattern(&m, "tree", |_| true), vec![1, 4, 7, 10]);
        assert_eq!(by_pattern(&m, "*.ebm", |_| true).len(), 8);
        assert!(by_pattern(&m, "nothing", |_| true).is_empty());
        s.clear();
        assert!(same_model(&m, &s, |_| true).is_empty());
    }

    /// Orthographic camera looking down: screen = (x, z) / 10.
    fn top_down(p: P3) -> Option<[f32; 2]> {
        Some([p[0] / 10.0, p[2] / 10.0])
    }
    fn boxc(cx: f32, cz: f32, half: f32) -> [P3; 8] {
        let mut c = [[0.0; 3]; 8];
        for (k, o) in c.iter_mut().enumerate() {
            *o = [cx + if k & 1 == 0 { -half } else { half }, if k & 2 == 0 { 0.0 } else { 100.0 }, cz + if k & 4 == 0 { -half } else { half }];
        }
        c
    }

    #[test]
    fn box_test_with_a_fake_camera() {
        let items = vec![(0, boxc(500.0, 500.0, 50.0)), (1, boxc(2000.0, 500.0, 50.0)), (2, boxc(1020.0, 520.0, 100.0)), (3, boxc(5000.0, 5000.0, 10.0))];
        // rect covers screen (0..100, 0..100) = world 0..1000
        let hits = box_hits(items.iter().cloned(), &top_down, [0.0, 0.0, 100.0, 100.0]);
        // 0 inside, 1 outside, 2 only has its corner (920, 420) inside, 3 far away
        assert_eq!(hits, vec![0, 2]);
        // a rect that holds nothing
        assert!(box_hits(items.iter().cloned(), &top_down, [300.0, 300.0, 310.0, 310.0]).is_empty());
        // behind the camera: never hit
        assert!(box_hits(items.iter().cloned(), &|_| None, [-1e9, -1e9, 1e9, 1e9]).is_empty());
        // a rect inside a big model that holds the centre only still hits
        let big = vec![(9, boxc(500.0, 500.0, 400.0))];
        assert_eq!(box_hits(big.into_iter(), &top_down, [49.0, 49.0, 51.0, 51.0]), vec![9]);
    }

    #[test]
    fn cell_rect_hits() {
        let m = tiny_mcl();
        // entity k sits at x = 500 + 3000*(k%4), z = 800 + 4000*(k/4): cells (5, 8), (35, 8), ...
        assert_eq!(cell_hits(&m, [0.0, 0.0, 10.0, 10.0], |_| true), vec![0]);
        assert_eq!(cell_hits(&m, [0.0, 0.0, 40.0, 10.0], |_| true), vec![0, 1]);
        assert_eq!(cell_hits(&m, [0.0, 0.0, 40.0, 10.0], |i| i != 0), vec![1]);
    }
}
