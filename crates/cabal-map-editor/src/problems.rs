//! Problems panel: runs the structured map check in the background, lists the findings, focuses them in the
//! views, offers quick fixes and gates Save As on the error count.
use crate::app::*;
use crate::render3d::LineVert;
use cabal_map::check::{self, CheckOptions, Finding, Fix, Location, ModelStatus, Severity};
use cabal_map::edit::Rect as CRect;
use cabal_map::mcl::*;
use cabal_map::Tmap;
use cabal_map_tools::problems::ModelProbe;
use eframe::egui::{self, vec2, Color32, RichText};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

/// Rows shown per code group; the rest is reachable through the filter box.
const GROUP_ROWS: usize = 400;
/// A check starts this long after the last edit (strokes keep the pointer down and never trigger one).
const SETTLE: Duration = Duration::from_millis(500);
const ROW_H: f32 = 18.0;

#[derive(PartialEq)]
pub enum Gate {
    Idle,
    /// Save As was requested; waiting for a fresh check.
    Waiting,
    /// Errors found; the dialog asks what to do.
    Dialog,
}

/// `--problems-shot`: breaks a copy of the opened map in memory, saves it and captures the whole window.
pub struct ShotJob {
    pub out: PathBuf,
    step: u32,
    frames: u32,
    t: Instant,
}

impl ShotJob {
    pub fn new(out: PathBuf) -> ShotJob {
        ShotJob { out, step: 0, frames: 0, t: Instant::now() }
    }
}

pub struct ProblemsState {
    pub open: bool,
    pub findings: Vec<Finding>,
    /// Document version the findings belong to.
    pub checked_ver: Option<u64>,
    rx: Option<Receiver<(u64, Vec<Finding>)>>,
    pub filter: String,
    pub show: [bool; 3],
    collapsed: HashSet<&'static str>,
    pub marker: Option<Location>,
    marker_key: Option<(&'static str, String)>,
    pub tmap: Option<Tmap>,
    pub tmap_name: String,
    pub gate: Gate,
    seen_ver: u64,
    /// Server data version (and whether it is loaded) the findings were computed with.
    server_key: Option<u64>,
    checked_server_key: Option<u64>,
    started_server_key: Option<u64>,
    last_change: Instant,
    force: bool,
    pub shot: Option<ShotJob>,
}

impl Default for ProblemsState {
    fn default() -> Self {
        ProblemsState {
            open: false,
            findings: Vec::new(),
            checked_ver: None,
            rx: None,
            filter: String::new(),
            show: [true; 3],
            collapsed: HashSet::new(),
            marker: None,
            marker_key: None,
            tmap: None,
            tmap_name: String::new(),
            gate: Gate::Idle,
            seen_ver: u64::MAX,
            server_key: None,
            checked_server_key: None,
            started_server_key: None,
            last_change: Instant::now(),
            force: false,
            shot: None,
        }
    }
}

impl ProblemsState {
    pub fn count(&self, s: Severity) -> usize {
        check::count(&self.findings, s)
    }

