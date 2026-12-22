//! Pure coordinate maths: observation space <-> global display points.

use onthefly_types::{Point, Rect};

/// Long edge of observation space, in pixels.
pub const MAX_LONG_EDGE: u32 = 1568;

/// Size of the downscaled grid for a display of `px_w` x `px_h` pixels.
/// Never upscales.
pub fn observation_size(px_w: u32, px_h: u32, max_edge: u32) -> (u32, u32) {
    let (px_w, px_h) = (px_w.max(1), px_h.max(1));
    let long = px_w.max(px_h);
    if long <= max_edge {
        return (px_w, px_h);
    }
    let scale = max_edge as f64 / long as f64;
    let w = ((px_w as f64 * scale).round() as u32).clamp(1, max_edge);
    let h = ((px_h as f64 * scale).round() as u32).clamp(1, max_edge);
    (w, h)
}

/// Transform between observation space and global display points (the
/// top-left-origin space used by CGEvent and the accessibility API).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mapping {
    /// Display origin and size in global points.
    pub origin_x: f64,
    pub origin_y: f64,
    pub pt_w: f64,
    pub pt_h: f64,
    pub obs_w: u32,
    pub obs_h: u32,
}

impl Mapping {
    fn sx(self) -> f64 {
        self.pt_w / self.obs_w as f64
    }
    fn sy(self) -> f64 {
        self.pt_h / self.obs_h as f64
    }

    /// Observation point -> global point. `None` if the point is outside the
    /// observation grid (or not finite). Points on the far edges are pulled
    /// half a pixel inside so they still land on the display.
    pub fn to_global(self, p: Point) -> Option<(f64, f64)> {
        let (w, h) = (self.obs_w as f64, self.obs_h as f64);
        if !p.x.is_finite() || !p.y.is_finite() || p.x < 0.0 || p.y < 0.0 || p.x > w || p.y > h {
            return None;
        }
        let x = p.x.min(w - 0.5);
        let y = p.y.min(h - 0.5);
        Some((self.origin_x + x * self.sx(), self.origin_y + y * self.sy()))
    }

    /// Global point -> observation point, clamped to the grid.
    pub fn to_obs(self, gx: f64, gy: f64) -> Point {
        Point {
            x: ((gx - self.origin_x) / self.sx()).clamp(0.0, self.obs_w as f64),
            y: ((gy - self.origin_y) / self.sy()).clamp(0.0, self.obs_h as f64),
        }
    }

    /// Global rect -> observation rect, clipped to the grid. `None` when
    /// nothing of it is on this display.
    pub fn rect_to_obs(self, r: Rect) -> Option<Rect> {
        let x0 = ((r.x - self.origin_x) / self.sx()).max(0.0);
        let y0 = ((r.y - self.origin_y) / self.sy()).max(0.0);
        let x1 = ((r.x + r.width - self.origin_x) / self.sx()).min(self.obs_w as f64);
        let y1 = ((r.y + r.height - self.origin_y) / self.sy()).min(self.obs_h as f64);
        if !(x1 - x0 >= 1.0 && y1 - y0 >= 1.0) {
            return None;
        }
        let round = |v: f64| (v * 10.0).round() / 10.0;
        Some(Rect { x: round(x0), y: round(y0), width: round(x1 - x0), height: round(y1 - y0) })
    }
}

pub fn intersects(a: &Rect, b: &Rect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

pub fn contains(r: &Rect, p: Point) -> bool {
    p.x >= r.x && p.y >= r.y && p.x < r.x + r.width && p.y < r.y + r.height
}

/// Points for the pointer to pass through while dragging along `waypoints`
/// (press point first, release point last). Each leg eases in and out and
/// has enough steps that applications recognise a drag rather than a jump.
/// The press point itself is not included; the release point is.
pub fn drag_path(waypoints: &[(f64, f64)]) -> Vec<(f64, f64)> {
    const MIN_STEPS: usize = 8;
    const MAX_STEPS: usize = 80;
    const POINTS_PER_STEP: f64 = 12.0;
    let mut path = Vec::new();
    for leg in waypoints.windows(2) {
        let (a, b) = (leg[0], leg[1]);
        let dist = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
        if dist < 0.5 {
            continue;
        }
        let steps = ((dist / POINTS_PER_STEP).ceil() as usize).clamp(MIN_STEPS, MAX_STEPS);
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let eased = t * t * (3.0 - 2.0 * t);
            path.push((a.0 + (b.0 - a.0) * eased, a.1 + (b.1 - a.1) * eased));
        }
    }
    path
}

