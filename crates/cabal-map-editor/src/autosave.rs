//! Recovery copies of the open document: file layout, atomic writes, rotation, session liveness, scan and claim.
//! No egui here; `autosave_ui` drives it. Layout under `<local app data>/cabal-map-editor/autosave`:
//! `sessions/<sid>.lock` (held open and locked for the life of the process), `<sid>_<doc>_<seq>.{mcl,srv,json}`
//! (the json is written last and is the commit marker), `discarded/<sid>-<doc>.{mcl,srv,json}`.
use crate::util::hash_bytes;
use serde_json::{json, Value};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const KEEP_COPIES: usize = 5;
pub const DISCARD_KEEP_SECS: u64 = 7 * 24 * 3600;

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn default_root() -> PathBuf {
    cabal_map_tools::endpoint::endpoint_file().with_file_name("autosave")
}

/// Local offset from UTC in seconds (Windows time zone API; 0 elsewhere).
pub fn local_offset_secs() -> i64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct Tzi {
            bias: i32,
            rest: [u8; 164],
            daylight_bias: i32,
        }
        extern "system" {
            fn GetTimeZoneInformation(p: *mut Tzi) -> u32;
        }
        let mut t = Tzi { bias: 0, rest: [0; 164], daylight_bias: 0 };
        // SAFETY: TIME_ZONE_INFORMATION is 172 bytes: Bias@0, StandardBias@84, DaylightBias@168
        let r = unsafe { GetTimeZoneInformation(&mut t) };
        let std_bias = i32::from_le_bytes(t.rest[80..84].try_into().unwrap());
        let extra = if r == 2 { t.daylight_bias } else { std_bias };
        -((t.bias + extra) as i64) * 60
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// `YYYY-MM-DD HH:MM:SS` in local time.
pub fn fmt_time(unix: u64) -> String {
    let t = unix as i64 + local_offset_secs();
    let (days, sod) = (t.div_euclid(86400), t.rem_euclid(86400));
    // civil-from-days (proleptic Gregorian)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", y, m, d, sod / 3600, sod / 60 % 60, sod % 60)
}

pub fn fmt_clock(unix: u64) -> String {
    fmt_time(unix)[11..].to_string()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Meta {
    pub session: String,
    pub doc: String,
    pub seq: u64,
    pub original_path: String,
    pub name: String,
    pub world: Option<u32>,
    pub time: u64,
    pub server_edits: bool,
    /// generated or imported map that was never written as .mcl
    pub unsaved: bool,
    pub mcl_bytes: u64,
    pub mcl_hash: u64,
    pub srv_bytes: u64,
    pub srv_hash: u64,
    pub discarded_at: Option<u64>,
}

impl Meta {
    fn to_json(&self) -> Value {
        json!({
            "format": 1, "session": self.session, "doc": self.doc, "seq": self.seq, "original_path": self.original_path, "name": self.name,
            "world": self.world, "time": self.time, "server_edits": self.server_edits, "unsaved": self.unsaved,
            "mcl_bytes": self.mcl_bytes, "mcl_hash": format!("{:016x}", self.mcl_hash), "srv_bytes": self.srv_bytes, "srv_hash": format!("{:016x}", self.srv_hash),
            "discarded_at": self.discarded_at,
        })
    }

    fn from_json(v: &Value) -> Option<Meta> {
        let s = |k: &str| v.get(k)?.as_str().map(String::from);
        let u = |k: &str| v.get(k)?.as_u64();
        let h = |k: &str| u64::from_str_radix(v.get(k)?.as_str()?, 16).ok();
        if u("format")? != 1 {
            return None;
        }
        Some(Meta {
            session: s("session")?,
            doc: s("doc")?,
            seq: u("seq")?,
            original_path: s("original_path")?,
            name: s("name")?,
            world: v.get("world").and_then(|w| w.as_u64()).map(|w| w as u32),
            time: u("time")?,
            server_edits: v.get("server_edits")?.as_bool()?,
            unsaved: v.get("unsaved")?.as_bool()?,
            mcl_bytes: u("mcl_bytes")?,
            mcl_hash: h("mcl_hash")?,
            srv_bytes: u("srv_bytes")?,
            srv_hash: h("srv_hash")?,
            discarded_at: v.get("discarded_at").and_then(|w| w.as_u64()),
        })
    }
}

/// What a copy holds: the serialised map and the changed server files `(file name, bytes)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Payload {
    pub mcl: Vec<u8>,
    pub srv: Vec<(String, Vec<u8>)>,
}