    pub fn reset_for_new_doc(&mut self) {
        let keep = (self.open, self.filter.clone());
        *self = ProblemsState { open: keep.0, filter: keep.1, ..Default::default() };
    }
}

fn sev_colour(s: Severity) -> Color32 {
    match s {
        Severity::Error => Color32::from_rgb(255, 110, 110),
        Severity::Warning => Color32::from_rgb(235, 200, 90),
        Severity::Info => Color32::from_rgb(140, 180, 230),
    }
}

fn sev_idx(s: Severity) -> usize {
    s as usize
}

fn loc_key(f: &Finding) -> (&'static str, String) {
    (f.code, format!("{:?}", f.location))
}

impl App {
    /// Starts a background check of the current document.
    fn problems_start(&mut self) {
        let Some(doc) = &self.doc else { return };
        let (mcl, ver) = (doc.mcl().clone(), doc.ver);
        let original: Vec<u8> = doc.orig_bytes().iter().take(552).copied().collect();
        let probe = doc.ed().data_dir.as_deref().map(ModelProbe::shared);
        let tmap = self.problems.tmap.clone();
        // server checks are cheap and the world is not Clone: evaluate them here, on the same map state
        let server: Vec<Finding> = doc.sess.sessions.get(&doc.id).and_then(|s| s.server.as_ref()).map(|w| cabal_map_tools::problems::server_findings(w, doc.mcl())).unwrap_or_default();
        let (tx, rx) = channel();
        self.problems.rx = Some(rx);
        self.problems.started_server_key = self.problems.server_key;
        self.problems.force = false;
        std::thread::spawn(move || {
            let f = |n: &str| probe.as_ref().map_or(ModelStatus::Skipped, |p| p.status(n));
            let srv = |_: &Mcl| server.clone();
            let opts = CheckOptions { tmap: tmap.as_ref(), original: Some(&original), probe: probe.as_ref().map(|_| &f as &dyn Fn(&str) -> ModelStatus), extra: Some(&srv) };
            let _ = tx.send((ver, check::check(&mcl, &opts)));
        });
    }

    /// Per-frame bookkeeping: collects results, schedules checks after edits, finishes a pending Save As.
    pub fn problems_tick(&mut self, ctx: &egui::Context) {
        let Some(ver) = self.doc.as_ref().map(|d| d.ver) else {
            self.problems.findings.clear();
            self.problems.checked_ver = None;
            return;
        };
        let skey = self.doc.as_ref().and_then(|d| d.sess.sessions.get(&d.id)).and_then(|s| s.server.as_ref()).map(|w| w.version);
        if ver != self.problems.seen_ver || skey != self.problems.server_key {
            self.problems.seen_ver = ver;
            self.problems.server_key = skey;
            self.problems.last_change = Instant::now();
        }
        if let Some(rx) = &self.problems.rx {
            if let Ok((v, f)) = rx.try_recv() {
                self.problems.rx = None;
                self.problems.checked_server_key = self.problems.started_server_key;
                self.problems.findings = f;
                self.problems.checked_ver = Some(v);
                // keep the marker on the same finding when it still exists
                if let Some(k) = self.problems.marker_key.clone() {
                    if !self.problems.findings.iter().any(|f| loc_key(f) == k) {
                        self.problems.marker = None;
                        self.problems.marker_key = None;
                    }
                }
            }
        }
        let stale = self.problems.checked_ver != Some(ver) || self.problems.checked_server_key != skey || self.problems.force;
        let pointer_down = ctx.input(|i| i.pointer.any_down());
        if stale && self.problems.rx.is_none() && !pointer_down && (self.problems.last_change.elapsed() >= SETTLE || self.problems.force || self.problems.gate == Gate::Waiting) {
            self.problems_start();
        }
        if self.problems.rx.is_some() || stale {
            ctx.request_repaint_after(Duration::from_millis(150));
        }
        if self.problems.gate == Gate::Waiting && self.problems.rx.is_none() && self.problems.checked_ver == Some(ver) {
            if self.problems.count(Severity::Error) == 0 {
                self.problems.gate = Gate::Idle;
                self.action_save_as_now();
            } else {
                self.problems.gate = Gate::Dialog;
            }
        }
    }

    /// The findings belong to the current map and server data and no check is running.
    pub fn problems_fresh(&self) -> bool {
        let Some(d) = &self.doc else { return false };
        let skey = d.sess.sessions.get(&d.id).and_then(|s| s.server.as_ref()).map(|w| w.version);
        self.problems.rx.is_none() && self.problems.checked_ver == Some(d.ver) && self.problems.checked_server_key == skey && !self.problems.force
    }

    /// Makes the next tick start a check when the findings are stale.
    pub fn problems_want_fresh(&mut self) {
        if !self.problems_fresh() {
            self.problems.force = true;
        }
    }

