//! `OVERHEAD_PERF=1`: once a second, print the app's timing to stderr for
//! stress tests (`scripts/perf/run.sh`):
//!
//! `[perf] t=1764158400.0 frames=33 build_avg_ms=9.60 build_max_ms=27.0 gap_max_ms=47.4
//!  layouts=11 layout_avg_ms=24.3 save_ms=0.4 meta_ms=0.1 paths_ms=0.2`
//!
//! - `t`: wall-clock seconds (Unix time) at the end of the second, so the
//!   harness picks a phase's lines by time (lines with no frames count);
//! - frames drawn, average and slowest time building one
//!   (`CanvasView::render`, which includes layout), and the slowest gap
//!   between frames (what the user feels as a hitch);
//! - `layouts`: relayouts and their average time;
//! - `save_ms`, `meta_ms`, `paths_ms`: UI-thread time spent snapshotting
//!   the board for a save, finding metadata-model work, and building
//!   connector paths (summed over the second).
//!
//! A reporter thread prints every second, frames or not.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Whether perf reporting is on (`OVERHEAD_PERF`).
pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var_os("OVERHEAD_PERF").is_some();
        if on {
            start_reporter();
        }
        on
    })
}

/// What one counter accumulates.
#[derive(Clone, Copy)]
pub enum Work {
    Save,
    Meta,
    Paths,
}

#[derive(Default)]
struct Second {
    frames: u32,
    total: Duration,
    worst: Duration,
    worst_gap: Duration,
    layouts: u32,
    layout_total: Duration,
    save: Duration,
    meta: Duration,
    paths: Duration,
}

struct Stats {
    last_frame: Option<Instant>,
    now: Second,
}

fn stats() -> &'static Mutex<Stats> {
    static STATS: OnceLock<Mutex<Stats>> = OnceLock::new();
    STATS.get_or_init(|| {
        Mutex::new(Stats {
            last_frame: None,
            now: Second::default(),
        })
    })
}

fn start_reporter() {
    let _ = stats();
    std::thread::Builder::new()
        .name("overhead-perf".into())
        .spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let s = std::mem::take(&mut stats().lock().unwrap().now);
                let t = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default();
                let ms = |d: Duration| d.as_secs_f64() * 1000.;
                eprintln!(
                    "[perf] t={:.1} frames={} build_avg_ms={:.2} build_max_ms={:.2} gap_max_ms={:.1} layouts={} layout_avg_ms={:.2} save_ms={:.2} meta_ms={:.2} paths_ms={:.2}",
                    t.as_secs_f64(),
                    s.frames,
                    if s.frames > 0 { ms(s.total) / s.frames as f64 } else { 0. },
                    ms(s.worst),
                    ms(s.worst_gap),
                    s.layouts,
                    if s.layouts > 0 { ms(s.layout_total) / s.layouts as f64 } else { 0. },
                    ms(s.save),
                    ms(s.meta),
                    ms(s.paths),
                );
            }
        })
        .ok();
}

/// Record one relayout's duration.
pub fn layout_took(took: Duration) {
    if !enabled() {
        return;
    }
    let mut st = stats().lock().unwrap();
    st.now.layouts += 1;
    st.now.layout_total += took;
}

/// Record UI-thread time spent on `work`.
pub fn record(work: Work, took: Duration) {
    if !enabled() {
        return;
    }
    let mut st = stats().lock().unwrap();
    match work {
        Work::Save => st.now.save += took,
        Work::Meta => st.now.meta += took,
        Work::Paths => st.now.paths += took,
    }
}

/// Times a block of UI-thread `work` (reports when dropped).
pub struct Timed(Option<(Work, Instant)>);

impl Timed {
    pub fn start(work: Work) -> Self {
        Self(enabled().then(|| (work, Instant::now())))
    }
}

impl Drop for Timed {
    fn drop(&mut self) {
        if let Some((work, start)) = self.0 {
            record(work, start.elapsed());
        }
    }
}

/// Times one canvas frame build; reports when dropped.
pub struct FrameTimer(Option<Instant>);

impl FrameTimer {
    pub fn start() -> Self {
        Self(enabled().then(Instant::now))
    }
}

impl Drop for FrameTimer {
    fn drop(&mut self) {
        let Some(start) = self.0 else { return };
        let took = start.elapsed();
        let mut st = stats().lock().unwrap();
        if let Some(last) = st.last_frame {
            st.now.worst_gap = st.now.worst_gap.max(start - last);
        }
        st.last_frame = Some(start);
        st.now.frames += 1;
        st.now.total += took;
        st.now.worst = st.now.worst.max(took);
    }
}
