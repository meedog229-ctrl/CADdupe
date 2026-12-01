//! Curve primitives — the vocabulary every geometric query is written in.
//!
//! Every entity decomposes into [`Prim`]s: line segments, circular arcs (a full circle is an
//! arc with sweep 2π), elliptical arcs, and NURBS splines. Snapping, picking, intersections
//! and (later) TRIM/EXTEND/OFFSET are implemented once against these four.
//!
//! Strategy: closed-form wherever the math is clean (segment/arc combinations, segment ×
//! ellipse via an affine map to the unit circle, tangents to ellipses likewise), and a robust
//! generic numeric path elsewhere (flatten → candidate → Newton refinement on the true curves).

use crate::geom::{circle_circle, line_circle, segment_closest_param, segment_segment, v2, Aabb, Vec2};
use crate::nurbs::Nurbs;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// Angle tolerance (radians) for "is this angle inside the arc".
const ANG_EPS: f64 = 1e-9;

pub fn normalize_angle(a: f64) -> f64 {
    let r = a.rem_euclid(TAU);
    if r >= TAU {
        0.0
    } else {
        r
    }
}

/// Is `theta` within the CCW sweep starting at `start`?
pub fn angle_in_sweep(theta: f64, start: f64, sweep: f64) -> bool {
    if sweep >= TAU - ANG_EPS {
        return true;
    }
    let d = normalize_angle(theta - start);
    d <= sweep + ANG_EPS || d >= TAU - ANG_EPS
}

/// CCW sweep from `start` to `end` in (0, 2π].
pub fn sweep_between(start: f64, end: f64) -> f64 {
    let s = normalize_angle(end - start);
    if s <= ANG_EPS {
        TAU
    } else {
        s
    }
}

/// Arc for a polyline bulge segment p0→p1 (bulge = tan(included/4), positive = CCW).
/// Returned as a CCW arc (center, radius, start, sweep), whichever way the segment runs.
pub fn bulge_arc(p0: Vec2, p1: Vec2, bulge: f64) -> Option<(Vec2, f64, f64, f64)> {
    let chord = p1 - p0;
    let c = chord.len();
    if bulge.abs() < 1e-12 || c == 0.0 {
        return None;
    }
    let theta = 4.0 * bulge.atan(); // signed included angle
    let (a, b, th) = if theta > 0.0 { (p0, p1, theta) } else { (p1, p0, -theta) };
    let center = arc_center_from_chord(a, b, th);
    let r = center.dist(a);
    Some((center, r, (a - center).angle(), th))
}

/// Center of the CCW arc from `a` to `b` with included angle `theta` ∈ (0, 2π).
pub fn arc_center_from_chord(a: Vec2, b: Vec2, theta: f64) -> Vec2 {
    let chord = b - a;
    let half = chord.len() / 2.0;
    let left = chord.perp() / chord.len();
    a.mid(b) + left * (half / (theta / 2.0).tan())
}

/// Bulge of the arc that leaves `p0` along `tangent` and ends at `p1` (tangent continuation).
pub fn tangent_bulge(p0: Vec2, tangent: Vec2, p1: Vec2) -> f64 {
    let chord = p1 - p0;
    let phi = tangent.cross(chord).atan2(tangent.dot(chord)); // signed angle tangent → chord
    (phi / 2.0).tan()
}

/// Unit tangent direction at the *end* of a bulge segment p0→p1.
pub fn bulge_end_tangent(p0: Vec2, p1: Vec2, bulge: f64) -> Option<Vec2> {
    let d = (p1 - p0).normalized()?;
    let half = 2.0 * bulge.atan(); // included/2
    Some(rotate(d, half))
}

