//! The fullscreen pointer: hidden while it rests (shown again by a
//! purposeful move), and optionally drawn as a dot or a ring.

use eframe::egui::{self, Color32, Pos2};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Hides the pointer once it has rested, until it moves on purpose: far
/// enough within a short time.
#[derive(Default)]
pub struct Hider {
    hidden: bool,
    /// Where it last moved to, and when.
    still: Option<(Pos2, Instant)>,
    /// While hidden: where it was over the last moments, oldest first.
    trail: VecDeque<(Pos2, Instant)>,
}

/// The most places kept while hidden (a few seconds of frames).
const TRAIL: usize = 1024;

impl Hider {
    /// One frame. `may_hide` is false over controls and while a button is
    /// held: the pointer shows then and its rest starts again. Hidden, it
    /// shows once it has moved `show.0` points within `show.1`: a quick,
    /// purposeful move. Slow drifting, nudges with pauses between them and
    /// shaking back and forth do not add up. Returns whether the pointer
    /// is hidden, and when to look again.
    pub fn update(
        &mut self,
        pos: Option<Pos2>,
        now: Instant,
        rest: Duration,
        show: (f32, Duration),
        may_hide: bool,
    ) -> (bool, Option<Duration>) {
        let Some(pos) = pos else {
            *self = Self::default();
            return (false, None);
        };
        if self.hidden {
            if may_hide && !self.moved_on_purpose(pos, now, show) {
                return (true, None);
            }
            self.hidden = false;
            self.trail.clear();
            self.still = Some((pos, now));
        }
        if !may_hide || self.still.is_none_or(|(p, _)| p != pos) {
            self.still = Some((pos, now));
        }
        if !may_hide {
            return (false, None);
        }
        let rested = self
            .still
            .map_or(Duration::ZERO, |(_, t)| now.saturating_duration_since(t));
        if rested >= rest {
            self.hidden = true;
            self.trail = VecDeque::from([(pos, now)]);
            (true, None)
        } else {
            (false, Some(rest - rested))
        }
    }

    /// Whether the pointer, now at `pos`, has been `show.0` points away
    /// within the last `show.1`.
    fn moved_on_purpose(&mut self, pos: Pos2, now: Instant, show: (f32, Duration)) -> bool {
        let (px, within) = (show.0.max(0.), show.1);
        if let Some(&(last, at)) = self.trail.back() {
            if last != pos {
                // After a pause, the move starts from where it rested.
                if now.saturating_duration_since(at) > within {
                    self.trail.push_back((last, now));
                }
                self.trail.push_back((pos, now));
            }
        } else {
            self.trail.push_back((pos, now));
        }
        while self.trail.len() > TRAIL
            || (self.trail.len() > 1
                && self
                    .trail
                    .front()
                    .is_some_and(|&(_, t)| now.saturating_duration_since(t) > within))
        {
            self.trail.pop_front();
        }
        self.trail.iter().any(|&(p, _)| p.distance(pos) >= px)
    }
}

/// How the dot or ring looks.
pub struct Look {
    pub ring: bool,
    /// Outer diameter in points.
    pub size: f32,
    /// Width of the soft edge in points (below 1: sharp, still smooth).
    pub soft: f32,
    pub color: Color32,
}

/// The ring's width for a pointer this size.
fn ring_width(size: f32) -> f32 {
    (size / 6.).max(1.5).min(size / 2.)
}

/// Opacity across the shape from its centre out: (radius, alpha) stops,
/// alpha straight between them.
pub fn stops(look: &Look) -> Vec<(f32, f32)> {
    let r = (look.size / 2.).max(0.5);
    // A pixel's soft edge at least: smooth like a drawn circle.
    let h = look.soft.max(1.) / 2.;
    if !look.ring {
        let solid = (r - h).max(0.);
        let mut out = vec![(0., 1.)];
        if solid > 0. {
            out.push((solid, 1.));
        }
        out.push((r + h, 0.));
        return out;
    }
    let t = ring_width(look.size);
    let (inner, mid) = (r - t, r - t / 2.);
    let out = if h <= t / 2. {
        vec![(inner - h, 0.), (inner + h, 1.), (r - h, 1.), (r + h, 0.)]
    } else {
        // Softer than the ring is wide: one faint band, as wide in all.
        vec![
            (mid - h - t / 2., 0.),
            (mid, t / (2. * h)),
            (mid + h + t / 2., 0.),
        ]
    };
    out.into_iter().map(|(at, a)| (at.max(0.), a)).collect()
}