    /// Save As entry point: proceeds at once when the map has no errors, otherwise asks.
    pub fn action_save_as(&mut self) {
        if self.doc.is_none() {
            return;
        }
        if self.test_mode || self.selftest.is_some() {
            self.action_save_as_now();
            return;
        }
        // the next tick decides at once when the results are current, otherwise after a fresh check
        self.problems.gate = Gate::Waiting;
        self.problems.force = self.problems.checked_ver != self.doc.as_ref().map(|d| d.ver);
    }

    pub fn problems_badge(&mut self, ui: &mut egui::Ui) {
        if self.doc.is_none() {
            return;
        }
        let (e, w) = (self.problems.count(Severity::Error), self.problems.count(Severity::Warning));
        let busy = self.problems.rx.is_some() || self.problems.checked_ver != self.doc.as_ref().map(|d| d.ver);
        let (txt, col) = if self.problems.checked_ver.is_none() {
            ("checking...".to_string(), ui.visuals().weak_text_color())
        } else {
            (format!("{} error{}, {} warning{}{}", e, if e == 1 { "" } else { "s" }, w, if w == 1 { "" } else { "s" }, if busy { " ..." } else { "" }), if e > 0 { sev_colour(Severity::Error) } else if w > 0 { sev_colour(Severity::Warning) } else { Color32::from_rgb(120, 200, 120) })
        };
        if ui.add(egui::Label::new(RichText::new(txt).color(col)).sense(egui::Sense::click())).on_hover_text("Problems panel").clicked() {
            self.problems.open = !self.problems.open;
        }
    }

    pub fn problems_panel(&mut self, ui: &mut egui::Ui) {
        if !self.problems.open || self.doc.is_none() {
            return;
        }
        egui::Panel::bottom("problems").resizable(true).default_size(230.0).show(ui, |ui| self.problems_body(ui));
    }