pub fn rotate(v: Vec2, a: f64) -> Vec2 {
    let (s, c) = a.sin_cos();
    v2(v.x * c - v.y * s, v.x * s + v.y * c)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Prim<'a> {
    Seg(Vec2, Vec2),
    /// CCW from `start` through `sweep` ∈ (0, 2π]. Parameter = angle.
    Arc {
        c: Vec2,
        r: f64,
        start: f64,
        sweep: f64,
    },
    /// `c + major·cos t + minor·sin t`, minor = ratio·perp(major), t ∈ [t0, t1], t1 > t0.
    Ell {
        c: Vec2,
        major: Vec2,
        ratio: f64,
        t0: f64,
        t1: f64,
    },
    Spline(&'a Nurbs),
}

impl Prim<'_> {
    pub fn range(&self) -> (f64, f64) {
        match *self {
            Prim::Seg(..) => (0.0, 1.0),
            Prim::Arc { start, sweep, .. } => (start, start + sweep),
            Prim::Ell { t0, t1, .. } => (t0, t1),
            Prim::Spline(s) => s.domain(),
        }
    }

    pub fn point(&self, t: f64) -> Vec2 {
        match *self {
            Prim::Seg(a, b) => a.lerp(b, t),
            Prim::Arc { c, r, .. } => c + Vec2::from_polar(r, t),
            Prim::Ell { c, major, ratio, .. } => c + major * t.cos() + major.perp() * (ratio * t.sin()),
            Prim::Spline(s) => s.point(t),
        }
    }

    pub fn deriv(&self, t: f64) -> Vec2 {
        match *self {
            Prim::Seg(a, b) => b - a,
            Prim::Arc { r, .. } => v2(-r * t.sin(), r * t.cos()),
            Prim::Ell { major, ratio, .. } => -major * t.sin() + major.perp() * (ratio * t.cos()),
            Prim::Spline(s) => s.deriv(t),
        }
    }

    pub fn start_point(&self) -> Vec2 {
        self.point(self.range().0)
    }
    pub fn end_point(&self) -> Vec2 {
        self.point(self.range().1)
    }

    pub fn is_closed(&self) -> bool {
        match *self {
            Prim::Arc { sweep, .. } => sweep >= TAU - ANG_EPS,
            Prim::Ell { t0, t1, .. } => t1 - t0 >= TAU - ANG_EPS,
            Prim::Spline(s) => {
                let (a, b) = s.domain();
                s.point(a).dist(s.point(b)) < 1e-9 * (1.0 + s.point(a).len())
            }
            Prim::Seg(..) => false,
        }
    }

    /// Flatten into (parameter, point) pairs with chord error ≤ `tol` (first point included).
    pub fn flatten_params(&self, tol: f64) -> Vec<(f64, Vec2)> {
        let tol = tol.max(1e-12);
        let uniform = |n: usize| -> Vec<(f64, Vec2)> {
            let (a, b) = self.range();
            (0..=n)
                .map(|i| {
                    let t = a + (b - a) * i as f64 / n as f64;
                    (t, self.point(t))
                })
                .collect()
        };
        match *self {
            Prim::Seg(a, b) => vec![(0.0, a), (1.0, b)],
            Prim::Arc { r, sweep, .. } => uniform(arc_segments(r, sweep, tol)),
            Prim::Ell { major, t0, t1, .. } => uniform(arc_segments(major.len(), t1 - t0, tol)),
            Prim::Spline(s) => s.flatten_params(tol),
        }
    }

    pub fn flatten(&self, tol: f64) -> Vec<Vec2> {
        self.flatten_params(tol).into_iter().map(|(_, p)| p).collect()
    }

    pub fn bbox(&self) -> Aabb {
        match *self {
            Prim::Seg(a, b) => Aabb::from_points(a, b),
            Prim::Arc { c, r, start, sweep } => {
                let mut b = Aabb::from_points(self.start_point(), self.end_point());
                for k in 0..4 {
                    let a = k as f64 * FRAC_PI_2;
                    if angle_in_sweep(a, start, sweep) {
                        b = b.union(Aabb::from_points(c + Vec2::from_polar(r, a), c + Vec2::from_polar(r, a)));
                    }
                }
                b
            }
            Prim::Ell { major, ratio, t0, t1, .. } => {
                // x(t) = cx + Mx cos t − r·My sin t has extremes at t = atan2(−r·My, Mx) (+π); same for y.
                let mut b = Aabb::from_points(self.start_point(), self.end_point());
                let minor = major.perp() * ratio;
                for base in [minor.x.atan2(major.x), minor.y.atan2(major.y)] {
                    for t in [base, base + PI] {
                        for t in [t - TAU, t, t + TAU] {
                            if t >= t0 && t <= t1 {
                                let p = self.point(t);
                                b = b.union(Aabb::from_points(p, p));
                            }
                        }
                    }
                }
                b
            }
            Prim::Spline(s) => {
                // The control polygon bounds the curve (convex hull property) — cheap and safe.
                let mut it = s.ctrl.iter();
                let first = *it.next().unwrap();
                it.fold(Aabb::from_points(first, first), |b, &p| b.union(Aabb::from_points(p, p)))
            }
        }
    }

    /// Closest point on the primitive: (parameter, point).
    pub fn closest(&self, p: Vec2) -> (f64, Vec2) {
        match *self {
            Prim::Seg(a, b) => {
                let t = segment_closest_param(a, b, p);
                (t, a.lerp(b, t))
            }
            Prim::Arc { c, start, sweep, .. } => {
                let th = (p - c).angle();
                if p != c && angle_in_sweep(th, start, sweep) {
                    let t = start + normalize_angle(th - start);
                    let t = if t > start + sweep { start + sweep } else { t };
                    (t, self.point(t))
                } else {
                    let (s, e) = (self.start_point(), self.end_point());
                    if s.dist(p) <= e.dist(p) {
                        (start, s)
                    } else {
                        (start + sweep, e)
                    }
                }
            }
            _ => self.closest_numeric(p),
        }
    }

    fn closest_numeric(&self, p: Vec2) -> (f64, Vec2) {
        let samples = self.samples();
        let mut best = 0;
        for i in 1..samples.len() {
            if samples[i].dist(p) < samples[best].dist(p) {
                best = i;
            }
        }
        let ts = self.sample_params();
        let lo = ts[best.saturating_sub(1)];
        let hi = ts[(best + 1).min(ts.len() - 1)];
        let t = golden_min(|t| self.point(t).dist(p), lo, hi);
        (t, self.point(t))
    }

    fn sample_params(&self) -> Vec<f64> {
        let (a, b) = self.range();
        match *self {
            Prim::Spline(s) => {
                let bps = s.breakpoints();
                let mut out = vec![a];
                for w in bps.windows(2) {
                    for i in 1..=16 {
                        out.push(w[0] + (w[1] - w[0]) * i as f64 / 16.0);
                    }
                }
                out
            }
            _ => (0..=128).map(|i| a + (b - a) * i as f64 / 128.0).collect(),
        }
    }

    fn samples(&self) -> Vec<Vec2> {
        self.sample_params().into_iter().map(|t| self.point(t)).collect()
    }

    pub fn distance_to(&self, p: Vec2) -> f64 {
        self.closest(p).1.dist(p)
    }

    /// Feet of perpendiculars dropped from `from` onto the primitive.
    pub fn perpendicular_feet(&self, from: Vec2) -> Vec<Vec2> {
        match *self {
            Prim::Seg(a, b) => {
                let d = b - a;
                if d.len_sq() == 0.0 {
                    return vec![];
                }
                let t = (from - a).dot(d) / d.len_sq();
                if (-1e-12..=1.0 + 1e-12).contains(&t) {
                    vec![a.lerp(b, t)]
                } else {
                    vec![]
                }
            }
            Prim::Arc { c, r, start, sweep } => {
                let Some(dir) = (from - c).normalized() else { return vec![] };
                [dir, -dir].into_iter().filter(|d| angle_in_sweep(d.angle(), start, sweep)).map(|d| c + d * r).collect()
            }
            _ => {
                let (a, b) = self.range();
                roots(|t| (self.point(t) - from).dot(self.deriv(t)), &self.sample_params(), a, b)
                    .into_iter()
                    .map(|t| self.point(t))
                    .collect()
            }
        }
    }

    /// Points where a line from `from` touches the primitive tangentially.
    pub fn tangent_points(&self, from: Vec2) -> Vec<Vec2> {
        match *self {
            Prim::Seg(..) => vec![],
            Prim::Arc { c, r, start, sweep } => {
                // Thales: tangent points lie on the circle with diameter from–center.
                if from.dist(c) <= r {
                    return vec![];
                }
                circle_circle(from.mid(c), from.dist(c) / 2.0, c, r)
                    .into_iter()
                    .filter(|p| angle_in_sweep((*p - c).angle(), start, sweep))
                    .collect()
            }
            Prim::Ell { c, major, ratio, t0, t1 } => {
                // Tangency survives affine maps: solve against the unit circle, then map back.
                let q = ell_to_unit(c, major, ratio, from);
                let d = q.len();
                if d <= 1.0 {
                    return vec![];
                }
                let base = q.angle();
                let off = (1.0 / d).acos();
                [base + off, base - off]
                    .into_iter()
                    .filter_map(|t| param_in(t, t0, t1))
                    .map(|t| self.point(t))
                    .collect()
            }
            Prim::Spline(_) => {
                let (a, b) = self.range();
                roots(|t| (self.point(t) - from).cross(self.deriv(t)), &self.sample_params(), a, b)
                    .into_iter()
                    .map(|t| self.point(t))
                    .collect()
            }
        }
    }
}

