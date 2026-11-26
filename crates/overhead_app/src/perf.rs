//! `OVERHEAD_PERF=1`: once a second, print the canvas's frame stats to
//! stderr for stress tests: frames drawn, average and slowest time spent
//! building a frame (`CanvasView::render`, which includes layout), and the
//! slowest gap between frames (what the user feels as a hitch).

use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("OVERHEAD_PERF").is_some())
}

#[derive(Default)]
struct Window {
    since: Option<Instant>,
    frames: u32,
    layouts: u32,
    layout_total: Duration,
    total: Duration,
    worst: Duration,
    last_frame: Option<Instant>,
    worst_gap: Duration,
}

thread_local! {
    static STATS: RefCell<Window> = RefCell::new(Window::default());
}

/// Record one relayout's duration (reported with the frame stats).
pub fn layout_took(took: Duration) {
    if !enabled() {
        return;
    }
    STATS.with_borrow_mut(|w| {
        w.layouts += 1;
        w.layout_total += took;
    });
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
        let now = Instant::now();
        let took = now - start;
        STATS.with_borrow_mut(|w| {
            let since = *w.since.get_or_insert(start);
            if let Some(last) = w.last_frame {
                w.worst_gap = w.worst_gap.max(start - last);
            }
            w.last_frame = Some(start);
            w.frames += 1;
            w.total += took;
            w.worst = w.worst.max(took);
            if now - since >= Duration::from_secs(1) {
                eprintln!(
                    "[perf] frames={} build_avg_ms={:.2} build_max_ms={:.2} gap_max_ms={:.1} layouts={} layout_avg_ms={:.2}",
                    w.frames,
                    w.total.as_secs_f64() * 1000. / w.frames as f64,
                    w.worst.as_secs_f64() * 1000.,
                    w.worst_gap.as_secs_f64() * 1000.,
                    w.layouts,
                    if w.layouts > 0 { w.layout_total.as_secs_f64() * 1000. / w.layouts as f64 } else { 0. },
                );
                *w = Window {
                    last_frame: w.last_frame,
                    ..Window::default()
                };
            }
        });
    }
}
