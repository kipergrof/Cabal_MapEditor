//! Tools > Auto-fill blocked cells: parameter dialog, background preview and the 2D overlay (yellow = would block,
//! blue = would unblock).
use crate::app::App;
use cabal_map::edit::Rect;
use cabal_map::mcl::{Mcl, A_DIM};
use cabal_map_tools::autofill::{apply, preview, Mode, ModelStore, Params, Preview, Scope};
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use std::sync::mpsc::{channel, Receiver};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    Map,
    Rect,
    Selected,
}

type JobResult = (ModelStore, Result<Preview, String>);

pub struct AutofillState {
    pub open: bool,
    params: Params,
    include: String,
    exclude: String,
    replace: bool,
    scope: ScopeKind,
    rect: [i32; 4],
    store: Option<ModelStore>,
    job: Option<Receiver<JobResult>>,
    dirty: bool,
    preview: Option<Preview>,
    error: Option<String>,
    overlay: Option<TextureHandle>,
    kinds: Vec<u8>,
    /// Document version the running/last preview belongs to.
    ver: u64,
}

impl Default for AutofillState {
    fn default() -> AutofillState {
        AutofillState {
            open: false,
            params: Params::default(),
            include: String::new(),
            exclude: Params::default().exclude.join(", "),
            replace: false,
            scope: ScopeKind::Map,
            rect: [0, 0, 255, 255],
            store: Some(ModelStore::new(None)),
            job: None,
            dirty: true,
            preview: None,
            error: None,
            overlay: None,
            kinds: Vec::new(),
            ver: 0,
        }
    }
}

impl AutofillState {
    /// The overlay is drawn while the dialog is open.
    pub fn overlay(&self) -> Option<&TextureHandle> {
        if self.open { self.overlay.as_ref() } else { None }
    }

    /// Per-cell preview classes for the 3D overlay (empty when the dialog is closed).
    pub fn kinds(&self) -> &Vec<u8> {
        static NONE: Vec<u8> = Vec::new();
        if self.open { &self.kinds } else { &NONE }
    }

    fn patterns(s: &str) -> Vec<String> {
        s.split([',', ';', '\n']).map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect()
    }
}

fn overlay_image(p: &Preview) -> ColorImage {
    let mut px = vec![Color32::TRANSPARENT; A_DIM * A_DIM];
    for &c in &p.would_block {
        let (x, z) = (c as usize / A_DIM, c as usize % A_DIM);
        px[z * A_DIM + x] = Color32::from_rgba_unmultiplied(255, 230, 0, 170);
    }
    for &c in &p.would_unblock {
        let (x, z) = (c as usize / A_DIM, c as usize % A_DIM);
        px[z * A_DIM + x] = Color32::from_rgba_unmultiplied(60, 140, 255, 170);
    }
    ColorImage::new([A_DIM, A_DIM], px)
}

impl App {
    pub fn autofill_menu(&mut self, ui: &mut egui::Ui) {
        if ui.add_enabled(self.doc.is_some(), egui::Button::new("Auto-fill blocked cells...")).on_hover_text("propose blocked cells from the placed models' geometry").clicked() {
            ui.close();
            self.autofill.open = true;
            self.autofill.dirty = true;
        }
    }

    fn autofill_scope(&self) -> Result<Scope, String> {
        let a = &self.autofill;
        Ok(match a.scope {
            ScopeKind::Map => Scope::Map,
            ScopeKind::Rect => {
                let r = Rect::new(a.rect[0].min(a.rect[2]), a.rect[1].min(a.rect[3]), a.rect[0].max(a.rect[2]), a.rect[1].max(a.rect[3]));
                r.check().map_err(|e| e.0)?;
                Scope::Rect(r)
            }
            ScopeKind::Selected => Scope::Entities(vec![self.selected.ok_or("no entity selected")?]),
        })
    }

