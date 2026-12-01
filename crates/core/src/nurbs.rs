//! Non-uniform rational B-splines: evaluation, flattening and interpolation.
//!
//! Algorithms follow the standard textbook formulations (Piegl & Tiller, *The NURBS Book*):
//! span search, Cox–de Boor basis functions (A2.1/A2.2), and global curve interpolation
//! with chord-length parameters and knot averaging (A9.1).

use crate::geom::Vec2;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Nurbs {
    pub degree: usize,
    pub knots: Vec<f64>,
    pub ctrl: Vec<Vec2>,
    /// Empty = non-rational (all weights 1).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weights: Vec<f64>,
}

impl Nurbs {
    pub fn is_valid(&self) -> bool {
        let n = self.ctrl.len();
        let p = self.degree;
        p >= 1
            && n > p
            && self.knots.len() == n + p + 1
            && self.knots.windows(2).all(|w| w[0] <= w[1])
            && self.knots.iter().all(|k| k.is_finite())
            && self.ctrl.iter().all(|c| c.is_finite())
            && (self.weights.is_empty() || (self.weights.len() == n && self.weights.iter().all(|w| *w > 0.0)))
            && self.knots[p] < self.knots[n]
    }

    /// Parameter domain `[knots[p], knots[n]]`.
    pub fn domain(&self) -> (f64, f64) {
        (self.knots[self.degree], self.knots[self.ctrl.len()])
    }

    fn weight(&self, i: usize) -> f64 {
        self.weights.get(i).copied().unwrap_or(1.0)
    }

