//! Tools > Bake shadows...: dialog, background bake with progress/cancel, preview overlay and the one-step commit.
//! The bake itself is `cabal_map_tools::bake` (same code as the `map_bake_shadows` tool and `cabal-map bake`).
use crate::app::App;
use cabal_map::edit::Rect as CRect;
use cabal_map::Mcl;
use cabal_map_bake::apply::{Applied, Mode, Prepared};
use cabal_map_bake::{Control, TEXEL};
use cabal_map_tools::bake::{self, Request, ScopeSpec, UnlitSource};
use eframe::egui::{self, Color32, ColorImage, TextureHandle, TextureOptions};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Instant;

type BakeResult = Result<(Option<Prepared>, String), String>;

pub struct Dlg {
    pub req: Request,
    pub scope_kind: u8,
    pub rect_text: String,
    pub sun_from_map: bool,
    pub unlit_path: String,
    pub overlay_kind: u8,
}

pub struct Running {
    rx: Receiver<BakeResult>,
    ctl: Arc<Control>,
    t0: Instant,
    commit: bool,
    ver: u64,
}

/// Finished bake waiting to be applied (valid while the document is unchanged).
pub struct Ready {
    pub prep: Prepared,
    pub ver: u64,
    pub note: String,
    light_tex: TextureHandle,
    delta_tex: Option<TextureHandle>,
}

#[derive(Default)]
pub struct BakeUi {
    pub dlg: Option<Dlg>,
    pub running: Option<Running>,
    pub ready: Option<Ready>,
    pub msg: Option<(bool, String)>,
}

fn light_image(p: &Prepared) -> ColorImage {
    let (w, h) = (p.rect.w(), p.rect.h());
    let px: Vec<Color32> = p.new.v.iter().map(|v| Color32::from_gray(*v as u8)).collect();
    ColorImage::new([w, h], px)
}

fn delta_image(p: &Prepared) -> Option<ColorImage> {
    let old = p.old.as_ref()?;
    let (w, h) = (p.rect.w(), p.rect.h());
    let px: Vec<Color32> = p
        .new
        .v
        .iter()
        .zip(old.v.iter())
        .map(|(n, o)| {
            let d = n - o;
            let a = (d.abs() * 6.0).min(200.0) as u8;
            if d.abs() < 1.0 {
                Color32::TRANSPARENT
            } else if d < 0.0 {
                Color32::from_rgba_unmultiplied(230, 40, 40, a)
            } else {
                Color32::from_rgba_unmultiplied(60, 120, 255, a)
            }
        })
        .collect();
    Some(ColorImage::new([w, h], px))
}

fn num(ui: &mut egui::Ui, label: &str, v: &mut f32, range: std::ops::RangeInclusive<f32>, hint: &str) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.add(egui::Slider::new(v, range)).on_hover_text(hint);
    });
}

impl App {
    pub fn bake_dialog_open(&mut self) {
        let Some(doc) = self.doc.as_ref() else { return };
        let req = Request::for_map(doc.mcl());
        let sel = self.selected.is_some();
        self.bake.dlg = Some(Dlg { req, scope_kind: if sel { 3 } else { 0 }, rect_text: "0,0,255,255".into(), sun_from_map: true, unlit_path: String::new(), overlay_kind: 1 });
    }

    fn bake_request(&self) -> Result<Request, String> {
        let d = self.bake.dlg.as_ref().ok_or("no dialog")?;
        let mut r = d.req.clone();
        if d.sun_from_map {
            if let Some(m) = self.doc.as_ref() {
                if let Some(s) = cabal_map_bake::BakeParams::sun_from_mcl(m.mcl()) {
                    r.params.sun = s;
                }
            }
        }
        if r.params.sun[1] >= -0.01 {
            return Err("the sun direction must point downwards (y < 0)".into());
        }
        r.scope = match d.scope_kind {
            0 => ScopeSpec::Changes,
            1 => ScopeSpec::Whole,
            2 => ScopeSpec::Cells(CRect::parse(d.rect_text.trim()).map_err(|e| e.0)?),
            _ => ScopeSpec::Entities(vec![self.selected.ok_or("select an entity first")?]),
        };
        if r.mode == Mode::Full {
            let p = d.unlit_path.trim();
            if p.is_empty() {
                return Err("full bake needs an unlit colour source (.map or 2048x2048 .png)".into());
            }
            r.unlit = Some(if p.to_lowercase().ends_with(".png") { UnlitSource::Png(p.into()) } else { UnlitSource::MapFile(p.into()) });
        }
        Ok(r)
    }

