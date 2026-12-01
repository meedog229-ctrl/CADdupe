//! Geometry kernel: pure 2D math in f64. No knowledge of entities or documents.
//!
//! Conventions: angles are radians, counter-clockwise from +X. Curve parameters for
//! segments run 0..1 from `a` to `b`.

use serde::{Deserialize, Serialize};
use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub, SubAssign};

/// Relative tolerance used for "is this zero" decisions. Callers scale it by a
/// characteristic length (drawing size, segment length...) — never use it as an absolute.
pub const REL_EPS: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Vec2 {
    pub x: f64,
    pub y: f64,
}

pub const fn v2(x: f64, y: f64) -> Vec2 {
    Vec2 { x, y }
}

impl Vec2 {
    pub const ZERO: Vec2 = v2(0.0, 0.0);

    pub fn dot(self, o: Vec2) -> f64 {
        self.x * o.x + self.y * o.y
    }
    /// 2D cross product (z component of the 3D cross product).
    pub fn cross(self, o: Vec2) -> f64 {
        self.x * o.y - self.y * o.x
    }
    pub fn len(self) -> f64 {
        self.x.hypot(self.y)
    }
    pub fn len_sq(self) -> f64 {
        self.dot(self)
    }
    pub fn dist(self, o: Vec2) -> f64 {
        (self - o).len()
    }
    pub fn normalized(self) -> Option<Vec2> {
        let l = self.len();
        (l > 0.0 && l.is_finite()).then(|| self / l)
    }
    /// Rotated +90°.
    pub fn perp(self) -> Vec2 {
        v2(-self.y, self.x)
    }
    pub fn lerp(self, o: Vec2, t: f64) -> Vec2 {
        self + (o - self) * t
    }
    pub fn mid(self, o: Vec2) -> Vec2 {
        self.lerp(o, 0.5)
    }
    pub fn angle(self) -> f64 {
        self.y.atan2(self.x)
    }
    pub fn from_polar(len: f64, angle: f64) -> Vec2 {
        v2(len * angle.cos(), len * angle.sin())
    }
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl Add for Vec2 {
    type Output = Vec2;
    fn add(self, o: Vec2) -> Vec2 {
        v2(self.x + o.x, self.y + o.y)
    }
}
impl AddAssign for Vec2 {
    fn add_assign(&mut self, o: Vec2) {
        *self = *self + o;
    }
}
impl Sub for Vec2 {
    type Output = Vec2;
    fn sub(self, o: Vec2) -> Vec2 {
        v2(self.x - o.x, self.y - o.y)
    }
}
impl SubAssign for Vec2 {
    fn sub_assign(&mut self, o: Vec2) {
        *self = *self - o;
    }
}
impl Mul<f64> for Vec2 {
    type Output = Vec2;
    fn mul(self, s: f64) -> Vec2 {
        v2(self.x * s, self.y * s)
    }
}
impl Div<f64> for Vec2 {
    type Output = Vec2;
    fn div(self, s: f64) -> Vec2 {
        v2(self.x / s, self.y / s)
    }
}
impl Neg for Vec2 {
    type Output = Vec2;
    fn neg(self) -> Vec2 {
        v2(-self.x, -self.y)
    }
}

/// Axis-aligned bounding box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb {
    pub min: Vec2,
    pub max: Vec2,
}

impl Aabb {
    pub fn from_points(a: Vec2, b: Vec2) -> Aabb {
        Aabb { min: v2(a.x.min(b.x), a.y.min(b.y)), max: v2(a.x.max(b.x), a.y.max(b.y)) }
    }
    pub fn around(c: Vec2, half: f64) -> Aabb {
        Aabb { min: c - v2(half, half), max: c + v2(half, half) }
    }
    pub fn union(self, o: Aabb) -> Aabb {
        Aabb {
            min: v2(self.min.x.min(o.min.x), self.min.y.min(o.min.y)),
            max: v2(self.max.x.max(o.max.x), self.max.y.max(o.max.y)),
        }
    }
    pub fn inflate(self, d: f64) -> Aabb {
        Aabb { min: self.min - v2(d, d), max: self.max + v2(d, d) }
    }
    pub fn contains_point(&self, p: Vec2) -> bool {
        p.x >= self.min.x && p.x <= self.max.x && p.y >= self.min.y && p.y <= self.max.y
    }
    pub fn contains(&self, o: &Aabb) -> bool {
        self.contains_point(o.min) && self.contains_point(o.max)
    }
    pub fn intersects(&self, o: &Aabb) -> bool {
        self.min.x <= o.max.x && o.min.x <= self.max.x && self.min.y <= o.max.y && o.min.y <= self.max.y
    }
    pub fn center(&self) -> Vec2 {
        self.min.mid(self.max)
    }
    pub fn size(&self) -> Vec2 {
        self.max - self.min
    }
    /// The four edges, counter-clockwise from the bottom edge.
    pub fn edges(&self) -> [(Vec2, Vec2); 4] {
        let (a, b, c, d) = (self.min, v2(self.max.x, self.min.y), self.max, v2(self.min.x, self.max.y));
        [(a, b), (b, c), (c, d), (d, a)]
    }
}

