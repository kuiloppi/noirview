//! Double clicks on the shown image, by the system's own time limit.
//!
//! egui's count goes by a fixed 0.3 s (Windows allows 0.5 s unless changed)
//! and calls a double click soon after another click a triple one.
use eframe::egui::{self, Pos2};

/// How far apart the two clicks can be, in points.
const NEAR: f32 = 8.;
/// A click is known of when the next frame is drawn: that much late, in s.
const DRAWING: f64 = 0.05;

#[derive(Default)]
pub struct DoubleClick {
    /// When the button went down: Windows measures from there to there.
    pressed: Option<f64>,
    last: Option<(f64, Pos2)>,
}

impl DoubleClick {
    /// Call every frame the image is shown; true when a double click ended.
    pub fn update(&mut self, ctx: &egui::Context, response: &egui::Response) -> bool {
        let clicked = response.clicked();
        let (now, at, presses) = ctx.input(|i| {
            let pressed = |e: &&egui::Event| {
                matches!(
                    e,
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        ..
                    }
                )
            };
            let presses = i.events.iter().filter(pressed).count();
            (i.time, i.pointer.interact_pos(), presses)
        });
        if presses > 0 {
            self.pressed = Some(now);
        }
        let (true, Some(at)) = (clicked, at) else {
            return false;
        };
        let time = self.pressed.unwrap_or(now);
        // Both can have come during one slow frame.
        self.click(time, at, limit()) || (presses > 1 && self.click(time, at, limit()))
    }
    fn click(&mut self, now: f64, at: Pos2, limit: f64) -> bool {
        let double = (self.last).is_some_and(|(then, there)| {
            now - then <= limit + DRAWING && there.distance(at) <= NEAR
        });
        // The next one begins a new pair.
        self.last = (!double).then_some((now, at));
        double
    }
}

/// The longest time between the two clicks, in seconds.
#[cfg(windows)]
fn limit() -> f64 {
    // SAFETY: takes nothing and only reads a system setting.
    let ms = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    f64::from(ms.clamp(200, 5000)) / 1000.
}
#[cfg(not(windows))]
fn limit() -> f64 {
    0.4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_second_click_in_time_and_place_is_a_double_click() {
        let mut d = DoubleClick::default();
        let at = Pos2::new(100., 100.);
        let mut click = |time, at| d.click(time, at, 0.5);
        // Two double clicks right after each other.
        assert!(!click(0., at));
        assert!(click(0.15, at));
        assert!(!click(0.35, at));
        assert!(click(0.5, at));
        // A single click, and a double click a moment later.
        assert!(!click(10., at));
        assert!(!click(10.6, at));
        assert!(click(11.1, at));
        // Elsewhere, or too late.
        assert!(!click(20., at));
        assert!(!click(20.1, at + egui::vec2(30., 0.)));
        assert!(!click(20.7, at + egui::vec2(30., 0.)));
    }
}