/// Index of the rectangle that holds most of `window` (by area), if any.
pub fn rect_holding(rects: &[Rect], window: &Rect) -> Option<usize> {
    let overlap = |r: &Rect| {
        let w = (r.x + r.width).min(window.x + window.width) - r.x.max(window.x);
        let h = (r.y + r.height).min(window.y + window.height) - r.y.max(window.y);
        if w > 0.0 && h > 0.0 { w * h } else { 0.0 }
    };
    rects
        .iter()
        .enumerate()
        .map(|(i, r)| (i, overlap(r)))
        .filter(|(_, area)| *area > 0.0)
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_paths_are_smooth_and_end_on_target() {
        let path = drag_path(&[(0.0, 0.0), (300.0, 0.0)]);
        assert_eq!(path.len(), 25);
        assert_eq!(*path.last().unwrap(), (300.0, 0.0));
        // Starts slowly (so the app sees a drag begin) and never jumps.
        assert!(path[0].0 > 0.0 && path[0].0 < 5.0);
        let mut prev = (0.0, 0.0);
        for p in &path {
            assert!(p.0 >= prev.0 && p.0 - prev.0 < 20.0, "{prev:?} -> {p:?}");
            prev = *p;
        }
        // Short drags still get enough events; long ones are capped.
        assert_eq!(drag_path(&[(0.0, 0.0), (10.0, 0.0)]).len(), 8);
        assert_eq!(drag_path(&[(0.0, 0.0), (5000.0, 0.0)]).len(), 80);
    }

    #[test]
    fn drag_paths_pass_through_waypoints() {
        let path = drag_path(&[(0.0, 0.0), (100.0, 0.0), (100.0, 100.0), (100.0, 100.0)]);
        assert!(path.contains(&(100.0, 0.0)));
        assert_eq!(*path.last().unwrap(), (100.0, 100.0));
        assert_eq!(path.len(), 9 + 9);
        assert!(drag_path(&[(5.0, 5.0)]).is_empty());
        assert!(drag_path(&[(5.0, 5.0), (5.0, 5.0)]).is_empty());
    }

    #[test]
    fn picks_the_display_holding_the_window() {
        let displays = [
            Rect { x: 0.0, y: 0.0, width: 1512.0, height: 982.0 },
            Rect { x: 1512.0, y: -200.0, width: 2560.0, height: 1440.0 },
        ];
        let on = |x, y, w, h| rect_holding(&displays, &Rect { x, y, width: w, height: h });
        assert_eq!(on(100.0, 100.0, 800.0, 600.0), Some(0));
        assert_eq!(on(2000.0, 0.0, 800.0, 600.0), Some(1));
        // Straddling: the larger share wins.
        assert_eq!(on(1400.0, 100.0, 400.0, 300.0), Some(1));
        assert_eq!(on(1200.0, 100.0, 400.0, 300.0), Some(0));
        assert_eq!(on(-5000.0, 0.0, 100.0, 100.0), None);
    }

    #[test]
    fn observation_size_downscales_long_edge() {
        assert_eq!(observation_size(3024, 1964, 1568), (1568, 1018));
        assert_eq!(observation_size(2560, 1440, 1568), (1568, 882));
        assert_eq!(observation_size(1440, 2560, 1568), (882, 1568));
        // Never upscale.
        assert_eq!(observation_size(1280, 800, 1568), (1280, 800));
        assert_eq!(observation_size(0, 0, 1568), (1, 1));
    }

    fn retina() -> Mapping {
        Mapping { origin_x: 0.0, origin_y: 0.0, pt_w: 1512.0, pt_h: 982.0, obs_w: 1568, obs_h: 1018 }
    }

    #[test]
    fn round_trips_points() {
        let m = retina();
        let (gx, gy) = m.to_global(Point { x: 784.0, y: 509.0 }).unwrap();
        assert!((gx - 756.0).abs() < 1e-9 && (gy - 491.0).abs() < 1e-9);
        let back = m.to_obs(gx, gy);
        assert!((back.x - 784.0).abs() < 1e-9 && (back.y - 509.0).abs() < 1e-9);
    }

    #[test]
    fn rejects_points_outside_the_grid() {
        let m = retina();
        assert!(m.to_global(Point { x: -1.0, y: 5.0 }).is_none());
        assert!(m.to_global(Point { x: 5.0, y: 1019.0 }).is_none());
        assert!(m.to_global(Point { x: f64::NAN, y: 5.0 }).is_none());
        // The far edge is still on the display.
        let (gx, gy) = m.to_global(Point { x: 1568.0, y: 1018.0 }).unwrap();
        assert!(gx < 1512.0 && gy < 982.0);
    }

    #[test]
    fn honours_display_origin() {
        let m = Mapping { origin_x: -100.0, origin_y: 50.0, pt_w: 1000.0, pt_h: 500.0, obs_w: 500, obs_h: 250 };
        assert_eq!(m.to_global(Point { x: 10.0, y: 10.0 }), Some((-80.0, 70.0)));
        assert_eq!(m.to_obs(-80.0, 70.0), Point { x: 10.0, y: 10.0 });
    }

    #[test]
    fn clips_rects_to_the_display() {
        let m = Mapping { origin_x: 0.0, origin_y: 0.0, pt_w: 1000.0, pt_h: 500.0, obs_w: 500, obs_h: 250 };
        let r = m.rect_to_obs(Rect { x: 100.0, y: 100.0, width: 200.0, height: 50.0 }).unwrap();
        assert_eq!(r, Rect { x: 50.0, y: 50.0, width: 100.0, height: 25.0 });
        // Half off the left edge.
        let r = m.rect_to_obs(Rect { x: -100.0, y: 0.0, width: 200.0, height: 100.0 }).unwrap();
        assert_eq!(r, Rect { x: 0.0, y: 0.0, width: 50.0, height: 50.0 });
        // Entirely on another display.
        assert!(m.rect_to_obs(Rect { x: 1200.0, y: 0.0, width: 200.0, height: 100.0 }).is_none());
        assert!(m.rect_to_obs(Rect { x: 10.0, y: 10.0, width: 0.0, height: 0.0 }).is_none());
    }

    #[test]
    fn hit_testing() {
        let r = Rect { x: 10.0, y: 10.0, width: 20.0, height: 20.0 };
        assert!(contains(&r, Point { x: 10.0, y: 29.9 }));
        assert!(!contains(&r, Point { x: 30.0, y: 15.0 }));
        assert!(intersects(&r, &Rect { x: 29.0, y: 29.0, width: 5.0, height: 5.0 }));
        assert!(!intersects(&r, &Rect { x: 30.0, y: 10.0, width: 5.0, height: 5.0 }));
    }
}