// ---------------------------------------------------------------- distances

/// Parameter t (clamped to 0..1) of the point on segment ab closest to p.
pub fn segment_closest_param(a: Vec2, b: Vec2, p: Vec2) -> f64 {
    let d = b - a;
    let l2 = d.len_sq();
    if l2 == 0.0 {
        return 0.0;
    }
    ((p - a).dot(d) / l2).clamp(0.0, 1.0)
}

pub fn segment_distance(a: Vec2, b: Vec2, p: Vec2) -> f64 {
    a.lerp(b, segment_closest_param(a, b, p)).dist(p)
}

/// Distance from p to the circumference of a circle.
pub fn circle_distance(c: Vec2, r: f64, p: Vec2) -> f64 {
    (p.dist(c) - r).abs()
}

// ------------------------------------------------------------ intersections

/// Result of intersecting two infinite lines `p + t·r` and `q + u·s`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineLine {
    /// Unique intersection at parameters (t, u).
    Point {
        t: f64,
        u: f64,
    },
    Parallel,
    Collinear,
}

/// Intersect two infinite lines given as `p0→p1` and `q0→q1`. Parameters are in units of
/// each segment's length (0 at the first point, 1 at the second), so callers decide whether
/// they care about bounded or "apparent" intersections (TRIM/EXTEND need both).
pub fn line_line(p0: Vec2, p1: Vec2, q0: Vec2, q1: Vec2) -> LineLine {
    let r = p1 - p0;
    let s = q1 - q0;
    let denom = r.cross(s);
    let qp = q0 - p0;
    if denom.abs() <= REL_EPS * r.len() * s.len() {
        // Parallel: collinear when q0 lies on line p.
        let off = qp.cross(r).abs();
        return if off <= REL_EPS * r.len() * (qp.len() + r.len()) { LineLine::Collinear } else { LineLine::Parallel };
    }
    LineLine::Point { t: qp.cross(s) / denom, u: qp.cross(r) / denom }
}

/// Bounded segment/segment intersection point, if any.
pub fn segment_segment(p0: Vec2, p1: Vec2, q0: Vec2, q1: Vec2) -> Option<Vec2> {
    const E: f64 = 1e-12;
    match line_line(p0, p1, q0, q1) {
        LineLine::Point { t, u } if (-E..=1.0 + E).contains(&t) && (-E..=1.0 + E).contains(&u) => Some(p0.lerp(p1, t)),
        _ => None,
    }
}

/// Intersect the infinite line `a→b` with a circle. Returns line parameters (0..1 spans a→b),
/// sorted ascending. One value means tangency.
///
/// Uses the foot-of-perpendicular form rather than the raw quadratic formula: it stays
/// accurate when the line is far from the origin or nearly tangent.
pub fn line_circle(a: Vec2, b: Vec2, c: Vec2, r: f64) -> Vec<f64> {
    let d = b - a;
    let len = d.len();
    if len == 0.0 {
        return vec![];
    }
    let dir = d / len;
    let t_foot = (c - a).dot(dir); // distance along the line to the foot point
    let foot = a + dir * t_foot;
    let h = foot.dist(c);
    let tol = REL_EPS * r.max(1.0);
    if h > r + tol {
        vec![]
    } else if (h - r).abs() <= tol {
        vec![t_foot / len]
    } else {
        let half = (r * r - h * h).sqrt();
        vec![(t_foot - half) / len, (t_foot + half) / len]
    }
}

/// Intersection points of two circles (0, 1 for tangency, or 2).
pub fn circle_circle(c1: Vec2, r1: f64, c2: Vec2, r2: f64) -> Vec<Vec2> {
    let d = c1.dist(c2);
    let tol = REL_EPS * (r1 + r2).max(1.0);
    if d <= tol || d > r1 + r2 + tol || d < (r1 - r2).abs() - tol {
        return vec![]; // concentric, separate, or one inside the other
    }
    let u = (c2 - c1) / d;
    let a = (r1 * r1 - r2 * r2 + d * d) / (2.0 * d);
    let h2 = r1 * r1 - a * a;
    let base = c1 + u * a;
    if h2 <= tol * tol.max(r1) {
        return vec![base];
    }
    let h = h2.sqrt();
    vec![base + u.perp() * h, base - u.perp() * h]
}

/// Circle through three points (center, radius), or None if they are collinear.
pub fn circle_from_3_points(a: Vec2, b: Vec2, c: Vec2) -> Option<(Vec2, f64)> {
    let ab = b - a;
    let ac = c - a;
    let d = 2.0 * ab.cross(ac);
    let scale = ab.len() * ac.len();
    if d.abs() <= REL_EPS * scale || scale == 0.0 {
        return None;
    }
    // Solve |x-a|² = |x-b|² = |x-c|² relative to a.
    let ab2 = ab.len_sq();
    let ac2 = ac.len_sq();
    let ux = (ac.y * ab2 - ab.y * ac2) / d;
    let uy = (ab.x * ac2 - ac.x * ab2) / d;
    let off = v2(ux, uy);
    Some((a + off, off.len()))
}

