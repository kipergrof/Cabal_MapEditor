//! Autosave glue: timer, worker thread, status bar, recovery dialog (start-up and File > Recover...), restore.
use crate::app::App;
use crate::autosave::*;
use crate::doc::{world_number, Doc};
use crate::util::hash_bytes;
use cabal_map::mcl::Mcl;
use eframe::egui::{self, RichText};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Everything a worker needs; the map is a clone so the UI thread is not held while it is serialised and written.
struct Job {
    gen: u64,
    doc: String,
    seq: u64,
    mcl: Mcl,
    name: String,
    original: String,
    world: Option<u32>,
    unsaved: bool,
    /// the document claims to differ from what is on disk
    candidate: bool,
    srv: Vec<(String, Vec<u8>)>,
    clean: Option<u64>,
    last: Option<(u64, u64)>,
}

enum Eval {
    /// nothing unsaved is left: the copies can go
    Clean,
    Unchanged,
    Write(Meta, Payload, (u64, u64)),
}

fn evaluate(j: &Job) -> Eval {
    let hm = hash_bytes(&j.mcl.serialize());
    if !(j.candidate && j.clean != Some(hm)) && j.srv.is_empty() {
        return Eval::Clean;
    }
    let hs = if j.srv.is_empty() { 0 } else { hash_bytes(&pack_srv(&j.srv)) };
    if j.last == Some((hm, hs)) {
        return Eval::Unchanged;
    }
    let meta = Meta { session: String::new(), doc: j.doc.clone(), seq: j.seq, original_path: j.original.clone(), name: j.name.clone(), world: j.world, time: now_secs(), server_edits: !j.srv.is_empty(), unsaved: j.unsaved, mcl_bytes: 0, mcl_hash: 0, srv_bytes: 0, srv_hash: 0, discarded_at: None };
    Eval::Write(meta, Payload { mcl: j.mcl.to_bytes(&j.name), srv: j.srv.clone() }, (hm, hs))
}

enum Outcome {
    Written { time: u64, bytes: u64, hashes: (u64, u64), ms: u128 },
    Unchanged,
    Clean,
}

struct Done {
    gen: u64,
    doc: String,
    result: Result<Outcome, String>,
}

pub struct Rows {
    pub offers: Vec<Offer>,
    pub skipped: Vec<String>,
}

pub struct Dialog {
    pub startup: bool,
    pub rows: Rows,
    confirm: Option<usize>,
    note: Option<(String, bool)>,
}

pub struct Autosave {
    pub store: Option<Arc<Store>>,
    pub init_err: Option<String>,
    pub doc_key: String,
    doc_n: u64,
    seq: u64,
    timer: Instant,
    clean: Option<u64>,
    last_copy: Option<(u64, u64)>,
    last_stamp: Option<(u64, u64)>,
    in_flight: bool,
    gen: u64,
    tx: Option<Sender<Job>>,
    rx: Option<Receiver<Done>>,
    /// (time, bytes, ms to serialise and write) of the last copy of the open document
    pub last: Option<(u64, u64, u128)>,
    pub error: Option<String>,
    /// server files restored from a copy that are not applied to the loaded server data yet
    pub pending_srv: Vec<(String, Vec<u8>)>,
    pending_note: bool,
    pub dlg: Option<Dialog>,
    pub copies_written: u64,
}

