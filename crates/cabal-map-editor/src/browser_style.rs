//! Style side of the model browser: theme / role / colour filters, the "fits this map" sort and the tooltip chips.
//! The style database (cabal-style) is built on a worker thread; the fit profile of the open map too.

use crate::app::App;
use cabal_ebm::index::Index;
use cabal_map_tools::style_tools;
use cabal_style::color;
use cabal_style::db::{AreaProfile, StyleDb, StyleQuery};
use cabal_style::roles::Role;
use eframe::egui::{self, vec2, Color32, RichText};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Edits re-score the open map at most this often.
const PROFILE_EVERY: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct StyleUi {
    theme: Option<u32>,
    role: Option<Role>,
    colour: Option<&'static str>,
    fits: bool,
    pub db: Option<Arc<StyleDb>>,
    job: Option<Receiver<Arc<StyleDb>>>,
    dir: Option<PathBuf>,
    profile: Option<Arc<AreaProfile>>,
    prof_job: Option<Receiver<(u64, Option<AreaProfile>)>>,
    prof_ver: Option<u64>,
    prof_at: Option<Instant>,
    /// bumps whenever the database or the profile changes (part of the browser's filter key)
    gen: u64,
}

impl StyleUi {
    fn active(&self) -> bool {
        self.theme.is_some() || self.role.is_some() || self.colour.is_some() || self.fits
    }

    pub fn key(&self) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (self.theme, self.role.map(|r| r as u8), self.colour, self.fits, self.gen).hash(&mut h);
        h.finish()
    }

    /// Header widgets (one wrapped row with the other filters).
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let db = self.db.clone();
        let theme_name = |t: u32| db.as_ref().and_then(|d| d.themes.themes.get(t as usize)).map_or(format!("theme #{t}"), |x| x.name.clone());
        egui::ComboBox::from_id_salt("bstyle_theme").selected_text(self.theme.map_or("any theme".to_string(), theme_name)).width(150.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.theme, None, "any theme");
            match &db {
                Some(d) => {
                    let mut ts: Vec<_> = d.themes.themes.iter().collect();
                    ts.sort_by(|a, b| a.name.cmp(&b.name));
                    for t in ts {
                        ui.selectable_value(&mut self.theme, Some(t.id), &t.name).on_hover_text(format!("{} models; {}", t.models, t.tags.join(", ")));
                    }
                }
                None => {
                    ui.label(RichText::new("analysing models ...").weak());
                }
            }
        });
        egui::ComboBox::from_id_salt("bstyle_role").selected_text(self.role.map_or("any role", |r| r.name())).width(100.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.role, None, "any role");
            for r in Role::ALL {
                ui.selectable_value(&mut self.role, Some(r), r.name());
            }
        });
        egui::ComboBox::from_id_salt("bstyle_colour").selected_text(self.colour.unwrap_or("any colour")).width(90.0).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.colour, None, "any colour");
            for (n, rgb) in color::NAMED {
                ui.horizontal(|ui| {
                    swatch(ui, rgb, 12.0);
                    ui.selectable_value(&mut self.colour, Some(n), n);
                });
            }
        });
        ui.checkbox(&mut self.fits, "fits this map").on_hover_text("sort by how well each model fits the open map (themes of its areas and colours of its objects)");
        if self.active() && self.db.is_none() {
            ui.label(RichText::new("style data: analysing models ...").weak());
        } else if self.fits && self.profile.is_none() {
            ui.label(RichText::new(if self.prof_job.is_some() { "scoring the map ..." } else { "open a map to sort by fit" }).weak());
        }
    }

    /// "Add results to brush" while a style filter is on: the first 12 usable results in the current order.
    pub fn results_button(&self, ui: &mut egui::Ui, idx: &Index, filtered: &[usize]) -> Vec<String> {
        if !self.active() || self.db.is_none() {
            return Vec::new();
        }
        let top = top_results(idx, filtered);
        let b = ui.add_enabled(!top.is_empty(), egui::Button::new("Add results to brush")).on_hover_text("adds the first 12 results (current order) to the Scatter tool's palette");
        if b.clicked() {
            top
        } else {
            Vec::new()
        }
    }

    /// Narrows and re-orders the browser's result list (`f` = entry indices of `idx`).
    pub fn apply(&self, idx: &Index, f: &mut Vec<usize>) {
        let Some(db) = self.db.as_ref().filter(|_| self.active()) else { return };
        let q = StyleQuery { role: self.role, colour: self.colour.map(String::from), fits: self.profile.as_deref().filter(|_| self.fits).cloned(), ..Default::default() };
        let hits: HashMap<usize, f32> = db.search(&q).into_iter().collect();
        let mut scored: Vec<(usize, f32)> = f
            .iter()
            .filter_map(|&ei| {
                let i = db.find(&idx.entries[ei].rel)?;
                let mut s = *hits.get(&i)?;
                if let Some(t) = self.theme {
                    let c = db.members(i).iter().find(|m| m.theme == t)?.confidence;
                    if q.fits.is_none() {
                        s *= c;
                    }
                }
                Some((ei, s))
            })
            .collect();
        if self.theme.is_some() || self.colour.is_some() || q.fits.is_some() {
            scored.sort_by(|a, b| b.1.total_cmp(&a.1));
        }
        *f = scored.into_iter().map(|x| x.0).collect();
    }
}