/// Does the (closed) segment ab touch the rectangle's boundary or interior?
pub fn segment_touches_rect(a: Vec2, b: Vec2, r: &Aabb) -> bool {
    r.contains_point(a) || r.contains_point(b) || r.edges().iter().any(|&(p, q)| segment_segment(a, b, p, q).is_some())
}

/// Does any part of the circumference of circle (c, radius) lie in the rectangle?
pub fn circle_touches_rect(c: Vec2, radius: f64, r: &Aabb) -> bool {
    // Circle touches the rect iff the rect contains points both inside-or-on and
    // outside-or-on the circle: nearest rect point within r, farthest corner beyond r.
    let nearest = v2(c.x.clamp(r.min.x, r.max.x), c.y.clamp(r.min.y, r.max.y));
    let far_x = if (c.x - r.min.x).abs() > (c.x - r.max.x).abs() { r.min.x } else { r.max.x };
    let far_y = if (c.y - r.min.y).abs() > (c.y - r.max.y).abs() { r.min.y } else { r.max.y };
    nearest.dist(c) <= radius && v2(far_x, far_y).dist(c) >= radius
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }
    fn vclose(a: Vec2, b: Vec2) -> bool {
        a.dist(b) < 1e-9
    }

    #[test]
    fn line_line_cases() {
        let LineLine::Point { t, u } = line_line(v2(0., 0.), v2(10., 0.), v2(5., -5.), v2(5., 5.)) else { panic!() };
        assert!(close(t, 0.5) && close(u, 0.5));
        // Apparent intersection beyond the segments.
        let LineLine::Point { t, .. } = line_line(v2(0., 0.), v2(1., 0.), v2(5., 1.), v2(5., 2.)) else { panic!() };
        assert!(close(t, 5.0));
        assert_eq!(line_line(v2(0., 0.), v2(1., 0.), v2(0., 1.), v2(1., 1.)), LineLine::Parallel);
        assert_eq!(line_line(v2(0., 0.), v2(1., 0.), v2(3., 0.), v2(4., 0.)), LineLine::Collinear);
        assert!(segment_segment(v2(0., 0.), v2(1., 0.), v2(5., 1.), v2(5., 2.)).is_none());
    }

    #[test]
    fn line_circle_cases() {
        let ts = line_circle(v2(-10., 0.), v2(10., 0.), v2(0., 0.), 5.0);
        assert_eq!(ts.len(), 2);
        assert!(close(ts[0], 0.25) && close(ts[1], 0.75));
        assert_eq!(line_circle(v2(-10., 5.), v2(10., 5.), v2(0., 0.), 5.0).len(), 1); // tangent
        assert!(line_circle(v2(-10., 6.), v2(10., 6.), v2(0., 0.), 5.0).is_empty());
        // Far from origin: precision must hold.
        let o = v2(1e7, 1e7);
        let ts = line_circle(o + v2(-10., 3.), o + v2(10., 3.), o, 5.0);
        let p = (o + v2(-10., 3.)).lerp(o + v2(10., 3.), ts[1]);
        assert!(close(p.dist(o), 5.0));
    }

    #[test]
    fn circle_circle_cases() {
        let pts = circle_circle(v2(0., 0.), 5.0, v2(8., 0.), 5.0);
        assert_eq!(pts.len(), 2);
        assert!(vclose(pts[0], v2(4., 3.)) || vclose(pts[0], v2(4., -3.)));
        assert_eq!(circle_circle(v2(0., 0.), 5.0, v2(10., 0.), 5.0).len(), 1);
        assert!(circle_circle(v2(0., 0.), 5.0, v2(0., 0.), 3.0).is_empty());
        assert!(circle_circle(v2(0., 0.), 5.0, v2(1., 0.), 1.0).is_empty());
    }

    #[test]
    fn three_point_circle() {
        let (c, r) = circle_from_3_points(v2(5., 0.), v2(0., 5.), v2(-5., 0.)).unwrap();
        assert!(vclose(c, v2(0., 0.)) && close(r, 5.0));
        assert!(circle_from_3_points(v2(0., 0.), v2(1., 1.), v2(2., 2.)).is_none());
    }

    #[test]
    fn distances_and_rect_tests() {
        assert!(close(segment_distance(v2(0., 0.), v2(10., 0.), v2(5., 3.)), 3.0));
        assert!(close(segment_distance(v2(0., 0.), v2(10., 0.), v2(13., 4.)), 5.0));
        assert!(close(circle_distance(v2(0., 0.), 5.0, v2(0., 7.)), 2.0));
        let r = Aabb::from_points(v2(0., 0.), v2(10., 10.));
        assert!(segment_touches_rect(v2(-5., 5.), v2(15., 5.), &r));
        assert!(!segment_touches_rect(v2(-5., 11.), v2(15., 11.), &r));
        assert!(circle_touches_rect(v2(0., 0.), 5.0, &r));
        assert!(!circle_touches_rect(v2(5., 5.), 50.0, &r)); // rect fully inside the circle
        assert!(circle_touches_rect(v2(5., 5.), 1.0, &r)); // circumference inside the rect
    }
}
