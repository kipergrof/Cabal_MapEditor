//! Opens a recovered map (an autosave copy) as a session.
use crate::{settings, Session, Sessions};
use cabal_map::edit::Editor;
use cabal_map::mcl::Mcl;
use std::path::PathBuf;

impl Sessions {
    /// Opens `mcl` as the current session with `source` as its (never written) origin. The recovered map is its own
    /// baseline: use `Editor::mcl` assignment on a session opened from the original file to keep the diff against it.
    pub fn open_recovered(&mut self, mcl: Mcl, source: PathBuf) {
        let orig_bytes = mcl.serialize();
        let mut ed = Editor::new(mcl);
        ed.data_dir = settings::detect_data_dir(&source).or_else(|| self.cfg.data_dir.clone());
        self.counter += 1;
        let id = format!("m{}", self.counter);
        self.sessions.insert(id.clone(), Session { ed, source, orig_bytes, server: None, bake: Default::default(), plan: None });
        self.last = Some(id);
    }
}