/// The dot or ring around `center`.
pub fn mesh(center: Pos2, look: &Look) -> egui::Mesh {
    let stops = stops(look);
    let segments = ((look.size + look.soft) * 1.5).clamp(24., 96.) as u32;
    let mut mesh = egui::Mesh::default();
    for &(radius, alpha) in &stops {
        let color = look.color.gamma_multiply(alpha);
        for s in 0..segments {
            let angle = s as f32 / segments as f32 * std::f32::consts::TAU;
            mesh.colored_vertex(
                center + radius * egui::vec2(angle.cos(), angle.sin()),
                color,
            );
        }
    }
    for band in 0..stops.len().saturating_sub(1) as u32 {
        for s in 0..segments {
            let a = band * segments + s;
            let b = band * segments + (s + 1) % segments;
            mesh.add_triangle(a, b, a + segments);
            mesh.add_triangle(b, b + segments, a + segments);
        }
    }
    mesh
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// 10 points within half a second.
    const SHOW: (f32, Duration) = (10., Duration::from_millis(500));

    #[test]
    fn the_pointer_hides_after_resting_and_shows_once_moved_far_enough() {
        let mut h = Hider::default();
        let t = Instant::now();
        let rest = 1000 * MS;
        let at = Pos2::new(100., 100.);
        assert_eq!(h.update(Some(at), t, rest, SHOW, true), (false, Some(rest)));
        let (hidden, again) = h.update(Some(at), t + 400 * MS, rest, SHOW, true);
        assert!(!hidden && again == Some(600 * MS));
        // Moving starts the rest again.
        let moved = Pos2::new(101., 100.);
        assert!(!h.update(Some(moved), t + 900 * MS, rest, SHOW, true).0);
        assert!(!h.update(Some(moved), t + 1800 * MS, rest, SHOW, true).0);
        assert!(h.update(Some(moved), t + 1900 * MS, rest, SHOW, true).0);
        // Small moves keep it hidden; far enough soon enough shows it.
        let mut go =
            |x: f32, m: u64| h.update(Some(Pos2::new(x, 100.)), t + ms(m), rest, SHOW, true);
        assert!(go(106., 2000).0);
        assert!(go(108., 2100).0);
        let (hidden, again) = go(112., 2200);
        assert!(!hidden && again == Some(rest));
    }

    #[test]
    fn only_a_purposeful_move_shows_it() {
        // 100 points within half a second.
        let show = (100., 500 * MS);
        let rest = 300 * MS;
        let t = Instant::now();
        let hidden_at = |h: &mut Hider| {
            h.update(Some(Pos2::new(500., 500.)), t, rest, show, true);
            assert!(
                h.update(Some(Pos2::new(500., 500.)), t + rest, rest, show, true)
                    .0
            );
        };
        let at = |x: f32, y: f32| Some(Pos2::new(x, y));
        // Nudges of 40 points with pauses between them do not add up, though
        // they end 160 points from where it hid.
        let mut h = Hider::default();
        hidden_at(&mut h);
        for (i, x) in [540., 580., 620., 660.].into_iter().enumerate() {
            let m = 1000 + i as u64 * 1000;
            assert!(h.update(at(x - 20., 500.), t + ms(m), rest, show, true).0);
            assert!(h.update(at(x, 500.), t + ms(m + 50), rest, show, true).0);
        }
        // Shaking back and forth (60 points) for long does not either.
        for i in 0..40u64 {
            let x = if i % 2 == 0 { 630. } else { 690. };
            assert!(
                h.update(at(x, 500.), t + ms(5000 + i * 40), rest, show, true)
                    .0
            );
        }
        // A slow drift (10 points every 100 ms, 50 within half a second).
        for i in 0..30u64 {
            let x = 700. + i as f32 * 10.;
            assert!(
                h.update(at(x, 500.), t + ms(8000 + i * 100), rest, show, true)
                    .0
            );
        }
        // A quick move of 120 points shows it, also from a standstill.
        let (x0, m) = (990., 20_000);
        assert!(h.update(at(x0 + 40., 500.), t + ms(m), rest, show, true).0);
        assert!(
            h.update(at(x0 + 80., 520.), t + ms(m + 60), rest, show, true)
                .0
        );
        assert!(
            !h.update(at(x0 + 110., 540.), t + ms(m + 120), rest, show, true)
                .0
        );
    }

    #[test]
    fn over_controls_or_with_a_button_held_the_pointer_stays() {
        let mut h = Hider::default();
        let t = Instant::now();
        let rest = 500 * MS;
        let at = Pos2::new(5., 5.);
        h.update(Some(at), t, rest, SHOW, true);
        assert!(h.update(Some(at), t + rest, rest, SHOW, true).0);
        // A popup under the resting pointer shows it again.
        assert_eq!(
            h.update(Some(at), t + 600 * MS, rest, SHOW, false),
            (false, None)
        );
        assert_eq!(
            h.update(Some(at), t + 5000 * MS, rest, SHOW, false),
            (false, None)
        );
        // Back over the image, the rest counts from the last moment there.
        assert_eq!(
            h.update(Some(at), t + 5100 * MS, rest, SHOW, true),
            (false, Some(400 * MS))
        );
        // Leaving the window forgets it all.
        h.update(None, t + 9000 * MS, rest, SHOW, true);
        assert_eq!(
            h.update(Some(at), t + 9100 * MS, rest, SHOW, true),
            (false, Some(rest))
        );
    }

    #[test]
    fn dots_and_rings_fade_at_their_soft_edges() {
        let dot = |size, soft| Look {
            ring: false,
            size,
            soft,
            color: Color32::WHITE,
        };
        // Sharp: solid to a pixel's smoothing at the edge.
        assert_eq!(stops(&dot(12., 0.)), vec![(0., 1.), (5.5, 1.), (6.5, 0.)]);
        assert_eq!(stops(&dot(12., 4.)), vec![(0., 1.), (4., 1.), (8., 0.)]);
        // Softer than the dot: it fades from its centre.
        assert_eq!(stops(&dot(4., 10.)), vec![(0., 1.), (7., 0.)]);
        let ring = |size, soft| Look {
            ring: true,
            ..dot(size, soft)
        };
        // A 24 px ring is 4 px wide: 8 to 12 from the centre.
        assert_eq!(
            stops(&ring(24., 2.)),
            vec![(7., 0.), (9., 1.), (11., 1.), (13., 0.)]
        );
        // Softer than it is wide: a fainter, wider band around its middle.
        let s = stops(&ring(24., 8.));
        assert_eq!(s, vec![(4., 0.), (10., 0.5), (16., 0.)]);
        // The mesh has a vertex ring per stop and two triangles per segment
        // per band.
        let m = mesh(Pos2::ZERO, &ring(24., 2.));
        let segments = m.vertices.len() / 4;
        assert_eq!(m.indices.len(), 3 * 2 * segments * 3);
    }
}