    fn problems_body(&mut self, ui: &mut egui::Ui) {
        let mut recheck = false;
        let mut pick_tmap = false;
        let mut clear_tmap = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Problems").strong());
            let counts = [self.problems.count(Severity::Error), self.problems.count(Severity::Warning), self.problems.count(Severity::Info)];
            for (k, (s, n)) in [(Severity::Error, "errors"), (Severity::Warning, "warnings"), (Severity::Info, "info")].into_iter().enumerate() {
                ui.checkbox(&mut self.problems.show[k], RichText::new(format!("{} {}", counts[k], n)).color(sev_colour(s)));
            }
            ui.label("filter");
            ui.add(egui::TextEdit::singleline(&mut self.problems.filter).desired_width(160.0));
            recheck = ui.button("Re-check").clicked();
            if self.problems.tmap.is_some() {
                if ui.button(format!("Drop tmap ({})", self.problems.tmap_name)).clicked() {
                    clear_tmap = true;
                }
            } else if ui.button("Compare with server tmap...").on_hover_text("adds the blocked-bit comparison against a worldN-tmap.bin (read only)").clicked() {
                pick_tmap = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("x").on_hover_text("close").clicked() {
                    self.problems.open = false;
                }
                if self.problems.rx.is_some() {
                    ui.label(RichText::new("checking...").weak());
                }
            });
        });
        if recheck {
            self.problems.force = true;
        }
        if clear_tmap {
            self.problems.tmap = None;
            self.problems.force = true;
        }
        if pick_tmap {
            if let Some(p) = rfd::FileDialog::new().set_title("Server tile map (worldN-tmap.bin)").add_filter("tmap", &["bin"]).pick_file() {
                match Tmap::load(&p) {
                    Ok(t) => {
                        self.problems.tmap = Some(t);
                        self.problems.tmap_name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        self.problems.force = true;
                    }
                    Err(e) => self.say(format!("tmap: {}", e), true),
                }
            }
        }
        ui.separator();
        let filter = self.problems.filter.to_lowercase();
        let visible: Vec<usize> = self
            .problems
            .findings
            .iter()
            .enumerate()
            .filter(|(_, f)| self.problems.show[sev_idx(f.severity)])
            .filter(|(_, f)| filter.is_empty() || f.code.contains(&filter) || f.message.to_lowercase().contains(&filter))
            .map(|(i, _)| i)
            .collect();
        // flatten into group header rows and finding rows (groups ordered by severity, then code)
        enum Row {
            Group(&'static str, Severity, usize),
            Item(usize),
            More(usize),
        }
        let mut groups: Vec<(Severity, &'static str, Vec<usize>)> = Vec::new();
        for &i in &visible {
            let f = &self.problems.findings[i];
            match groups.iter_mut().find(|g| g.1 == f.code) {
                Some(g) => g.2.push(i),
                None => groups.push((f.severity, f.code, vec![i])),
            }
        }
        groups.sort_by_key(|g| (g.0, g.1));
        let mut rows = Vec::new();
        for (sev, code, idx) in &groups {
            rows.push(Row::Group(code, *sev, idx.len()));
            if !self.problems.collapsed.contains(code) {
                rows.extend(idx.iter().take(GROUP_ROWS).map(|i| Row::Item(*i)));
                if idx.len() > GROUP_ROWS {
                    rows.push(Row::More(idx.len() - GROUP_ROWS));
                }
            }
        }
        if rows.is_empty() {
            ui.label(if self.problems.checked_ver.is_none() { "Checking..." } else { "No problems found." });
        }
        let (mut click, mut toggle, mut fix) = (None, None, None);
        egui::ScrollArea::vertical().id_salt("problems_list").auto_shrink([false, false]).show_rows(ui, ROW_H, rows.len(), |ui, range| {
            for r in range {
                match &rows[r] {
                    Row::Group(code, sev, n) => {
                        ui.horizontal(|ui| {
                            let open = !self.problems.collapsed.contains(code);
                            let desc = check::CODES.iter().find(|c| c.0 == *code).map(|c| c.2).unwrap_or("");
                            if ui.add(egui::Label::new(RichText::new(format!("{} {}  {} ({})", if open { "v" } else { ">" }, sev.label().to_uppercase(), code, n)).color(sev_colour(*sev)).strong()).sense(egui::Sense::click())).on_hover_text(desc).clicked() {
                                toggle = Some(*code);
                            }
                            ui.label(RichText::new(desc).weak().small());
                            if let Some(fx) = check::fix_of(code) {
                                if ui.small_button(format!("{} ({})", fx.label(), n)).clicked() {
                                    fix = Some((fx, *code));
                                }
                            }
                        });
                    }
                    Row::Item(i) => {
                        let f = &self.problems.findings[*i];
                        let sel = self.problems.marker_key.as_ref() == Some(&loc_key(f));
                        if ui.selectable_label(sel, RichText::new(format!("    {}", f.message)).color(if sel { ui.visuals().strong_text_color() } else { ui.visuals().text_color() })).clicked() {
                            click = Some(*i);
                        }
                    }
                    Row::More(n) => {
                        ui.label(RichText::new(format!("    ... {} more (narrow the list with the filter)", n)).weak());
                    }
                }
            }
        });
        if let Some(c) = toggle {
            if !self.problems.collapsed.remove(c) {
                self.problems.collapsed.insert(c);
            }
        }
        if let Some(i) = click {
            self.problems_select(i);
        }
        if let Some((fx, code)) = fix {
            self.problems_apply_fix(fx, code);
        }
    }

    /// Focus the views on a finding, select its entity, show the marker.
    pub fn problems_select(&mut self, i: usize) {
        let Some(f) = self.problems.findings.get(i).cloned() else { return };
        self.problems.marker_key = Some(loc_key(&f));
        self.problems.marker = f.location.clone();
        let Some(loc) = f.location else { return };
        if let Location::Entity(id) = loc {
            self.selected = Some(id);
        }
        if let Some(r) = self.doc.as_ref().and_then(|d| check::focus_rect(d.mcl(), &loc)) {
            self.focus(r);
        }
    }

    fn problems_apply_fix(&mut self, fx: Fix, code: &'static str) {
        let group: Vec<Finding> = self.problems.findings.iter().filter(|f| f.code == code).cloned().collect();
        let Some(d) = self.doc.as_mut() else { return };
        let r = d.ed_mut().apply_fix(fx, &group);
        d.changed = true;
        self.selected = None;
        self.problems.marker = None;
        self.problems.marker_key = None;
        match r {
            Ok(r) => self.say(r.summary, false),
            Err(e) => self.say(e.0, true),
        }
        self.problems.force = true;
    }

    /// Modal-style summary before Save As: errors listed, three choices.
    pub fn problems_save_dialog(&mut self, ctx: &egui::Context) {
        if self.problems.gate != Gate::Dialog {
            return;
        }
        let errors: Vec<&Finding> = self.problems.findings.iter().filter(|f| f.severity == Severity::Error).collect();
        let msgs: Vec<String> = errors.iter().take(8).map(|f| f.message.clone()).collect();
        let (n, w) = (errors.len(), self.problems.count(Severity::Warning));
        let mut choice = None;
        egui::Window::new("The map has errors").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0)).show(ctx, |ui| {
            ui.label(format!("{} error(s) and {} warning(s). The client may reject or crash on a map with errors.", n, w));
            for m in &msgs {
                ui.colored_label(sev_colour(Severity::Error), format!("- {}", m));
            }
            if n > msgs.len() {
                ui.label(RichText::new(format!("... and {} more", n - msgs.len())).weak());
            }
            ui.horizontal(|ui| {
                if ui.button("Save anyway").clicked() {
                    choice = Some(0);
                }
                if ui.button("Show problems").clicked() {
                    choice = Some(1);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(2);
                }
            });
        });
        match choice {
            Some(0) => {
                self.problems.gate = Gate::Idle;
                self.action_save_as_now();
            }
            Some(1) => {
                self.problems.gate = Gate::Idle;
                self.problems.open = true;
                self.problems.show = [true, true, false];
            }
            Some(_) => self.problems.gate = Gate::Idle,
            None => {}
        }
    }

    // ---- markers in the viewports ---------------------------------------------------------------------------

    /// Highlight of the marked finding for the 3D view: cell rectangles follow the terrain, entities get a beam.
    pub fn problem_marker_lines(&self, m: &Mcl, out: &mut Vec<LineVert>) {
        let Some(loc) = &self.problems.marker else { return };
        match loc {
            Location::Cells(r) => rect_lines(m, out, *r),
            Location::Block(b) => {
                if let Ok(r) = CRect::block(*b) {
                    rect_lines(m, out, r)
                }
            }
            Location::Warp(i) => {
                if let Some(w) = m.warps.get(*i) {
                    let c = |v: i32| (v as f32 / CELL).floor() as i32;
                    rect_lines(m, out, CRect::new(c(w.rect[0]), c(w.rect[1]), c(w.rect[2]), c(w.rect[3])));
                }
            }
            Location::Entity(i) => {
                if let Some(e) = m.entities.get(*i) {
                    beam(m, out, e.pos[0], e.pos[2]);
                }
            }
            Location::Npc(i) => {
                if let Some(n) = m.npcs.get(*i) {
                    beam(m, out, n.pos[0], n.pos[2]);
                }
            }
            Location::Model(_) => {}
        }
    }

    /// Highlight of the marked finding for the 2D map (also drawn on the minimap).
    pub fn problem_marker_2d(&self, painter: &egui::Painter, m: &Mcl) {
        let Some(loc) = &self.problems.marker else { return };
        let stroke = egui::Stroke::new(2.5, Color32::from_rgb(255, 60, 60));
        let rect = |r: CRect| egui::Rect::from_min_max(self.to_screen(r.x0 as f32, r.z0 as f32), self.to_screen((r.x1 + 1) as f32, (r.z1 + 1) as f32));
        let dot = |x: f32, z: f32| {
            let c = self.to_screen(x / CELL, z / CELL);
            painter.circle_stroke(c, 12.0, stroke);
            painter.circle_stroke(c, 18.0, egui::Stroke::new(1.0, Color32::from_rgb(255, 60, 60)));
        };
        match loc {
            Location::Cells(r) => {
                painter.rect_stroke(rect(*r).expand(3.0), 0.0, stroke, egui::StrokeKind::Outside);
            }
            Location::Block(b) => {
                if let Ok(r) = CRect::block(*b) {
                    painter.rect_stroke(rect(r), 0.0, stroke, egui::StrokeKind::Inside);
                }
            }
            Location::Warp(i) => {
                if let Some(w) = m.warps.get(*i) {
                    let r = egui::Rect::from_two_pos(self.to_screen(w.rect[0] as f32 / CELL, w.rect[1] as f32 / CELL), self.to_screen(w.rect[2] as f32 / CELL, w.rect[3] as f32 / CELL));
                    painter.rect_stroke(r.expand(3.0), 0.0, stroke, egui::StrokeKind::Outside);
                }
            }
            Location::Entity(i) => {
                if let Some(e) = m.entities.get(*i) {
                    dot(e.pos[0], e.pos[2]);
                }
            }
            Location::Npc(i) => {
                if let Some(n) = m.npcs.get(*i) {
                    dot(n.pos[0], n.pos[2]);
                }
            }
            Location::Model(_) => {}
        }
    }
}

