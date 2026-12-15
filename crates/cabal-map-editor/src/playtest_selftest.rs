//! Self-test of "Test in game" (steps 950..): a run with placeholders and an exit code, the files it writes, and the
//! document staying unsaved. Also writes screenshots of the output panel and of the settings dialog.
use super::*;
use cabal_map_tools::playtest::Status;
use cabal_map_tools::settings::TestCommand;

#[cfg(windows)]
fn command(script: &str) -> TestCommand {
    TestCommand { program: "cmd.exe".into(), args: vec!["/c".into(), script.into()], ..Default::default() }
}
#[cfg(not(windows))]
fn command(script: &str) -> TestCommand {
    TestCommand { program: "sh".into(), args: vec!["-c".into(), script.into()], ..Default::default() }
}

impl App {
    fn st_shot(&mut self, ctx: &egui::Context) {
        let tx = self.shot_tx.clone();
        ctx.request_screenshot(move |img| {
            let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
            let _ = tx.send(png_bytes(img.resolution()[0], img.resolution()[1], &rgba).unwrap_or_default());
        });
    }

    pub(super) fn playtest_selftest(&mut self, ctx: &egui::Context) {
        let sep = if cfg!(windows) { " & " } else { "; " };
        match self.st().step {
            950 => {
                // an unsaved edit, then a run whose output echoes the placeholders and exits with 3
                let r = self.job(ctx, "map_set_blocked", json!({"rect": [3, 3, 4, 4], "blocked": false}));
                self.st_check(r.is_ok(), "playtest: edit before the run");
                let before = self.doc.as_ref().map(|d| (d.unsaved, d.modified, d.ed().undo_depth()));
                self.st().playtest_before = before;
                self.st().playtest_saved = self.last_saved.clone();
                self.st().playtest_auto = Some((self.auto.copies_written, self.auto.last));
                let script = format!("echo map={{map}} world={{world}} cell={{cell_x}},{{cell_z}}{sep}echo second line{sep}exit 3");
                self.settings.test_command = Some(command(&script));
                self.playtest_request();
                self.st().phase_frames = 0;
                self.st().step = 951;
            }
            951 => {
                self.st().phase_frames += 1;
                if self.playtest.confirm {
                    println!("selftest: playtest: map check has errors, running anyway");
                    self.playtest.confirm = false;
                    self.playtest_begin();
                }
                let running = self.playtest.run.as_ref().map_or(false, |r| r.running());
                let failed = self.playtest.error.is_some() && !self.playtest.waiting;
                let done = self.playtest.run.as_ref().map_or(false, |r| !r.running());
                if self.st().phase_frames > 1800 || failed || done {
                    let status = self.playtest.run.as_ref().map(|r| r.status());
                    let out = self.playtest.run.as_ref().map(|r| r.output().0.join("\n")).unwrap_or_default();
                    self.st_check(!failed && status == Some(Status::Exited(3)), &format!("playtest: command ran and exited with code 3 ({:?}, {:?}, running {running})", status, self.playtest.error));
                    let w = crate::doc::world_number(&self.doc.as_ref().unwrap().name);
                    self.st_check(out.contains("second line") && out.contains(&format!("world={}", w.map_or(String::new(), |w| w.to_string()))) && !out.contains('{'), &format!("playtest: placeholders replaced in the output ({:?})", out.lines().next().unwrap_or("")));
                    let dir = cabal_map_tools::playtest::playtest_dir(&self.cfg.workspace);
                    let mcl = w.map(|w| dir.join(format!("world_{w:02}.mcl")));
                    self.st_check(mcl.as_ref().map_or(false, |p| p.is_file()), "playtest: <workspace>/playtest/world_NN.mcl written");
                    let now = self.doc.as_ref().map(|d| (d.unsaved, d.modified, d.ed().undo_depth()));
                    let before = self.st().playtest_before;
                    self.st_check(now.map_or(false, |n| n.1 && Some((n.0, n.2)) == before.map(|b| (b.0, b.2))), &format!("playtest: the document stays unsaved ({before:?} -> {now:?})"));
                    let saved = self.st().playtest_saved.clone();
                    self.st_check(self.last_saved == saved, "playtest: the run is not a save (last saved path unchanged)");
                    let auto = self.st().playtest_auto;
                    self.st_check(auto == Some((self.auto.copies_written, self.auto.last)), "playtest: autosave state (copies written, last copy) untouched by the run");
                    self.st().phase_frames = 0;
                    self.st().step = 952;
                }
            }
            952 => {
                // output panel screenshot
                self.st().phase_frames += 1;
                self.playtest.open = true;
                match self.st().phase_frames {
                    20 => self.st_shot(ctx),
                    30 => {
                        let p = self.shot_rx.try_recv().unwrap_or_default();
                        let ok = !p.is_empty() && std::fs::write(self.st().out.join("selftest_playtest_output.png"), &p).is_ok();
                        self.st_check(ok, "playtest: output panel screenshot written");
                        // a placeholder without a value must fail before anything runs (needs a map without a base tmap)
                        self.settings.test_command = Some(command("echo {tmap}"));
                        let had_base = self.doc.as_ref().and_then(|d| crate::doc::world_number(&d.name)).and_then(|w| cabal_map_tools::playtest::base_tmap(&self.cfg, w)).is_some();
                        if had_base {
                            println!("selftest: playtest: base tmap exists, missing-value check skipped");
                        } else {
                            self.playtest.confirm = false;
                            self.playtest_begin();
                            self.st_check(self.playtest.run.is_none() && self.playtest.error.as_deref().map_or(false, |e| e.contains("{tmap} has no value")), &format!("playtest: missing {{tmap}} is an error before anything runs ({:?})", self.playtest.error));
                        }
                        self.playtest.open = false;
                        self.settings.test_command = Some(command("echo ok"));
                        self.settings_open(false);
                        self.st().phase_frames = 31;
                    }
                    50 => self.st_shot(ctx),
                    60 => {
                        let p = self.shot_rx.try_recv().unwrap_or_default();
                        let ok = !p.is_empty() && std::fs::write(self.st().out.join("selftest_playtest_settings.png"), &p).is_ok();
                        self.st_check(ok, "playtest: settings dialog screenshot written");
                        self.settings_dlg = None;
                        self.st().phase_frames = 0;
                        self.st().step = 953;
                    }
                    _ => {}
                }
            }
            953 => {
                // a run requested in the middle of a stroke waits for the stroke to end
                self.st().phase_frames += 1;
                let f = self.st().phase_frames;
                if f == 1 {
                    self.settings.test_command = Some(command("echo after stroke"));
                    self.playtest.run = None;
                    self.doc.as_mut().unwrap().ed_mut().begin_stroke();
                    self.playtest_request();
                } else if f == 60 {
                    self.st_check(self.playtest.run.is_none() && !self.playtest.confirm, "playtest: nothing starts while a stroke is in progress");
                    self.doc.as_mut().unwrap().ed_mut().end_stroke(false);
                } else if f > 60 {
                    if self.playtest.confirm {
                        self.playtest.confirm = false;
                        self.playtest_begin();
                    }
                    if self.playtest.run.is_some() || f > 1800 {
                        self.st_check(self.playtest.run.is_some(), "playtest: the run starts once the stroke has ended");
                        self.st().phase_frames = 0;
                        self.st().step = 954;
                    }
                }
            }
            954 => {
                // "Run anyway" dialog with a synthetic error, shot at the window size of the self-test
                self.st().phase_frames += 1;
                let f = self.st().phase_frames;
                match f {
                    1 => {
                        self.playtest.open = false;
                        self.problems.findings = vec![cabal_map::check::Finding { severity: cabal_map::check::Severity::Error, code: "selftest", message: "entity 12 has a non-finite position (synthetic finding for the screenshot)".into(), location: None }];
                        self.playtest.confirm = true;
                    }
                    15 => self.st_shot(ctx),
                    25 => {
                        let p = self.shot_rx.try_recv().unwrap_or_default();
                        let ok = !p.is_empty() && std::fs::write(self.st().out.join("selftest_playtest_runanyway.png"), &p).is_ok();
                        self.st_check(ok, "playtest: Run anyway dialog screenshot written");
                        self.playtest.confirm = false;
                        self.problems.findings.clear();
                        self.st().phase_frames = 0;
                        self.st().step = 24;
                    }
                    _ => {}
                }
            }
            _ => self.st().step = 24,
        }
    }
}
