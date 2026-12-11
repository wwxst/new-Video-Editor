//! Player viewport: the single mapping between project pixels and screen points.
//!
//! The project canvas is a rectangle of `canvas` pixels (the sequence resolution). The viewport
//! shows it inside a screen rect with a zoom factor and a pan offset. Everything that needs to
//! place something on screen — the composed frame, the selection box, guides, safe areas — goes
//! through this one type, so nothing can drift apart.
//!
//! Zoom never affects the document: it is presentation only. A clip's position is stored in
//! normalized frame units and its size comes from the compositor's geometry, so changing the
//! viewport cannot change an export.

use egui::{Pos2, Rect, Vec2};

/// Smallest allowed zoom relative to the fit scale (25 % of fit).
pub const MIN_ZOOM_FACTOR: f32 = 0.25;
/// Largest allowed zoom relative to the fit scale.
pub const MAX_ZOOM_FACTOR: f32 = 8.0;

/// How the canvas is placed inside its screen rect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomMode {
    /// Scale so the whole canvas fits, centred. Recomputed on every resize.
    Fit,
    /// A user zoom factor (relative to the fit scale) with a pan offset.
    Manual,
}

/// Canvas placement inside a screen rect.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// The screen rect the canvas is drawn in.
    pub rect: Rect,
    /// Project canvas size in project pixels.
    pub canvas: Vec2,
    pub mode: ZoomMode,
    /// User zoom relative to the fit scale (1.0 = fit). Ignored while `mode` is `Fit`.
    pub zoom: f32,
    /// Pan offset in screen points from the fitted position. Ignored while `mode` is `Fit`.
    pub pan: Vec2,
}

impl Viewport {
    pub fn new(rect: Rect, canvas: Vec2) -> Viewport {
        Viewport {
            rect,
            canvas,
            mode: ZoomMode::Fit,
            zoom: 1.0,
            pan: Vec2::ZERO,
        }
    }

    /// Screen points per project pixel at the fit scale.
    pub fn fit_scale(&self) -> f32 {
        if self.canvas.x <= 0.0 || self.canvas.y <= 0.0 {
            return 1.0;
        }
        (self.rect.width() / self.canvas.x)
            .min(self.rect.height() / self.canvas.y)
            .max(0.0)
    }

    /// Effective screen points per project pixel.
    pub fn scale(&self) -> f32 {
        let fit = self.fit_scale();
        match self.mode {
            ZoomMode::Fit => fit,
            ZoomMode::Manual => fit * self.zoom.clamp(MIN_ZOOM_FACTOR, MAX_ZOOM_FACTOR),
        }
    }

    /// The canvas rect on screen.
    pub fn canvas_rect(&self) -> Rect {
        let scale = self.scale();
        let size = self.canvas * scale;
        let centre = self.rect.center() + self.pan;
        Rect::from_center_size(centre, size)
    }

    /// Project pixel → screen point.
    pub fn project_to_screen(&self, p: Pos2) -> Pos2 {
        let rect = self.canvas_rect();
        let scale = self.scale();
        Pos2::new(rect.left() + p.x * scale, rect.top() + p.y * scale)
    }

    /// Screen point → project pixel (may fall outside the canvas; that is allowed).
    pub fn screen_to_project(&self, p: Pos2) -> Pos2 {
        let rect = self.canvas_rect();
        let scale = self.scale().max(f32::MIN_POSITIVE);
        Pos2::new((p.x - rect.left()) / scale, (p.y - rect.top()) / scale)
    }

    /// Zoom to show in the transport bar: 100 % means one project pixel per screen point, which
    /// is the meaningful reference for a pixel editor. The fit scale is a fraction of that.
    pub fn zoom_for_display(&self) -> f32 {
        match self.mode {
            ZoomMode::Fit => self.fit_scale(),
            ZoomMode::Manual => self.fit_scale() * self.zoom,
        }
    }

    /// Fit the whole canvas (the default and the double-click reset).
    pub fn fit(&mut self) {
        self.mode = ZoomMode::Fit;
        self.zoom = 1.0;
        self.pan = Vec2::ZERO;
    }

    /// Zoom around a screen anchor: the project point under the pointer stays put.
    pub fn zoom_at(&mut self, anchor: Pos2, factor: f32) {
        let before = self.screen_to_project(anchor);
        let current = match self.mode {
            ZoomMode::Fit => 1.0,
            ZoomMode::Manual => self.zoom,
        };
        let next = (current * factor).clamp(MIN_ZOOM_FACTOR, MAX_ZOOM_FACTOR);
        if (next - current).abs() < 1e-4 {
            return;
        }
        self.mode = ZoomMode::Manual;
        self.zoom = next;
        // Keep `before` under `anchor` after the scale changed.
        let after = self.screen_to_project(anchor);
        let scale = self.scale();
        self.pan += Vec2::new((after.x - before.x) * scale, (after.y - before.y) * scale);
    }

