//! Disk check of one model for the map checker: does the file exist and parse.
use crate::{Billboard, Ebm, Error, StuffKind};
use cabal_map::check::ModelStatus;
use std::path::{Path, PathBuf};

/// `<Data>\Object\<name>`, matching case-insensitively on case-sensitive file systems.
fn resolve(object_dir: &Path, name: &str) -> Option<PathBuf> {
    let direct = object_dir.join(name.replace('\\', "/"));
    if direct.is_file() {
        return Some(direct);
    }
    let mut cur = object_dir.to_path_buf();
    for part in name.split(['\\', '/']).filter(|p| !p.is_empty()) {
        let hit = std::fs::read_dir(&cur).ok()?.flatten().find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?;
        cur = hit.path();
    }
    cur.is_file().then_some(cur)
}

/// Looks at the model a stuff name refers to. Non-geometry kinds (water, fx, ...) are only checked for existence.
pub fn probe_model(data_dir: &Path, name: &str) -> ModelStatus {
    let Some(path) = resolve(&data_dir.join("Object"), name) else { return ModelStatus::Missing };
    let kind = StuffKind::from_path(name);
    let res = match kind {
        StuffKind::Billboard => Billboard::load(&path).map(|_| ()),
        StuffKind::Mesh | StuffKind::Unknown => match Ebm::load(&path) {
            Err(Error::Unsupported(StuffKind::Billboard)) => Billboard::load(&path).map(|_| ()),
            Err(Error::Unsupported(_)) => Ok(()),
            r => r.map(|_| ()),
        },
        _ => Ok(()),
    };
    match res {
        Ok(()) => ModelStatus::Ok,
        Err(e) => ModelStatus::Broken(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_ok_and_broken_files() {
        let d = std::env::temp_dir().join(format!("cabal_probe_test_{}", std::process::id()));
        crate::testdata::write_tiny_objects(&d);
        assert_eq!(probe_model(&d, "Object\\test\\house.EBM"), ModelStatus::Ok);
        assert_eq!(probe_model(&d, "object\\TEST\\tree.ebm"), ModelStatus::Ok, "case-insensitive");
        assert_eq!(probe_model(&d, "Billboard\\grass.ebs"), ModelStatus::Ok);
        assert_eq!(probe_model(&d, "Object\\test\\none.EBM"), ModelStatus::Missing);
        std::fs::write(d.join("Object").join("Object").join("test").join("bad.EBM"), b"junk").unwrap();
        assert!(matches!(probe_model(&d, "Object\\test\\bad.EBM"), ModelStatus::Broken(_)));
        let _ = std::fs::remove_dir_all(&d);
    }
}