impl Autosave {
    pub fn new(enabled: bool, ctx: &egui::Context) -> Autosave {
        let mut a = Autosave { store: None, init_err: None, doc_key: "d0".into(), doc_n: 0, seq: 0, timer: Instant::now(), clean: None, last_copy: None, last_stamp: None, in_flight: false, gen: 0, tx: None, rx: None, last: None, error: None, pending_srv: Vec::new(), pending_note: false, dlg: None, copies_written: 0 };
        if !enabled {
            return a;
        }
        match Store::open(&default_root()) {
            Ok(s) => {
                let store = Arc::new(s);
                let (jtx, jrx) = channel::<Job>();
                let (dtx, drx) = channel::<Done>();
                let (st, ctx) = (store.clone(), ctx.clone());
                std::thread::spawn(move || {
                    for j in jrx {
                        let t0 = Instant::now();
                        let result = match evaluate(&j) {
                            Eval::Clean => Ok(Outcome::Clean),
                            Eval::Unchanged => Ok(Outcome::Unchanged),
                            Eval::Write(m, p, hashes) => st.write_copy(m, &p).map(|m| Outcome::Written { time: m.time, bytes: m.mcl_bytes + m.srv_bytes, hashes, ms: t0.elapsed().as_millis() }).map_err(|e| e.to_string()),
                        };
                        let _ = dtx.send(Done { gen: j.gen, doc: j.doc, result });
                        ctx.request_repaint();
                    }
                });
                a.tx = Some(jtx);
                a.rx = Some(drx);
                a.store = Some(store);
            }
            Err(e) => a.init_err = Some(format!("autosave is off: {} ({})", e, default_root().display())),
        }
        a
    }

    fn new_doc(&mut self) {
        self.doc_n += 1;
        self.doc_key = format!("d{}", self.doc_n);
        self.seq = 0;
        self.timer = Instant::now();
        self.clean = None;
        self.last_copy = None;
        self.last_stamp = None;
        self.gen += 1;
        self.last = None;
        self.error = None;
        self.pending_srv.clear();
        self.pending_note = false;
    }

    /// Interval from the settings; `CABAL_MAP_AUTOSAVE_SECS` overrides it (test aid). `None` = off.
    fn interval(minutes: u32) -> Option<Duration> {
        if let Some(s) = std::env::var("CABAL_MAP_AUTOSAVE_SECS").ok().and_then(|v| v.trim().parse::<f64>().ok()) {
            return (s > 0.0).then(|| Duration::from_secs_f64(s));
        }
        (minutes > 0).then(|| Duration::from_secs(minutes as u64 * 60))
    }
}

