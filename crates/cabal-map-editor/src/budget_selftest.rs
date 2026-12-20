//! Self-test steps 960..: the visible models need more GPU memory than the budget (whole-map view).
use crate::app::App;
use std::cell::RefCell;
use std::time::Instant;

#[derive(Default)]
struct State {
    need: usize,
    boxes: usize,
    evicted: usize,
    old_budget: u32,
    flicker: usize,
}

thread_local!(static ST: RefCell<State> = RefCell::new(State::default()));

const MB: usize = 1024 * 1024;
/// Lower end of the "GPU MB" slider, which clamps the setting every frame.
const MIN_MB: usize = 64;

impl App {
    fn budget_phase(&mut self, step: u32) {
        let st = self.st();
        st.phase_frames = 0;
        st.quiet = 0;
        st.phase_t = Instant::now();
        st.step = step;
    }

    pub(crate) fn budget_selftest(&mut self) {
        let stats = self.r3d.as_ref().map(|r| (r.stats.gpu_bytes, r.stats.drawn_box, r.stats.evicted_total, r.busy)).unwrap_or_default();
        match self.st().step {
            960 => {
                ST.with(|s| *s.borrow_mut() = State { old_budget: self.rsettings.gpu_budget_mb, ..Default::default() });
                self.rsettings.gpu_budget_mb = 4096;
                self.cam.init = false; // default whole-map camera
                // start empty, so only what the view needs is loaded
                if let Some(r) = self.r3d.as_mut() {
                    r.reset_map();
                }
                self.budget_phase(963);
            }
            963 => {
                if !self.models_settled() {
                    return;
                }
                if stats.0 <= (MIN_MB + 1) * MB {
                    println!("selftest: info GPU budget steps skipped (visible models need only {} KB)", stats.0 / 1024);
                    self.budget_done();
                    return;
                }
                ST.with(|s| {
                    let mut s = s.borrow_mut();
                    s.need = stats.0;
                    s.boxes = stats.1;
                });
                self.rsettings.gpu_budget_mb = (stats.0 * 3 / 4 / MB).max(MIN_MB) as u32;
                self.budget_phase(964);
            }
            // a little over the budget: every visible model stays. far over: loading stops at the hard cap, no reload cycle
            964 | 966 => {
                self.st().phase_frames += 1;
                if self.st().phase_frames < 180 {
                    return;
                }
                ST.with(|s| {
                    let mut s = s.borrow_mut();
                    s.evicted = stats.2;
                    s.flicker = 0;
                });
                let next = self.st().step + 1;
                self.budget_phase(next);
            }
            965 | 967 => {
                self.st().phase_frames += 1;
                if stats.3 {
                    ST.with(|s| s.borrow_mut().flicker += 1);
                }
                if self.st().phase_frames < 120 {
                    return;
                }
                let (need, boxes, evicted, loading) = ST.with(|s| {
                    let s = s.borrow();
                    (s.need, s.boxes, stats.2 - s.evicted, s.flicker)
                });
                let mb = self.rsettings.gpu_budget_mb;
                let small = self.st().step == 965;
                let what = format!("GPU budget {mb} MB, visible models need {} MB: {evicted} evicted and {loading} loading frames in 120 frames, {} MB used, {} boxes (was {boxes})", need / MB, stats.0 / MB, stats.1);
                let full = self.r3d.as_ref().map_or(false, |r| r.stats.budget_full);
                let shown = if small { stats.1 == boxes && !full } else { stats.1 > boxes && full };
                self.st_check(evicted == 0 && loading == 0 && shown, &what);
                if small && need <= (2 * MIN_MB + 32) * MB {
                    println!("selftest: info GPU budget hard cap step skipped (visible models need only {} MB)", need / MB);
                    self.budget_done();
                } else if small {
                    // evict everything, then load again under a budget whose hard cap is below the need
                    self.rsettings.gpu_budget_mb = (need / 4 / MB).max(MIN_MB) as u32;
                    if let Some(r) = self.r3d.as_mut() {
                        r.reset_map();
                    }
                    self.budget_phase(966);
                } else {
                    self.budget_done();
                }
            }
            _ => self.budget_done(),
        }
    }

    fn budget_done(&mut self) {
        self.rsettings.gpu_budget_mb = ST.with(|s| s.borrow().old_budget).max(64);
        self.budget_phase(21);
    }
}