const MARK: [f32; 4] = [1.0, 0.25, 0.25, 1.0];

fn ground_lift(m: &Mcl, x: f32, z: f32) -> f32 {
    crate::doc::ground_height(m, x, z) + 40.0
}

/// Outline of a cell rectangle, sampled once per cell so that it hugs the terrain.
fn rect_lines(m: &Mcl, out: &mut Vec<LineVert>, r: CRect) {
    let (x0, z0, x1, z1) = (r.x0 as f32 * CELL, r.z0 as f32 * CELL, (r.x1 + 1) as f32 * CELL, (r.z1 + 1) as f32 * CELL);
    for (a, b) in [([x0, z0], [x1, z0]), ([x1, z0], [x1, z1]), ([x1, z1], [x0, z1]), ([x0, z1], [x0, z0])] {
        let n = (((b[0] - a[0]).abs() + (b[1] - a[1]).abs()) / CELL).ceil().max(1.0) as usize;
        let at = |t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
        for k in 0..n {
            let (p0, p1) = (at(k as f32 / n as f32), at((k + 1) as f32 / n as f32));
            out.push(LineVert { pos: [p0[0], ground_lift(m, p0[0], p0[1]), p0[1]], col: MARK });
            out.push(LineVert { pos: [p1[0], ground_lift(m, p1[0], p1[1]), p1[1]], col: MARK });
        }
    }
}

