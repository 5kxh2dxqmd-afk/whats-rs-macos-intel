//! Touchpad scrolling on Windows.
//!
//! Windows reports a precision touchpad's scrolling as wheel messages worth a
//! fraction of a notch, so it reaches the interface as wheel lines and goes
//! as far as a mouse wheel turned as much: too far for a finger's movement.

use egui::{Event, MouseWheelUnit, RawInput, Vec2};

/// How far a touchpad scrolls next to a wheel reporting the same lines.
pub const SCALE: f32 = 0.6;

/// A whole notch this soon after a fraction of one, in seconds, is still the
/// touchpad's: a fast swipe passes through whole numbers.
const GESTURE: f64 = 0.25;

/// Tells the touchpad's scrolling from the wheel's and slows it.
#[derive(Debug, Default)]
pub struct Touchpad {
    /// When a fraction of a notch last arrived.
    seen: Option<f64>,
}

impl Touchpad {
    /// Scales this frame's touchpad scrolling. Scrolling with Ctrl, which is
    /// also how a pinch arrives, zooms, and is left alone.
    pub fn apply(&mut self, input: &mut RawInput) {
        let now = input.time.unwrap_or(0.0);
        for event in &mut input.events {
            let Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            if *delta == Vec2::ZERO || modifiers.command || modifiers.ctrl {
                continue;
            }
            if part_of_a_notch(delta.x) || part_of_a_notch(delta.y) {
                self.seen = Some(now);
            }
            if self.seen.is_some_and(|at| (0.0..GESTURE).contains(&(now - at))) {
                *delta *= SCALE;
            }
        }
    }
}

fn part_of_a_notch(lines: f32) -> bool {
    (lines - lines.round()).abs() > 0.001
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scrolled(touchpad: &mut Touchpad, time: f64, lines: f32, modifiers: egui::Modifiers) -> f32 {
        let mut input = RawInput {
            time: Some(time),
            events: vec![Event::MouseWheel {
                unit: MouseWheelUnit::Line,
                delta: egui::vec2(0.0, lines),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers,
            }],
            ..Default::default()
        };
        touchpad.apply(&mut input);
        match input.events[0] {
            Event::MouseWheel { delta, .. } => delta.y,
            _ => unreachable!(),
        }
    }

    #[test]
    fn a_touchpad_is_slowed_and_a_wheel_is_not() {
        let mut touchpad = Touchpad::default();
        let plain = egui::Modifiers::NONE;
        assert_eq!(scrolled(&mut touchpad, 1.0, 1.0, plain), 1.0, "a notch");
        assert_eq!(scrolled(&mut touchpad, 1.1, 0.25, plain), 0.25 * SCALE);
        assert_eq!(
            scrolled(&mut touchpad, 1.2, 2.0, plain),
            2.0 * SCALE,
            "a whole number within the swipe"
        );
        assert_eq!(scrolled(&mut touchpad, 3.0, -3.0, plain), -3.0, "the wheel again");
        assert_eq!(
            scrolled(&mut touchpad, 4.0, 0.25, egui::Modifiers::CTRL),
            0.25,
            "a pinch keeps its zoom"
        );
    }
}
