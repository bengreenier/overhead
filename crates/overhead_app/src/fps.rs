//! The FPS meter (Settings → General → "FPS meter"): a small counter and a
//! line graph of the last few seconds, top right of the canvas.
//!
//! gpui draws on demand, so this counts frames the canvas actually renders:
//! 0 while nothing moves, up to the display's rate while panning, zooming,
//! animating or streaming.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, PathBuilder, Pixels, Render, Task, Window, canvas, div, point, prelude::*, px,
};

use crate::settings::Settings;
use crate::text::mono_font;
use crate::theme::Theme;

/// How often the meter takes a reading.
const SAMPLE_EVERY: Duration = Duration::from_millis(250);
/// Readings the graph shows (15 s).
const SAMPLES: usize = 60;
const WIDTH: f32 = 150.0;
const GRAPH_HEIGHT: f32 = 30.0;

/// When the canvas rendered, over the last second.
#[derive(Default)]
pub struct FrameLog {
    frames: VecDeque<Instant>,
}

impl FrameLog {
    pub fn record(&mut self, now: Instant) {
        self.frames.push_back(now);
        self.trim(now);
    }

    /// Frames in the second up to `now`.
    pub fn fps(&mut self, now: Instant) -> usize {
        self.trim(now);
        self.frames.len()
    }

    fn trim(&mut self, now: Instant) {
        while self
            .frames
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(1))
        {
            self.frames.pop_front();
        }
    }
}

pub type SharedFrameLog = Rc<RefCell<FrameLog>>;

/// The graph's top value: the next of 30/60/120/240 at or above the peak.
fn scale_max(samples: &VecDeque<f32>) -> f32 {
    let peak = samples.iter().copied().fold(0.0, f32::max);
    [30.0, 60.0, 120.0, 240.0]
        .into_iter()
        .find(|m| peak <= *m)
        .unwrap_or(peak)
}

/// Graph points (x, y from the top) for `samples`, newest at the right edge,
/// in a `w`×`h` box scaled to `max`.
fn graph_points(samples: &VecDeque<f32>, w: f32, h: f32, max: f32) -> Vec<(f32, f32)> {
    let step = w / (SAMPLES - 1) as f32;
    let start = SAMPLES.saturating_sub(samples.len());
    samples
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = (start + i) as f32 * step;
            let y = h - (v / max).clamp(0.0, 1.0) * h;
            (x, y)
        })
        .collect()
}

pub struct FpsMeter {
    log: SharedFrameLog,
    samples: VecDeque<f32>,
    _sampler: Task<()>,
}

impl FpsMeter {
    pub fn new(log: SharedFrameLog, cx: &mut Context<Self>) -> Self {
        let sampler = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(SAMPLE_EVERY).await;
                let alive = this.update(cx, |this, cx| {
                    // Idle (and draws nothing) while the setting is off.
                    if !cx.global::<Settings>().show_fps {
                        this.samples.clear();
                        return;
                    }
                    let fps = this.log.borrow_mut().fps(Instant::now());
                    if this.samples.len() == SAMPLES {
                        this.samples.pop_front();
                    }
                    this.samples.push_back(fps as f32);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        Self {
            log,
            samples: VecDeque::with_capacity(SAMPLES),
            _sampler: sampler,
        }
    }
}

impl Render for FpsMeter {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.global::<Theme>().clone();
        let current = self.samples.back().copied().unwrap_or(0.0);
        let max = scale_max(&self.samples);
        let points = graph_points(&self.samples, WIDTH, GRAPH_HEIGHT, max);
        let line = theme.accent;
        let guide = theme.border;
        div()
            .absolute()
            .top_2()
            .right_2()
            .w(px(WIDTH + 16.))
            .px_2()
            .py(px(6.))
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface.opacity(0.92))
            .font_family(mono_font())
            .text_size(px(11.))
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(
                        div()
                            .text_color(theme.text)
                            .child(format!("{current:.0} fps")),
                    )
                    .child(
                        div()
                            .text_color(theme.text_faint)
                            .child(format!("max {max:.0}")),
                    ),
            )
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds: Bounds<Pixels>, _, window, _| {
                        let at = |x: f32, y: f32| {
                            point(bounds.origin.x + px(x), bounds.origin.y + px(y))
                        };
                        // Baseline.
                        let mut base = PathBuilder::stroke(px(1.));
                        base.move_to(at(0., GRAPH_HEIGHT));
                        base.line_to(at(WIDTH, GRAPH_HEIGHT));
                        if let Ok(path) = base.build() {
                            window.paint_path(path, guide);
                        }
                        if points.len() < 2 {
                            return;
                        }
                        let mut graph = PathBuilder::stroke(px(1.5));
                        graph.move_to(at(points[0].0, points[0].1));
                        for (x, y) in &points[1..] {
                            graph.line_to(at(*x, *y));
                        }
                        if let Ok(path) = graph.build() {
                            window.paint_path(path, line);
                        }
                    },
                )
                .w(px(WIDTH))
                .h(px(GRAPH_HEIGHT)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_frames_in_the_last_second() {
        let t0 = Instant::now();
        let mut log = FrameLog::default();
        for i in 0..90 {
            log.record(t0 + Duration::from_millis(i * 10));
        }
        // 0–890 ms: all 90 within a second of 890 ms.
        assert_eq!(log.fps(t0 + Duration::from_millis(890)), 90);
        // At 1.5 s, frames from 0.5 s on remain (one exactly a second old
        // still counts).
        assert_eq!(log.fps(t0 + Duration::from_millis(1500)), 40);
        assert_eq!(log.fps(t0 + Duration::from_secs(5)), 0);
    }

    #[test]
    fn graph_scales_to_round_maxima_and_ends_at_the_right_edge() {
        let samples: VecDeque<f32> = [0.0, 60.0, 30.0].into();
        assert_eq!(scale_max(&samples), 60.0);
        assert_eq!(scale_max(&[100.0].into()), 120.0);
        assert_eq!(scale_max(&[500.0].into()), 500.0);
        let points = graph_points(&samples, 59.0, 30.0, 60.0);
        // Three samples fill the last three slots (step 1.0).
        assert_eq!(points, vec![(57.0, 30.0), (58.0, 0.0), (59.0, 15.0)]);
    }
}