/// Pyramid-shaped beam above a point.
fn beam(m: &Mcl, out: &mut Vec<LineVert>, x: f32, z: f32) {
    let y = ground_lift(m, x, z);
    for (dx, dz) in [(-60.0, -60.0), (60.0, -60.0), (60.0, 60.0), (-60.0, 60.0)] {
        out.push(LineVert { pos: [x + dx, y, z + dz], col: MARK });
        out.push(LineVert { pos: [x, y + 900.0, z], col: MARK });
    }
}

impl App {
    /// Self-test hook for `--problems-shot`; true while it owns the self-test.
    pub fn problems_shot_tick(&mut self, ctx: &egui::Context) -> bool {
        let Some(mut job) = self.problems.shot.take() else { return false };
        ctx.request_repaint();
        job.frames += 1;
        let ver = self.doc.as_ref().map(|d| d.ver);
        let fail = |app: &mut App, why: &str| -> ! {
            println!("PROBLEMS-SHOT FAIL ({})", why);
            app.control.take();
            std::process::exit(1)
        };
        match job.step {
            0 => {
                if job.frames < 6 {
                    self.problems.shot = Some(job);
                    return true;
                }
                let Some(doc) = self.doc.as_mut() else { fail(self, "no map") };
                let name = doc.name.clone();
                let m = &mut doc.ed_mut().mcl;
                // one of everything the checker knows, inside the area around the map centre
                let near: Vec<usize> = (0..m.entities.len()).filter(|i| ((m.entities[*i].pos[0] / CELL) - 128.0).abs() < 20.0 && ((m.entities[*i].pos[2] / CELL) - 128.0).abs() < 20.0 && m.entities[*i].stuff >= 0).collect();
                if near.len() < 8 {
                    fail(self, "too few entities near the map centre");
                }
                let m = &mut self.doc.as_mut().unwrap().ed_mut().mcl;
                m.entities[near[0]].pos[1] += 9000.0;
                m.entities[near[1]].pos[1] -= 8000.0;
                m.entities[near[2]].pos[0] = -700.0;
                let dup = m.entities[near[3]].clone();
                m.entities.push(dup);
                m.entities[near[4]].pos[1] += 12000.0;
                m.stuffs.push(Stuff { name: encode_cp949("Object\\broken\\unused.EBM"), vmin: [-50.0; 3], vmax: [50.0; 3] });
                m.warps.push(Warp { rect: [-500, 100, 800, 900], target: 1 });
                // walk a 9x9 walkable patch in and wall it off
                for x in 120..=130usize {
                    for z in 120..=130usize {
                        let ring = x == 120 || x == 130 || z == 120 || z == 130;
                        let a = &mut m.attr[x * A_DIM + z];
                        *a = if ring { *a | ATTR_BLOCKED } else { *a & !ATTR_BLOCKED };
                    }
                }
                if let Some(f) = m.blocks[0].mesh2.face_attr.first_mut() {
                    *f = 999;
                }
                let broken = job.out.join(format!("broken_{}", name));
                let _ = std::fs::create_dir_all(&job.out);
                if let Err(e) = self.doc.as_ref().unwrap().mcl().save(&broken) {
                    fail(self, &format!("save {}: {}", broken.display(), e));
                }
                println!("problems-shot: wrote {}", broken.display());
                self.doc.as_mut().unwrap().changed = true;
                self.problems.open = true;
                self.problems.force = true;
                self.tab = crate::app::Tab::Map3D;
                job.step = 1;
                job.frames = 0;
            }
            1 => {
                // wait for the check of the broken map
                if self.problems.checked_ver == ver && self.problems.rx.is_none() && ver.is_some() && job.frames > 3 {
                    let n = self.problems.findings.len();
                    let codes: std::collections::BTreeSet<&str> = self.problems.findings.iter().map(|f| f.code).collect();
                    println!("problems-shot: {} findings, codes {:?}", n, codes);
                    for want in ["texture-ref-missing", "entity-floating", "entity-duplicate", "model-unused", "warp-outside-map", "walk-island"] {
                        if !codes.contains(want) {
                            fail(self, &format!("expected finding {} is missing", want));
                        }
                    }
                    let Some(i) = self.problems.findings.iter().position(|f| f.code == "entity-floating") else { fail(self, "no entity-floating finding") };
                    self.problems_select(i);
                    job.step = 2;
                    job.frames = 0;
                    job.t = Instant::now();
                } else if job.t.elapsed().as_secs() > 60 {
                    fail(self, "check did not finish");
                }
            }
            2 => {
                // let the 3D view load models around the focus, then grab the window
                let busy = self.r3d.as_ref().map_or(true, |r| r.busy);
                if (job.frames > 20 && !busy) || job.t.elapsed().as_secs() > 25 {
                    let ppp = ctx.pixels_per_point();
                    let tx = self.shot_tx.clone();
                    ctx.request_screenshot(move |img| {
                        let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                        let _ = ppp;
                        let _ = tx.send(png_bytes(img.width(), img.height(), &rgba).unwrap_or_default());
                    });
                    job.step = 3;
                }
            }
            _ => {
                if let Ok(png) = self.shot_rx.try_recv() {
                    let p = job.out.join("problems_panel.png");
                    let ok = !png.is_empty() && std::fs::write(&p, &png).is_ok();
                    println!("PROBLEMS-SHOT {} ({})", if ok { "PASS" } else { "FAIL" }, p.display());
                    self.control.take();
                    std::process::exit(if ok { 0 } else { 1 });
                }
            }
        }
        self.problems.shot = Some(job);
        true
    }
}