/// The first 12 usable results in the browser's current order.
fn top_results(idx: &Index, filtered: &[usize]) -> Vec<String> {
    filtered.iter().map(|&i| &idx.entries[i]).filter(|e| e.err.is_none()).take(12).map(|e| e.rel.clone()).collect()
}

fn swatch(ui: &mut egui::Ui, rgb: [u8; 3], px: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(px, px), egui::Sense::hover());
    ui.painter().rect_filled(r, 2.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
}

fn chip(ui: &mut egui::Ui, text: String, fill: Color32) {
    egui::Frame::new().fill(fill).corner_radius(4.0).inner_margin(egui::Margin::symmetric(5, 1)).show(ui, |ui| {
        ui.label(RichText::new(text).small().color(Color32::from_gray(235)));
    });
}

/// Role, theme and colour chips of a model for the browser tooltip.
pub fn chips(ui: &mut egui::Ui, db: Option<&StyleDb>, rel: &str) {
    let Some((db, i)) = db.and_then(|d| Some((d, d.find(rel)?))) else { return };
    let s = db.describe(i);
    ui.horizontal_wrapped(|ui| {
        if let Some(r) = &s.role {
            chip(ui, format!("{r} {:.0}%", s.role_confidence * 100.0), Color32::from_rgb(60, 85, 120));
        }
        for t in s.themes.iter().take(3) {
            chip(ui, format!("{}{} {:.0}%", t.name, if t.inferred { "*" } else { "" }, t.confidence * 100.0), Color32::from_rgb(70, 100, 60));
        }
    });
    ui.horizontal_wrapped(|ui| {
        for c in s.colours.iter() {
            let rgb = color::parse_hex(&c.hex).unwrap_or([128; 3]);
            swatch(ui, rgb, 12.0);
            ui.label(RichText::new(format!("{} {:.0}%", c.name, c.share * 100.0)).small());
        }
        ui.label(RichText::new(&s.tone_words).small().weak());
    });
    if s.themes.iter().any(|t| t.inferred) {
        ui.label(RichText::new("* inferred from similar models (no map uses it)").small().weak());
    }
}