/// Number of chords for a circular sweep so the sagitta stays below `tol`.
pub fn arc_segments(r: f64, sweep: f64, tol: f64) -> usize {
    if r <= tol {
        return 4;
    }
    let step = 2.0 * (1.0 - tol / r).clamp(-1.0, 1.0).acos();
    ((sweep.abs() / step).ceil() as usize).clamp(4, 4096)
}

/// Map a point into the ellipse's unit-circle frame.
fn ell_to_unit(c: Vec2, major: Vec2, ratio: f64, p: Vec2) -> Vec2 {
    let q = p - c;
    let minor = major.perp() * ratio;
    v2(q.dot(major) / major.len_sq(), q.dot(minor) / minor.len_sq())
}

/// The representative of angle `t` (mod 2π) that lies in [t0, t1], if any.
fn param_in(t: f64, t0: f64, t1: f64) -> Option<f64> {
    let base = t0 + normalize_angle(t - t0);
    if base <= t1 + ANG_EPS {
        Some(base.min(t1))
    } else if (t0 + TAU - base) < ANG_EPS {
        Some(t0)
    } else {
        None
    }
}

/// Golden-section minimisation of a unimodal function on [lo, hi].
fn golden_min(f: impl Fn(f64) -> f64, mut lo: f64, mut hi: f64) -> f64 {
    const G: f64 = 0.618_033_988_749_894_9;
    let mut x1 = hi - G * (hi - lo);
    let mut x2 = lo + G * (hi - lo);
    let (mut f1, mut f2) = (f(x1), f(x2));
    for _ in 0..80 {
        if f1 < f2 {
            hi = x2;
            x2 = x1;
            f2 = f1;
            x1 = hi - G * (hi - lo);
            f1 = f(x1);
        } else {
            lo = x1;
            x1 = x2;
            f1 = f2;
            x2 = lo + G * (hi - lo);
            f2 = f(x2);
        }
    }
    0.5 * (lo + hi)
}

