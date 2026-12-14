//! Glue for the map checker: model probing with a cache, JSON form of the findings.
use cabal_map::check::{Finding, Location, ModelStatus};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Disk probe of model files below one Data folder; results are cached by lower-cased name and shared between clones.
#[derive(Clone)]
pub struct ModelProbe {
    data_dir: PathBuf,
    cache: Arc<Mutex<HashMap<String, ModelStatus>>>,
}

impl ModelProbe {
    pub fn new(data_dir: PathBuf) -> ModelProbe {
        ModelProbe { data_dir, cache: Arc::default() }
    }

    /// One probe (and cache) per Data folder for the whole process.
    pub fn shared(data_dir: &std::path::Path) -> ModelProbe {
        static ALL: std::sync::OnceLock<Mutex<HashMap<PathBuf, ModelProbe>>> = std::sync::OnceLock::new();
        let mut all = ALL.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        all.entry(data_dir.to_path_buf()).or_insert_with(|| ModelProbe::new(data_dir.to_path_buf())).clone()
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    pub fn status(&self, name: &str) -> ModelStatus {
        let key = name.to_lowercase().replace('/', "\\");
        if let Some(s) = self.cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
            return s;
        }
        let s = cabal_ebm::probe::probe_model(&self.data_dir, name);
        // only good files are remembered: missing or broken ones are cheap to look at again after the user fixed them
        if matches!(s, ModelStatus::Ok | ModelStatus::Skipped) {
            if let Ok(mut c) = self.cache.lock() {
                c.insert(key, s.clone());
            }
        }
        s
    }
}

/// Findings from the server data of the map's world, reusing the server crate's own checks: spawn rectangles that
/// leave the map and spawn reference cells that are blocked.
pub fn server_findings(w: &cabal_server_data::ServerWorld, mcl: &cabal_map::Mcl) -> Vec<Finding> {
    use cabal_map::check::Severity;
    use cabal_server_data::Item;
    let blocked = |x: i64, y: i64| (0..256).contains(&x) && (0..256).contains(&y) && mcl.aget(x as usize, y as usize) & cabal_map::mcl::ATTR_BLOCKED != 0;
    let mut out = Vec::new();
    for i in w.issues(&blocked) {
        let Item::Spawn(idx) = i.item else { continue };
        let code = if i.text.contains("outside the map") {
            "server-spawn-outside-map"
        } else if i.text.contains("reference cell") {
            "server-spawn-blocked"
        } else {
            continue;
        };
        let Some(s) = w.spawns.get(idx) else { continue };
        let (x0, z0, x1, z1) = s.cell_rect();
        let c = |v: i64| v.clamp(0, 255) as i32;
        out.push(Finding { severity: Severity::Warning, code, message: format!("server {}", i.text), location: Some(Location::Cells(cabal_map::edit::Rect::new(c(x0), c(z0), c(x1), c(z1)))) });
    }
    out
}

pub fn location_json(l: &Location) -> Value {
    match l {
        Location::Cells(r) => json!({"kind": "cells", "rect": [r.x0, r.z0, r.x1, r.z1]}),
        Location::Entity(i) => json!({"kind": "entity", "id": i}),
        Location::Npc(i) => json!({"kind": "npc", "id": i}),
        Location::Warp(i) => json!({"kind": "warp", "id": i}),
        Location::Model(i) => json!({"kind": "model", "index": i}),
        Location::Block(i) => json!({"kind": "block", "index": i}),
    }
}

pub fn finding_json(f: &Finding) -> Value {
    json!({
        "severity": f.severity.label(),
        "code": f.code,
        "message": f.message,
        "location": f.location.as_ref().map(location_json),
    })
}

/// `{"errors": n, "warnings": n, "infos": n, "findings": [...]}`
pub fn findings_json(findings: &[Finding]) -> Value {
    use cabal_map::check::{count, Severity};
    json!({
        "errors": count(findings, Severity::Error),
        "warnings": count(findings, Severity::Warning),
        "infos": count(findings, Severity::Info),
        "findings": findings.iter().map(finding_json).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cabal_map::check::Severity;

    #[test]
    fn server_spawn_findings() {
        use cabal_server_data::{Mobs, Scp, ServerFile, ServerWorld};
        let mmap = "\r\n[MMap]\tSpeciesIdx\tPosX\tPosY\tWidth\tHeight\tSpwnInterval\tSpawnDefault\tEvtProperty\tEvtMobs\tEvtInterval\tMissionGate\tPerfectDrop\tType\tMin\tMax\tAuthority\tServer_Mob\r\n\
0\t3\t30\t30\t3\t3\t1000\t1\t<null>\t<null>\t<null>\t0\t0\t0\t0\t0\t0\t0\r\n\
1\t3\t254\t100\t5\t5\t1000\t1\t<null>\t<null>\t<null>\t0\t0\t0\t0\t0\t0\t0\r\n\
2\t3\t60\t60\t3\t3\t1000\t1\t<null>\t<null>\t<null>\t0\t0\t0\t0\t0\t0\t0\r\n";
        let w = ServerWorld::assemble(1, Some(ServerFile::from_bytes("world1-mmap.scp", mmap.as_bytes())), None, None, Mobs::from_scp(&Scp::parse(b"")));
        let mut m = cabal_map::testdata::tiny_mcl();
        assert_eq!(server_findings(&w, &m).iter().map(|f| f.code).collect::<Vec<_>>(), vec!["server-spawn-outside-map"]);
        // block the reference cell of spawn 2 (the rectangle keeps open cells, so only the reference warning applies)
        m.attr[60 * 256 + 60] |= cabal_map::mcl::ATTR_BLOCKED;
        let f = server_findings(&w, &m);
        assert_eq!(f.iter().map(|f| f.code).collect::<Vec<_>>(), vec!["server-spawn-outside-map", "server-spawn-blocked"]);
        assert_eq!(f[1].location, Some(Location::Cells(cabal_map::edit::Rect::new(59, 59, 61, 61))));
    }

    #[test]
    fn json_shape() {
        let f = Finding { severity: Severity::Warning, code: "entity-floating", message: "m".into(), location: Some(Location::Entity(3)) };
        let j = findings_json(&[f]);
        assert_eq!(j["warnings"], 1);
        assert_eq!(j["findings"][0]["location"]["kind"], "entity");
        assert_eq!(j["findings"][0]["location"]["id"], 3);
        assert_eq!(j["findings"][0]["code"], "entity-floating");
    }
}
