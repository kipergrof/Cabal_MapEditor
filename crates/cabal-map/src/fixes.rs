//! Quick fixes for checker findings. Each one is a single undo step.
use crate::check::{rel_y_extent, Finding, Fix, Location};
use crate::edit::{Editor, Report};
use crate::{Error, Result};

fn report(changed: usize, summary: String) -> Result<Report> {
    Ok(Report { summary, changed })
}

impl Editor {
    /// Removes the given entities (ids refer to the current list; they are re-numbered afterwards).
    pub fn delete_entities(&mut self, ids: &[usize]) -> Result<Report> {
        let mut ids: Vec<usize> = ids.iter().copied().filter(|i| *i < self.mcl.entities.len()).collect();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Err(Error::new("no such entities"));
        }
        self.begin();
        for i in ids.iter().rev() {
            self.mcl.entities.remove(*i);
        }
        report(ids.len(), format!("{} entities deleted; {} left", ids.len(), self.mcl.entities.len()))
    }

    /// Drops model table entries that nothing references and re-numbers the references.
    pub fn prune_unused_models(&mut self) -> Result<Report> {
        let n = self.mcl.stuffs.len();
        let mut used = vec![false; n];
        let m = &self.mcl;
        for s in m.entities.iter().map(|e| e.stuff).chain(m.stepables.iter().map(|e| e.stuff)).chain(m.npcs.iter().map(|n| n.stuff)) {
            if let Some(u) = usize::try_from(s).ok().and_then(|i| used.get_mut(i)) {
                *u = true;
            }
        }
        let removed = used.iter().filter(|u| !**u).count();
        if removed == 0 {
            return Err(Error::new("every model is in use"));
        }
        let mut remap = vec![-1i32; n];
        let mut next = 0;
        for i in 0..n {
            if used[i] {
                remap[i] = next;
                next += 1;
            }
        }
        self.begin();
        let old = std::mem::take(&mut self.mcl.stuffs);
        self.mcl.stuffs = old.into_iter().enumerate().filter(|(i, _)| used[*i]).map(|(_, s)| s).collect();
        let fix = |s: &mut i32| {
            if let Some(r) = usize::try_from(*s).ok().and_then(|i| remap.get(i)) {
                *s = *r;
            }
        };
        self.mcl.entities.iter_mut().for_each(|e| fix(&mut e.stuff));
        self.mcl.stepables.iter_mut().for_each(|e| fix(&mut e.stuff));
        self.mcl.npcs.iter_mut().for_each(|e| fix(&mut e.stuff));
        report(removed, format!("{} unused models removed; {} left", removed, self.mcl.stuffs.len()))
    }

    /// Moves entities vertically so that the lowest point of the model box touches the terrain.
    pub fn snap_entities_to_ground(&mut self, ids: &[usize]) -> Result<Report> {
        let moves: Vec<(usize, f32)> = ids.iter().filter_map(|&i| self.mcl.entities.get(i).and_then(|e| rel_y_extent(&self.mcl, e)).map(|(lo, _)| (i, -lo))).collect();
        if moves.is_empty() {
            return Err(Error::new("no entities with known model bounds"));
        }
        self.begin();
        for (i, dy) in &moves {
            self.mcl.entities[*i].pos[1] += dy;
        }
        report(moves.len(), format!("{} entities snapped to the ground", moves.len()))
    }

    /// Applies `fix` to every finding of the list that it can handle.
    pub fn apply_fix(&mut self, fix: Fix, findings: &[Finding]) -> Result<Report> {
        let ids: Vec<usize> = findings
            .iter()
            .filter(|f| crate::check::fix_of(f.code) == Some(fix))
            .filter_map(|f| if let Some(Location::Entity(i)) = f.location { Some(i) } else { None })
            .collect();
        match fix {
            Fix::DeleteEntities => self.delete_entities(&ids),
            Fix::SnapToGround => self.snap_entities_to_ground(&ids),
            Fix::PruneModels => self.prune_unused_models(),
        }
    }
}
