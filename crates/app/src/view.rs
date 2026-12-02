//! World ↔ screen transform. World is f64, Y up; screen is egui points (f32), Y down.
//!
//! The conversion subtracts the view center *in f64* before casting to f32, so drawings far
//! from the origin (e.g. survey coordinates around 1e6) keep full precision on screen.

use eframe::egui::{pos2, Pos2, Rect};
use linework_core::{v2, Aabb, Vec2};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// World point at the center of the canvas.
    pub center: Vec2,
    /// Screen points per world unit.
    pub scale: f64,
}

impl Default for View {
    fn default() -> Self {
        View { center: v2(120.0, 80.0), scale: 4.0 }
    }
}

const MIN_SCALE: f64 = 1e-9;
const MAX_SCALE: f64 = 1e9;

impl View {
    pub fn to_screen(self, p: Vec2, rect: Rect) -> Pos2 {
        let c = rect.center();
        let d = (p - self.center) * self.scale;
        pos2(c.x + d.x as f32, c.y - d.y as f32)
    }

    pub fn to_world(self, s: Pos2, rect: Rect) -> Vec2 {
        let c = rect.center();
        self.center + v2((s.x - c.x) as f64, (c.y - s.y) as f64) / self.scale
    }

    /// World length of `px` screen points (for apertures and pick boxes).
    pub fn px(&self, px: f32) -> f64 {
        px as f64 / self.scale
    }

    pub fn visible(&self, rect: Rect) -> Aabb {
        Aabb::from_points(self.to_world(rect.left_bottom(), rect), self.to_world(rect.right_top(), rect))
    }

    /// Zoom by `factor` keeping the world point under `anchor` fixed.
    pub fn zoom_at(&mut self, anchor: Pos2, factor: f64, rect: Rect) {
        let before = self.to_world(anchor, rect);
        self.scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        let after = self.to_world(anchor, rect);
        self.center += before - after;
    }

    pub fn pan_pixels(&mut self, dx: f32, dy: f32) {
        self.center -= v2(dx as f64, -dy as f64) / self.scale;
    }

    /// Fit a world box into the canvas with a small margin.
    pub fn fit(&mut self, b: Aabb, rect: Rect) {
        self.center = b.center();
        let size = b.size();
        let sx = if size.x > 0.0 { rect.width() as f64 / size.x } else { f64::INFINITY };
        let sy = if size.y > 0.0 { rect.height() as f64 / size.y } else { f64::INFINITY };
        let s = sx.min(sy);
        if s.is_finite() {
            self.scale = (s * 0.9).clamp(MIN_SCALE, MAX_SCALE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_zoom_anchor() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), eframe::egui::vec2(800.0, 600.0));
        let mut v = View { center: v2(1e6, 1e6), scale: 2.0 };
        let w = v2(1e6 + 12.5, 1e6 - 7.25);
        assert!(v.to_world(v.to_screen(w, rect), rect).dist(w) < 1e-3);
        let anchor = pos2(100.0, 50.0);
        let before = v.to_world(anchor, rect);
        v.zoom_at(anchor, 3.7, rect);
        assert!(v.to_world(anchor, rect).dist(before) < 1e-6);
    }
}