    pub fn bake_start(&mut self, ctx: &egui::Context, commit: bool) {
        if self.bake.running.is_some() {
            return;
        }
        let req = match self.bake_request() {
            Ok(r) => r,
            Err(e) => {
                self.bake.msg = Some((false, e));
                return;
            }
        };
        let Some(doc) = self.doc.as_mut() else { return };
        let ver = doc.ver;
        let sess = doc.sess.sessions.get_mut(&doc.id).unwrap();
        sess.bake.prune(sess.ed.undo_depth().0);
        let (orig, cur): (Mcl, Mcl) = (sess.ed.original().clone(), sess.ed.mcl.clone());
        let hist: Vec<(usize, Applied)> = sess.bake.records.clone();
        let data = sess.ed.data_dir.clone().or_else(|| self.cfg.data_dir.clone());
        let ctl = Arc::new(Control::default());
        let (tx, rx) = channel();
        let (c2, ctx2) = (ctl.clone(), ctx.clone());
        std::thread::spawn(move || {
            let r = bake::prepare(&req, &orig, &cur, &hist, data.as_deref(), &c2);
            let _ = tx.send(r);
            ctx2.request_repaint();
        });
        self.bake.msg = None;
        self.bake.ready = None;
        self.bake.running = Some(Running { rx, ctl, t0: Instant::now(), commit, ver });
    }

    pub fn bake_commit(&mut self, ctx: &egui::Context) {
        let Some(ready) = self.bake.ready.take() else { return };
        let Some(doc) = self.doc.as_mut() else { return };
        if doc.ver != ready.ver {
            self.bake.msg = Some((false, "the map changed since the preview: compute it again".into()));
            return;
        }
        let sess = doc.sess.sessions.get_mut(&doc.id).unwrap();
        match ready.prep.commit(&mut sess.ed, &mut sess.bake) {
            Ok((r, _)) => {
                doc.changed = true;
                doc.modified = true;
                doc.refresh(ctx);
                self.bake.msg = Some((true, r.summary));
            }
            Err(e) => self.bake.msg = Some((false, e.0)),
        }
    }

    fn bake_poll(&mut self, ctx: &egui::Context) {
        let Some(run) = &self.bake.running else { return };
        let Ok(res) = run.rx.try_recv() else {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        };
        let (commit, ver, cancelled) = (run.commit, run.ver, run.ctl.cancel.load(Ordering::Relaxed));
        self.bake.running = None;
        match res {
            Ok((Some(prep), note)) => {
                let light_tex = ctx.load_texture("bake_light", light_image(&prep), TextureOptions::NEAREST);
                let delta_tex = delta_image(&prep).map(|i| ctx.load_texture("bake_delta", i, TextureOptions::NEAREST));
                self.bake.ready = Some(Ready { prep, ver, note, light_tex, delta_tex });
                if commit {
                    self.bake_commit(ctx);
                }
            }
            Ok((None, _)) => {
                self.bake.msg = Some((cancelled, if cancelled { "cancelled".into() } else { "nothing to bake: no change in scope (pick another scope)".into() }));
            }
            Err(e) => self.bake.msg = Some((false, e)),
        }
    }

