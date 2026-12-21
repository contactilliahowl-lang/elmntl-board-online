use glam::DVec2;

pub const MIN_ZOOM: f64 = 0.002;
pub const MAX_ZOOM: f64 = 64.0;
/// How far out the wheel, pinch and trackpad zoom: 10 %, or further only when the board
/// is so big that it takes more to see all of it (`App::refresh_zoom_floor`).
pub const FLOOR_ZOOM: f64 = 0.1;

/// World coordinates are f64 "board pixels" (1 world unit = 1 screen pixel at 100% zoom).
/// Screen coordinates are physical window pixels, origin top-left.
/// Keeping the camera in f64 and only converting final screen positions to f32
/// means items never jitter no matter how far you scroll.
#[derive(Clone, Debug)]
pub struct Camera {
    /// World point shown at the center of the window.
    pub center: DVec2,
    pub zoom: f64,
    /// Window size in physical pixels.
    pub viewport: DVec2,
    /// The lowest zoom `zoom_at` goes to (zooming by hand). Fitting and saved views
    /// may go lower, down to `MIN_ZOOM`.
    pub floor: f64,
}

impl Camera {
    pub fn new(viewport: DVec2) -> Self {
        Self { center: DVec2::ZERO, zoom: 1.0, viewport, floor: MIN_ZOOM }
    }

    /// The zoom number in the corner: 100 % = pictures at their real pixels (Illia, 21 Dec:
    /// "Real size = 100%", after the 1 %-farthest numbers left him guessing). The farthest by
    /// hand shows 10 %, the closest 6400 %.
    pub fn shown_percent(&self) -> f64 {
        self.zoom * 100.0
    }

    pub fn world_to_screen(&self, w: DVec2) -> DVec2 {
        (w - self.center) * self.zoom + self.viewport * 0.5
    }

    pub fn screen_to_world(&self, s: DVec2) -> DVec2 {
        (s - self.viewport * 0.5) / self.zoom + self.center
    }

    /// Zoom by `factor`, keeping the world point under `screen` fixed (zoom-to-cursor).
    pub fn zoom_at(&mut self, screen: DVec2, factor: f64) {
        let before = self.screen_to_world(screen);
        // (Already further out than the floor, e.g. after fitting a huge board: it
        // can't go further, but zooming in works as usual.)
        let lo = self.floor.min(self.zoom).max(MIN_ZOOM);
        self.zoom = (self.zoom * factor).clamp(lo, MAX_ZOOM);
        let after = self.screen_to_world(screen);
        self.center += before - after;
    }

    pub fn set_zoom_at(&mut self, screen: DVec2, zoom: f64) {
        let factor = zoom / self.zoom;
        self.zoom_at(screen, factor);
    }

    /// Move the view by a screen-space delta (drag direction).
    pub fn pan_screen(&mut self, delta: DVec2) {
        self.center -= delta / self.zoom;
    }

    /// Visible world rectangle (min, max).
    pub fn visible_world(&self) -> (DVec2, DVec2) {
        (self.screen_to_world(DVec2::ZERO), self.screen_to_world(self.viewport))
    }

    /// Frame a world rectangle with a margin (fraction of the viewport).
    pub fn fit(&mut self, min: DVec2, max: DVec2, margin: f64) {
        let size = (max - min).max(DVec2::splat(1.0));
        let avail = self.viewport * (1.0 - margin * 2.0);
        let zoom = (avail.x / size.x).min(avail.y / size.y);
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        self.center = (min + max) * 0.5;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zooming_out_by_hand_stops_at_the_floor() {
        let mut c = Camera::new(DVec2::new(1000.0, 800.0));
        c.floor = FLOOR_ZOOM;
        for _ in 0..100 {
            c.zoom_at(DVec2::new(300.0, 200.0), 0.5);
        }
        assert_eq!(c.zoom, FLOOR_ZOOM);
        // Fitting a huge board may go further; from there it does not go further out,
        // and zooming in still works.
        c.fit(DVec2::ZERO, DVec2::new(1.0e6, 1.0e6), 0.0);
        let far = c.zoom;
        assert!(far < FLOOR_ZOOM);
        c.zoom_at(DVec2::ZERO, 0.5);
        assert_eq!(c.zoom, far);
        c.zoom_at(DVec2::ZERO, 2.0);
        assert_eq!(c.zoom, far * 2.0);
    }

    #[test]
    fn real_size_shows_as_one_hundred_percent() {
        let mut c = Camera::new(DVec2::new(1000.0, 800.0));
        c.zoom = FLOOR_ZOOM;
        assert!((c.shown_percent() - 10.0).abs() < 1e-9);
        c.zoom = 1.0;
        assert!((c.shown_percent() - 100.0).abs() < 1e-9);
        c.zoom = MAX_ZOOM;
        assert!((c.shown_percent() - 6400.0).abs() < 1e-9);
    }
}