/// Roots of `f` on [a, b] found by bracketing sign changes between samples and bisecting.
fn roots(f: impl Fn(f64) -> f64, samples: &[f64], a: f64, b: f64) -> Vec<f64> {
    let mut out: Vec<f64> = vec![];
    let push = |out: &mut Vec<f64>, t: f64| {
        if out.last().is_none_or(|l| (t - l).abs() > 1e-9 * (b - a)) {
            out.push(t);
        }
    };
    let mut prev = (samples[0], f(samples[0]));
    if prev.1 == 0.0 {
        push(&mut out, prev.0);
    }
    for &t in &samples[1..] {
        let ft = f(t);
        if ft == 0.0 {
            push(&mut out, t);
        } else if prev.1 * ft < 0.0 {
            let (mut lo, mut hi, mut flo) = (prev.0, t, prev.1);
            for _ in 0..80 {
                let m = 0.5 * (lo + hi);
                let fm = f(m);
                if fm * flo <= 0.0 {
                    hi = m;
                } else {
                    lo = m;
                    flo = fm;
                }
            }
            push(&mut out, 0.5 * (lo + hi));
        }
        prev = (t, ft);
    }
    out
}

/// All bounded intersection points between two primitives.
pub fn intersect(a: &Prim, b: &Prim) -> Vec<Vec2> {
    use Prim::*;
    match (*a, *b) {
        (Seg(p0, p1), Seg(q0, q1)) => segment_segment(p0, p1, q0, q1).into_iter().collect(),
        (Seg(p0, p1), Arc { c, r, start, sweep }) | (Arc { c, r, start, sweep }, Seg(p0, p1)) => {
            line_circle(p0, p1, c, r)
                .into_iter()
                .filter(|t| (-1e-12..=1.0 + 1e-12).contains(t))
                .map(|t| p0.lerp(p1, t))
                .filter(|p| angle_in_sweep((*p - c).angle(), start, sweep))
                .collect()
        }
        (Arc { c: c1, r: r1, start: s1, sweep: w1 }, Arc { c: c2, r: r2, start: s2, sweep: w2 }) => {
            circle_circle(c1, r1, c2, r2)
                .into_iter()
                .filter(|p| angle_in_sweep((*p - c1).angle(), s1, w1) && angle_in_sweep((*p - c2).angle(), s2, w2))
                .collect()
        }
        (Seg(p0, p1), Ell { c, major, ratio, t0, t1 }) | (Ell { c, major, ratio, t0, t1 }, Seg(p0, p1)) => {
            // Affine map: ellipse → unit circle, segment → segment (parameters preserved).
            let (u0, u1) = (ell_to_unit(c, major, ratio, p0), ell_to_unit(c, major, ratio, p1));
            line_circle(u0, u1, Vec2::ZERO, 1.0)
                .into_iter()
                .filter(|t| (-1e-12..=1.0 + 1e-12).contains(t))
                .filter(|&t| param_in(u0.lerp(u1, t).angle(), t0, t1).is_some())
                .map(|t| p0.lerp(p1, t))
                .collect()
        }
        _ => intersect_numeric(a, b),
    }
}

