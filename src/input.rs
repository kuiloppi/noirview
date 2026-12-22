use std::time::{Duration, Instant};
#[derive(Default)]
pub struct Dwell {
    entered: Option<Instant>,
    fired: bool,
}
impl Dwell {
    pub fn update(&mut self, inside: bool, delay: Duration, now: Instant) -> bool {
        if !inside {
            self.entered = None;
            self.fired = false;
            return false;
        }
        let start = *self.entered.get_or_insert(now);
        if !self.fired && now.saturating_duration_since(start) >= delay {
            self.fired = true;
            true
        } else {
            false
        }
    }
    pub fn pending(&self) -> bool {
        self.entered.is_some() && !self.fired
    }
    pub fn timer(&self, delay: Duration, now: Instant) -> Option<Duration> {
        self.entered
            .filter(|_| !self.fired)
            .map(|start| delay.saturating_sub(now.saturating_duration_since(start)))
    }
    pub fn progress(&self, delay: Duration, now: Instant) -> f32 {
        self.entered
            .map(|t| {
                (now.saturating_duration_since(t).as_secs_f32() / delay.as_secs_f32().max(0.001))
                    .clamp(0., 1.)
            })
            .unwrap_or(0.)
    }
}
/// Converts raw wheel distance into ordered navigation steps without a time gate.
/// Consecutive steps are stored as runs so a coalesced burst does not allocate
/// one queue entry per notch. Only a bounded batch is applied per UI frame.
#[derive(Default)]
pub struct WheelNavigation {
    up_next: bool,
    /// Sideways scrolling (a tilted wheel, a touchpad, Shift+wheel) steps
    /// too when set: true when scrolling right is next.
    sideways: Option<bool>,
    /// Shift+wheel is the ordinary wheel, not sideways scrolling.
    shift_plain: bool,
    remainder: f64,
    remainder_x: f64,
    unit: Option<eframe::egui::MouseWheelUnit>,
    pending: std::collections::VecDeque<(bool, u64)>,
}
impl WheelNavigation {
    pub fn set_up_next(&mut self, up_next: bool) {
        if self.up_next != up_next {
            self.reset();
            self.up_next = up_next;
        }
    }
    pub fn set_sideways(&mut self, right_next: Option<bool>) {
        if self.sideways != right_next {
            self.reset();
            self.sideways = right_next;
        }
    }
    pub fn set_shift_plain(&mut self, plain: bool) {
        if self.shift_plain != plain {
            self.reset();
            self.shift_plain = plain;
        }
    }
    pub fn reset(&mut self) {
        self.remainder = 0.;
        self.remainder_x = 0.;
        self.unit = None;
        self.pending.clear();
    }
    fn queue(&mut self, next: bool, count: u64) {
        if let Some((_, queued)) = self
            .pending
            .back_mut()
            .filter(|(direction, _)| *direction == next)
        {
            *queued = queued.saturating_add(count);
        } else {
            self.pending.push_back((next, count));
        }
    }
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }
    pub fn steps(
        &mut self,
        events: &[eframe::egui::Event],
        active: bool,
        points_per_line: f32,
    ) -> Vec<bool> {
        use eframe::egui::{Event, MouseWheelUnit};
        if !active {
            self.reset();
            return Vec::new();
        }
        for event in events {
            match event {
                Event::WindowFocused(false) => self.reset(),
                Event::MouseWheel {
                    unit,
                    delta,
                    modifiers,
                } => {
                    // egui treats Shift+wheel as horizontal scrolling.
                    let sideways = (modifiers.shift && !self.shift_plain)
                        || (delta.x.is_finite() && delta.x.abs() > delta.y.abs());
                    if sideways {
                        if let Some(right_next) = self.sideways {
                            // Positive x moves the content right: scrolling left.
                            let raw = if delta.x != 0. { delta.x } else { delta.y };
                            if raw.is_finite() && raw != 0. {
                                let distance = match unit {
                                    MouseWheelUnit::Point => {
                                        f64::from(raw) / f64::from(points_per_line.max(1.))
                                    }
                                    MouseWheelUnit::Line | MouseWheelUnit::Page => f64::from(raw),
                                };
                                if self.remainder_x != 0.
                                    && self.remainder_x.signum() != distance.signum()
                                {
                                    self.remainder_x = 0.;
                                }
                                self.remainder_x += distance;
                                let whole = self.remainder_x.trunc();
                                self.remainder_x -= whole;
                                let count = whole.abs() as u64;
                                if count > 0 {
                                    let next = (whole < 0.) == right_next;
                                    self.queue(next, count);
                                }
                            }
                        }
                        continue;
                    }
                    if !delta.y.is_finite() || delta.y == 0. {
                        continue;
                    }
                    let distance = match unit {
                        MouseWheelUnit::Point => {
                            f64::from(delta.y) / f64::from(points_per_line.max(1.))
                        }
                        MouseWheelUnit::Line | MouseWheelUnit::Page => f64::from(delta.y),
                    };
                    if self.unit != Some(*unit)
                        || (self.remainder != 0. && self.remainder.signum() != distance.signum())
                    {
                        self.remainder = 0.;
                    }
                    self.unit = Some(*unit);
                    self.remainder += distance;
                    let whole = self.remainder.trunc();
                    self.remainder -= whole;
                    let count = whole.abs() as u64;
                    if count > 0 {
                        let next = (whole > 0.) == self.up_next;
                        self.queue(next, count);
                    }
                }
                _ => {}
            }
        }
        if self.pending.is_empty() {
            return Vec::new();
        }
        let mut steps = Vec::with_capacity(32);
        while steps.len() < 32 {
            let Some((next, count)) = self.pending.front_mut() else {
                break;
            };
            steps.push(*next);
            *count -= 1;
            if *count == 0 {
                self.pending.pop_front();
            }
        }
        steps
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_activation_per_entry() {
        let mut d = Dwell::default();
        let t = Instant::now();
        let delay = Duration::from_millis(100);
        assert!(!d.update(true, delay, t));
        assert!(d.update(true, delay, t + delay));
        assert!(!d.update(true, delay, t + delay * 10));
        assert!(!d.update(false, delay, t + delay * 11));
        assert!(!d.update(true, delay, t + delay * 12));
        assert!(d.update(true, delay, t + delay * 13));
    }
    #[test]
    fn dwell_schedules_first_frame_at_zero_progress_and_stops_after_firing_or_leaving() {
        let mut dwell = Dwell::default();
        let now = Instant::now();
        let delay = Duration::from_millis(100);
        assert_eq!(dwell.timer(delay, now), None);
        assert!(!dwell.update(true, delay, now));
        assert_eq!(dwell.progress(delay, now), 0.);
        assert!(dwell.pending());
        assert_eq!(dwell.timer(delay, now), Some(delay));
        assert_eq!(
            dwell.timer(delay, now + Duration::from_millis(25)),
            Some(Duration::from_millis(75))
        );
        assert!(dwell.update(true, delay, now + delay));
        assert!(!dwell.pending());
        assert_eq!(dwell.timer(delay, now + delay), None);
        dwell.update(false, delay, now + delay);
        assert_eq!(dwell.timer(delay, now + delay), None);
    }
    fn wheel(unit: eframe::egui::MouseWheelUnit, y: f32) -> eframe::egui::Event {
        eframe::egui::Event::MouseWheel {
            unit,
            delta: eframe::egui::vec2(0., y),
            modifiers: eframe::egui::Modifiers::NONE,
        }
    }
    #[test]
    fn rapid_discrete_notches_are_never_dropped_by_a_timer() {
        use eframe::egui::MouseWheelUnit::Line;
        let mut input = WheelNavigation::default();
        for _ in 0..20 {
            assert_eq!(input.steps(&[wheel(Line, -1.)], true, 40.), vec![true]);
        }
    }
    #[test]
    fn coalesced_events_preserve_every_step_and_direction_in_order() {
        use eframe::egui::MouseWheelUnit::Line;
        let mut input = WheelNavigation::default();
        assert_eq!(
            input.steps(
                &[wheel(Line, -3.), wheel(Line, 2.), wheel(Line, -1.)],
                true,
                40.
            ),
            vec![true, true, true, false, false, true]
        );
    }
    #[test]
    fn fractional_wheel_and_touchpad_distance_accumulate_across_frames() {
        use eframe::egui::MouseWheelUnit::{Line, Point};
        let mut input = WheelNavigation::default();
        for _ in 0..7 {
            assert!(input.steps(&[wheel(Line, -0.125)], true, 40.).is_empty());
        }
        assert_eq!(input.steps(&[wheel(Line, -0.125)], true, 40.), vec![true]);
        for _ in 0..3 {
            assert!(input.steps(&[wheel(Point, 10.)], true, 40.).is_empty());
        }
        assert_eq!(input.steps(&[wheel(Point, 10.)], true, 40.), vec![false]);
    }
    #[test]
    fn reversing_direction_or_changing_unit_does_not_inherit_partial_motion() {
        use eframe::egui::MouseWheelUnit::{Line, Point};
        let mut input = WheelNavigation::default();
        assert!(input.steps(&[wheel(Line, 0.75)], true, 40.).is_empty());
        assert_eq!(input.steps(&[wheel(Line, -1.)], true, 40.), vec![true]);
        assert!(input.steps(&[wheel(Point, 30.)], true, 40.).is_empty());
        assert!(input.steps(&[wheel(Line, 0.5)], true, 40.).is_empty());
        assert_eq!(input.steps(&[wheel(Line, 0.5)], true, 40.), vec![false]);
    }
    #[test]
    fn oversized_burst_is_drained_in_bounded_frames_without_losing_steps() {
        use eframe::egui::MouseWheelUnit::Line;
        let mut input = WheelNavigation::default();
        let mut result = input.steps(&[wheel(Line, -80.), wheel(Line, 2.)], true, 40.);
        assert_eq!(result.len(), 32);
        assert!(input.has_pending());
        while input.has_pending() {
            let batch = input.steps(&[], true, 40.);
            assert!(batch.len() <= 32);
            result.extend(batch);
        }
        assert_eq!(&result[..80], vec![true; 80]);
        assert_eq!(&result[80..], &[false, false]);
    }
    #[test]
    fn blocked_controls_and_focus_loss_clear_queued_and_partial_motion() {
        use eframe::egui::{Event, MouseWheelUnit::Line};
        let mut input = WheelNavigation::default();
        input.steps(&[wheel(Line, -80.)], true, 40.);
        assert!(input.steps(&[], false, 40.).is_empty());
        assert!(!input.has_pending());
        assert!(input.steps(&[], true, 40.).is_empty());
        input.steps(&[wheel(Line, 0.5)], true, 40.);
        assert!(input
            .steps(&[Event::WindowFocused(false), wheel(Line, 0.5)], true, 40.)
            .is_empty());
        assert_eq!(input.steps(&[wheel(Line, 0.5)], true, 40.), vec![false]);
    }
    #[test]
    fn sideways_scrolling_steps_when_chosen_right_or_left_for_next() {
        use eframe::egui::{Event, Modifiers, MouseWheelUnit::Line};
        let sideways = |x: f32| Event::MouseWheel {
            unit: Line,
            delta: eframe::egui::vec2(x, 0.),
            modifiers: Modifiers::NONE,
        };
        let shifted = |y: f32| Event::MouseWheel {
            unit: Line,
            delta: eframe::egui::vec2(0., y),
            modifiers: Modifiers::SHIFT,
        };
        let mut input = WheelNavigation::default();
        // Off: nothing.
        assert!(input.steps(&[sideways(-1.)], true, 1.).is_empty());
        // Right is next: scrolling right (content moves left, x < 0).
        input.set_sideways(Some(true));
        assert_eq!(
            input.steps(&[sideways(-1.), sideways(1.)], true, 1.),
            [true, false]
        );
        assert_eq!(input.steps(&[shifted(-2.)], true, 1.), [true, true]);
        // Inverted: left is next.
        input.set_sideways(Some(false));
        assert_eq!(input.steps(&[sideways(-1.)], true, 1.), [false]);
        // Up and down keep their own direction.
        input.set_up_next(true);
        assert_eq!(input.steps(&[wheel(Line, 1.)], true, 1.), [true]);
    }
    #[test]
    fn shift_and_wheel_browse_like_the_ordinary_wheel_when_so_chosen() {
        use eframe::egui::{Event, Modifiers, MouseWheelUnit};
        let turned = |unit, x: f32, y: f32, modifiers| Event::MouseWheel {
            unit,
            delta: eframe::egui::vec2(x, y),
            modifiers,
        };
        let line = MouseWheelUnit::Line;
        for up_next in [false, true] {
            let mut input = WheelNavigation::default();
            input.set_up_next(up_next);
            input.set_shift_plain(true);
            input.set_sideways(Some(true));
            // Shift changes nothing: the chosen direction holds.
            assert_eq!(
                input.steps(
                    &[
                        turned(line, 0., 1., Modifiers::SHIFT),
                        turned(line, 0., -1., Modifiers::SHIFT),
                        turned(line, 0., -1., Modifiers::NONE),
                    ],
                    true,
                    40.
                ),
                [up_next, !up_next, !up_next]
            );
            // Tilted right: the next image, whichever way up and down go.
            assert_eq!(
                input.steps(
                    &[
                        turned(line, -1., 0., Modifiers::NONE),
                        turned(line, 1., 0., Modifiers::NONE),
                    ],
                    true,
                    40.
                ),
                [true, false]
            );
            // A touchpad: a line's worth of distance is one step.
            let point = MouseWheelUnit::Point;
            assert!(input
                .steps(&[turned(point, -30., 4., Modifiers::NONE)], true, 40.)
                .is_empty());
            assert_eq!(
                input.steps(&[turned(point, -14., 2., Modifiers::NONE)], true, 40.),
                [true]
            );
        }
    }
    #[test]
    fn horizontal_and_nonfinite_events_do_not_navigate() {
        use eframe::egui::{Event, Modifiers, MouseWheelUnit::Line};
        let mut input = WheelNavigation::default();
        let horizontal = Event::MouseWheel {
            unit: Line,
            delta: eframe::egui::vec2(1., 0.),
            modifiers: Modifiers::NONE,
        };
        let shifted = Event::MouseWheel {
            unit: Line,
            delta: eframe::egui::vec2(0., 1.),
            modifiers: Modifiers::SHIFT,
        };
        assert!(input
            .steps(
                &[
                    horizontal,
                    shifted,
                    wheel(Line, f32::NAN),
                    wheel(Line, f32::INFINITY)
                ],
                true,
                40.
            )
            .is_empty());
    }
    #[test]
    fn configured_scroll_up_advances_and_direction_changes_drop_old_queued_and_fractional_input() {
        use eframe::egui::MouseWheelUnit::{Line, Point};
        let mut input = WheelNavigation::default();
        input.set_up_next(true);
        assert_eq!(
            input.steps(&[wheel(Line, 3.), wheel(Line, -2.)], true, 40.),
            vec![true, true, true, false, false]
        );
        assert!(input.steps(&[wheel(Point, 20.)], true, 40.).is_empty());
        input.set_up_next(false);
        assert!(input.steps(&[wheel(Point, 20.)], true, 40.).is_empty());
        assert_eq!(input.steps(&[wheel(Point, 20.)], true, 40.), vec![false]);
        input.set_up_next(true);
        assert_eq!(input.steps(&[wheel(Line, 80.)], true, 40.), vec![true; 32]);
        assert!(input.has_pending());
        input.set_up_next(false);
        assert!(!input.has_pending());
        assert!(input.steps(&[], true, 40.).is_empty());
        assert_eq!(input.steps(&[wheel(Line, -1.)], true, 40.), vec![true]);
    }
}