fn age(secs: u64) -> String {
    match secs {
        0..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", secs / 60),
        3600..=86399 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

impl App {
    pub fn autosave_new_doc(&mut self) {
        self.auto.new_doc();
    }

    /// Changed server files of the loaded world plus restored ones that are still waiting for it.
    fn autosave_srv_files(&self) -> Vec<(String, Vec<u8>)> {
        let mut v: Vec<(String, Vec<u8>)> = self.srv_world().map(|w| w.dirty_files().into_iter().map(|f| (f.name.clone(), f.scp.to_bytes())).collect()).unwrap_or_default();
        for (n, b) in &self.auto.pending_srv {
            if !v.iter().any(|(m, _)| m == n) {
                v.push((n.clone(), b.clone()));
            }
        }
        v
    }

    fn autosave_job(&self, srv: Vec<(String, Vec<u8>)>) -> Option<Job> {
        let d = self.doc.as_ref()?;
        let world = self.srv_world().map(|w| w.world).or_else(|| world_number(&d.name));
        Some(Job {
            gen: self.auto.gen,
            doc: self.auto.doc_key.clone(),
            seq: self.auto.seq,
            mcl: d.mcl().clone(),
            name: d.name.clone(),
            original: d.path.to_string_lossy().into_owned(),
            world,
            unsaved: d.unsaved,
            candidate: d.modified || d.unsaved || !srv.is_empty(),
            srv,
            clean: self.auto.clean,
            last: self.auto.last_copy,
        })
    }

    fn autosave_fail(&mut self, msg: String) {
        if self.auto.error.as_deref() != Some(msg.as_str()) {
            self.say(msg.clone(), true);
        }
        self.auto.error = Some(msg);
    }

    fn autosave_poll(&mut self) {
        let Some(rx) = &self.auto.rx else { return };
        let done: Vec<Done> = rx.try_iter().collect();
        for d in done {
            self.auto.in_flight = false;
            let stale = d.doc != self.auto.doc_key || d.gen != self.auto.gen;
            if stale {
                // the document was saved or closed while the copy was being written: it must not stay around
                if let Some(s) = &self.auto.store {
                    s.remove_doc(&d.doc);
                }
                if d.doc == self.auto.doc_key {
                    self.auto.last_stamp = None;
                }
                continue;
            }
            match d.result {
                Ok(Outcome::Written { time, bytes, hashes, ms }) => {
                    self.auto.last_copy = Some(hashes);
                    self.auto.last = Some((time, bytes, ms));
                    self.auto.error = None;
                    self.auto.copies_written += 1;
                }
                Ok(Outcome::Unchanged) => {}
                Ok(Outcome::Clean) => {
                    if let Some(s) = &self.auto.store {
                        s.remove_doc(&self.auto.doc_key);
                    }
                    self.auto.last_copy = None;
                    self.auto.last = None;
                }
                Err(e) => {
                    self.auto.last_stamp = None;
                    self.autosave_fail(format!("autosave failed: {}", e));
                }
            }
        }
    }

    /// Called every frame.
    pub fn autosave_tick(&mut self, ctx: &egui::Context) {
        self.autosave_poll();
        self.autosave_apply_pending_srv();
        let Some(store) = self.auto.store.clone() else { return };
        let Some(iv) = Autosave::interval(self.settings.autosave_minutes_or_default()) else { return };
        let Some(d) = self.doc.as_ref() else { return };
        let el = self.auto.timer.elapsed();
        if el < iv {
            ctx.request_repaint_after(iv - el);
            return;
        }
        if self.auto.in_flight {
            return;
        }
        // not in the middle of a brush stroke or drag: retry shortly
        if d.ed().in_stroke() || self.press.is_some() || ctx.input(|i| i.pointer.any_down()) {
            ctx.request_repaint_after(Duration::from_millis(400));
            return;
        }
        self.auto.timer = Instant::now();
        let srv = self.autosave_srv_files();
        let stamp = (d.ver, self.srv_world().map_or(0, |w| w.version));
        if !(d.modified || d.unsaved || !srv.is_empty()) {
            if store.copy_count(&self.auto.doc_key) > 0 {
                store.remove_doc(&self.auto.doc_key);
            }
            return;
        }
        if self.auto.last_stamp == Some(stamp) {
            return;
        }
        self.auto.last_stamp = Some(stamp);
        self.auto.seq += 1;
        let Some(job) = self.autosave_job(srv) else { return };
        self.auto.in_flight = true;
        if let Some(tx) = &self.auto.tx {
            let _ = tx.send(job);
        }
        ctx.request_repaint_after(Duration::from_millis(300));
    }

    /// After the map was written somewhere: its copies are obsolete (server edits still pending keep a copy alive).
    pub fn autosave_saved(&mut self) {
        let Some(store) = self.auto.store.clone() else { return };
        let Some(d) = self.doc.as_ref() else { return };
        self.auto.clean = Some(hash_bytes(&d.mcl().serialize()));
        self.auto.gen += 1;
        self.auto.last_copy = None;
        self.auto.last_stamp = None;
        self.auto.in_flight = false;
        if self.autosave_srv_files().is_empty() {
            store.remove_doc(&self.auto.doc_key);
            self.auto.last = None;
        } else if let Some(t) = Instant::now().checked_sub(Autosave::interval(self.settings.autosave_minutes_or_default()).unwrap_or_default()) {
            self.auto.timer = t;
        }
    }

    /// The open document is about to be replaced or the editor closes. Unsaved work keeps a snapshot for seven days
    /// (File > Recover...); the document's recovery copies are removed.
    pub fn autosave_leave_doc(&mut self) {
        let Some(store) = self.auto.store.clone() else { return };
        if self.doc.is_none() {
            return;
        }
        let srv = self.autosave_srv_files();
        if let Some(mut job) = self.autosave_job(srv) {
            job.last = None;
            if let Eval::Write(m, p, _) = evaluate(&job) {
                if let Err(e) = store.keep_discarded(m, &p) {
                    self.autosave_fail(format!("could not keep a copy of the discarded changes: {}", e));
                }
            }
        }
        store.remove_doc(&self.auto.doc_key);
        self.auto.gen += 1;
    }

    pub fn autosave_exit(&mut self) {
        self.autosave_leave_doc();
        if let Some(s) = &self.auto.store {
            s.close();
        }
    }

    /// Applies restored server edits once the server data of the open map is loaded.
    fn autosave_apply_pending_srv(&mut self) {
        if self.auto.pending_srv.is_empty() {
            return;
        }
        if self.srv_world().is_none() {
            if !self.auto.pending_note && self.srv.loaded_once() {
                self.auto.pending_note = true;
                let why = self.srv.err.clone().unwrap_or_else(|| "no server data folder is set".into());
                self.say(format!("server edits of the recovered copy are NOT applied ({}); they stay in the recovery copy until the map is saved", why), true);
            }
            return;
        }
        let files = std::mem::take(&mut self.auto.pending_srv);
        let mut failed = Vec::new();
        let mut n = 0;
        if let Some(w) = self.srv_world_mut() {
            for (name, bytes) in &files {
                match w.replace_file(name, bytes) {
                    Ok(()) => n += 1,
                    Err(e) => failed.push((name.clone(), bytes.clone(), e)),
                }
            }
        }
        if failed.is_empty() {
            self.say(format!("restored server edits ({} file{}); save them with server_save / the Server tab", n, if n == 1 { "" } else { "s" }), false);
        } else {
            let msg = format!("server edits NOT applied: {}", failed.iter().map(|f| format!("{}: {}", f.0, f.2)).collect::<Vec<_>>().join("; "));
            self.auto.pending_srv = failed.into_iter().map(|f| (f.0, f.1)).collect();
            self.auto.pending_note = true;
            self.say(msg, true);
        }
        if let Some(d) = self.doc.as_mut() {
            d.changed = true;
        }
    }

    // ---- recovery dialog -----------------------------------------------------------------------------------------------

    /// Re-reads the copies of dead sessions and the kept discards.
    pub fn autosave_rows(&self) -> Option<Rows> {
        let store = self.auto.store.as_ref()?;
        let mut dead = store.scan();
        let disc = store.list_discarded(now_secs());
        dead.offers.extend(disc.offers);
        dead.skipped.extend(disc.skipped);
        Some(Rows { offers: dead.offers, skipped: dead.skipped })
    }

    pub fn autosave_open_dialog(&mut self, startup: bool) {
        if let Some(rows) = self.autosave_rows() {
            if startup && rows.offers.iter().all(|o| o.discarded) && rows.skipped.is_empty() {
                return;
            }
            if startup && rows.offers.is_empty() && rows.skipped.is_empty() {
                return;
            }
            self.auto.dlg = Some(Dialog { startup, rows, confirm: None, note: None });
        }
    }

    /// Restores one copy as the open document. Returns the status text.
    pub fn autosave_restore(&mut self, ctx: &egui::Context, o: &Offer) -> Result<String, String> {
        let store = self.auto.store.clone().ok_or("autosave is off")?;
        if !self.confirm_discard() {
            return Err("cancelled".into());
        }
        let (meta, payload) = store.load(o)?;
        let mcl = Mcl::parse(&payload.mcl).map_err(|e| format!("the copy cannot be read as a map: {}", e.0))?;
        let d = Doc::recovered(std::path::Path::new(&meta.original_path), &meta.name, mcl, self.cfg.clone(), ctx)?;
        self.auto.doc_n += 1;
        let key = format!("d{}", self.auto.doc_n);
        store.claim(o, &key, 0)?;
        self.adopt_doc(d);
        self.auto.doc_key = key;
        self.auto.seq = 1;
        self.auto.pending_srv = payload.srv;
        self.auto.pending_note = false;
        // the restored copy is the document's first recovery copy until the next one is written
        self.auto.timer = Instant::now();
        let n = self.auto.pending_srv.len();
        Ok(format!(
            "restored {} from {}: unsaved, use Save As{}",
            meta.name,
            fmt_time(if o.discarded { meta.discarded_at.unwrap_or(meta.time) } else { meta.time }),
            if n > 0 { format!("; {} server file(s) of edits are applied when the server data loads", n) } else { String::new() }
        ))
    }

    pub fn autosave_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dlg) = self.auto.dlg.take() else { return };
        let now = now_secs();
        let mut action: Option<(usize, bool)> = None;
        let mut close = false;
        let mut open = true;
        egui::Window::new("Recover unsaved work").open(&mut open).collapsible(false).default_width(760.0).anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0)).show(ctx, |ui| {
            if dlg.startup {
                ui.label("The editor did not close properly last time. These unsaved maps were found. Restoring opens a copy as an unsaved map; your files are never touched.");
            } else {
                ui.label("Recovery copies of crashed sessions and of changes you discarded (kept for 7 days).");
            }
            if dlg.rows.offers.is_empty() {
                ui.label(RichText::new("Nothing to recover.").weak());
            }
            egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                egui::Grid::new("recover_rows").striped(true).num_columns(6).spacing([14.0, 6.0]).show(ui, |ui| {
                    for h in ["Map", "Saved", "Size", "Kind", "", ""] {
                        ui.label(RichText::new(h).strong());
                    }
                    ui.end_row();
                    for (i, o) in dlg.rows.offers.iter().enumerate() {
                        let m = &o.meta;
                        let t = if o.discarded { m.discarded_at.unwrap_or(m.time) } else { m.time };
                        ui.label(&m.name).on_hover_text(&m.original_path);
                        ui.label(format!("{} ({})", fmt_time(t), age(now.saturating_sub(t))));
                        ui.label(format!("{:.1} MB", (m.mcl_bytes + m.srv_bytes) as f64 / 1_048_576.0));
                        let kind = if o.discarded { "discarded" } else { "crashed session" };
                        ui.label(if m.server_edits { format!("{}, server edits", kind) } else { kind.to_string() });
                        if ui.button("Restore").clicked() {
                            action = Some((i, true));
                        }
                        if dlg.confirm == Some(i) {
                            if ui.button(RichText::new("Really delete").color(egui::Color32::from_rgb(255, 120, 120))).clicked() {
                                action = Some((i, false));
                            }
                        } else if ui.button("Delete").clicked() {
                            dlg.confirm = Some(i);
                        }
                        ui.end_row();
                    }
                });
            });
            for s in &dlg.rows.skipped {
                ui.colored_label(egui::Color32::from_rgb(255, 160, 80), format!("skipped: {}", s));
            }
            if let Some((m, err)) = &dlg.note {
                ui.colored_label(if *err { egui::Color32::from_rgb(255, 120, 120) } else { ui.visuals().text_color() }, m);
            }
            if ui.button(if dlg.startup { "Later" } else { "Close" }).clicked() {
                close = true;
            }
        });
        if !open || close {
            return;
        }
        if let Some((i, restore)) = action {
            let o = dlg.rows.offers[i].clone();
            if restore {
                match self.autosave_restore(ctx, &o) {
                    Ok(m) => {
                        self.say(m, false);
                        return;
                    }
                    Err(e) => {
                        dlg.note = Some((format!("restore failed: {}", e), true));
                        self.say(format!("restore failed: {}", e), true);
                    }
                }
            } else if let Some(s) = &self.auto.store {
                s.delete_group(&o);
                dlg.confirm = None;
                dlg.note = Some((format!("deleted the copies of {}", o.meta.name), false));
            }
            if let Some(r) = self.autosave_rows() {
                dlg.rows = r;
            }
        }
        self.auto.dlg = Some(dlg);
    }

    /// Status bar: time of the last copy, or the error.
    pub fn autosave_status(&self, ui: &mut egui::Ui) {
        if let Some(e) = self.auto.error.as_ref().or(self.auto.init_err.as_ref()) {
            ui.label(RichText::new(e.chars().take(110).collect::<String>()).color(egui::Color32::from_rgb(255, 120, 120)));
            ui.separator();
        } else if let Some((t, b, _)) = self.auto.last {
            ui.label(RichText::new(format!("autosaved {}", fmt_clock(t))).weak()).on_hover_text(format!("{} bytes in {}", b, default_root().display()));
            ui.separator();
        }
    }

    pub fn autosave_info_line(&self) -> String {
        let iv = Autosave::interval(self.settings.autosave_minutes_or_default());
        let head = match (&self.auto.store, iv) {
            (None, _) => self.auto.init_err.clone().unwrap_or_else(|| "autosave: off".into()),
            (_, None) => "autosave: off (interval 0)".into(),
            (Some(_), Some(i)) => format!("autosave: every {} s", i.as_secs()),
        };
        let copies = self.auto.store.as_ref().map_or(0, |s| s.copy_count(&self.auto.doc_key));
        match (self.auto.last, &self.auto.error) {
            (_, Some(e)) => format!("{}; ERROR: {}", head, e),
            (Some((t, b, ms)), None) => format!("{}; last copy {} ({} bytes, {} ms), {} kept, server edits in copy: {}", head, fmt_time(t), b, ms, copies, self.auto.pending_srv.len() + self.srv_world().map_or(0, |w| w.dirty_files().len())),
            (None, None) => format!("{}; no copy yet", head),
        }
    }

    /// Test-mode helpers of the control endpoint: `autosave_offers` and `autosave_restore {index}`.
    pub fn autosave_test_tool(&mut self, ctx: &egui::Context, tool: &str, args: &serde_json::Value) -> Result<String, String> {
        let rows = self.autosave_rows().ok_or("autosave is off")?;
        if tool == "autosave_offers" {
            let mut s = format!("{} offers\n", rows.offers.len());
            for (i, o) in rows.offers.iter().enumerate() {
                s += &format!("{} {} {} bytes={} server_edits={} discarded={} original={}\n", i, o.meta.name, fmt_time(o.meta.time), o.meta.mcl_bytes, o.meta.server_edits, o.discarded, o.meta.original_path);
            }
            for m in &rows.skipped {
                s += &format!("skipped: {}\n", m);
            }
            return Ok(s);
        }
        let i = args.get("index").and_then(|v| v.as_u64()).ok_or("missing integer 'index'")? as usize;
        let o = rows.offers.get(i).cloned().ok_or("no such offer")?;
        let m = self.autosave_restore(ctx, &o)?;
        self.auto.dlg = None;
        Ok(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> Job {
        Job { gen: 0, doc: "d1".into(), seq: 1, mcl: cabal_map::testdata::tiny_mcl(), name: "t.mcl".into(), original: "t.mcl".into(), world: None, unsaved: false, candidate: true, srv: Vec::new(), clean: None, last: None }
    }

    #[test]
    fn evaluate_writes_only_when_something_unsaved_changed() {
        let mut j = job();
        let hm = hash_bytes(&j.mcl.serialize());
        let Eval::Write(m, p, h) = evaluate(&j) else { panic!("modified document must be written") };
        assert_eq!((m.doc.as_str(), h), ("d1", (hm, 0)));
        assert_eq!(p.mcl, j.mcl.to_bytes("t.mcl"));
        // the same content again: nothing to write
        j.last = Some(h);
        assert!(matches!(evaluate(&j), Eval::Unchanged));
        // saved (or undone back to the saved state): nothing unsaved is left
        j.clean = Some(hm);
        assert!(matches!(evaluate(&j), Eval::Clean));
        // pending server edits keep the copy alive even when the map itself is clean
        j.srv = vec![("Warp.scp".into(), b"x".to_vec())];
        j.last = None;
        assert!(matches!(evaluate(&j), Eval::Write(..)));
        // a document that is not modified at all
        let mut k = job();
        k.candidate = false;
        assert!(matches!(evaluate(&k), Eval::Clean));
    }
}