impl App {
    /// Starts / collects the style database and the fit profile of the open map (one call per frame).
    pub fn browser_style_sync(&mut self, ctx: &egui::Context) {
        let dir = self.browser.index.as_ref().map(|i| i.data_dir.clone());
        let st = &mut self.browser.style;
        if st.dir != dir {
            st.dir = dir.clone();
            st.db = None;
            st.job = None;
            st.profile = None;
            st.prof_ver = None;
            st.gen += 1;
            if let Some(d) = dir {
                let (tx, rx) = channel();
                let ctx2 = ctx.clone();
                std::thread::spawn(move || {
                    let _ = tx.send(style_tools::shared_style(&d, Duration::from_secs(3600)));
                    ctx2.request_repaint();
                });
                st.job = Some(rx);
            }
        }
        if let Some(rx) = &st.job {
            match rx.try_recv() {
                Ok(db) => {
                    st.db = Some(db);
                    st.job = None;
                    st.gen += 1;
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(300)),
            }
        }
        if let Some(rx) = &st.prof_job {
            match rx.try_recv() {
                Ok((ver, p)) => {
                    st.prof_ver = Some(ver);
                    st.profile = p.map(Arc::new);
                    st.prof_job = None;
                    st.gen += 1;
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(300)),
            }
        }
        let (Some(db), true, None) = (st.db.clone(), st.fits, st.prof_job.as_ref()) else { return };
        let Some(doc) = &self.doc else {
            if st.profile.take().is_some() {
                st.prof_ver = None;
                st.gen += 1;
            }
            return;
        };
        if st.prof_ver == Some(doc.ver) {
            return;
        }
        if st.prof_at.is_some_and(|t| t.elapsed() < PROFILE_EVERY) {
            ctx.request_repaint_after(PROFILE_EVERY);
            return;
        }
        let (ver, name, mcl) = (doc.ver, doc.name.clone(), doc.mcl().clone());
        let (tx, rx) = channel();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send((ver, style_tools::open_profile(&db, (&name, &mcl))));
            ctx2.request_repaint();
        });
        st.prof_job = Some(rx);
        st.prof_at = Some(Instant::now());
    }
}