pub fn pack_srv(files: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut o = Vec::new();
    o.extend((files.len() as u32).to_le_bytes());
    for (n, b) in files {
        o.extend((n.len() as u32).to_le_bytes());
        o.extend(n.as_bytes());
        o.extend((b.len() as u32).to_le_bytes());
        o.extend(b);
    }
    o
}

pub fn unpack_srv(b: &[u8]) -> Option<Vec<(String, Vec<u8>)>> {
    let mut p = 0usize;
    let mut rd = |n: usize| -> Option<&[u8]> {
        let s = b.get(p..p.checked_add(n)?)?;
        p += n;
        Some(s)
    };
    let cnt = u32::from_le_bytes(rd(4)?.try_into().ok()?) as usize;
    let mut out = Vec::new();
    for _ in 0..cnt {
        let nl = u32::from_le_bytes(rd(4)?.try_into().ok()?) as usize;
        let name = String::from_utf8(rd(nl)?.to_vec()).ok()?;
        let dl = u32::from_le_bytes(rd(4)?.try_into().ok()?) as usize;
        out.push((name, rd(dl)?.to_vec()));
    }
    (p == b.len()).then_some(out)
}

/// Writes `bytes` to `<final>.tmp`, flushes it to disk and renames it over `final_path`.
pub fn write_atomic(final_path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut tmp = final_path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let r = (|| {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, final_path)
    })();
    if r.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    r
}

/// A copy found on disk: where it is and what its json says (already checked against the data files).
#[derive(Clone, Debug)]
pub struct Offer {
    /// path without extension
    pub stem: PathBuf,
    pub meta: Meta,
    pub discarded: bool,
}

#[derive(Default, Debug)]
pub struct Scan {
    pub offers: Vec<Offer>,
    /// copies that were skipped (broken json, missing or truncated data), one message each
    pub skipped: Vec<String>,
}

pub struct Store {
    pub root: PathBuf,
    pub sid: String,
    lock: std::sync::Mutex<Option<File>>,
}

fn ext(stem: &Path, e: &str) -> PathBuf {
    let mut s = stem.as_os_str().to_owned();
    s.push(".");
    s.push(e);
    PathBuf::from(s)
}