    /// Knot span index k with knots[k] <= u < knots[k+1], clamped to the domain.
    fn span(&self, u: f64) -> usize {
        let p = self.degree;
        let n = self.ctrl.len();
        if u >= self.knots[n] {
            // Last non-empty span.
            return (p..n).rev().find(|&k| self.knots[k] < self.knots[k + 1]).unwrap_or(p);
        }
        if u <= self.knots[p] {
            return (p..n).find(|&k| self.knots[k] < self.knots[k + 1]).unwrap_or(p);
        }
        // Binary search in [p, n).
        let (mut lo, mut hi) = (p, n);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if u < self.knots[mid] {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        lo
    }

    /// The p+1 non-zero basis functions at `u` in span `k` (Cox–de Boor, triangular scheme).
    fn basis(&self, k: usize, u: f64) -> Vec<f64> {
        basis_funs(&self.knots, self.degree, k, u)
    }

    pub fn point(&self, u: f64) -> Vec2 {
        let (t0, t1) = self.domain();
        let u = u.clamp(t0, t1);
        let k = self.span(u);
        let n = self.basis(k, u);
        let p = self.degree;
        let mut acc = Vec2::ZERO;
        let mut wsum = 0.0;
        for (j, nj) in n.iter().enumerate() {
            let i = k - p + j;
            let w = nj * self.weight(i);
            acc += self.ctrl[i] * w;
            wsum += w;
        }
        acc / wsum
    }

    /// First derivative by central differences. Accurate to ~1e-6 relative, which is plenty for
    /// Newton refinement (the residual we drive to zero is evaluated exactly).
    pub fn deriv(&self, u: f64) -> Vec2 {
        let (t0, t1) = self.domain();
        let h = (t1 - t0) * 1e-6;
        let a = (u - h).max(t0);
        let b = (u + h).min(t1);
        (self.point(b) - self.point(a)) / (b - a)
    }

    /// Distinct knot values inside the domain (span boundaries), including both ends.
    pub fn breakpoints(&self) -> Vec<f64> {
        let (t0, t1) = self.domain();
        let mut out = vec![t0];
        for &k in &self.knots {
            if k > *out.last().unwrap() && k <= t1 {
                out.push(k);
            }
        }
        out
    }

    /// Adaptive flattening: (parameter, point) pairs with chord error below `tol`.
    pub fn flatten_params(&self, tol: f64) -> Vec<(f64, Vec2)> {
        let tol = tol.max(1e-12);
        let mut out = vec![];
        let bps = self.breakpoints();
        for w in bps.windows(2) {
            // Start every span with 4 pieces so we never miss an S-bend whose midpoint is on the chord.
            for i in 0..4 {
                let a = w[0] + (w[1] - w[0]) * i as f64 / 4.0;
                let b = w[0] + (w[1] - w[0]) * (i + 1) as f64 / 4.0;
                if out.is_empty() {
                    out.push((a, self.point(a)));
                }
                self.subdivide(a, b, self.point(a), self.point(b), tol, 0, &mut out);
            }
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn subdivide(&self, a: f64, b: f64, pa: Vec2, pb: Vec2, tol: f64, depth: u32, out: &mut Vec<(f64, Vec2)>) {
        let m = 0.5 * (a + b);
        let pm = self.point(m);
        let err = crate::geom::segment_distance(pa, pb, pm);
        if depth < 14 && err > tol {
            self.subdivide(a, m, pa, pm, tol, depth + 1, out);
            self.subdivide(m, b, pm, pb, tol, depth + 1, out);
        } else {
            out.push((b, pb));
        }
    }
}

impl Nurbs {
    fn weight_or_1(&self, i: usize) -> f64 {
        self.weights.get(i).copied().unwrap_or(1.0)
    }

    /// Insert knot `u` once (Boehm's algorithm, in homogeneous coordinates so rational
    /// curves are handled exactly). The curve's shape does not change.
    pub fn insert_knot(&mut self, u: f64) {
        let p = self.degree;
        let s = self.knots.iter().filter(|&&x| x == u).count();
        if s >= p {
            return;
        }
        // Span in the *full* knot vector (`span()` clamps to the domain, which is wrong when
        // inserting at the end of an unclamped curve's domain).
        let Some(k) = self.knots.iter().rposition(|&x| x <= u).filter(|&k| k + 1 < self.knots.len()) else {
            return;
        };
        let rational = !self.weights.is_empty();
        let hw = |i: usize| -> (Vec2, f64) {
            let w = self.weight_or_1(i);
            (self.ctrl[i] * w, w)
        };
        let mut ctrl = Vec::with_capacity(self.ctrl.len() + 1);
        let mut weights = Vec::with_capacity(self.ctrl.len() + 1);
        for i in 0..=self.ctrl.len() {
            let (pw, w) = if i + p <= k {
                hw(i)
            } else if i > k - s {
                hw(i - 1)
            } else {
                let a = (u - self.knots[i]) / (self.knots[i + p] - self.knots[i]);
                let (p1, w1) = hw(i);
                let (p0, w0) = hw(i - 1);
                (p1 * a + p0 * (1.0 - a), w1 * a + w0 * (1.0 - a))
            };
            ctrl.push(pw / w);
            weights.push(w);
        }
        self.knots.insert(k + 1, u);
        self.ctrl = ctrl;
        self.weights = if rational { weights } else { vec![] };
    }

    fn multiplicity(&self, u: f64) -> usize {
        self.knots.iter().filter(|&&x| x == u).count()
    }

    /// The part of the curve between parameters `u0 < u1`, as a clamped NURBS.
    pub fn subcurve(&self, u0: f64, u1: f64) -> Option<Nurbs> {
        let (d0, d1) = self.domain();
        let (u0, u1) = (u0.clamp(d0, d1), u1.clamp(d0, d1));
        if u1 - u0 <= 1e-12 * (d1 - d0) {
            return None;
        }
        let p = self.degree;
        let mut c = self.clone();
        // Bring both parameters to multiplicity p (a clamped end already has p + 1).
        for u in [u0, u1] {
            while c.multiplicity(u) < p {
                c.insert_knot(u);
            }
        }
        let last_u0 = c.knots.iter().rposition(|&x| x == u0)?;
        let j = last_u0 + 1 - p; // C(u0) = P[j − 1]
        let m = c.knots.iter().position(|&x| x == u1)?; // C(u1) = P[m − 1]
        if j == 0 || m < j {
            return None;
        }
        let ctrl = c.ctrl[j - 1..m].to_vec();
        let weights = if c.weights.is_empty() { vec![] } else { c.weights[j - 1..m].to_vec() };
        let mut knots = vec![u0; p + 1];
        knots.extend_from_slice(&c.knots[j + p..m]);
        knots.extend(std::iter::repeat_n(u1, p + 1));
        let out = Nurbs { degree: p, knots, ctrl, weights };
        out.is_valid().then_some(out)
    }

    /// Append clamped `b` to clamped `self` (same degree, `self` ends where `b` starts).
    pub fn join(&self, b: &Nurbs) -> Option<Nurbs> {
        let p = self.degree;
        if b.degree != p {
            return None;
        }
        let (_, a1) = self.domain();
        let (b0, _) = b.domain();
        let shift = a1 - b0;
        let mut knots = self.knots[..self.knots.len() - 1].to_vec();
        knots.extend(b.knots[p + 1..].iter().map(|k| k + shift));
        let mut ctrl = self.ctrl.clone();
        ctrl.extend_from_slice(&b.ctrl[1..]);
        let weights = if self.weights.is_empty() && b.weights.is_empty() {
            vec![]
        } else {
            let mut w: Vec<f64> = (0..self.ctrl.len()).map(|i| self.weight_or_1(i)).collect();
            // Scale b's weights so the shared point has one weight (projective invariance).
            let k = w.last().copied().unwrap_or(1.0) / b.weight_or_1(0);
            w.extend((1..b.ctrl.len()).map(|i| b.weight_or_1(i) * k));
            w
        };
        let out = Nurbs { degree: p, knots, ctrl, weights };
        out.is_valid().then_some(out)
    }
}

/// Cox–de Boor basis functions N_{k-p..k, p}(u).
pub fn basis_funs(knots: &[f64], p: usize, k: usize, u: f64) -> Vec<f64> {
    let mut n = vec![0.0; p + 1];
    let mut left = vec![0.0; p + 1];
    let mut right = vec![0.0; p + 1];
    n[0] = 1.0;
    for j in 1..=p {
        left[j] = u - knots[k + 1 - j];
        right[j] = knots[k + j] - u;
        let mut saved = 0.0;
        for r in 0..j {
            let denom = right[r + 1] + left[j - r];
            let temp = if denom == 0.0 { 0.0 } else { n[r] / denom };
            n[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        n[j] = saved;
    }
    n
}

/// Clamped B-spline whose control polygon is `ctrl` (the "CV" drawing method).
pub fn clamped(ctrl: Vec<Vec2>, degree: usize) -> Option<Nurbs> {
    let n = ctrl.len();
    if n < 2 {
        return None;
    }
    let p = degree.min(n - 1).max(1);
    let mut knots = vec![0.0; p + 1];
    let inner = n - p - 1;
    for i in 1..=inner {
        knots.push(i as f64 / (inner + 1) as f64);
    }
    knots.extend(std::iter::repeat_n(1.0, p + 1));
    let s = Nurbs { degree: p, knots, ctrl, weights: vec![] };
    s.is_valid().then_some(s)
}

/// Closed (periodic) uniform B-spline through the control polygon `ctrl`.
pub fn periodic(ctrl: &[Vec2], degree: usize) -> Option<Nurbs> {
    let n = ctrl.len();
    if n < 3 {
        return None;
    }
    let p = degree.min(n - 1).max(1);
    let mut wrapped = ctrl.to_vec();
    wrapped.extend_from_slice(&ctrl[..p]);
    let m = wrapped.len();
    let knots = (0..m + p + 1).map(|i| i as f64).collect();
    let s = Nurbs { degree: p, knots, ctrl: wrapped, weights: vec![] };
    s.is_valid().then_some(s)
}

fn dedup(points: &[Vec2]) -> Vec<Vec2> {
    let mut out: Vec<Vec2> = vec![];
    for &p in points {
        if out.last().is_none_or(|q| q.dist(p) > 1e-12 * (1.0 + p.len())) {
            out.push(p);
        }
    }
    out
}

/// Open spline through every point (the "Fit" drawing method), degree min(3, n-1).
pub fn interpolate(points: &[Vec2]) -> Option<Nurbs> {
    let q = dedup(points);
    let n = q.len();
    if n < 2 {
        return None;
    }
    let p = 3.min(n - 1);
    // Chord-length parameters in [0, 1].
    let mut u = vec![0.0; n];
    let total: f64 = q.windows(2).map(|w| w[0].dist(w[1])).sum();
    for i in 1..n {
        u[i] = u[i - 1] + q[i - 1].dist(q[i]) / total;
    }
    u[n - 1] = 1.0;
    // Knot averaging keeps the system well conditioned (Schoenberg–Whitney satisfied).
    let mut knots = vec![0.0; p + 1];
    for j in 1..n - p {
        knots.push(u[j..j + p].iter().sum::<f64>() / p as f64);
    }
    knots.extend(std::iter::repeat_n(1.0, p + 1));
    let proto = Nurbs { degree: p, knots: knots.clone(), ctrl: vec![Vec2::ZERO; n], weights: vec![] };
    let mut a = vec![vec![0.0; n]; n];
    for (row, &uk) in u.iter().enumerate() {
        let k = proto.span(uk);
        for (j, b) in proto.basis(k, uk).into_iter().enumerate() {
            a[row][k - p + j] = b;
        }
    }
    let ctrl = solve(a, q)?;
    let s = Nurbs { degree: p, knots, ctrl, weights: vec![] };
    s.is_valid().then_some(s)
}

/// Closed C²-smooth cubic through every point (periodic interpolation).
pub fn interpolate_closed(points: &[Vec2]) -> Option<Nurbs> {
    let mut q = dedup(points);
    if q.len() > 1 && q[0].dist(*q.last().unwrap()) < 1e-12 * (1.0 + q[0].len()) {
        q.pop();
    }
    let n = q.len();
    if n < 3 {
        return None;
    }
    let p = 3;
    // Cumulative chord lengths, including the closing chord.
    let mut u = vec![0.0; n + 1];
    for i in 1..=n {
        u[i] = u[i - 1] + q[i - 1].dist(q[i % n]);
    }
    let period = u[n];
    // knots[3 + j] = u[j]; extend periodically by 3 on each side → n + 7 knots, n + 3 control points.
    let mut knots = vec![0.0; n + 7];
    knots[3..=n + 3].copy_from_slice(&u);
    for j in 1..=3 {
        knots[3 - j] = knots[3 + n - j] - period;
        knots[3 + n + j] = knots[3 + j] + period;
    }
    let proto = Nurbs { degree: p, knots: knots.clone(), ctrl: vec![Vec2::ZERO; n + 3], weights: vec![] };
    let mut a = vec![vec![0.0; n]; n];
    for (i, row) in a.iter_mut().enumerate() {
        let k = 3 + i; // u[i] == knots[k], so span k
        for (j, b) in proto.basis(k, u[i]).into_iter().enumerate() {
            row[(k - p + j) % n] += b;
        }
    }
    let mut ctrl = solve(a, q)?;
    ctrl.extend_from_within(..3);
    let s = Nurbs { degree: p, knots, ctrl, weights: vec![] };
    s.is_valid().then_some(s)
}

/// Dense Gaussian elimination with partial pivoting for A·X = B (X, B are point rows).
fn solve(mut a: Vec<Vec<f64>>, mut b: Vec<Vec2>) -> Option<Vec<Vec2>> {
    let n = b.len();
    for col in 0..n {
        let piv = (col..n).max_by(|&i, &j| a[i][col].abs().total_cmp(&a[j][col].abs()))?;
        if a[piv][col].abs() < 1e-14 {
            return None;
        }
        a.swap(col, piv);
        b.swap(col, piv);
        let (top, rest) = a.split_at_mut(col + 1);
        let pivot = &top[col];
        for (i, r) in rest.iter_mut().enumerate() {
            let f = r[col] / pivot[col];
            if f != 0.0 {
                for (x, p) in r[col..].iter_mut().zip(&pivot[col..]) {
                    *x -= f * p;
                }
                let bc = b[col];
                b[col + 1 + i] -= bc * f;
            }
        }
    }
    let mut x = vec![Vec2::ZERO; n];
    for row in (0..n).rev() {
        let mut acc = b[row];
        for k in row + 1..n {
            acc -= x[k] * a[row][k];
        }
        x[row] = acc / a[row][row];
    }
    Some(x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::v2;

    #[test]
    fn interpolation_passes_through_points() {
        let pts = vec![v2(0., 0.), v2(10., 5.), v2(20., -3.), v2(25., 10.), v2(40., 0.)];
        let s = interpolate(&pts).unwrap();
        assert_eq!(s.degree, 3);
        assert!(s.point(0.0).dist(pts[0]) < 1e-9);
        assert!(s.point(1.0).dist(pts[4]) < 1e-9);
        // Every fit point lies on the curve (closest flattened point within tolerance).
        let flat = s.flatten_params(1e-4);
        for p in &pts {
            let d = flat.windows(2).map(|w| crate::geom::segment_distance(w[0].1, w[1].1, *p)).fold(f64::MAX, f64::min);
            assert!(d < 1e-3, "fit point {p:?} off curve by {d}");
        }
        // Two points → straight line of degree 1.
        let l = interpolate(&[v2(0., 0.), v2(4., 2.)]).unwrap();
        assert_eq!(l.degree, 1);
        assert!(l.point(0.5).dist(v2(2., 1.)) < 1e-12);
    }

    #[test]
    fn closed_interpolation_is_closed_and_through_points() {
        let pts = vec![v2(0., 0.), v2(10., 0.), v2(10., 10.), v2(0., 10.)];
        let s = interpolate_closed(&pts).unwrap();
        let (t0, t1) = s.domain();
        assert!(s.point(t0).dist(s.point(t1)) < 1e-9, "closed");
        assert!(
            s.deriv(t0 + 1e-9).dist(s.deriv(t1 - 1e-9)) < 1e-3 * s.deriv(t0).len(),
            "tangent-continuous at the seam"
        );
        for (i, p) in pts.iter().enumerate() {
            assert!(s.point(s.knots[3 + i]).dist(*p) < 1e-9);
        }
    }

    #[test]
    fn cv_methods() {
        let ctrl = vec![v2(0., 0.), v2(5., 10.), v2(10., 0.), v2(15., 10.)];
        let s = clamped(ctrl.clone(), 3).unwrap();
        assert!(s.point(0.0).dist(ctrl[0]) < 1e-12 && s.point(1.0).dist(ctrl[3]) < 1e-12);
        let c = periodic(&ctrl, 3).unwrap();
        let (a, b) = c.domain();
        assert!(c.point(a).dist(c.point(b)) < 1e-9);
        // Rational: a quarter circle as a degree-2 NURBS.
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let q = Nurbs {
            degree: 2,
            knots: vec![0., 0., 0., 1., 1., 1.],
            ctrl: vec![v2(1., 0.), v2(1., 1.), v2(0., 1.)],
            weights: vec![1., w, 1.],
        };
        for i in 0..=10 {
            assert!((q.point(i as f64 / 10.0).len() - 1.0).abs() < 1e-12);
        }
    }

    #[test]
    fn knot_insertion_and_subcurves_preserve_shape() {
        let w = std::f64::consts::FRAC_1_SQRT_2;
        let curves = vec![
            interpolate(&[v2(0., 0.), v2(3., 8.), v2(9., -4.), v2(12., 2.), v2(15., 6.)]).unwrap(),
            periodic(&[v2(0., 0.), v2(5., 0.), v2(5., 5.), v2(0., 5.)], 3).unwrap(),
            Nurbs {
                degree: 2,
                knots: vec![0., 0., 0., 1., 1., 1.],
                ctrl: vec![v2(1., 0.), v2(1., 1.), v2(0., 1.)],
                weights: vec![1., w, 1.],
            },
        ];
        for c in curves {
            let (a, b) = c.domain();
            let mut ins = c.clone();
            ins.insert_knot(a + 0.37 * (b - a));
            ins.insert_knot(a + 0.37 * (b - a));
            let (s0, s1) = (a + 0.2 * (b - a), a + 0.8 * (b - a));
            let sub = c.subcurve(s0, s1).unwrap();
            for i in 0..=20 {
                let u = a + (b - a) * i as f64 / 20.0;
                assert!(ins.point(u).dist(c.point(u)) < 1e-9, "insertion changed the curve");
                let v = s0 + (s1 - s0) * i as f64 / 20.0;
                assert!(sub.point(v).dist(c.point(v)) < 1e-9, "subcurve differs at {v}");
            }
            // Split and re-join gives back the same geometry.
            let m = a + 0.5 * (b - a);
            let joined = c.subcurve(a, m).unwrap().join(&c.subcurve(m, b).unwrap()).unwrap();
            for i in 0..=20 {
                let u = a + (b - a) * i as f64 / 20.0;
                assert!(
                    joined.point(u).dist(c.point(u)) < 1e-9,
                    "deg {} rational {} u {u}: {:?} vs {:?}\nknots {:?}",
                    c.degree,
                    !c.weights.is_empty(),
                    joined.point(u),
                    c.point(u),
                    joined.knots
                );
            }
        }
    }

    #[test]
    fn flatten_tolerance_holds() {
        let s = interpolate(&[v2(0., 0.), v2(3., 8.), v2(9., -4.), v2(12., 2.)]).unwrap();
        let f = s.flatten_params(0.01);
        for w in f.windows(2) {
            let mid = s.point(0.5 * (w[0].0 + w[1].0));
            assert!(crate::geom::segment_distance(w[0].1, w[1].1, mid) < 0.011);
        }
    }
}