/// Generic path: flatten both curves, intersect the polylines, then Newton-refine each
/// candidate on the true curves by solving A(s) − B(t) = 0.
fn intersect_numeric(a: &Prim, b: &Prim) -> Vec<Vec2> {
    let scale = a.bbox().union(b.bbox()).size().len().max(1e-9);
    let tol = scale * 1e-4;
    let fa = a.flatten_params(tol);
    let fb = b.flatten_params(tol);
    let mut out: Vec<Vec2> = vec![];
    for wa in fa.windows(2) {
        let ba = Aabb::from_points(wa[0].1, wa[1].1).inflate(tol);
        for wb in fb.windows(2) {
            if !ba.intersects(&Aabb::from_points(wb[0].1, wb[1].1).inflate(tol)) {
                continue;
            }
            let crate::geom::LineLine::Point { t: ta, u: tb } =
                crate::geom::line_line(wa[0].1, wa[1].1, wb[0].1, wb[1].1)
            else {
                continue;
            };
            if !(-0.5..=1.5).contains(&ta) || !(-0.5..=1.5).contains(&tb) {
                continue;
            }
            let s0 = wa[0].0 + (wa[1].0 - wa[0].0) * ta.clamp(0.0, 1.0);
            let t0 = wb[0].0 + (wb[1].0 - wb[0].0) * tb.clamp(0.0, 1.0);
            if let Some(p) = newton(a, b, s0, t0, scale) {
                if out.iter().all(|q| q.dist(p) > scale * 1e-8) {
                    out.push(p);
                }
            }
        }
    }
    out
}