    /// Draws the preview layer over the 2D map (called by the canvas).
    pub fn bake_overlay_draw(&self, painter: &egui::Painter) {
        let (Some(r), Some(d)) = (&self.bake.ready, &self.bake.dlg) else { return };
        let tex = match d.overlay_kind {
            1 => Some(&r.light_tex),
            2 => r.delta_tex.as_ref(),
            _ => None,
        };
        let Some(t) = tex else { return };
        let cell = TEXEL / 100.0;
        let rect = egui::Rect::from_min_max(self.to_screen(r.prep.rect.x0 as f32 * cell, r.prep.rect.z0 as f32 * cell), self.to_screen(r.prep.rect.x1 as f32 * cell, r.prep.rect.z1 as f32 * cell));
        let tint = if d.overlay_kind == 1 { Color32::from_white_alpha(150) } else { Color32::WHITE };
        painter.image(t.id(), rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), tint);
    }

    pub fn bake_ui(&mut self, ctx: &egui::Context) {
        self.bake_poll(ctx);
        if let Some(r) = &self.bake.ready {
            if self.doc.as_ref().map_or(true, |d| d.ver != r.ver) {
                self.bake.ready = None;
            }
        }
        if let Some(run) = &self.bake.running {
            let (f, secs) = (run.ctl.fraction(), run.t0.elapsed().as_secs_f32());
            let ctl = run.ctl.clone();
            egui::Window::new("Baking shadows").collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
                ui.add(egui::ProgressBar::new(f).text(format!("{:.0}%  ({secs:.1} s)", f * 100.0)));
                if ui.button("Cancel").clicked() {
                    ctl.cancel.store(true, Ordering::Relaxed);
                }
            });
        }
        let (mut preview, mut apply_now, mut apply_ready, mut close) = (false, false, false, false);
        let has_ready = self.bake.ready.is_some();
        let has_sel = self.selected.is_some();
        let busy = self.bake.running.is_some();
        let ready_info = self.bake.ready.as_ref().map(|r| (r.prep.rect, r.prep.instance_count, r.prep.tri_count, r.prep.seconds, r.note.clone()));
        let msg = self.bake.msg.clone();
        let mut open = self.bake.dlg.is_some();
        if let Some(d) = self.bake.dlg.as_mut() {
            egui::Window::new("Bake shadows").open(&mut open).collapsible(false).default_width(430.0).show(ctx, |ui| {
                ui.label("Re-lights the colour maps after objects or terrain moved. Original maps carry slope shading and terrain shadows but no object shadows: a first bake adds the shadows of everything in scope.");
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Mode");
                    ui.selectable_value(&mut d.req.mode, Mode::Relight, "Relight delta").on_hover_text("current colour x new light / old light (old light = map as loaded or as last baked)");
                    ui.selectable_value(&mut d.req.mode, Mode::Full, "Full bake").on_hover_text("unlit colour x new light; needs an unlit colour source");
                });
                if d.req.mode == Mode::Full {
                    ui.horizontal(|ui| {
                        ui.label("Unlit colour");
                        ui.add(egui::TextEdit::singleline(&mut d.unlit_path).desired_width(260.0).hint_text(".map or 2048x2048 .png"));
                        if ui.button("...").clicked() {
                            if let Some(p) = rfd::FileDialog::new().add_filter("map or png", &["map", "png"]).pick_file() {
                                d.unlit_path = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                } else {
                    ui.checkbox(&mut d.req.before_objects, "Loaded colour maps already contain object shadows").on_hover_text("off for original maps; baking again after a save of this tool's output is tracked automatically within a session");
                }
                ui.horizontal(|ui| {
                    ui.label("Scope");
                    ui.selectable_value(&mut d.scope_kind, 0, "Changes").on_hover_text("where models or terrain differ from the before-state, plus the shadow length");
                    ui.selectable_value(&mut d.scope_kind, 1, "Whole map");
                    ui.selectable_value(&mut d.scope_kind, 2, "Rect");
                    ui.add_enabled_ui(has_sel, |ui| ui.selectable_value(&mut d.scope_kind, 3, "Selected entity"));
                });
                if d.scope_kind == 2 {
                    ui.horizontal(|ui| {
                        ui.label("Cells x0,z0,x1,z1");
                        ui.text_edit_singleline(&mut d.rect_text);
                    });
                }
                ui.separator();
                ui.checkbox(&mut d.sun_from_map, "Sun direction from the map");
                ui.add_enabled_ui(!d.sun_from_map, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Light travels");
                        for k in 0..3 {
                            ui.add(egui::DragValue::new(&mut d.req.params.sun[k]).speed(0.01).range(-1.0..=1.0));
                        }
                    });
                });
                let s = d.req.params.sun;
                let hz = (s[0] * s[0] + s[2] * s[2]).sqrt();
                ui.label(format!("elevation {:.0} deg, shadows fall towards {:+.2}, {:+.2} (x, z)", (-s[1]).atan2(hz).to_degrees(), s[0] / hz.max(1e-6), s[2] / hz.max(1e-6)));
                num(ui, "Ambient", &mut d.req.params.ambient, 0.0..=1.0, "material ambient (not stored in the .mcl; originals 0.13-0.36)");
                num(ui, "Diffuse", &mut d.req.params.diffuse, 0.0..=1.0, "material diffuse (originals 0.70-0.81)");
                num(ui, "Darkness", &mut d.req.params.darkness, 0.0..=1.0, "1 = a shadow removes all direct light");
                num(ui, "Softness (px)", &mut d.req.params.softness, 0.0..=8.0, "blur of the shadow mask in colour-map texels (12.5 units)");
                ui.horizontal(|ui| {
                    ui.label("Sun samples");
                    let mut n = d.req.params.samples as i32;
                    ui.add(egui::DragValue::new(&mut n).range(1..=64));
                    d.req.params.samples = n as u32;
                    ui.label("disk radius (deg)");
                    ui.add(egui::DragValue::new(&mut d.req.params.sun_radius_deg).speed(0.05).range(0.0..=5.0));
                });
                num(ui, "Foliage opacity", &mut d.req.params.foliage_opacity, 0.0..=1.0, "light blocked by alpha-tested leaves");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut d.req.params.terrain_shadows, "Terrain shadows");
                    ui.checkbox(&mut d.req.params.object_shadows, "Object shadows");
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Overlay on the 2D map");
                    ui.selectable_value(&mut d.overlay_kind, 0, "off");
                    ui.selectable_value(&mut d.overlay_kind, 1, "light");
                    ui.selectable_value(&mut d.overlay_kind, 2, "change");
                });
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, egui::Button::new("Preview")).clicked() {
                        preview = true;
                    }
                    if ui.add_enabled(!busy && has_ready, egui::Button::new("Apply preview")).on_hover_text("writes the previewed result as one undo step").clicked() {
                        apply_ready = true;
                    }
                    if ui.add_enabled(!busy, egui::Button::new("Bake now")).clicked() {
                        apply_now = true;
                    }
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                });
                if let Some((r, n, t, secs, note)) = &ready_info {
                    ui.label(format!("preview: cells {}..{} x {}..{}, {n} models, {t} triangles, {secs:.1} s", r.x0 / 8, (r.x1 + 7) / 8 - 1, r.z0 / 8, (r.z1 + 7) / 8 - 1));
                    if !note.is_empty() {
                        ui.colored_label(Color32::YELLOW, note);
                    }
                    if let Some(r) = &self.bake.ready {
                        let tex = if d.overlay_kind == 2 { r.delta_tex.as_ref().unwrap_or(&r.light_tex) } else { &r.light_tex };
                        let w = 400.0;
                        let aspect = r.prep.rect.h() as f32 / r.prep.rect.w().max(1) as f32;
                        ui.add(egui::Image::new((tex.id(), egui::vec2(w, (w * aspect).min(400.0)))));
                    }
                }
                if let Some((ok, m)) = &msg {
                    ui.colored_label(if *ok { Color32::LIGHT_GREEN } else { Color32::LIGHT_RED }, m);
                }
            });
        }
        if !open || close {
            self.bake.dlg = None;
            self.bake.ready = None;
        }
        if preview {
            self.bake_start(ctx, false);
        }
        if apply_now {
            self.bake_start(ctx, true);
        }
        if apply_ready {
            self.bake_commit(ctx);
        }
    }
}