impl Store {
    /// Opens the store and registers this process as a live session (locked marker file).
    pub fn open(root: &Path) -> io::Result<Store> {
        fs::create_dir_all(root.join("sessions"))?;
        fs::create_dir_all(root.join("discarded"))?;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos() as u64);
        let sid = format!("s{:x}p{}", nanos / 1000, std::process::id());
        let lock = File::options().create_new(true).write(true).open(root.join("sessions").join(format!("{}.lock", sid)))?;
        lock.try_lock().map_err(|e| io::Error::new(io::ErrorKind::Other, format!("session lock: {:?}", e)))?;
        Ok(Store { root: root.to_path_buf(), sid, lock: std::sync::Mutex::new(Some(lock)) })
    }

    /// A live session holds the lock of its marker file; a missing marker or one we can lock belongs to a dead process.
    pub fn session_alive(&self, sid: &str) -> bool {
        if sid == self.sid {
            return true;
        }
        let p = self.root.join("sessions").join(format!("{}.lock", sid));
        match File::options().write(true).open(&p) {
            Ok(f) => match f.try_lock() {
                Ok(()) => {
                    let _ = f.unlock();
                    false
                }
                Err(_) => true,
            },
            Err(e) => e.kind() != io::ErrorKind::NotFound,
        }
    }

    fn stem(&self, doc: &str, seq: u64) -> PathBuf {
        self.root.join(format!("{}_{}_{:06}", self.sid, doc, seq))
    }

    /// Writes one copy (data files first, json last), then drops copies of this document beyond `KEEP_COPIES`.
    pub fn write_copy(&self, mut meta: Meta, p: &Payload) -> io::Result<Meta> {
        meta.session = self.sid.clone();
        meta.mcl_bytes = p.mcl.len() as u64;
        meta.mcl_hash = hash_bytes(&p.mcl);
        let srv = pack_srv(&p.srv);
        meta.srv_bytes = if p.srv.is_empty() { 0 } else { srv.len() as u64 };
        meta.srv_hash = if p.srv.is_empty() { 0 } else { hash_bytes(&srv) };
        meta.server_edits = !p.srv.is_empty();
        let stem = self.stem(&meta.doc, meta.seq);
        write_atomic(&ext(&stem, "mcl"), &p.mcl)?;
        if !p.srv.is_empty() {
            write_atomic(&ext(&stem, "srv"), &srv)?;
        }
        write_atomic(&ext(&stem, "json"), meta.to_json().to_string().as_bytes())?;
        self.rotate(&meta.doc);
        Ok(meta)
    }

    fn own_stems(&self, doc: &str) -> Vec<(u64, PathBuf)> {
        let prefix = format!("{}_{}_", self.sid, doc);
        let mut v: Vec<(u64, PathBuf)> = fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let seq = n.strip_prefix(&prefix)?.strip_suffix(".json")?.parse::<u64>().ok()?;
                Some((seq, self.root.join(n.trim_end_matches(".json"))))
            })
            .collect();
        v.sort();
        v
    }

    pub fn rotate(&self, doc: &str) {
        let v = self.own_stems(doc);
        if v.len() > KEEP_COPIES {
            for (_, s) in &v[..v.len() - KEEP_COPIES] {
                remove_stem(s);
            }
        }
    }

    /// Removes every copy of one document of this session (after a save, or when the document is closed).
    pub fn remove_doc(&self, doc: &str) {
        for (_, s) in self.own_stems(doc) {
            remove_stem(&s);
        }
    }

    pub fn copy_count(&self, doc: &str) -> usize {
        self.own_stems(doc).len()
    }

    fn read_offer(&self, stem: &Path, discarded: bool) -> Result<Offer, String> {
        let label = stem.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let jb = fs::read(ext(stem, "json")).map_err(|e| format!("{}: {}", label, e))?;
        let v: Value = serde_json::from_slice(&jb).map_err(|e| format!("{}: unreadable description ({})", label, e))?;
        let meta = Meta::from_json(&v).ok_or_else(|| format!("{}: description is incomplete", label))?;
        let mcl = ext(stem, "mcl");
        let len = fs::metadata(&mcl).map_err(|e| format!("{} ({}): {}", meta.name, label, e))?.len();
        if len != meta.mcl_bytes {
            return Err(format!("{} ({}): truncated ({} of {} bytes)", meta.name, label, len, meta.mcl_bytes));
        }
        if hash_bytes(&fs::read(&mcl).map_err(|e| e.to_string())?) != meta.mcl_hash {
            return Err(format!("{} ({}): damaged (checksum differs)", meta.name, label));
        }
        if meta.server_edits {
            let sb = fs::read(ext(stem, "srv")).map_err(|e| format!("{} ({}): server edits file: {}", meta.name, label, e))?;
            if sb.len() as u64 != meta.srv_bytes || hash_bytes(&sb) != meta.srv_hash || unpack_srv(&sb).is_none() {
                return Err(format!("{} ({}): server edits file is damaged", meta.name, label));
            }
        }
        Ok(Offer { stem: stem.to_path_buf(), meta, discarded })
    }

    /// Copies of dead sessions (newest valid copy per document), plus messages for the broken ones. Leftover temp
    /// files and markers of dead sessions are cleaned up on the way.
    pub fn scan(&self) -> Scan {
        let mut sc = Scan::default();
        let mut sids = std::collections::BTreeSet::new();
        let mut by_doc: std::collections::BTreeMap<(String, String), Vec<(u64, PathBuf)>> = Default::default();
        for e in fs::read_dir(&self.root).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let mut parts = n.splitn(3, '_');
            let (Some(s), Some(d), Some(rest)) = (parts.next(), parts.next(), parts.next()) else { continue };
            if !s.starts_with('s') {
                continue;
            }
            let Some(seq) = rest.strip_suffix(".json").and_then(|r| r.parse::<u64>().ok()) else { continue };
            by_doc.entry((s.to_string(), d.to_string())).or_default().push((seq, self.root.join(n.trim_end_matches(".json"))));
            sids.insert(s.to_string());
        }
        for ((sid, _), mut v) in by_doc {
            if self.session_alive(&sid) {
                continue;
            }
            v.sort_by(|a, b| b.0.cmp(&a.0));
            let mut found = false;
            for (_, stem) in &v {
                match self.read_offer(stem, false) {
                    Ok(o) => {
                        if !found {
                            sc.offers.push(o);
                            found = true;
                        }
                    }
                    Err(m) => sc.skipped.push(m),
                }
            }
        }
        // markers of dead sessions without any copy left, and temp files they left behind
        for e in fs::read_dir(self.root.join("sessions")).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(sid) = n.strip_suffix(".lock") {
                if !self.session_alive(sid) && !sids.contains(sid) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        for e in fs::read_dir(&self.root).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.ends_with(".tmp") && n.split('_').next().map_or(false, |s| !self.session_alive(s)) {
                let _ = fs::remove_file(e.path());
            }
        }
        sc.offers.sort_by(|a, b| b.meta.time.cmp(&a.meta.time));
        sc
    }

    pub fn load(&self, o: &Offer) -> Result<(Meta, Payload), String> {
        let o = self.read_offer(&o.stem, o.discarded)?;
        let mcl = fs::read(ext(&o.stem, "mcl")).map_err(|e| e.to_string())?;
        let srv = if o.meta.server_edits { unpack_srv(&fs::read(ext(&o.stem, "srv")).map_err(|e| e.to_string())?).ok_or("server edits file is damaged")? } else { Vec::new() };
        Ok((o.meta, Payload { mcl, srv }))
    }

    /// Takes a copy over for this session under document id `new_doc` (rename = atomic, so two editors cannot both
    /// get it) and deletes the older copies of the same document. The copy stays as the first recovery copy of the
    /// restored document until the next one is written.
    pub fn claim(&self, o: &Offer, new_doc: &str, seq: u64) -> Result<Meta, String> {
        let mut meta = o.meta.clone();
        let old = o.stem.clone();
        let new_stem = self.stem(new_doc, seq);
        meta.session = self.sid.clone();
        meta.doc = new_doc.to_string();
        meta.seq = seq;
        meta.discarded_at = None;
        fs::rename(ext(&old, "mcl"), ext(&new_stem, "mcl")).map_err(|e| format!("another editor took this copy, or it is gone ({})", e))?;
        if meta.server_edits {
            fs::rename(ext(&old, "srv"), ext(&new_stem, "srv")).map_err(|e| e.to_string())?;
        }
        write_atomic(&ext(&new_stem, "json"), meta.to_json().to_string().as_bytes()).map_err(|e| e.to_string())?;
        remove_stem(&old);
        // older copies of the same document of the dead session
        if !o.discarded {
            self.delete_group(o);
        }
        Ok(meta)
    }

    /// Deletes every copy of the document an offer belongs to.
    pub fn delete_group(&self, o: &Offer) {
        if o.discarded {
            remove_stem(&o.stem);
            return;
        }
        let prefix = format!("{}_{}_", o.meta.session, o.meta.doc);
        for e in fs::read_dir(&self.root).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(r) = n.strip_prefix(&prefix) {
                if r.ends_with(".json") || r.ends_with(".mcl") || r.ends_with(".srv") || r.ends_with(".tmp") {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }

    /// Keeps a snapshot for `DISCARD_KEEP_SECS` after the user chose to discard changes (one entry per document).
    pub fn keep_discarded(&self, mut meta: Meta, p: &Payload) -> io::Result<()> {
        let stem = self.root.join("discarded").join(format!("{}-{}", self.sid, meta.doc));
        let srv = pack_srv(&p.srv);
        meta.session = self.sid.clone();
        meta.mcl_bytes = p.mcl.len() as u64;
        meta.mcl_hash = hash_bytes(&p.mcl);
        meta.server_edits = !p.srv.is_empty();
        meta.srv_bytes = if p.srv.is_empty() { 0 } else { srv.len() as u64 };
        meta.srv_hash = if p.srv.is_empty() { 0 } else { hash_bytes(&srv) };
        meta.discarded_at = Some(now_secs());
        remove_stem(&stem);
        write_atomic(&ext(&stem, "mcl"), &p.mcl)?;
        if meta.server_edits {
            write_atomic(&ext(&stem, "srv"), &srv)?;
        }
        write_atomic(&ext(&stem, "json"), meta.to_json().to_string().as_bytes())
    }

    /// Discarded snapshots newer than the retention time (older ones are deleted), newest first.
    pub fn list_discarded(&self, now: u64) -> Scan {
        let mut sc = Scan::default();
        let dir = self.root.join("discarded");
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.ends_with(".tmp") {
                let _ = fs::remove_file(e.path());
                continue;
            }
            let Some(base) = n.strip_suffix(".json") else { continue };
            let stem = dir.join(base);
            match self.read_offer(&stem, true) {
                Ok(o) if now.saturating_sub(o.meta.discarded_at.unwrap_or(0)) > DISCARD_KEEP_SECS => remove_stem(&stem),
                Ok(o) => sc.offers.push(o),
                Err(m) => sc.skipped.push(m),
            }
        }
        sc.offers.sort_by(|a, b| b.meta.discarded_at.cmp(&a.meta.discarded_at));
        sc
    }

    /// Clean shutdown: removes this session's marker.
    pub fn close(&self) {
        if let Some(l) = self.lock.lock().unwrap().take() {
            let _ = l.unlock();
            drop(l);
            let _ = fs::remove_file(self.root.join("sessions").join(format!("{}.lock", self.sid)));
        }
    }
}