impl App {
    fn bt_shot(&mut self, ctx: &egui::Context) {
        let tx = self.shot_tx.clone();
        ctx.request_screenshot(move |img| {
            let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
            let _ = tx.send(crate::app::png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
        });
    }

    /// Browser-test stages 20..29: style database, theme / role filters, fit sort, chips and a panel screenshot.
    pub(crate) fn bt_style_stage(&mut self, ctx: &egui::Context) {
        let stage = self.bt().stage;
        let db = self.browser.style.db.clone();
        let chips_window = |app: &App, ctx: &egui::Context| {
            let (Some(db), Some(idx)) = (app.browser.style.db.as_deref(), app.browser.index.as_ref()) else { return };
            let Some(e) = app.browser.filtered.first().map(|&i| &idx.entries[i]) else { return };
            egui::Window::new("tooltip chips (test)").fixed_pos([560.0, 70.0]).default_width(380.0).show(ctx, |ui| {
                ui.strong(&e.rel);
                chips(ui, Some(db), &e.rel);
            });
        };
        match stage {
            20 => {
                self.bt().t_stage = Instant::now();
                self.bt().stage = 21;
            }
            21 => {
                let Some(db) = db else {
                    if self.bt().t_stage.elapsed().as_secs() > 300 {
                        self.bt_check(false, "style database not built in 300 s");
                        self.bt().stage = 99;
                    }
                    return;
                };
                let s = &db.stats;
                let secs = self.bt().t_stage.elapsed().as_secs_f32();
                self.bt_note(format!("style: {} models ({} skipped), {} maps, {} themes, built in {:.1} s (total {} ms)", db.facts.len(), s.facts.skipped, s.maps, s.themes, secs, s.ms_total));
                self.bt_check(!db.themes.themes.is_empty(), "style database has themes");
                let t = db.theme_by_name("snow village").first().copied().or_else(|| db.themes.themes.iter().max_by_key(|t| t.models).map(|t| t.id));
                let st = &mut self.browser.style;
                st.theme = t;
                st.role = None;
                st.colour = None;
                st.fits = self.doc.is_some();
                self.browser.grid_wants = true;
                self.bt().t_stage = Instant::now();
                self.bt().stage = 22;
            }
            22 => {
                let st = &self.browser.style;
                if st.fits && st.profile.is_none() && self.bt().t_stage.elapsed().as_secs() < 120 {
                    return;
                }
                self.bt().wait = 8;
                self.bt().stage = 23;
            }
            23 => {
                let (Some(db), Some(idx)) = (db, self.browser.index.clone()) else { return };
                let (t, fits, prof) = (self.browser.style.theme.unwrap_or(0), self.browser.style.fits, self.browser.style.profile.clone());
                let ids: Vec<usize> = self.browser.filtered.iter().filter_map(|&e| db.find(&idx.entries[e].rel)).collect();
                let in_theme = ids.iter().all(|&i| db.members(i).iter().any(|m| m.theme == t));
                let name = db.themes.themes.get(t as usize).map_or(String::new(), |x| x.name.clone());
                self.bt_check(!ids.is_empty() && in_theme && ids.len() == self.browser.filtered.len(), &format!("theme filter '{name}': {} models, all members", ids.len()));
                if let (true, Some(p)) = (fits, prof) {
                    let sc: Vec<f32> = ids.iter().map(|&i| db.fits(i, &p).score).collect();
                    let sorted = sc.windows(2).all(|w| w[0] >= w[1] - 1e-6);
                    self.bt_check(sorted, &format!("fits-this-map sort is descending (best {:.2}, last {:.2})", sc.first().copied().unwrap_or(0.0), sc.last().copied().unwrap_or(0.0)));
                }
                let mut by: HashMap<Role, usize> = HashMap::new();
                for &i in &ids {
                    if let Some(r) = db.roles[i].as_ref() {
                        *by.entry(r.role).or_default() += 1;
                    }
                }
                self.browser.style.role = by.into_iter().max_by_key(|x| x.1).map(|x| x.0);
                self.bt().wait = 8;
                self.bt().stage = 24;
            }
            24 => {
                let (Some(db), Some(idx)) = (db, self.browser.index.clone()) else { return };
                let r = self.browser.style.role;
                let ok = !self.browser.filtered.is_empty() && self.browser.filtered.iter().all(|&e| db.find(&idx.entries[e].rel).and_then(|i| db.roles[i].as_ref()).map(|g| g.role) == r);
                self.bt_check(ok, &format!("theme + role filter '{}': {} models", r.map_or("-", |r| r.name()), self.browser.filtered.len()));
                // what "Add results to brush" queues
                self.browser.brush_queue.extend(top_results(&idx, &self.browser.filtered));
                chips_window(self, ctx);
                self.bt().t_stage = Instant::now();
                self.bt().stage = 25;
            }
            25 => {
                // the window fades in: shoot once it is fully drawn
                chips_window(self, ctx);
                if self.bt().t_stage.elapsed() < Duration::from_millis(800) {
                    return;
                }
                self.bt_shot(ctx);
                self.bt().stage = 26;
            }
            26 => {
                chips_window(self, ctx);
                if let Ok(p) = self.shot_rx.try_recv() {
                    let (out, tag) = (self.bt().args.out.clone(), self.bt().args.tag.clone());
                    let path = out.join(format!("panel_{tag}_style.png"));
                    let ok = std::fs::write(&path, &p).is_ok();
                    self.bt_check(ok, &format!("panel + style filters screenshot {}", path.display()));
                    if let Some(idx) = self.browser.index.clone() {
                        let top = top_results(&idx, &self.browser.filtered);
                        let inn = top.iter().filter(|r| self.scatter.palette.iter().any(|p| p.model.eq_ignore_ascii_case(r))).count();
                        self.bt_check(!top.is_empty() && inn == top.len(), &format!("results added to the scatter brush: {inn} of {}", top.len()));
                    }
                    self.browser.style = StyleUi { db: self.browser.style.db.clone(), dir: self.browser.style.dir.clone(), ..Default::default() };
                    self.bt().stage = 99;
                }
            }
            _ => self.bt().stage = 99,
        }
    }
}
