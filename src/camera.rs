use glam::DVec2;

pub const MIN_ZOOM: f64 = 0.002;
pub const MAX_ZOOM: f64 = 64.0;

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
}

impl Camera {
    pub fn new(viewport: DVec2) -> Self {
        Self { center: DVec2::ZERO, zoom: 1.0, viewport }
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
        self.zoom = (self.zoom * factor).clamp(MIN_ZOOM, MAX_ZOOM);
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
