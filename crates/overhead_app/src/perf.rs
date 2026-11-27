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
//! - `save_ms`, `meta_ms`, `paths_ms`, `poll_ms`: UI-thread time spent
//!   snapshotting the board for a save, finding metadata-model work,
//!   building connector paths, and draining agent output into the board
//!   (summed over the second); `poll_max_ms`, the longest single drain;
//! - `frame_avg_ms` / `frame_max_ms`: whole frames, from `render` to the end
//!   of painting (gpui's element layout, text shaping and paint included,
//!   which `build_*` leaves out);
//! - `anim_gap_max_ms`: the slowest gap after a frame that asked for the
//!   next one (dropped frames mid-animation).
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
    /// Draining agent output into the board (and the rest of that tick).
    Poll,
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
    poll: Duration,
    poll_max: Duration,
    /// Whole frames: from `render` starting to painting ending (gpui's
    /// layout, prepaint, paint and text shaping included).
    whole: Duration,
    whole_max: Duration,
    painted: u32,
    /// The slowest gap between frames while an animation wanted the next
    /// one (a dropped frame the user sees), unlike `worst_gap`, which also
    /// counts quiet stretches when nothing needed drawing.
    anim_gap: Duration,
}

struct Stats {
    last_frame: Option<Instant>,
    frame_start: Option<Instant>,
    /// The last frame asked for another (an animation is running).
    wanted: bool,
    now: Second,
}

fn stats() -> &'static Mutex<Stats> {
    static STATS: OnceLock<Mutex<Stats>> = OnceLock::new();
    STATS.get_or_init(|| {
        Mutex::new(Stats {
            last_frame: None,
            frame_start: None,
            wanted: false,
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
                    "[perf] t={:.1} frames={} build_avg_ms={:.2} build_max_ms={:.2} gap_max_ms={:.1} layouts={} layout_avg_ms={:.2} save_ms={:.2} meta_ms={:.2} paths_ms={:.2} poll_ms={:.2} poll_max_ms={:.2} frame_avg_ms={:.2} frame_max_ms={:.2} anim_gap_max_ms={:.1}",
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
                    ms(s.poll),
                    ms(s.poll_max),
                    if s.painted > 0 { ms(s.whole) / s.painted as f64 } else { 0. },
                    ms(s.whole_max),
                    ms(s.anim_gap),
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
        Work::Poll => {
            st.now.poll += took;
            st.now.poll_max = st.now.poll_max.max(took);
        }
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
        let now = enabled().then(Instant::now);
        if let Some(start) = now {
            let mut st = stats().lock().unwrap();
            st.frame_start = now;
            if std::mem::take(&mut st.wanted)
                && let Some(last) = st.last_frame
            {
                st.now.anim_gap = st.now.anim_gap.max(start - last);
            }
        }
        Self(now)
    }
}

/// This frame asked for the next one (an animation is running).
pub fn wants_next() {
    if enabled() {
        stats().lock().unwrap().wanted = true;
    }
}

/// The frame finished painting (called from the last element painted).
pub fn painted() {
    if !enabled() {
        return;
    }
    let mut st = stats().lock().unwrap();
    if let Some(start) = st.frame_start.take() {
        let took = start.elapsed();
        st.now.whole += took;
        st.now.whole_max = st.now.whole_max.max(took);
        st.now.painted += 1;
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