    /// Pan by a screen delta.
    pub fn pan_by(&mut self, delta: Vec2) {
        if delta == Vec2::ZERO {
            return;
        }
        self.mode = ZoomMode::Manual;
        self.pan += delta;
    }

    /// Zoom preset as a multiple of fit (menu entries: 50 %, 100 %, 200 %).
    pub fn set_zoom(&mut self, zoom: f32) {
        let next = zoom.clamp(MIN_ZOOM_FACTOR, MAX_ZOOM_FACTOR);
        if (next - 1.0).abs() < 1e-4 {
            self.fit();
            return;
        }
        self.mode = ZoomMode::Manual;
        self.zoom = next;
    }

    /// Keep the canvas reachable: the pan may not push it fully out of view.
    pub fn clamp_pan(&mut self) {
        let scale = self.scale();
        let size = self.canvas * scale;
        let max_x = (self.rect.width() + size.x) * 0.5;
        let max_y = (self.rect.height() + size.y) * 0.5;
        self.pan.x = self.pan.x.clamp(-max_x, max_x);
        self.pan.y = self.pan.y.clamp(-max_y, max_y);
    }
}

/// Safe-area rectangles as fractions of the canvas: action safe (90 %) and title safe (80 %).
pub fn safe_areas(canvas: Rect) -> [Rect; 2] {
    [
        Rect::from_center_size(canvas.center(), canvas.size() * 0.9),
        Rect::from_center_size(canvas.center(), canvas.size() * 0.8),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewport() -> Viewport {
        Viewport::new(
            Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(800.0, 600.0)),
            Vec2::new(1920.0, 1080.0),
        )
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn fit_letterboxes_and_centres_the_canvas() {
        let v = viewport();
        // 800/1920 = 0.4167, 600/1080 = 0.5556 → fit is 0.4167.
        assert!(close(v.scale(), 800.0 / 1920.0));
        let rect = v.canvas_rect();
        assert!(close(rect.width(), 800.0));
        assert!(close(rect.height(), 1080.0 * 800.0 / 1920.0));
        assert!(close(rect.center().x, 400.0) && close(rect.center().y, 300.0));
    }

    #[test]
    fn project_and_screen_round_trip() {
        let mut v = viewport();
        v.set_zoom(2.0);
        v.pan_by(Vec2::new(37.0, -12.0));
        let p = egui::pos2(960.0, 540.0);
        let back = v.screen_to_project(v.project_to_screen(p));
        assert!(close(back.x, p.x) && close(back.y, p.y));
    }

    #[test]
    fn zoom_keeps_the_point_under_the_anchor() {
        let mut v = viewport();
        let anchor = egui::pos2(610.0, 220.0);
        let before = v.screen_to_project(anchor);
        v.zoom_at(anchor, 2.5);
        let after = v.screen_to_project(anchor);
        assert!(close(before.x, after.x) && close(before.y, after.y));
        assert!(v.zoom > 1.0);
    }

    #[test]
    fn zoom_is_clamped_and_returns_to_fit() {
        let mut v = viewport();
        for _ in 0..40 {
            v.zoom_at(v.rect.center(), 2.0);
        }
        assert!(close(v.zoom, MAX_ZOOM_FACTOR));
        v.set_zoom(1.0);
        assert_eq!(v.mode, ZoomMode::Fit);
        assert_eq!(v.pan, Vec2::ZERO);
    }

    #[test]
    fn panning_moves_the_canvas_but_not_the_project() {
        let mut v = viewport();
        let before = v.project_to_screen(egui::pos2(0.0, 0.0));
        v.pan_by(Vec2::new(40.0, 20.0));
        let after = v.project_to_screen(egui::pos2(0.0, 0.0));
        assert!(close(after.x - before.x, 40.0) && close(after.y - before.y, 20.0));
    }

    #[test]
    fn a_degenerate_canvas_does_not_divide_by_zero() {
        let v = Viewport::new(
            Rect::from_min_size(Pos2::ZERO, Vec2::new(100.0, 100.0)),
            Vec2::ZERO,
        );
        assert!(v.scale().is_finite());
        assert!(v.canvas_rect().width().is_finite());
    }

    #[test]
    fn safe_areas_are_centred_and_nested() {
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920.0, 1080.0));
        let [action, title] = safe_areas(canvas);
        assert!(close(action.width(), 1920.0 * 0.9));
        assert!(close(title.height(), 1080.0 * 0.8));
        assert!(action.contains_rect(title));
        assert!(close(action.center().x, 960.0));
    }
}
