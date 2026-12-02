//! Layouts (paper space) and viewports.
//!
//! Every entity belongs to a *space*: 0 is model space, any other value is the id of a
//! layout. A layout is a sheet of paper (millimetres) holding its own entities — title
//! blocks, notes — and viewports. A viewport is a rectangle on the paper that shows model
//! space around `view_center` at `scale` paper millimetres per model unit.

use crate::geom::{v2, Aabb, Vec2};
use crate::xform::Affine2;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layout {
    pub id: u32,
    pub name: String,
    /// Paper size in millimetres (already in the chosen orientation).
    pub width: f64,
    pub height: f64,
}

pub const MODEL: u32 = 0;

/// Standard sheets (portrait width × height, mm).
pub const PAPER_SIZES: &[(&str, f64, f64)] = &[
    ("A4", 210.0, 297.0),
    ("A3", 297.0, 420.0),
    ("A2", 420.0, 594.0),
    ("A1", 594.0, 841.0),
    ("A0", 841.0, 1189.0),
    ("Letter", 215.9, 279.4),
    ("Tabloid", 279.4, 431.8),
];

/// (width, height) for a named paper size, landscape or portrait.
pub fn paper_size(name: &str, landscape: bool) -> Option<(f64, f64)> {
    let (_, w, h) = PAPER_SIZES.iter().find(|(n, ..)| n.eq_ignore_ascii_case(name))?;
    Some(if landscape { (*h, *w) } else { (*w, *h) })
}

/// Model → paper transform of a viewport: model `view_center` lands on the viewport `center`.
pub fn viewport_matrix(center: Vec2, view_center: Vec2, scale: f64) -> Affine2 {
    Affine2 { a: scale, b: 0.0, c: 0.0, d: scale, t: center - view_center * scale }
}

/// Parse a plot/viewport scale: "1:50", "1/50", "2:1", or a plain factor ("0.02").
/// Returns paper units per drawing unit.
pub fn parse_scale(s: &str) -> Option<f64> {
    let s = s.trim();
    let v = if let Some((a, b)) = s.split_once([':', '/']) {
        a.trim().parse::<f64>().ok()? / b.trim().parse::<f64>().ok()?
    } else {
        s.parse::<f64>().ok()?
    };
    (v.is_finite() && v > 0.0).then_some(v)
}

/// "1:50" style text for a scale factor.
pub fn scale_label(k: f64) -> String {
    if k >= 1.0 {
        format!("{}:1", trim(k))
    } else {
        format!("1:{}", trim(1.0 / k))
    }
}

fn trim(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The scale (paper per model unit) that fits `area` into a `w × h` paper region.
pub fn fit_scale(area: Aabb, w: f64, h: f64) -> f64 {
    let sz = area.size();
    let sx = if sz.x > 0.0 { w / sz.x } else { f64::INFINITY };
    let sy = if sz.y > 0.0 { h / sz.y } else { f64::INFINITY };
    let s = sx.min(sy);
    if s.is_finite() {
        s
    } else {
        1.0
    }
}

pub fn viewport_rect(center: Vec2, width: f64, height: f64) -> Aabb {
    Aabb::from_points(center - v2(width / 2.0, height / 2.0), center + v2(width / 2.0, height / 2.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales() {
        assert_eq!(parse_scale("1:50"), Some(0.02));
        assert_eq!(parse_scale("2/1"), Some(2.0));
        assert_eq!(parse_scale(" 0.5 "), Some(0.5));
        assert_eq!(parse_scale("1:0"), None);
        assert_eq!(scale_label(0.02), "1:50");
        assert_eq!(scale_label(2.0), "2:1");
        assert_eq!(paper_size("a3", true), Some((420.0, 297.0)));
        let m = viewport_matrix(v2(100., 50.), v2(10., 10.), 0.5);
        assert_eq!(m.apply(v2(10., 10.)), v2(100., 50.));
        assert_eq!(m.apply(v2(30., 10.)), v2(110., 50.));
    }
}
