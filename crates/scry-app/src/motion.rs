//! Motion (spec 4.9): panes and tabs move to their new places rather than jumping. The model
//! changes at once; drawing catches up over a short, eased-out interval.

use std::time::{Duration, Instant};

use crate::editor_groups::{Axis, Rect};
use crate::settings::Settings;

/// How long panes take to settle.
pub const PANE: Duration = Duration::from_millis(180);
/// How long tabs take to settle.
pub const TAB: Duration = Duration::from_millis(160);

/// One movement: when it started and how long it lasts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Motion {
    start: Instant,
    duration: Duration,
}

impl Motion {
    pub fn new(duration: Duration) -> Self {
        Self { start: Instant::now(), duration }
    }

    /// How far along it is, eased out (fast, then settling), 0–1.
    pub fn progress(&self) -> f32 {
        ease_out(self.linear())
    }

    fn linear(&self) -> f32 {
        if self.duration.is_zero() {
            return 1.0;
        }
        (self.start.elapsed().as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0)
    }

    pub fn done(&self) -> bool {
        self.linear() >= 1.0
    }
}

/// Cubic ease-out.
pub fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

pub fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    Rect { x: lerp(a.x, b.x, t), y: lerp(a.y, b.y, t), w: lerp(a.w, b.w, t), h: lerp(a.h, b.h, t) }
}

/// A rectangle squeezed to nothing along `axis`: at its leading edge (left or top), or its
/// middle. A new pane grows from its leading edge; a closed one shrinks to its middle.
pub fn collapsed(rect: Rect, axis: Axis, at_middle: bool) -> Rect {
    match axis {
        Axis::Row => Rect { x: if at_middle { rect.x + rect.w / 2.0 } else { rect.x }, w: 0.0, ..rect },
        Axis::Column => Rect { y: if at_middle { rect.y + rect.h / 2.0 } else { rect.y }, h: 0.0, ..rect },
    }
}

/// Whether to animate: `animations` in config.toml, and not Reduce Motion (spec 4.9), which
/// [`sync_reduce_motion`] keeps in GPUI's flag.
pub fn enabled(cx: &gpui::App) -> bool {
    cx.try_global::<Settings>().is_none_or(|s| s.config.animations) && !cx.reduce_motion()
}

/// Reads macOS' Reduce Motion into GPUI's flag (at startup and on a config reload).
pub fn sync_reduce_motion(cx: &mut gpui::App) {
    cx.set_reduce_motion(reduce_motion());
}

#[cfg(target_os = "macos")]
fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

#[cfg(not(target_os = "macos"))]
fn reduce_motion() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eases_out_and_clamps() {
        assert_eq!((ease_out(0.0), ease_out(1.0), ease_out(2.0)), (0.0, 1.0, 1.0));
        assert!(ease_out(0.5) > 0.5, "fast first, then settling");
        assert!(Motion::new(Duration::ZERO).done());
        let running = Motion::new(Duration::from_secs(60));
        assert!(!running.done() && running.progress() < 0.01);
    }

    #[test]
    fn rects_interpolate_and_collapse() {
        let (a, b) = (Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 }, Rect { x: 0.5, y: 0.0, w: 0.5, h: 1.0 });
        assert_eq!(lerp_rect(a, b, 0.5), Rect { x: 0.25, y: 0.0, w: 0.75, h: 1.0 });
        assert_eq!(collapsed(b, Axis::Row, false), Rect { x: 0.5, y: 0.0, w: 0.0, h: 1.0 }, "grows from its left edge");
        assert_eq!(collapsed(b, Axis::Row, true), Rect { x: 0.75, y: 0.0, w: 0.0, h: 1.0 }, "shrinks to its middle");
        assert_eq!(collapsed(a, Axis::Column, false).h, 0.0);
    }
}