fn remove_stem(stem: &Path) {
    // json first: a copy without its json is not offered
    for e in ["json", "mcl", "srv"] {
        let _ = fs::remove_file(ext(stem, e));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cabal_map::mcl::Mcl;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cme_autosave_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn meta(doc: &str, seq: u64) -> Meta {
        Meta { session: String::new(), doc: doc.into(), seq, original_path: "C:/maps/world_01.mcl".into(), name: "world_01.mcl".into(), world: Some(1), time: 1_700_000_000 + seq, server_edits: false, unsaved: false, mcl_bytes: 0, mcl_hash: 0, srv_bytes: 0, srv_hash: 0, discarded_at: None }
    }

    fn pay(n: u8) -> Payload {
        Payload { mcl: vec![n; 1000 + n as usize], srv: Vec::new() }
    }

    /// A store whose session counts as dead: a second `Store` opened later on the same root sees it via `scan`.
    fn kill(s: Store) -> String {
        let sid = s.sid.clone();
        // drop the lock without deleting the marker, like a killed process
        if let Some(l) = s.lock.lock().unwrap().take() {
            let _ = l.unlock();
        }
        sid
    }

    #[test]
    fn rotation_keeps_last_five() {
        let root = tmp("rot");
        let s = Store::open(&root).unwrap();
        for i in 0..9 {
            s.write_copy(meta("d1", i), &pay(i as u8)).unwrap();
        }
        let v = s.own_stems("d1");
        assert_eq!(v.iter().map(|x| x.0).collect::<Vec<_>>(), vec![4, 5, 6, 7, 8]);
        // other documents are untouched by the rotation
        s.write_copy(meta("d2", 0), &pay(1)).unwrap();
        assert_eq!(s.copy_count("d2"), 1);
        assert_eq!(s.copy_count("d1"), 5);
        s.remove_doc("d1");
        assert_eq!(s.copy_count("d1"), 0);
        assert_eq!(s.copy_count("d2"), 1);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn live_session_is_never_offered_dead_one_is() {
        let root = tmp("live");
        let a = Store::open(&root).unwrap();
        a.write_copy(meta("d1", 0), &pay(1)).unwrap();
        let b = Store::open(&root).unwrap();
        assert!(b.session_alive(&a.sid), "a holds its lock");
        assert!(b.scan().offers.is_empty(), "a live instance's copies are not offered");
        let a_sid = kill(a);
        assert!(!b.session_alive(&a_sid));
        let sc = b.scan();
        assert_eq!(sc.offers.len(), 1);
        assert_eq!(sc.offers[0].meta.session, a_sid);
        // a clean exit removes the marker; a dead session without copies leaves no marker after a scan
        let c = Store::open(&root).unwrap();
        let c_marker = root.join("sessions").join(format!("{}.lock", c.sid));
        assert!(c_marker.exists());
        c.close();
        assert!(!c_marker.exists());
        let d = Store::open(&root).unwrap();
        let d_marker = root.join("sessions").join(format!("{}.lock", d.sid));
        kill(d);
        b.scan();
        assert!(!d_marker.exists(), "marker of a dead session without copies is removed");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn write_is_atomic_and_leaves_no_temp_file() {
        let root = tmp("atomic");
        fs::create_dir_all(&root).unwrap();
        let f = root.join("x.bin");
        write_atomic(&f, b"old").unwrap();
        // a crash mid-write leaves only the .tmp: the previous content is intact
        fs::write(root.join("x.bin.tmp"), b"par").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"old");
        write_atomic(&f, b"new content").unwrap();
        assert_eq!(fs::read(&f).unwrap(), b"new content");
        assert!(!root.join("x.bin.tmp").exists());
        // a failing write (target is a directory) removes its temp file and reports the error
        fs::create_dir_all(root.join("dir")).unwrap();
        assert!(write_atomic(&root.join("dir"), b"x").is_err());
        assert!(!root.join("dir.tmp").exists());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn corrupt_or_truncated_copy_is_skipped_with_message() {
        let root = tmp("corrupt");
        let a = Store::open(&root).unwrap();
        a.write_copy(meta("d1", 0), &pay(1)).unwrap();
        a.write_copy(meta("d1", 1), &pay(2)).unwrap();
        a.write_copy(meta("d1", 2), &pay(3)).unwrap();
        let (s1, s2) = (a.stem("d1", 1), a.stem("d1", 2));
        let sid = kill(a);
        // newest: truncated; middle: bit flip; oldest is intact and gets offered
        let f2 = fs::read(ext(&s2, "mcl")).unwrap();
        fs::write(ext(&s2, "mcl"), &f2[..f2.len() / 2]).unwrap();
        let mut f1 = fs::read(ext(&s1, "mcl")).unwrap();
        f1[10] ^= 0x40;
        fs::write(ext(&s1, "mcl"), f1).unwrap();
        let b = Store::open(&root).unwrap();
        let sc = b.scan();
        assert_eq!(sc.offers.len(), 1);
        assert_eq!(sc.offers[0].meta.seq, 0);
        assert_eq!(sc.offers[0].meta.session, sid);
        assert_eq!(sc.skipped.len(), 2);
        assert!(sc.skipped.iter().any(|m| m.contains("truncated")) && sc.skipped.iter().any(|m| m.contains("damaged")), "{:?}", sc.skipped);
        // broken json and a missing data file are skipped too
        fs::write(ext(&b.root.join(format!("{}_d1_000000", sid)), "json"), b"{ not json").unwrap();
        let sc = b.scan();
        assert!(sc.offers.is_empty());
        assert_eq!(sc.skipped.len(), 3);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn claim_restores_bytes_and_server_edits_exactly() {
        let root = tmp("claim");
        let a = Store::open(&root).unwrap();
        let mut p = pay(7);
        p.mcl = (0..50_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        p.srv = vec![("world1-mmap.scp".into(), b"abc\r\ndef".to_vec()), ("Warp.scp".into(), Vec::new())];
        a.write_copy(meta("d1", 3), &p).unwrap();
        kill(a);
        let b = Store::open(&root).unwrap();
        let o = b.scan().offers.remove(0);
        assert!(o.meta.server_edits);
        let (m, got) = b.load(&o).unwrap();
        assert_eq!(got, p);
        assert_eq!(m.original_path, "C:/maps/world_01.mcl");
        assert_eq!(m.world, Some(1));
        let nm = b.claim(&o, "d9", 0).unwrap();
        assert_eq!(nm.session, b.sid);
        assert_eq!(b.copy_count("d9"), 1);
        // the claimed copy is ours now: nobody else is offered it, and it reads back identically
        assert!(b.scan().offers.is_empty());
        let again = b.read_offer(&b.stem("d9", 0), false).unwrap();
        assert_eq!(b.load(&again).unwrap().1, p);
        // a second claim of the same offer fails: the first editor got it
        assert!(b.claim(&o, "d10", 0).is_err());
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn discarded_copies_expire_after_seven_days() {
        let root = tmp("disc");
        let a = Store::open(&root).unwrap();
        a.keep_discarded(meta("d1", 0), &pay(1)).unwrap();
        a.keep_discarded(meta("d1", 0), &pay(2)).unwrap();
        a.keep_discarded(meta("d2", 0), &pay(3)).unwrap();
        let now = now_secs();
        assert_eq!(a.list_discarded(now).offers.len(), 2, "one entry per document");
        let late = now + DISCARD_KEEP_SECS + 10;
        assert!(a.list_discarded(late).offers.is_empty());
        assert!(a.list_discarded(late).skipped.is_empty());
        assert!(fs::read_dir(root.join("discarded")).unwrap().next().is_none(), "expired files are deleted");
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn time_format() {
        // offset-independent parts: the date of 2023-11-14 22:13:20 UTC is within a day of itself in any zone
        let s = fmt_time(1_700_000_000);
        assert!(s.starts_with("2023-11-1"), "{}", s);
        assert_eq!(unpack_srv(&pack_srv(&[("a".into(), vec![1, 2])])), Some(vec![("a".to_string(), vec![1, 2])]));
        assert_eq!(unpack_srv(b"\x01\0\0\0"), None);
    }

    /// Edits a map through the tools, writes a copy, "crashes", and restores it byte for byte (server edits included).
    fn edit_and_restore(mut sess: cabal_map_tools::Sessions, name: &str, tag: &str) {
        use cabal_map_tools::call_tool;
        let id = sess.last.clone().unwrap();
        call_tool("map_set_blocked", &json!({"rect": [10, 10, 40, 40], "blocked": true}), &mut sess).unwrap();
        call_tool("map_set_height", &json!({"rect": [60, 60, 90, 90], "delta": 12.5}), &mut sess).unwrap();
        let mcl = sess.sessions[&id].ed.mcl.clone();
        let t0 = std::time::Instant::now();
        let ser = mcl.serialize();
        let t_ser = t0.elapsed();
        let t0 = std::time::Instant::now();
        let h = hash_bytes(&ser);
        let t_hash = t0.elapsed();
        let t0 = std::time::Instant::now();
        let edited = mcl.to_bytes(name);
        let t_bytes = t0.elapsed();
        let t0 = std::time::Instant::now();
        let _clone = mcl.clone();
        let t_clone = t0.elapsed();
        assert_ne!(h, hash_bytes(&sess.sessions[&id].ed.original().serialize()), "the edit changed the map");
        let root = tmp(tag);
        let a = Store::open(&root).unwrap();
        let srv = vec![("world1-npc.scp".to_string(), b"npc edits".to_vec())];
        let t0 = std::time::Instant::now();
        a.write_copy(meta("d1", 1), &Payload { mcl: edited.clone(), srv: srv.clone() }).unwrap();
        let t_write = t0.elapsed();
        eprintln!("{}: {} bytes; clone {:?}, serialize {:?}, hash {:?}, to_bytes {:?}, write+fsync {:?}", name, edited.len(), t_clone, t_ser, t_hash, t_bytes, t_write);
        kill(a);
        let b = Store::open(&root).unwrap();
        let o = b.scan().offers.remove(0);
        let (_, p) = b.load(&o).unwrap();
        assert_eq!(p.mcl, edited);
        assert_eq!(p.srv, srv);
        let restored = Mcl::parse(&p.mcl).unwrap();
        assert_eq!(restored.to_bytes(name), edited, "restored document serialises byte for byte like the edited one");
        assert_eq!(restored.serialize(), edited);
        fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn restore_equals_edited_document_synthetic() {
        let mut sess = cabal_map_tools::Sessions::new(cabal_map_tools::Config::default());
        cabal_map_tools::call_tool("map_new", &json!({}), &mut sess).unwrap();
        edit_and_restore(sess, "new_map.mcl", "restore_syn");
    }

    #[test]
    fn restore_equals_edited_document_real_maps() {
        let Some(dir) = cabal_map::testdata::data_dir() else { return cabal_map::testdata::skipped("autosave on real maps") };
        for n in [1u32, 8, 13] {
            let Some(p) = cabal_map::testdata::real_map(n) else { continue };
            let mut sess = cabal_map_tools::Sessions::new(cabal_map_tools::Config { data_dir: Some(dir.clone()), ..Default::default() });
            cabal_map_tools::call_tool("map_open", &json!({"path": p.to_string_lossy()}), &mut sess).unwrap();
            edit_and_restore(sess, &format!("world_{:02}.mcl", n), &format!("restore_real{}", n));
        }
    }
}