fn newton(a: &Prim, b: &Prim, mut s: f64, mut t: f64, scale: f64) -> Option<Vec2> {
    let (ra, rb) = (a.range(), b.range());
    for _ in 0..30 {
        let f = a.point(s) - b.point(t);
        if f.len() < scale * 1e-12 {
            break;
        }
        let (da, db) = (a.deriv(s), -b.deriv(t));
        let det = da.cross(db);
        if det.abs() < 1e-300 {
            return None;
        }
        // Solve [da db]·[ds dt]ᵀ = −f.
        let ds = -f.cross(db) / det;
        let dt = -da.cross(f) / det;
        s = (s + ds).clamp(ra.0, ra.1);
        t = (t + dt).clamp(rb.0, rb.1);
    }
    let (pa, pb) = (a.point(s), b.point(t));
    (pa.dist(pb) < scale * 1e-9).then(|| pa.mid(pb))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nurbs;

    fn close(a: Vec2, b: Vec2) -> bool {
        a.dist(b) < 1e-7
    }

    #[test]
    fn angles() {
        assert!(angle_in_sweep(0.1, 0.0, 0.5));
        assert!(!angle_in_sweep(0.6, 0.0, 0.5));
        assert!(angle_in_sweep(0.1, 6.0, 1.0)); // wraps through 0
        assert!((sweep_between(3.0 * FRAC_PI_2, FRAC_PI_2) - PI).abs() < 1e-12);
        assert!((sweep_between(1.0, 1.0) - TAU).abs() < 1e-12);
    }

    #[test]
    fn bulges() {
        // Semicircle CCW from (1,0) to (-1,0): bulge 1, center origin, sweep π, passes (0,1).
        let (c, r, s, w) = bulge_arc(v2(1., 0.), v2(-1., 0.), 1.0).unwrap();
        assert!(close(c, v2(0., 0.)) && (r - 1.0).abs() < 1e-12 && s.abs() < 1e-12 && (w - PI).abs() < 1e-12);
        // Negative bulge: CW from (1,0) to (-1,0) passes (0,-1).
        let (c, _, s, w) = bulge_arc(v2(1., 0.), v2(-1., 0.), -1.0).unwrap();
        let mid = c + Vec2::from_polar(1.0, s + w / 2.0);
        assert!(close(mid, v2(0., -1.)));
        // Tangent continuation from a horizontal line, quarter circle up and left.
        let b = tangent_bulge(v2(0., 0.), v2(1., 0.), v2(1., 1.));
        assert!((b - (PI / 8.0).tan()).abs() < 1e-12);
        let t = bulge_end_tangent(v2(0., 0.), v2(1., 1.), b).unwrap();
        assert!(close(t, v2(0., 1.)));
    }

    #[test]
    fn arc_bbox_and_closest() {
        let arc = Prim::Arc { c: v2(0., 0.), r: 2.0, start: 0.0, sweep: PI };
        let b = arc.bbox();
        assert!(close(b.min, v2(-2., 0.)) && close(b.max, v2(2., 2.)));
        assert!(close(arc.closest(v2(0., 5.)).1, v2(0., 2.)));
        assert!(close(arc.closest(v2(1., -5.)).1, v2(2., 0.)), "outside the sweep → nearest end");
    }

    #[test]
    fn ellipse_queries() {
        let e = Prim::Ell { c: v2(0., 0.), major: v2(4., 0.), ratio: 0.5, t0: 0.0, t1: TAU };
        let b = e.bbox();
        assert!(close(b.min, v2(-4., -2.)) && close(b.max, v2(4., 2.)));
        // Rotated ellipse bbox: major along 45°.
        let r = Prim::Ell { c: v2(0., 0.), major: v2(3., 3.), ratio: 1.0 / 3.0, t0: 0.0, t1: TAU };
        let rb = r.bbox();
        let brute = r.flatten(1e-6).into_iter().fold(f64::MIN, |m, p| m.max(p.x));
        assert!((rb.max.x - brute).abs() < 1e-5);
        // Segment × ellipse via the affine map.
        let pts = intersect(&Prim::Seg(v2(-10., 0.), v2(10., 0.)), &e);
        assert_eq!(pts.len(), 2);
        assert!(pts.iter().any(|p| close(*p, v2(4., 0.))));
        assert!(close(e.closest(v2(0., 7.)).1, v2(0., 2.)));
        // Tangents from (0, 4) touch where y = 1 (unit-circle tangent points at y = 1/2 · 2).
        let tps = e.tangent_points(v2(0., 4.));
        assert_eq!(tps.len(), 2);
        for p in tps {
            assert!((p.y - 1.0).abs() < 1e-9);
            let d = e.deriv(e.closest(p).0);
            assert!((p - v2(0., 4.)).cross(d).abs() < 1e-6);
        }
        assert_eq!(e.perpendicular_feet(v2(0., 0.5)).len(), 4); // inside the evolute → 4 normals
    }

    #[test]
    fn numeric_intersections_match_analytic() {
        // Ellipse × arc has no closed form here; check against the true curves.
        let e = Prim::Ell { c: v2(0., 0.), major: v2(4., 0.), ratio: 0.5, t0: 0.0, t1: TAU };
        let a = Prim::Arc { c: v2(4., 0.), r: 2.0, start: 0.0, sweep: TAU };
        let pts = intersect(&e, &a);
        assert_eq!(pts.len(), 2);
        for p in &pts {
            assert!((p.dist(v2(4., 0.)) - 2.0).abs() < 1e-9);
            assert!(e.distance_to(*p) < 1e-9);
        }
        // Spline × segment.
        let s = nurbs::interpolate(&[v2(0., -5.), v2(5., 5.), v2(10., -5.), v2(15., 5.)]).unwrap();
        let sp = Prim::Spline(&s);
        let hits = intersect(&sp, &Prim::Seg(v2(-1., 0.), v2(16., 0.)));
        assert_eq!(hits.len(), 3);
        for h in hits {
            assert!(h.y.abs() < 1e-9 && sp.distance_to(h) < 1e-9);
        }
        // Spline perpendicular from a point straight above the middle hump.
        let feet = sp.perpendicular_feet(v2(5., 20.));
        assert!(!feet.is_empty());
    }

    #[test]
    fn tangent_to_circle() {
        let c = Prim::Arc { c: v2(0., 0.), r: 1.0, start: 0.0, sweep: TAU };
        let t = c.tangent_points(v2(2., 0.));
        assert_eq!(t.len(), 2);
        for p in t {
            assert!((p.x - 0.5).abs() < 1e-12);
        }
        assert!(c.tangent_points(v2(0.5, 0.)).is_empty());
        let feet = c.perpendicular_feet(v2(3., 0.));
        assert!(feet.iter().any(|p| close(*p, v2(1., 0.))) && feet.iter().any(|p| close(*p, v2(-1., 0.))));
    }
}
