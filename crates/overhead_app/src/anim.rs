//! Spring-based animation for canvas items.
//!
//! Every animated property is a critically damped spring: it moves toward its
//! target without overshoot, and retargeting mid-flight keeps velocity, so a
//! card that is both growing (streaming text) and moving (re-layout) never
//! jumps. Items are tracked by a stable key; new keys fade/scale in and keys
//! that disappear fade out before being dropped.

use std::collections::HashMap;
use std::hash::Hash;

use crate::layout::Rect;

const POSITION_EPSILON: f32 = 0.25;
const VELOCITY_EPSILON: f32 = 0.5;

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
}

impl Spring {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
            target: value,
        }
    }

    pub fn snap(&mut self, value: f32) {
        *self = Self::new(value);
    }

    /// Advance by `dt` seconds. `omega` is the spring's angular frequency;
    /// `None` means animations are off and the value jumps to the target.
    pub fn step(&mut self, dt: f32, omega: Option<f32>) {
        let Some(omega) = omega else {
            self.snap(self.target);
            return;
        };
        // Closed-form critically damped step: stable for any dt.
        let x = self.value - self.target;
        let decay = (-omega * dt).exp();
        let temp = (self.velocity + omega * x) * dt;
        self.velocity = (self.velocity - omega * temp) * decay;
        self.value = self.target + (x + temp) * decay;
        if self.is_settled() {
            self.snap(self.target);
        }
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < POSITION_EPSILON
            && self.velocity.abs() < VELOCITY_EPSILON
    }
}

/// Converts a "settle in roughly this many seconds" duration into a spring
/// frequency. `0` disables animation.
pub fn omega_for(settle_seconds: f32) -> Option<f32> {
    (settle_seconds > 0.0).then(|| 6.0 / settle_seconds)
}

#[derive(Clone, Copy, Debug)]
pub struct AnimatedRect {
    x: Spring,
    y: Spring,
    w: Spring,
    h: Spring,
}

impl AnimatedRect {
    pub fn new(r: Rect) -> Self {
        Self {
            x: Spring::new(r.x),
            y: Spring::new(r.y),
            w: Spring::new(r.w),
            h: Spring::new(r.h),
        }
    }

    pub fn set_target(&mut self, r: Rect) {
        self.x.target = r.x;
        self.y.target = r.y;
        self.w.target = r.w;
        self.h.target = r.h;
    }

    pub fn step(&mut self, dt: f32, omega: Option<f32>) {
        for s in [&mut self.x, &mut self.y, &mut self.w, &mut self.h] {
            s.step(dt, omega);
        }
    }

    pub fn value(&self) -> Rect {
        Rect::new(self.x.value, self.y.value, self.w.value, self.h.value)
    }

