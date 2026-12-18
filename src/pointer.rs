//! The fullscreen pointer: hidden while it rests (shown again once it has
//! moved far enough), and optionally drawn as a dot or a ring.

use eframe::egui::{self, Color32, Pos2};
use std::time::{Duration, Instant};

/// Hides the pointer once it has rested, until it moves far enough.
#[derive(Default)]
pub struct Hider {
    /// Where it was hidden; `None` while shown.
    hidden_at: Option<Pos2>,
    /// Where it last moved to, and when.
    still: Option<(Pos2, Instant)>,
}

impl Hider {
    /// One frame. `may_hide` is false over controls and while a button is
    /// held: the pointer shows then and its rest starts again. Returns
    /// whether the pointer is hidden, and when to look again.
    pub fn update(
        &mut self,
        pos: Option<Pos2>,
        now: Instant,
        rest: Duration,
        show_px: f32,
        may_hide: bool,
    ) -> (bool, Option<Duration>) {
        let Some(pos) = pos else {
            *self = Self::default();
            return (false, None);
        };
        if let Some(at) = self.hidden_at {
            if may_hide && at.distance(pos) < show_px.max(0.) {
                return (true, None);
            }
            self.hidden_at = None;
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
            self.hidden_at = Some(pos);
            (true, None)
        } else {
            (false, Some(rest - rested))
        }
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

    #[test]
    fn the_pointer_hides_after_resting_and_shows_once_moved_far_enough() {
        let mut h = Hider::default();
        let t = Instant::now();
        let rest = 1000 * MS;
        let at = Pos2::new(100., 100.);
        assert_eq!(h.update(Some(at), t, rest, 10., true), (false, Some(rest)));
        let (hidden, again) = h.update(Some(at), t + 400 * MS, rest, 10., true);
        assert!(!hidden && again == Some(600 * MS));
        // Moving starts the rest again.
        let moved = Pos2::new(101., 100.);
        assert!(!h.update(Some(moved), t + 900 * MS, rest, 10., true).0);
        assert!(!h.update(Some(moved), t + 1800 * MS, rest, 10., true).0);
        assert!(h.update(Some(moved), t + 1900 * MS, rest, 10., true).0);
        // Small moves keep it hidden; far enough from where it hid shows it.
        assert!(
            h.update(Some(Pos2::new(108., 100.)), t + 2000 * MS, rest, 10., true)
                .0
        );
        assert!(
            h.update(Some(Pos2::new(95., 104.)), t + 2100 * MS, rest, 10., true)
                .0
        );
        let (hidden, again) = h.update(Some(Pos2::new(112., 100.)), t + 2200 * MS, rest, 10., true);
        assert!(!hidden && again == Some(rest));
    }

    #[test]
    fn over_controls_or_with_a_button_held_the_pointer_stays() {
        let mut h = Hider::default();
        let t = Instant::now();
        let rest = 500 * MS;
        let at = Pos2::new(5., 5.);
        h.update(Some(at), t, rest, 10., true);
        assert!(h.update(Some(at), t + rest, rest, 10., true).0);
        // A popup under the resting pointer shows it again.
        assert_eq!(
            h.update(Some(at), t + 600 * MS, rest, 10., false),
            (false, None)
        );
        assert_eq!(
            h.update(Some(at), t + 5000 * MS, rest, 10., false),
            (false, None)
        );
        // Back over the image, the rest counts from the last moment there.
        assert_eq!(
            h.update(Some(at), t + 5100 * MS, rest, 10., true),
            (false, Some(400 * MS))
        );
        // Leaving the window forgets it all.
        h.update(None, t + 9000 * MS, rest, 10., true);
        assert_eq!(
            h.update(Some(at), t + 9100 * MS, rest, 10., true),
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