    fn autofill_start(&mut self, mcl: Mcl, data_dir: Option<std::path::PathBuf>, ctx: &egui::Context) {
        let scope = match self.autofill_scope() {
            Ok(s) => s,
            Err(e) => {
                self.autofill.error = Some(e);
                self.autofill.preview = None;
                self.autofill.kinds.clear();
                self.autofill.overlay = None;
                self.autofill.dirty = false;
                return;
            }
        };
        let a = &mut self.autofill;
        a.error = None;
        a.dirty = false;
        let mut params = a.params.clone();
        params.include = AutofillState::patterns(&a.include);
        params.exclude = AutofillState::patterns(&a.exclude);
        let mode = if a.replace { Mode::Replace } else { Mode::AddOnly };
        let mut store = a.store.take().unwrap_or_else(|| ModelStore::new(None));
        store.set_data_dir(data_dir);
        let (tx, rx) = channel();
        a.job = Some(rx);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = preview(&mcl, &mut store, &params, &scope, mode).map_err(|e| e.0);
            let _ = tx.send((store, r));
            ctx.request_repaint();
        });
    }

    fn autofill_apply(&mut self) {
        if let (Some(d), Some(p)) = (self.doc.as_mut(), self.autofill.preview.clone()) {
            match apply(d.ed_mut(), &p) {
                Ok(r) => {
                    d.changed = true;
                    self.autofill.dirty = true;
                    self.say(r.summary, false);
                }
                Err(e) => self.say(e.0, true),
            }
        }
    }

    /// Self-test: opens the dialog on a rect around `cell`.
    pub fn autofill_selftest_open(&mut self, cell: (i32, i32)) {
        let a = &mut self.autofill;
        a.open = true;
        a.scope = ScopeKind::Rect;
        a.rect = [(cell.0 - 12).max(0), (cell.1 - 12).max(0), (cell.0 + 12).min(255), (cell.1 + 12).min(255)];
        a.dirty = true;
        a.preview = None;
    }

    /// Self-test: (job finished, error, would-block count).
    pub fn autofill_selftest_state(&self) -> (bool, Option<String>, usize) {
        let a = &self.autofill;
        (a.job.is_none() && !a.dirty && (a.preview.is_some() || a.error.is_some()), a.error.clone(), a.preview.as_ref().map_or(0, |p| p.would_block.len()))
    }

    /// Self-test: presses Apply, then closes the dialog.
    pub fn autofill_selftest_apply(&mut self) {
        self.autofill_apply();
        self.autofill.open = false;
    }

    pub fn autofill_ui(&mut self, ctx: &egui::Context) {
        if !self.autofill.open {
            return;
        }
        let Some(doc) = self.doc.as_ref() else {
            self.autofill.open = false;
            return;
        };
        let doc_ver = doc.ver;
        if self.autofill.ver != doc_ver {
            self.autofill.ver = doc_ver;
            self.autofill.dirty = true;
        }
        // collect a finished preview
        if let Some(rx) = &self.autofill.job {
            if let Ok((store, r)) = rx.try_recv() {
                let a = &mut self.autofill;
                a.store = Some(store);
                a.job = None;
                match r {
                    Ok(p) => {
                        a.kinds = vec![0u8; A_DIM * A_DIM];
                        for &c in &p.would_block {
                            a.kinds[c as usize] = 1;
                        }
                        for &c in &p.would_unblock {
                            a.kinds[c as usize] = 2;
                        }
                        let img = overlay_image(&p);
                        match &mut a.overlay {
                            Some(t) => t.set(img, TextureOptions::NEAREST),
                            None => a.overlay = Some(ctx.load_texture("autofill_overlay", img, TextureOptions::NEAREST)),
                        }
                        a.preview = Some(p);
                    }
                    Err(e) => {
                        a.error = Some(e);
                        a.preview = None;
                        a.kinds.clear();
                    }
                }
            } else {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
        }
        if self.autofill.dirty && self.autofill.job.is_none() {
            let (mcl, dd) = {
                let d = self.doc.as_ref().unwrap();
                (d.mcl().clone(), d.ed().data_dir.clone())
            };
            self.autofill_start(mcl, dd, ctx);
        }

        let (mut open, mut do_apply, mut cancel) = (true, false, false);
        let busy = self.autofill.job.is_some();
        let has_sel = self.selected.is_some();
        let a = &mut self.autofill;
        let mut changed = false;
        egui::Window::new("Auto-fill blocked cells").open(&mut open).collapsible(false).default_width(380.0).show(ctx, |ui| {
            ui.label("Blocks cells that solid model geometry occupies inside a height band above the terrain. The preview is drawn on the 2D map tab: yellow = would block, blue = would unblock.");
            ui.horizontal(|ui| {
                ui.label("Band above ground (units)");
                changed |= ui.add(egui::DragValue::new(&mut a.params.band_lo).range(-200.0..=2000.0).speed(5.0)).changed();
                ui.label("to");
                changed |= ui.add(egui::DragValue::new(&mut a.params.band_hi).range(-100.0..=4000.0).speed(5.0)).changed();
            });
            ui.horizontal(|ui| {
                ui.label("Min cell coverage");
                changed |= ui.add(egui::Slider::new(&mut a.params.min_cover, 0.02..=1.0).fixed_decimals(2)).changed();
            });
            ui.horizontal(|ui| {
                ui.label("Fill enclosed pockets up to (cells)");
                changed |= ui.add(egui::DragValue::new(&mut a.params.fill_max).range(0..=500)).changed();
            });
            changed |= ui.checkbox(&mut a.params.skip_blend, "Skip alpha-blended models").on_hover_text("off by default: trees and rocks are often flagged blended but have solid trunks").changed();
            changed |= ui.checkbox(&mut a.params.skip_additive, "Skip additive models (light cones, glows)").changed();
            changed |= ui.checkbox(&mut a.params.skip_alpha_test, "Skip alpha-tested (cut-out) models").changed();
            ui.horizontal(|ui| {
                ui.label("Include models");
                changed |= ui.add(egui::TextEdit::singleline(&mut a.include).hint_text("substring or * pattern, comma separated").desired_width(220.0)).changed();
            });
            ui.horizontal(|ui| {
                ui.label("Exclude models");
                changed |= ui.add(egui::TextEdit::singleline(&mut a.exclude).hint_text("e.g. grass, *\\fx\\*").desired_width(220.0)).changed();
            });
            ui.separator();
            ui.horizontal(|ui| {
                changed |= ui.radio_value(&mut a.scope, ScopeKind::Map, "Whole map").changed();
                changed |= ui.radio_value(&mut a.scope, ScopeKind::Rect, "Cell rect").changed();
                ui.add_enabled_ui(has_sel, |ui| changed |= ui.radio_value(&mut a.scope, ScopeKind::Selected, "Selected entity").changed());
            });
            if a.scope == ScopeKind::Rect {
                ui.horizontal(|ui| {
                    for (i, l) in ["x0", "z0", "x1", "z1"].iter().enumerate() {
                        ui.label(*l);
                        changed |= ui.add(egui::DragValue::new(&mut a.rect[i]).range(0..=255)).changed();
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.label("Mode");
                changed |= ui.radio_value(&mut a.replace, false, "Add only").on_hover_text("never unblocks").changed();
                changed |= ui.radio_value(&mut a.replace, true, "Replace within scope").on_hover_text("also clears blocked cells that have no geometry").changed();
            });
            ui.separator();
            if let Some(e) = &a.error {
                ui.colored_label(Color32::from_rgb(255, 120, 120), e);
            } else if let Some(p) = &a.preview {
                ui.label(format!("Would block {} cells ({} already blocked), would unblock {}.", p.would_block.len(), p.already_blocked, p.would_unblock.len()));
                ui.label(egui::RichText::new(format!("{} entities used, region {} cells", p.entities_used, p.region_cells)).weak().small());
                for (why, ex, n) in p.skipped.iter().take(3) {
                    ui.label(egui::RichText::new(format!("skipped {n}: {why} (e.g. {ex})")).weak().small());
                }
            }
            if busy {
                ui.label("computing preview...");
            }
            ui.horizontal(|ui| {
                let can = !busy && !a.dirty && a.error.is_none() && a.preview.as_ref().is_some_and(|p| !p.would_block.is_empty() || !p.would_unblock.is_empty());
                if ui.add_enabled(can, egui::Button::new("Apply")).clicked() {
                    do_apply = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
        if changed {
            self.autofill.dirty = true;
        }
        if do_apply {
            self.autofill_apply();
        }
        if cancel || !open {
            self.autofill.open = false;
        }
    }
}