    pub fn is_settled(&self) -> bool {
        [self.x, self.y, self.w, self.h]
            .iter()
            .all(Spring::is_settled)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Track {
    pub rect: AnimatedRect,
    /// 0..=100 so the spring epsilons stay meaningful.
    opacity: Spring,
    seen: bool,
}

impl Track {
    pub fn opacity(&self) -> f32 {
        (self.opacity.value / 100.0).clamp(0.0, 1.0)
    }

    pub fn is_exiting(&self) -> bool {
        self.opacity.target == 0.0
    }
}

/// What an item looks like this frame.
#[derive(Clone, Copy, Debug)]
pub struct Animated {
    pub rect: Rect,
    pub opacity: f32,
}

/// A set of animated items keyed by `K`.
pub struct Tracks<K> {
    items: HashMap<K, Track>,
    /// Between `begin` and `end`. Placing after `end` would mark the item as
    /// leaving and then revive it every frame, so it never settles (the
    /// canvas then renders forever).
    open: bool,
}

impl<K> Default for Tracks<K> {
    fn default() -> Self {
        Self {
            items: HashMap::new(),
            open: true,
        }
    }
}

impl<K: Hash + Eq + Clone> Tracks<K> {
    /// Call before `place`-ing this frame's items.
    pub fn begin(&mut self) {
        self.open = true;
        for t in self.items.values_mut() {
            t.seen = false;
        }
    }

    /// Declare that `key` should be at `target` this frame and get where it
    /// currently is. New keys grow in from a slightly smaller rect at 0
    /// opacity.
    pub fn place(&mut self, key: &K, target: Rect) -> Animated {
        debug_assert!(
            self.open,
            "Tracks::place after end(): place every item before end()"
        );
        let track = self.items.entry(key.clone()).or_insert_with(|| Track {
            rect: AnimatedRect::new(shrink(target, 0.94)),
            opacity: Spring::new(0.0),
            seen: true,
        });
        track.seen = true;
        track.rect.set_target(target);
        track.opacity.target = 100.0;
        Animated {
            rect: track.rect.value(),
            opacity: track.opacity(),
        }
    }

    /// Call after placing. Items not placed this frame start fading out;
    /// returns the keys that are fading out (still drawable as ghosts).
    pub fn end(&mut self) -> Vec<(K, Animated)> {
        self.open = false;
        let mut exiting = Vec::new();
        for (key, t) in &mut self.items {
            if !t.seen {
                t.opacity.target = 0.0;
                exiting.push((
                    key.clone(),
                    Animated {
                        rect: t.rect.value(),
                        opacity: t.opacity(),
                    },
                ));
            }
        }
        exiting
    }

    /// Advance every track. Returns true while anything is still moving.
    pub fn step(&mut self, dt: f32, omega: Option<f32>) -> bool {
        let mut active = false;
        self.items.retain(|_, t| {
            t.rect.step(dt, omega);
            t.opacity.step(dt, omega);
            if t.is_exiting() && t.opacity.value <= 0.5 {
                return false;
            }
            active |= !t.rect.is_settled() || !t.opacity.is_settled();
            true
        });
        active
    }

    /// True if any item is away from its target.
    pub fn is_animating(&self) -> bool {
        self.items
            .values()
            .any(|t| !t.rect.is_settled() || !t.opacity.is_settled())
    }

    #[cfg(test)]
    pub fn get(&self, key: &K) -> Option<&Track> {
        self.items.get(key)
    }

    pub fn contains(&self, key: &K) -> bool {
        self.items.contains_key(key)
    }
}

fn shrink(r: Rect, scale: f32) -> Rect {
    let w = r.w * scale;
    let h = r.h * scale;
    Rect::new(r.x + (r.w - w) / 2.0, r.y + (r.h - h) / 2.0, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_settles_on_target_without_overshoot() {
        let mut s = Spring::new(0.0);
        s.target = 100.0;
        let omega = omega_for(0.3);
        let mut max = 0.0f32;
        for _ in 0..120 {
            s.step(1.0 / 60.0, omega);
            max = max.max(s.value);
        }
        assert_eq!(s.value, 100.0);
        assert!(max <= 100.0 + POSITION_EPSILON);
    }

    #[test]
    fn disabled_animation_snaps() {
        let mut s = Spring::new(0.0);
        s.target = 42.0;
        s.step(1.0 / 60.0, None);
        assert_eq!(s.value, 42.0);
    }

    #[test]
    fn unplaced_items_fade_out_and_are_dropped() {
        let mut tracks = Tracks::<u32>::default();
        tracks.begin();
        tracks.place(&1, Rect::new(0.0, 0.0, 10.0, 10.0));
        tracks.end();
        for _ in 0..60 {
            tracks.step(1.0 / 60.0, omega_for(0.2));
        }
        assert!((tracks.get(&1).unwrap().opacity() - 1.0).abs() < 1e-3);

        tracks.begin();
        assert_eq!(tracks.end().len(), 1);
        for _ in 0..120 {
            tracks.step(1.0 / 60.0, omega_for(0.2));
        }
        assert!(!tracks.contains(&1));
    }

    #[test]
    #[should_panic(expected = "place after end")]
    fn placing_after_end_is_caught() {
        let mut tracks: Tracks<u8> = Tracks::default();
        tracks.begin();
        tracks.end();
        tracks.place(&1, Rect::new(0.0, 0.0, 1.0, 1.0));
    }

    #[test]
    fn placed_items_settle() {
        let mut tracks: Tracks<u8> = Tracks::default();
        for _ in 0..600 {
            tracks.step(1.0 / 60.0, Some(20.0));
            tracks.begin();
            tracks.place(&1, Rect::new(10.0, 10.0, 50.0, 50.0));
            tracks.end();
        }
        assert!(!tracks.is_animating());
    }
}
