//! Editing geometry: a parametric "path" view of every curve shape, and TRIM, EXTEND,
//! OFFSET, FILLET and CHAMFER built on it.
//!
//! **Path parameters** (`u`), one continuous range per shape:
//! - Line: 0..1. Circle: angle 0..2π (closed). Arc: angle offset from its start, 0..sweep.
//! - Ellipse: its own parameter t0..t1 (closed when full). Spline: its knot domain.
//! - Polyline: 0..segments, `i + f` meaning fraction `f` along segment `i` *in drawing
//!   direction* (for bulge arcs, `f` is the fraction of the included angle).
//!
//! With that, TRIM is: intersection points → parameters → keep the intervals that don't
//! contain the pick; EXTEND is: intersect the curve's natural continuation with boundaries.

use crate::curve::{bulge_arc, intersect, normalize_angle, sweep_between, Prim};
use crate::geom::{circle_circle, line_circle, line_line, segment_closest_param, v2, Aabb, LineLine, Vec2};
use crate::model::{PolyVertex, Shape};
use crate::nurbs;
use std::f64::consts::{PI, TAU};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PathInfo {
    pub start: f64,
    pub end: f64,
    pub closed: bool,
}

impl PathInfo {
    fn len(&self) -> f64 {
        self.end - self.start
    }
}

pub fn path_info(s: &Shape) -> Option<PathInfo> {
    let (start, end, closed) = match s {
        Shape::Line { .. } => (0.0, 1.0, false),
        Shape::Circle { .. } => (0.0, TAU, true),
        Shape::Arc { start, end, .. } => (0.0, sweep_between(*start, *end), false),
        Shape::Ellipse { start, end, .. } => {
            let t0 = normalize_angle(*start);
            let sw = sweep_between(*start, *end);
            (t0, t0 + sw, sw >= TAU - 1e-12)
        }
        Shape::Polyline { vertices, closed, .. } => {
            let n = vertices.len();
            (0.0, if *closed { n } else { n - 1 } as f64, *closed)
        }
        Shape::Spline { curve, .. } => {
            let (a, b) = curve.domain();
            (a, b, Prim::Spline(curve).is_closed())
        }
        Shape::Point { .. }
        | Shape::Text { .. }
        | Shape::MText { .. }
        | Shape::Insert { .. }
        | Shape::AttDef { .. }
        | Shape::Hatch { .. }
        | Shape::Dimension { .. }
        | Shape::Viewport { .. }
        | Shape::Image { .. } => return None,
    };
    Some(PathInfo { start, end, closed })
}

/// Point at fraction `f` along polyline segment p0→p1 with `bulge`, in drawing direction.
fn seg_point(p0: Vec2, p1: Vec2, bulge: f64, f: f64) -> Vec2 {
    match bulge_arc(p0, p1, bulge) {
        None => p0.lerp(p1, f),
        Some((c, r, ..)) => {
            let theta = 4.0 * bulge.atan();
            c + Vec2::from_polar(r, (p0 - c).angle() + f * theta)
        }
    }
}

/// Fraction along a polyline segment (drawing direction) of the point closest to `p`.
fn seg_param(p0: Vec2, p1: Vec2, bulge: f64, p: Vec2) -> (f64, Vec2) {
    match bulge_arc(p0, p1, bulge) {
        None => {
            let t = segment_closest_param(p0, p1, p);
            (t, p0.lerp(p1, t))
        }
        Some((c, r, start, sweep)) => {
            let (_, q) = Prim::Arc { c, r, start, sweep }.closest(p);
            let theta = 4.0 * bulge.atan();
            let a0 = (p0 - c).angle();
            let d =
                if theta > 0.0 { normalize_angle((q - c).angle() - a0) } else { normalize_angle(a0 - (q - c).angle()) };
            ((d / theta.abs()).clamp(0.0, 1.0), q)
        }
    }
}

fn poly_seg(vertices: &[PolyVertex], i: usize) -> (Vec2, Vec2, f64) {
    let n = vertices.len();
    (vertices[i % n].p, vertices[(i + 1) % n].p, vertices[i % n].bulge)
}

pub fn point_at(s: &Shape, u: f64) -> Vec2 {
    match s {
        Shape::Line { a, b } => a.lerp(*b, u),
        Shape::Circle { center, radius } => *center + Vec2::from_polar(*radius, u),
        Shape::Arc { center, radius, start, .. } => *center + Vec2::from_polar(*radius, start + u),
        Shape::Polyline { vertices, closed, .. } => {
            let nseg = if *closed { vertices.len() } else { vertices.len() - 1 };
            let i = (u.floor() as usize).min(nseg.saturating_sub(1));
            let (p0, p1, b) = poly_seg(vertices, i);
            seg_point(p0, p1, b, u - i as f64)
        }
        _ => {
            let pr = s.prims()[0];
            pr.point(u)
        }
    }
}

/// Path parameter of the point on the shape closest to `p`.
pub fn param_of(s: &Shape, p: Vec2) -> Option<f64> {
    let info = path_info(s)?;
    Some(match s {
        Shape::Line { a, b } => segment_closest_param(*a, *b, p),
        Shape::Circle { center, .. } => normalize_angle((p - *center).angle()),
        Shape::Arc { start, .. } => s.prims()[0].closest(p).0 - normalize_angle(*start),
        Shape::Polyline { vertices, .. } => {
            let nseg = info.end as usize;
            (0..nseg)
                .map(|i| {
                    let (p0, p1, b) = poly_seg(vertices, i);
                    let (f, q) = seg_param(p0, p1, b, p);
                    (i as f64 + f, q.dist(p))
                })
                .min_by(|a, b| a.1.total_cmp(&b.1))?
                .0
        }
        _ => s.prims()[0].closest(p).0,
    })
}

/// The piece of the shape from `u0` to `u1` (u0 < u1). On closed shapes `u1` may run past
/// the end, wrapping through the seam.
pub fn sub_shape(s: &Shape, u0: f64, u1: f64) -> Option<Shape> {
    let info = path_info(s)?;
    if u1 - u0 <= 1e-12 * info.len().max(1.0) {
        return None;
    }
    let out = match s {
        Shape::Line { .. } => Shape::Line { a: point_at(s, u0), b: point_at(s, u1) },
        Shape::Circle { center, radius } => {
            if u1 - u0 >= TAU - 1e-12 {
                s.clone()
            } else {
                Shape::Arc { center: *center, radius: *radius, start: normalize_angle(u0), end: normalize_angle(u1) }
            }
        }
        Shape::Arc { center, radius, start, .. } => Shape::Arc {
            center: *center,
            radius: *radius,
            start: normalize_angle(start + u0),
            end: normalize_angle(start + u1),
        },
        Shape::Ellipse { center, major, ratio, .. } => Shape::Ellipse {
            center: *center,
            major: *major,
            ratio: *ratio,
            start: normalize_angle(u0),
            end: normalize_angle(u1),
        },
        Shape::Polyline { vertices, width, .. } => {
            let nseg = info.end as usize;
            let mut out: Vec<PolyVertex> = vec![];
            let mut u = u0;
            while u < u1 - 1e-12 {
                let i = u.floor() as usize;
                let seg_end = (i + 1) as f64;
                let (fa, fb) = (u - i as f64, (u1.min(seg_end)) - i as f64);
                let (p0, p1, b) = poly_seg(vertices, i % nseg);
                let theta = 4.0 * b.atan();
                let bulge = if b == 0.0 { 0.0 } else { ((fb - fa) * theta / 4.0).tan() };
                out.push(PolyVertex { p: seg_point(p0, p1, b, fa), bulge });
                u = seg_end.min(u1);
            }
            let last_i = ((u1 - 1e-12).floor() as usize) % nseg;
            let (p0, p1, b) = poly_seg(vertices, last_i);
            out.push(PolyVertex { p: seg_point(p0, p1, b, u1 - (u1 - 1e-12).floor()), bulge: 0.0 });
            Shape::Polyline { vertices: out, closed: false, width: *width }
        }
        Shape::Spline { curve, .. } => {
            let curve = if u1 <= info.end + 1e-12 {
                curve.subcurve(u0, u1.min(info.end))?
            } else {
                let a = curve.subcurve(u0, info.end)?;
                let b = curve.subcurve(info.start, u1 - info.len())?;
                a.join(&b)?
            };
            Shape::Spline { curve, fit: vec![] }
        }
        _ => return None,
    };
    out.is_valid().then_some(out)
}

#[derive(Debug, Clone, PartialEq)]
pub enum TrimResult {
    /// No cutting edge crosses the object.
    NoCut,
    /// Replace the object with these pieces (empty = the whole object goes).
    Replace(Vec<Shape>),
}

/// Remove the part of `shape` between the cutting-edge intersections that surround `pick`.
pub fn trim(shape: &Shape, pick: Vec2, cutters: &[Prim]) -> TrimResult {
    let Some(info) = path_info(shape) else { return TrimResult::NoCut };
    let Some(up) = param_of(shape, pick) else { return TrimResult::NoCut };
    let eps = 1e-9 * info.len();
    let mut cuts: Vec<f64> = vec![];
    for pr in shape.prims() {
        for c in cutters {
            for p in intersect(&pr, c) {
                if let Some(u) = param_of(shape, p) {
                    cuts.push(u);
                }
            }
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() < eps);
    let pieces = if !info.closed {
        cuts.retain(|&u| u > info.start + eps && u < info.end - eps);
        let a = cuts.iter().rev().find(|&&u| u < up).copied().unwrap_or(info.start);
        let b = cuts.iter().find(|&&u| u > up).copied().unwrap_or(info.end);
        if a == info.start && b == info.end {
            return TrimResult::NoCut;
        }
        [(info.start, a), (b, info.end)].into_iter().filter(|(x, y)| y - x > eps).collect::<Vec<_>>()
    } else {
        // A closed curve needs two cuts; the kept piece runs from the cut after the pick
        // around to the cut before it.
        if cuts.len() < 2 {
            return TrimResult::NoCut;
        }
        let k = cuts.iter().position(|&u| u > up);
        let (from, to) = match k {
            Some(0) | None => (cuts[0], *cuts.last().unwrap()),
            Some(k) => (cuts[k], cuts[k - 1] + info.len()),
        };
        vec![(from, to)]
    };
    TrimResult::Replace(pieces.into_iter().filter_map(|(a, b)| sub_shape(shape, a, b)).collect())
}

// ------------------------------------------------------------- BREAK / JOIN / LENGTHEN

/// BREAK: remove the part of `s` between the points nearest `p1` and `p2`. On a closed
/// shape the removed part runs from `p1` to `p2` in the drawing direction (counter-clockwise
/// on circles), as CAD programs do. With `p1 == p2` an open shape is split in two there.
pub fn break_between(s: &Shape, p1: Vec2, p2: Vec2) -> Option<Vec<Shape>> {
    let info = path_info(s)?;
    let (u1, u2) = (param_of(s, p1)?, param_of(s, p2)?);
    let eps = 1e-9 * info.len().max(1.0);
    if info.closed {
        if (u1 - u2).abs() < eps {
            return None; // a closed shape needs two different points
        }
        // Keep from the second point around to the first.
        let to = if u1 > u2 { u1 } else { u1 + info.len() };
        return Some(sub_shape(s, u2, to).into_iter().collect());
    }
    let (a, b) = if u1 <= u2 { (u1, u2) } else { (u2, u1) };
    let pieces: Vec<Shape> = [(info.start, a), (b, info.end)]
        .into_iter()
        .filter(|(x, y)| y - x > eps)
        .filter_map(|(x, y)| sub_shape(s, x, y))
        .collect();
    (!pieces.is_empty() || b - a > eps).then_some(pieces)
}

/// Length of a curve (exact for lines, arcs and circles; finely flattened otherwise).
pub fn path_length(s: &Shape) -> Option<f64> {
    path_info(s)?;
    Some(match s {
        Shape::Line { a, b } => a.dist(*b),
        Shape::Circle { radius, .. } => TAU * radius,
        Shape::Arc { radius, start, end, .. } => radius * sweep_between(*start, *end),
        _ => {
            let size = s.bbox().size().len().max(1e-12);
            s.flatten(size * 1e-6).iter().map(|p| p.windows(2).map(|w| w[0].dist(w[1])).sum::<f64>()).sum()
        }
    })
}

/// How LENGTHEN changes a curve.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LengthenMode {
    /// Add this length (negative shortens).
    Delta(f64),
    /// Scale the length by this percentage (100 = unchanged).
    Percent(f64),
    /// Make the total length this.
    Total(f64),
}

/// LENGTHEN: change the end of a line, arc or open polyline nearest `pick`. Lines grow along
/// their direction, arcs along their circle, polylines through their end segment (straight
/// or arc). None if the result would vanish or the shape can't be lengthened.
pub fn lengthen(s: &Shape, pick: Vec2, mode: LengthenMode) -> Option<Shape> {
    let len = path_length(s)?;
    let delta = match mode {
        LengthenMode::Delta(d) => d,
        LengthenMode::Percent(p) => len * (p / 100.0 - 1.0),
        LengthenMode::Total(t) => t - len,
    };
    if len + delta <= 1e-12 {
        return None;
    }
    let info = path_info(s)?;
    if info.closed {
        return None;
    }
    let at_end = param_of(s, pick)? > (info.start + info.end) / 2.0;
    let out = match s {
        Shape::Line { a, b } => {
            let d = (*b - *a).normalized()?;
            if at_end {
                Shape::Line { a: *a, b: *b + d * delta }
            } else {
                Shape::Line { a: *a - d * delta, b: *b }
            }
        }
        Shape::Arc { center, radius, start, end } => {
            let da = delta / radius;
            if sweep_between(*start, *end) + da >= TAU - 1e-9 {
                return None; // would close on itself
            }
            if at_end {
                Shape::Arc { center: *center, radius: *radius, start: *start, end: normalize_angle(end + da) }
            } else {
                Shape::Arc { center: *center, radius: *radius, start: normalize_angle(start - da), end: *end }
            }
        }
        Shape::Polyline { vertices, closed: false, width } => {
            let mut v = vertices.clone();
            let n = v.len();
            // The end segment as (outer vertex index, inner vertex index, bulge owner index).
            let (outer, inner, owner) = if at_end { (n - 1, n - 2, n - 2) } else { (0, 1, 0) };
            let (p_in, p_out, bulge) = (v[inner].p, v[outer].p, v[owner].bulge);
            if bulge == 0.0 {
                let d = (p_out - p_in).normalized()?;
                let seg = p_in.dist(p_out);
                if seg + delta <= 1e-12 {
                    return None;
                }
                v[outer].p = p_out + d * delta;
            } else {
                // Arc segment: extend its sweep at the outer end.
                let (c, r, _, _) = crate::curve::bulge_arc(v[owner].p, v[owner + 1].p, bulge)?;
                let theta = 4.0 * bulge.atan(); // signed sweep, from v[owner] to v[owner+1]
                let new_theta = theta + theta.signum() * delta / r;
                if new_theta.abs() <= 1e-9 || new_theta.abs() >= TAU - 1e-9 {
                    return None;
                }
                // Rotate the outer point about the center by the extra angle (sign follows
                // the travel direction at that end).
                let extra = new_theta - theta;
                let ang = if at_end { extra } else { -extra };
                let q = p_out - c;
                let (sn, cs) = ang.sin_cos();
                v[outer].p = c + v2(q.x * cs - q.y * sn, q.x * sn + q.y * cs);
                v[owner].bulge = (new_theta / 4.0).tan();
            }
            Shape::Polyline { vertices: v, closed: false, width: *width }
        }
        _ => return None,
    };
    out.is_valid().then_some(out)
}

/// A curve as polyline vertices in drawing order (lines, arcs, open polylines).
fn as_chain(s: &Shape) -> Option<Vec<PolyVertex>> {
    match s {
        Shape::Line { a, b } => Some(vec![PolyVertex { p: *a, bulge: 0.0 }, PolyVertex { p: *b, bulge: 0.0 }]),
        Shape::Arc { center, radius, start, end } => {
            let sw = sweep_between(*start, *end);
            Some(vec![
                PolyVertex { p: *center + Vec2::from_polar(*radius, *start), bulge: (sw / 4.0).tan() },
                PolyVertex { p: *center + Vec2::from_polar(*radius, *end), bulge: 0.0 },
            ])
        }
        Shape::Polyline { vertices, closed: false, .. } if vertices.len() >= 2 => Some(vertices.clone()),
        _ => None,
    }
}

/// JOIN: merge shapes into one. Collinear lines become one line spanning them; arcs on the
/// same circle become one arc (or the circle when they cover it); otherwise lines, arcs and
/// open polylines that meet end to end (within `tol`) become one polyline, closed when its
/// ends meet. None if they can't be joined.
pub fn join(shapes: &[Shape], tol: f64) -> Option<Shape> {
    if shapes.len() < 2 {
        return None;
    }
    // Collinear lines.
    if let Some(Shape::Line { a, b }) = shapes.first() {
        let d = (*b - *a).normalized()?;
        let collinear = shapes.iter().all(|s| {
            matches!(s, Shape::Line { a: p, b: q } if (*p - *a).cross(d).abs() <= tol && (*q - *a).cross(d).abs() <= tol)
        });
        if collinear {
            let ts = shapes.iter().flat_map(|s| match s {
                Shape::Line { a: p, b: q } => [(*p - *a).dot(d), (*q - *a).dot(d)],
                _ => unreachable!(),
            });
            let (lo, hi) = ts.fold((f64::MAX, f64::MIN), |(lo, hi), t| (lo.min(t), hi.max(t)));
            return Some(Shape::Line { a: *a + d * lo, b: *a + d * hi });
        }
    }
    // Arcs of one circle: the union of their spans (assumed to touch or overlap).
    if let Some(Shape::Arc { center, radius, .. }) = shapes.first() {
        let same = shapes.iter().all(|s| {
            matches!(s, Shape::Arc { center: c, radius: r, .. } if c.dist(*center) <= tol && (r - radius).abs() <= tol)
        });
        if same {
            let mut spans: Vec<(f64, f64)> = shapes
                .iter()
                .map(|s| match s {
                    Shape::Arc { start, end, .. } => (normalize_angle(*start), sweep_between(*start, *end)),
                    _ => unreachable!(),
                })
                .collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            // The largest gap between spans (going around) is what stays open.
            let ang_tol = tol / radius.max(1e-12);
            let (mut best_gap, mut gap_end) = (-1.0f64, spans[0].0);
            for i in 0..spans.len() {
                let (s0, sw) = spans[i];
                let next = spans[(i + 1) % spans.len()].0 + if i + 1 == spans.len() { TAU } else { 0.0 };
                let gap = next - (s0 + sw);
                if gap > best_gap {
                    best_gap = gap;
                    gap_end = next;
                }
            }
            if best_gap <= ang_tol {
                return Some(Shape::Circle { center: *center, radius: *radius });
            }
            let start = normalize_angle(gap_end);
            let end = normalize_angle(gap_end - best_gap);
            return Some(Shape::Arc { center: *center, radius: *radius, start, end });
        }
    }
    // End-to-end chain.
    let mut pieces: Vec<Vec<PolyVertex>> = shapes.iter().map(as_chain).collect::<Option<_>>()?;
    let mut chain = pieces.remove(0);
    let width = match &shapes[0] {
        Shape::Polyline { width, .. } => *width,
        _ => 0.0,
    };
    while !pieces.is_empty() {
        let head = chain[0].p;
        let tail = chain.last().unwrap().p;
        let found = pieces.iter().enumerate().find_map(|(i, pc)| {
            let (s, e) = (pc[0].p, pc.last().unwrap().p);
            if s.dist(tail) <= tol {
                Some((i, true, false))
            } else if e.dist(tail) <= tol {
                Some((i, true, true))
            } else if e.dist(head) <= tol {
                Some((i, false, false))
            } else if s.dist(head) <= tol {
                Some((i, false, true))
            } else {
                None
            }
        });
        let (i, at_tail, reversed) = found?;
        let mut pc = pieces.remove(i);
        if reversed {
            pc = reverse_polyline(&pc);
        }
        if at_tail {
            chain.pop();
            chain.extend(pc);
        } else {
            pc.pop();
            pc.extend(chain);
            chain = pc;
        }
    }
    let closed = chain.len() > 2 && chain[0].p.dist(chain.last().unwrap().p) <= tol;
    if closed {
        chain.pop();
    }
    Some(Shape::Polyline { vertices: chain, closed, width })
}

fn reverse_polyline(v: &[PolyVertex]) -> Vec<PolyVertex> {
    let n = v.len();
    (0..n)
        .map(|i| {
            let j = n - 1 - i;
            PolyVertex { p: v[j].p, bulge: if j > 0 { -v[j - 1].bulge } else { 0.0 } }
        })
        .collect()
}

/// Nearest hit of `probe` on any boundary, measured by `key` (smallest positive wins).
fn nearest_hit(probe: &Prim, boundaries: &[Prim], key: impl Fn(Vec2) -> f64) -> Option<Vec2> {
    boundaries
        .iter()
        .flat_map(|b| intersect(probe, b))
        .map(|p| (key(p), p))
        .filter(|(k, _)| *k > 1e-9)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, p)| p)
}

/// Length that reaches past every boundary from `from` (for ray probes).
fn reach(from: Vec2, boundaries: &[Prim]) -> f64 {
    let b = boundaries.iter().map(Prim::bbox).fold(Aabb::from_points(from, from), Aabb::union);
    2.0 * (b.size().len() + from.dist(b.center())) + 1.0
}

/// Extend the end of `shape` nearer to `pick` until it meets a boundary.
pub fn extend(shape: &Shape, pick: Vec2, boundaries: &[Prim]) -> Option<Shape> {
    let info = path_info(shape)?;
    if info.closed {
        return None;
    }
    let at_end = param_of(shape, pick)? >= 0.5 * (info.start + info.end);
    match shape {
        Shape::Line { a, b } => {
            let (from, other) = if at_end { (*b, *a) } else { (*a, *b) };
            let dir = (from - other).normalized()?;
            let probe = Prim::Seg(from, from + dir * reach(from, boundaries));
            let hit = nearest_hit(&probe, boundaries, |p| (p - from).dot(dir))?;
            Some(if at_end { Shape::Line { a: *a, b: hit } } else { Shape::Line { a: hit, b: *b } })
        }
        Shape::Arc { center, radius, start, end } => {
            let (s, e) = (normalize_angle(*start), normalize_angle(*end));
            let rest = TAU - sweep_between(s, e);
            let probe = Prim::Arc { c: *center, r: *radius, start: e, sweep: rest };
            let ang = |p: Vec2| (p - *center).angle();
            if at_end {
                let hit = nearest_hit(&probe, boundaries, |p| normalize_angle(ang(p) - e))?;
                Some(Shape::Arc { center: *center, radius: *radius, start: s, end: normalize_angle(ang(hit)) })
            } else {
                let hit = nearest_hit(&probe, boundaries, |p| normalize_angle(s - ang(p)))?;
                Some(Shape::Arc { center: *center, radius: *radius, start: normalize_angle(ang(hit)), end: e })
            }
        }
        Shape::Ellipse { center, major, ratio, .. } => {
            let probe = Prim::Ell { c: *center, major: *major, ratio: *ratio, t0: info.end, t1: info.start + TAU };
            let t_of = |p: Vec2| probe.closest(p).0;
            if at_end {
                let hit = nearest_hit(&probe, boundaries, |p| t_of(p) - info.end)?;
                Some(Shape::Ellipse {
                    center: *center,
                    major: *major,
                    ratio: *ratio,
                    start: info.start,
                    end: normalize_angle(t_of(hit)),
                })
            } else {
                let hit = nearest_hit(&probe, boundaries, |p| info.start + TAU - t_of(p))?;
                Some(Shape::Ellipse {
                    center: *center,
                    major: *major,
                    ratio: *ratio,
                    start: normalize_angle(t_of(hit)),
                    end: info.end,
                })
            }
        }
        Shape::Polyline { vertices, width, .. } => {
            // Work on the end; for the start, reverse, extend, reverse back.
            let v = if at_end { vertices.clone() } else { reverse_polyline(vertices) };
            let n = v.len();
            let (p0, p1, b) = (v[n - 2].p, v[n - 1].p, v[n - 2].bulge);
            let mut out = v.clone();
            match bulge_arc(p0, p1, b) {
                None => {
                    let dir = (p1 - p0).normalized()?;
                    let probe = Prim::Seg(p1, p1 + dir * reach(p1, boundaries));
                    out[n - 1].p = nearest_hit(&probe, boundaries, |p| (p - p1).dot(dir))?;
                }
                Some((c, r, ..)) => {
                    let theta = 4.0 * b.atan();
                    let a1 = (p1 - c).angle();
                    let rest = TAU - theta.abs();
                    // Continue around the circle in the direction of travel.
                    let probe = if theta > 0.0 {
                        Prim::Arc { c, r, start: a1, sweep: rest }
                    } else {
                        Prim::Arc { c, r, start: a1 - rest, sweep: rest }
                    };
                    let travel = |p: Vec2| {
                        let d = (p - c).angle() - a1;
                        if theta > 0.0 {
                            normalize_angle(d)
                        } else {
                            normalize_angle(-d)
                        }
                    };
                    let hit = nearest_hit(&probe, boundaries, travel)?;
                    let new_theta = theta + theta.signum() * travel(hit);
                    out[n - 1].p = hit;
                    out[n - 2].bulge = (new_theta / 4.0).tan();
                }
            }
            let out = if at_end { out } else { reverse_polyline(&out) };
            Some(Shape::Polyline { vertices: out, closed: false, width: *width })
        }
        _ => None,
    }
    .filter(Shape::is_valid)
}

// ------------------------------------------------------------------ OFFSET

/// Offset `shape` by `dist` towards the side of `side`.
pub fn offset(shape: &Shape, dist: f64, side: Vec2) -> Option<Shape> {
    if dist <= 0.0 {
        return None;
    }
    let out = match shape {
        Shape::Line { a, b } => {
            let n = (*b - *a).perp().normalized()?;
            let d = n * dist * (side - *a).dot(n).signum();
            Shape::Line { a: *a + d, b: *b + d }
        }
        Shape::Circle { center, radius } => {
            let r = if side.dist(*center) < *radius { radius - dist } else { radius + dist };
            Shape::Circle { center: *center, radius: r }
        }
        Shape::Arc { center, radius, start, end } => {
            let r = if side.dist(*center) < *radius { radius - dist } else { radius + dist };
            Shape::Arc { center: *center, radius: r, start: *start, end: *end }
        }
        Shape::Polyline { vertices, closed, width } => {
            let u = param_of(shape, side)?;
            let p = point_at(shape, u);
            let du = 1e-6;
            let tangent = point_at(shape, (u + du).min(path_info(shape)?.end)) - point_at(shape, (u - du).max(0.0));
            let left = tangent.cross(side - p) > 0.0;
            let v = offset_polyline(vertices, *closed, if left { dist } else { -dist })?;
            Shape::Polyline { vertices: v, closed: *closed, width: *width }
        }
        Shape::Ellipse { .. } | Shape::Spline { .. } => offset_sampled(shape, dist, side)?,
        Shape::Point { .. }
        | Shape::Text { .. }
        | Shape::MText { .. }
        | Shape::Insert { .. }
        | Shape::AttDef { .. }
        | Shape::Hatch { .. }
        | Shape::Dimension { .. }
        | Shape::Viewport { .. }
        | Shape::Image { .. } => return None,
    };
    out.is_valid().then_some(out)
}

/// Ellipses and splines have no exact offset curve: sample the true offset densely and
/// interpolate a spline through the samples.
fn offset_sampled(shape: &Shape, dist: f64, side: Vec2) -> Option<Shape> {
    let pr = shape.prims()[0];
    let info = path_info(shape)?;
    let (t, foot) = pr.closest(side);
    let sign = if pr.deriv(t).cross(side - foot) > 0.0 { 1.0 } else { -1.0 };
    let n = match shape {
        Shape::Spline { curve, .. } => 24 * curve.breakpoints().len().max(2),
        _ => (96.0 * info.len() / TAU).ceil() as usize + 8,
    };
    let count = if info.closed { n } else { n + 1 };
    let pts: Vec<Vec2> = (0..count)
        .map(|i| {
            let t = info.start + info.len() * i as f64 / n as f64;
            let d = pr.deriv(t).normalized().unwrap_or(v2(1.0, 0.0));
            pr.point(t) + d.perp() * (dist * sign)
        })
        .collect();
    let curve = if info.closed { nurbs::interpolate_closed(&pts)? } else { nurbs::interpolate(&pts)? };
    Some(Shape::Spline { curve, fit: pts })
}

#[derive(Clone, Copy)]
struct OffSeg {
    s: Vec2,
    e: Vec2,
    bulge: f64,
    center: Option<Vec2>,
    dir: Vec2, // original chord direction, to detect inverted segments
}

/// Offset every segment of a polyline by `d` to its left (negative = right) and rejoin
/// neighbours at their intersections.
fn offset_polyline(v: &[PolyVertex], closed: bool, d: f64) -> Option<Vec<PolyVertex>> {
    let n = v.len();
    let nseg = if closed { n } else { n - 1 };
    let mut segs: Vec<OffSeg> = vec![];
    for i in 0..nseg {
        let (p0, p1, b) = poly_seg(v, i);
        if p0 == p1 {
            continue;
        }
        let dir = p1 - p0;
        match bulge_arc(p0, p1, b) {
            None => {
                let sh = dir.perp().normalized()? * d;
                segs.push(OffSeg { s: p0 + sh, e: p1 + sh, bulge: 0.0, center: None, dir });
            }
            Some((c, r, ..)) => {
                // CCW arcs (b > 0) have their center on the left: offsetting left shrinks them.
                let r2 = if b > 0.0 { r - d } else { r + d };
                if r2 <= 1e-9 * r {
                    continue; // collapsed
                }
                let k = r2 / r;
                segs.push(OffSeg { s: c + (p0 - c) * k, e: c + (p1 - c) * k, bulge: b, center: Some(c), dir });
            }
        }
    }
    if segs.is_empty() {
        return None;
    }
    // Join, dropping straight segments that invert, until stable.
    for _ in 0..=segs.len() {
        let m = segs.len();
        let joints = if closed { m } else { m - 1 };
        for j in 0..joints {
            let (a, b) = (segs[j], segs[(j + 1) % m]);
            if let Some(p) = join_point(&a, &b) {
                set_end(&mut segs[j], p);
                set_start(&mut segs[(j + 1) % m], p);
            }
        }
        let before = segs.len();
        segs.retain(|s| s.center.is_some() || (s.e - s.s).dot(s.dir) > 0.0);
        if segs.len() == before || segs.is_empty() {
            break;
        }
    }
    if segs.is_empty() {
        return None;
    }
    // Consecutive segments share joints; a gap (curves that never met) is bridged by a
    // straight segment.
    let mut verts: Vec<PolyVertex> = vec![];
    for s in &segs {
        if verts.last().is_none_or(|l: &PolyVertex| l.p.dist(s.s) > 1e-9) {
            if let Some(l) = verts.last_mut() {
                l.bulge = 0.0;
            }
            verts.push(PolyVertex { p: s.s, bulge: s.bulge });
        } else {
            verts.last_mut().unwrap().bulge = s.bulge;
        }
        verts.push(PolyVertex { p: s.e, bulge: 0.0 });
    }
    if closed && verts.len() > 2 && verts[0].p.dist(verts.last().unwrap().p) < 1e-9 {
        verts.pop();
    }
    Some(verts)
}

fn set_end(s: &mut OffSeg, p: Vec2) {
    s.e = p;
    rebulge(s);
}

fn set_start(s: &mut OffSeg, p: Vec2) {
    s.s = p;
    rebulge(s);
}

/// After moving an arc segment's endpoint along its circle, recompute its bulge.
fn rebulge(s: &mut OffSeg) {
    if let Some(c) = s.center {
        let (a0, a1) = ((s.s - c).angle(), (s.e - c).angle());
        let theta = if s.bulge > 0.0 { normalize_angle(a1 - a0) } else { -normalize_angle(a0 - a1) };
        s.bulge = (theta / 4.0).tan();
    }
}

/// Where two consecutive offset segments should meet: their carriers' intersection
/// closest to the original joint (approximated by the midpoint of the gap).
fn join_point(a: &OffSeg, b: &OffSeg) -> Option<Vec2> {
    if a.e.dist(b.s) < 1e-12 {
        return Some(a.e);
    }
    let near = a.e.mid(b.s);
    let pick = |pts: Vec<Vec2>| pts.into_iter().min_by(|p, q| p.dist(near).total_cmp(&q.dist(near)));
    match (a.center, b.center) {
        (None, None) => match line_line(a.s, a.e, b.s, b.e) {
            LineLine::Point { t, .. } => Some(a.s.lerp(a.e, t)),
            _ => None,
        },
        (None, Some(c)) => {
            let r = c.dist(b.s);
            pick(line_circle(a.s, a.e, c, r).into_iter().map(|t| a.s.lerp(a.e, t)).collect())
        }
        (Some(c), None) => {
            let r = c.dist(a.e);
            pick(line_circle(b.s, b.e, c, r).into_iter().map(|t| b.s.lerp(b.e, t)).collect())
        }
        (Some(c1), Some(c2)) => pick(circle_circle(c1, c1.dist(a.e), c2, c2.dist(b.s))),
    }
}

// ------------------------------------------------------------ FILLET/CHAMFER

/// Two lines' corner, seen from the picked sides: the apparent intersection `x`, unit
/// directions from `x` towards each pick, and the far ends to keep.
struct Corner {
    x: Vec2,
    dir: [Vec2; 2],
    keep: [Vec2; 2],
}

fn corner(l1: (Vec2, Vec2), q1: Vec2, l2: (Vec2, Vec2), q2: Vec2) -> Result<Corner, &'static str> {
    let LineLine::Point { t, .. } = line_line(l1.0, l1.1, l2.0, l2.1) else {
        return Err("Lines are parallel.");
    };
    let x = l1.0.lerp(l1.1, t);
    let mut dir = [Vec2::ZERO; 2];
    let mut keep = [Vec2::ZERO; 2];
    for (i, (l, q)) in [(l1, q1), (l2, q2)].into_iter().enumerate() {
        let along = (l.1 - l.0).normalized().ok_or("Zero-length line.")?;
        let s = (q - x).dot(along);
        // Pick right on the corner: keep the longer side.
        let s = if s.abs() < 1e-12 {
            if (l.0 - x).dot(along).abs() > (l.1 - x).dot(along).abs() {
                (l.0 - x).dot(along)
            } else {
                (l.1 - x).dot(along)
            }
        } else {
            s
        };
        dir[i] = along * s.signum();
        keep[i] = if (l.0 - x).dot(dir[i]) >= (l.1 - x).dot(dir[i]) { l.0 } else { l.1 };
        if (keep[i] - x).dot(dir[i]) <= 1e-12 {
            return Err("The picked side of a line doesn't reach the corner.");
        }
    }
    Ok(Corner { x, dir, keep })
}

/// Replace line `l`'s far end by `p`, keeping `keep` and the original orientation.
fn retarget(l: (Vec2, Vec2), keep: Vec2, p: Vec2) -> Shape {
    if l.0 == keep {
        Shape::Line { a: keep, b: p }
    } else {
        Shape::Line { a: p, b: keep }
    }
}

/// Result of FILLET/CHAMFER on two lines: the two edited lines and the new connecting piece.
pub type CornerEdit = (Shape, Shape, Option<Shape>);

pub fn fillet_lines(
    l1: (Vec2, Vec2),
    q1: Vec2,
    l2: (Vec2, Vec2),
    q2: Vec2,
    r: f64,
) -> Result<CornerEdit, &'static str> {
    let c = corner(l1, q1, l2, q2)?;
    if r <= 0.0 {
        return Ok((retarget(l1, c.keep[0], c.x), retarget(l2, c.keep[1], c.x), None));
    }
    let phi = c.dir[0].dot(c.dir[1]).clamp(-1.0, 1.0).acos();
    if !(1e-9..=PI - 1e-9).contains(&phi) {
        return Err("Lines are collinear.");
    }
    let dt = r / (phi / 2.0).tan();
    for i in 0..2 {
        if dt > (c.keep[i] - c.x).len() + 1e-9 {
            return Err("Radius is too large.");
        }
    }
    let t = [c.x + c.dir[0] * dt, c.x + c.dir[1] * dt];
    let bis = (c.dir[0] + c.dir[1]).normalized().ok_or("Lines are collinear.")?;
    let center = c.x + bis * (r / (phi / 2.0).sin());
    let (a0, a1) = ((t[0] - center).angle(), (t[1] - center).angle());
    let (s, e) = if sweep_between(a0, a1) <= PI { (a0, a1) } else { (a1, a0) };
    let arc = Shape::Arc { center, radius: r, start: normalize_angle(s), end: normalize_angle(e) };
    Ok((retarget(l1, c.keep[0], t[0]), retarget(l2, c.keep[1], t[1]), Some(arc)))
}

pub fn chamfer_lines(
    l1: (Vec2, Vec2),
    q1: Vec2,
    l2: (Vec2, Vec2),
    q2: Vec2,
    d1: f64,
    d2: f64,
) -> Result<CornerEdit, &'static str> {
    let c = corner(l1, q1, l2, q2)?;
    for (i, d) in [d1, d2].into_iter().enumerate() {
        if d > (c.keep[i] - c.x).len() + 1e-9 {
            return Err("Chamfer distance is too large.");
        }
    }
    let t = [c.x + c.dir[0] * d1, c.x + c.dir[1] * d2];
    let link = (t[0].dist(t[1]) > 1e-12).then_some(Shape::Line { a: t[0], b: t[1] });
    Ok((retarget(l1, c.keep[0], t[0]), retarget(l2, c.keep[1], t[1]), link))
}

/// A curve FILLET can work on: an infinite line through a segment, or a circle (arcs and
/// circles).
#[derive(Clone, Copy, Debug)]
enum FCurve {
    Line(Vec2, Vec2),
    Circle(Vec2, f64),
}

impl FCurve {
    fn of(s: &Shape) -> Option<FCurve> {
        match s {
            Shape::Line { a, b } if a != b => Some(FCurve::Line(*a, *b)),
            Shape::Arc { center, radius, .. } | Shape::Circle { center, radius } => {
                Some(FCurve::Circle(*center, *radius))
            }
            _ => None,
        }
    }
    /// The two offsets at distance r (for a circle smaller than r, only the outer one).
    fn offsets(self, r: f64) -> Vec<FCurve> {
        match self {
            FCurve::Line(a, b) => {
                let n = (b - a).perp().normalized().unwrap_or(Vec2::ZERO) * r;
                vec![FCurve::Line(a + n, b + n), FCurve::Line(a - n, b - n)]
            }
            FCurve::Circle(c, rr) => {
                let mut v = vec![FCurve::Circle(c, rr + r)];
                if rr - r > 1e-12 {
                    v.push(FCurve::Circle(c, rr - r));
                } else if r - rr > 1e-12 {
                    v.push(FCurve::Circle(c, r - rr));
                }
                v
            }
        }
    }
    fn foot(self, p: Vec2) -> Option<Vec2> {
        match self {
            FCurve::Line(a, b) => {
                let d = (b - a).normalized()?;
                Some(a + d * (p - a).dot(d))
            }
            FCurve::Circle(c, r) => Some(c + (p - c).normalized()? * r),
        }
    }
}

fn fcurve_cross(a: FCurve, b: FCurve) -> Vec<Vec2> {
    match (a, b) {
        (FCurve::Line(p0, p1), FCurve::Line(q0, q1)) => match line_line(p0, p1, q0, q1) {
            LineLine::Point { t, .. } => vec![p0.lerp(p1, t)],
            _ => vec![],
        },
        (FCurve::Line(p0, p1), FCurve::Circle(c, r)) | (FCurve::Circle(c, r), FCurve::Line(p0, p1)) => {
            line_circle(p0, p1, c, r).into_iter().map(|t| p0.lerp(p1, t)).collect()
        }
        (FCurve::Circle(c1, r1), FCurve::Circle(c2, r2)) => circle_circle(c1, r1, c2, r2),
    }
}

/// `s` (line or arc) shortened or extended so it ends at `t`, keeping the part on the side
/// of the pick `q`. Circles are returned unchanged (CAD programs don't trim them).
fn trim_to(s: &Shape, t: Vec2, q: Vec2) -> Option<Shape> {
    match s {
        Shape::Line { a, b } => {
            let d = (*b - *a).normalized()?;
            // Keep the endpoint on the pick's side of t.
            let side = (q - t).dot(d);
            let keep = if side >= 0.0 {
                if (*b - t).dot(d) >= (*a - t).dot(d) {
                    *b
                } else {
                    *a
                }
            } else if (*a - t).dot(d) <= (*b - t).dot(d) {
                *a
            } else {
                *b
            };
            if keep.dist(t) < 1e-12 {
                return None;
            }
            Some(if keep == *a { Shape::Line { a: *a, b: t } } else { Shape::Line { a: t, b: *b } })
        }
        Shape::Arc { center, radius, start, end } => {
            let at = (t - *center).angle();
            let aq = (q - *center).angle();
            let within = |s0: f64, e0: f64, x: f64| normalize_angle(x - s0) <= sweep_between(s0, e0) + 1e-12;
            let (s0, e0) = (*start, *end);
            let (ns, ne) = if within(s0, e0, at) {
                // t lies on the arc: keep the side holding the pick.
                if within(s0, at, aq) {
                    (s0, at)
                } else {
                    (at, e0)
                }
            } else {
                // Extend: move whichever end is angularly closer to t.
                let to_start = normalize_angle(s0 - at);
                let to_end = normalize_angle(at - e0);
                if to_end <= to_start {
                    (s0, at)
                } else {
                    (at, e0)
                }
            };
            if sweep_between(ns, ne) < 1e-9 || sweep_between(ns, ne) >= TAU - 1e-9 {
                return None;
            }
            Some(Shape::Arc { center: *center, radius: *radius, start: normalize_angle(ns), end: normalize_angle(ne) })
        }
        Shape::Circle { .. } => Some(s.clone()),
        _ => None,
    }
}

/// FILLET between any two of line, arc and circle, picked at `q1` and `q2`: the center is
/// where offsets of both curves (by `r`) cross; of all candidates, the one whose tangent
/// points lie nearest the picks wins. Lines and arcs are trimmed or extended to the tangent
/// points on their picked side; circles stay whole. `r = 0` joins them at their crossing.
pub fn fillet_curves(s1: &Shape, q1: Vec2, s2: &Shape, q2: Vec2, r: f64) -> Result<CornerEdit, &'static str> {
    let (c1, c2) = (
        FCurve::of(s1).ok_or("Select a line, arc or circle.")?,
        FCurve::of(s2).ok_or("Select a line, arc or circle.")?,
    );
    if r <= 0.0 {
        let x = fcurve_cross(c1, c2)
            .into_iter()
            .min_by(|a, b| (a.dist(q1) + a.dist(q2)).total_cmp(&(b.dist(q1) + b.dist(q2))))
            .ok_or("The objects don't meet.")?;
        let a = trim_to(s1, x, q1).ok_or("Nothing left of the first object.")?;
        let b = trim_to(s2, x, q2).ok_or("Nothing left of the second object.")?;
        return Ok((a, b, None));
    }
    let mut best: Option<(f64, Vec2, Vec2, Vec2)> = None;
    for o1 in c1.offsets(r) {
        for o2 in c2.offsets(r) {
            for center in fcurve_cross(o1, o2) {
                let (Some(t1), Some(t2)) = (c1.foot(center), c2.foot(center)) else { continue };
                let cost = t1.dist(q1) + t2.dist(q2);
                if best.is_none_or(|b| cost < b.0) {
                    best = Some((cost, center, t1, t2));
                }
            }
        }
    }
    let (_, center, t1, t2) = best.ok_or("Radius is too large.")?;
    let a = trim_to(s1, t1, q1).ok_or("Radius is too large.")?;
    let b = trim_to(s2, t2, q2).ok_or("Radius is too large.")?;
    let (a0, a1) = ((t1 - center).angle(), (t2 - center).angle());
    let (s, e) = if sweep_between(a0, a1) <= PI { (a0, a1) } else { (a1, a0) };
    Ok((a, b, Some(Shape::Arc { center, radius: r, start: s, end: e })))
}

/// Fillet (r > 0) or chamfer (`chamfer = Some((d1, d2))`) every corner of a polyline that is
/// formed by two straight segments. Returns the new vertices and how many corners changed.
pub fn round_polyline(v: &[PolyVertex], closed: bool, r: f64, chamfer: Option<(f64, f64)>) -> (Vec<PolyVertex>, usize) {
    let n = v.len();
    let mut out: Vec<PolyVertex> = vec![];
    let mut changed = 0;
    for i in 0..n {
        let interior = closed || (i > 0 && i + 1 < n);
        let prev = v[(i + n - 1) % n];
        let cur = v[i];
        if !interior || prev.bulge != 0.0 || cur.bulge != 0.0 {
            out.push(cur);
            continue;
        }
        let next = v[(i + 1) % n].p;
        let (a, x, b) = (prev.p, cur.p, next);
        let (Some(d1), Some(d2)) = ((a - x).normalized(), (b - x).normalized()) else {
            out.push(cur);
            continue;
        };
        let phi = d1.dot(d2).clamp(-1.0, 1.0).acos();
        if !(1e-9..PI - 1e-9).contains(&phi) {
            out.push(cur);
            continue;
        }
        let (la, lb) = (a.dist(x), b.dist(x));
        let (ta, tb) = match chamfer {
            Some((c1, c2)) => (c1, c2),
            None => {
                let dt = r / (phi / 2.0).tan();
                (dt, dt)
            }
        };
        // Leave room for a neighbouring corner on the same segment.
        if ta > la / 2.0 + 1e-9 || tb > lb / 2.0 + 1e-9 || (ta <= 0.0 && tb <= 0.0) {
            out.push(cur);
            continue;
        }
        let turn_left = (x - a).cross(b - x) > 0.0;
        let bulge = match chamfer {
            Some(_) => 0.0,
            None => ((PI - phi) / 4.0).tan() * if turn_left { 1.0 } else { -1.0 },
        };
        out.push(PolyVertex { p: x + d1 * ta, bulge });
        out.push(PolyVertex { p: x + d2 * tb, bulge: 0.0 });
        changed += 1;
    }
    (out, changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec2, b: Vec2) -> bool {
        a.dist(b) < 1e-7
    }

    fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> Shape {
        Shape::Line { a: v2(x0, y0), b: v2(x1, y1) }
    }

    fn cutters(shapes: &[Shape]) -> Vec<Prim<'_>> {
        shapes.iter().flat_map(|s| s.prims()).collect()
    }

    #[test]
    fn trim_line_middle_and_end() {
        let l = line(0., 0., 10., 0.);
        let cuts = [line(3., -1., 3., 1.), line(7., -1., 7., 1.)];
        let TrimResult::Replace(p) = trim(&l, v2(5., 0.), &cutters(&cuts)) else { panic!() };
        assert_eq!(p, vec![line(0., 0., 3., 0.), line(7., 0., 10., 0.)]);
        let TrimResult::Replace(p) = trim(&l, v2(9., 0.), &cutters(&cuts)) else { panic!() };
        assert_eq!(p, vec![line(0., 0., 7., 0.)]);
        assert_eq!(trim(&l, v2(5., 0.), &cutters(&[line(0., 5., 10., 5.)])), TrimResult::NoCut);
    }

    #[test]
    fn trim_circle_needs_two_cuts_and_keeps_far_side() {
        let c = Shape::Circle { center: v2(0., 0.), radius: 5. };
        let one = [line(5., -1., 5., 1.)]; // tangent-ish single touch
        assert_eq!(trim(&c, v2(0., 5.), &cutters(&one)), TrimResult::NoCut);
        let cut = [line(-10., 0., 10., 0.)];
        let TrimResult::Replace(p) = trim(&c, v2(0., 5.), &cutters(&cut)) else { panic!() };
        assert_eq!(p.len(), 1);
        // The remaining arc is the lower half.
        assert!(p[0].distance_to(v2(0., -5.)) < 1e-9 && p[0].distance_to(v2(0., 5.)) > 1.0);
        // Pick below: keep the upper half (exercises the wrap-around branch).
        let TrimResult::Replace(p) = trim(&c, v2(0., -5.), &cutters(&cut)) else { panic!() };
        assert!(p[0].distance_to(v2(0., 5.)) < 1e-9 && p[0].distance_to(v2(0., -5.)) > 1.0);
    }

    #[test]
    fn trim_polyline_with_arcs_and_closed() {
        let pl = Shape::Polyline {
            vertices: vec![
                PolyVertex { p: v2(0., 0.), bulge: 0.0 },
                PolyVertex { p: v2(10., 0.), bulge: 1.0 },
                PolyVertex { p: v2(10., 10.), bulge: 0.0 },
                PolyVertex { p: v2(0., 10.), bulge: 0.0 },
            ],
            closed: true,
            width: 0.0,
        };
        // A vertical line at x = 12 cuts the semicircle (center (10,5), r=5) twice.
        let cut = [line(12., -20., 12., 20.)];
        let TrimResult::Replace(p) = trim(&pl, v2(15., 5.), &cutters(&cut)) else { panic!() };
        assert_eq!(p.len(), 1);
        let piece = &p[0];
        assert!(piece.distance_to(v2(15., 5.)) > 1.0, "the bulge tip is gone");
        assert!(piece.distance_to(v2(0., 5.)) < 1e-9, "the left edge stays");
        let Shape::Polyline { closed, vertices, .. } = piece else { panic!() };
        assert!(!closed);
        // Both new ends lie on the cut line and on the old arc.
        for v in [vertices.first().unwrap(), vertices.last().unwrap()] {
            assert!((v.p.x - 12.0).abs() < 1e-9 && pl.distance_to(v.p) < 1e-9);
        }
        // The flattened piece stays on the original polyline everywhere.
        for q in &piece.flatten(1e-3)[0] {
            assert!(pl.distance_to(*q) < 1e-3);
        }
    }

    #[test]
    fn trim_spline_and_ellipse() {
        let s = Shape::Spline {
            curve: nurbs::interpolate(&[v2(0., 0.), v2(5., 5.), v2(10., 0.), v2(15., 5.)]).unwrap(),
            fit: vec![],
        };
        let cut = [line(7., -10., 7., 10.)];
        let TrimResult::Replace(p) = trim(&s, v2(12., 2.), &cutters(&cut)) else { panic!() };
        assert_eq!(p.len(), 1);
        assert!(p[0].bbox().max.x <= 7.0 + 1e-9);
        let e = Shape::Ellipse { center: v2(0., 0.), major: v2(6., 0.), ratio: 0.5, start: 0.0, end: TAU };
        let TrimResult::Replace(p) = trim(&e, v2(6., 0.), &cutters(&[line(3., -9., 3., 9.)])) else { panic!() };
        assert!(p[0].bbox().max.x <= 3.0 + 1e-9);
        // Closed spline trimmed across its seam is joined into one piece.
        let ring = Shape::Spline {
            curve: nurbs::interpolate_closed(&[v2(0., 0.), v2(10., 0.), v2(10., 10.), v2(0., 10.)]).unwrap(),
            fit: vec![],
        };
        let TrimResult::Replace(p) = trim(&ring, v2(-2., 5.), &cutters(&[line(3., -9., 3., 19.)])) else { panic!() };
        assert_eq!(p.len(), 1);
        assert!(p[0].bbox().min.x >= 3.0 - 1e-9, "{:?}", p[0].bbox());
    }

    #[test]
    fn extend_line_arc_polyline() {
        let wall = [line(20., -50., 20., 50.)];
        let b = cutters(&wall);
        assert_eq!(extend(&line(0., 0., 10., 0.), v2(9., 0.), &b).unwrap(), line(0., 0., 20., 0.));
        assert!(extend(&line(0., 0., 10., 0.), v2(1., 0.), &b).is_none(), "start end points away");
        // Quarter arc (r=20 around origin, 0°→45°) extended clockwise from its start? No: the
        // start end continues CW below the X axis and never meets x=20 except at (20,0) itself.
        let arc = Shape::Arc { center: v2(0., 0.), radius: 25., start: PI / 2.0, end: 3.0 * PI / 4.0 };
        let ext = extend(&arc, v2(0., 25.), &b).unwrap(); // start end, extend CW towards x=20
        let pr = ext.prims()[0];
        assert!(close(pr.start_point(), v2(20., 15.)), "{:?}", pr.start_point());
        let pl = Shape::Polyline {
            vertices: vec![
                PolyVertex { p: v2(-10., 5.), bulge: 0.0 },
                PolyVertex { p: v2(0., 5.), bulge: 0.0 },
                PolyVertex { p: v2(5., 10.), bulge: 0.0 },
            ],
            closed: false,
            width: 0.0,
        };
        let Shape::Polyline { vertices, .. } = extend(&pl, v2(4., 9.), &b).unwrap() else { panic!() };
        assert!(close(vertices[2].p, v2(20., 25.)));
    }

    #[test]
    fn offset_shapes() {
        assert_eq!(offset(&line(0., 0., 10., 0.), 2.0, v2(5., -9.)).unwrap(), line(0., -2., 10., -2.));
        let c = Shape::Circle { center: v2(0., 0.), radius: 5. };
        assert_eq!(offset(&c, 2.0, v2(1., 0.)).unwrap(), Shape::Circle { center: v2(0., 0.), radius: 3. });
        assert!(offset(&c, 6.0, v2(1., 0.)).is_none());
        // Closed square offset outward gives a bigger square with sharp corners.
        let sq = Shape::Polyline {
            vertices: [v2(0., 0.), v2(10., 0.), v2(10., 10.), v2(0., 10.)]
                .iter()
                .map(|&p| PolyVertex { p, bulge: 0.0 })
                .collect(),
            closed: true,
            width: 0.0,
        };
        let Shape::Polyline { vertices, .. } = offset(&sq, 1.0, v2(-5., 5.)).unwrap() else { panic!() };
        let pts: Vec<Vec2> = vertices.iter().map(|v| v.p).collect();
        assert_eq!(pts.len(), 4, "{pts:?}");
        for q in [v2(-1., -1.), v2(11., -1.), v2(11., 11.), v2(-1., 11.)] {
            assert!(pts.iter().any(|p| close(*p, q)), "{q:?} missing from {pts:?}");
        }
        // Rounded slot (two lines + two semicircles) offset inward stays tangent-continuous.
        let slot = Shape::Polyline {
            vertices: vec![
                PolyVertex { p: v2(0., 0.), bulge: 0.0 },
                PolyVertex { p: v2(10., 0.), bulge: 1.0 },
                PolyVertex { p: v2(10., 6.), bulge: 0.0 },
                PolyVertex { p: v2(0., 6.), bulge: 1.0 },
            ],
            closed: true,
            width: 0.0,
        };
        let inner = offset(&slot, 1.0, v2(5., 3.)).unwrap();
        for q in &inner.flatten(1e-3)[0] {
            assert!((slot.distance_to(*q) - 1.0).abs() < 2e-3, "{q:?} at {}", slot.distance_to(*q));
        }
        // Ellipse offset is a spline at the right distance.
        let e = Shape::Ellipse { center: v2(0., 0.), major: v2(6., 0.), ratio: 0.5, start: 0.0, end: TAU };
        let off = offset(&e, 1.0, v2(0., 10.)).unwrap();
        for q in &off.flatten(1e-3)[0] {
            assert!((e.distance_to(*q) - 1.0).abs() < 2e-3);
        }
    }

    #[test]
    fn fillet_and_chamfer_lines() {
        // Two lines that don't quite meet (one overshoots): fillet r=2 at the corner (10,0).
        let l1 = (v2(0., 0.), v2(12., 0.));
        let l2 = (v2(10., 3.), v2(10., 20.));
        let (a, b, arc) = fillet_lines(l1, v2(2., 0.), l2, v2(10., 15.), 2.0).unwrap();
        let ends = |s: &Shape| match s {
            Shape::Line { a, b } => (*a, *b),
            _ => panic!(),
        };
        let (a0, a1) = ends(&a);
        let (b0, b1) = ends(&b);
        assert!(close(a0, v2(0., 0.)) && close(a1, v2(8., 0.)), "{a:?}");
        assert!(close(b0, v2(10., 2.)) && close(b1, v2(10., 20.)), "{b:?}");
        let Some(Shape::Arc { center, radius, .. }) = arc else { panic!() };
        assert!(close(center, v2(8., 2.)) && radius == 2.0);
        // Radius 0 makes a sharp corner (extends l2 down to y=0).
        let (_, b, arc) = fillet_lines(l1, v2(2., 0.), l2, v2(10., 15.), 0.0).unwrap();
        assert!(arc.is_none() && b == Shape::Line { a: v2(10., 0.), b: v2(10., 20.) });
        assert!(fillet_lines(l1, v2(2., 0.), (v2(0., 5.), v2(9., 5.)), v2(1., 5.), 1.0).is_err());
        let (_, _, link) = chamfer_lines(l1, v2(2., 0.), l2, v2(10., 15.), 1.0, 3.0).unwrap();
        assert_eq!(link, Some(Shape::Line { a: v2(9., 0.), b: v2(10., 3.) }));
    }

    #[test]
    fn polyline_fillet_rounds_every_corner() {
        let sq: Vec<PolyVertex> = [v2(0., 0.), v2(10., 0.), v2(10., 10.), v2(0., 10.)]
            .iter()
            .map(|&p| PolyVertex { p, bulge: 0.0 })
            .collect();
        let (v, n) = round_polyline(&sq, true, 2.0, None);
        assert_eq!((v.len(), n), (8, 4));
        let s = Shape::Polyline { vertices: v, closed: true, width: 0.0 };
        assert!(s.distance_to(v2(10., 10.)) > 0.5, "corner rounded off");
        assert!((s.bbox().max.x - 10.0).abs() < 1e-9);
        let (_, n) = round_polyline(&sq, true, 6.0, None);
        assert_eq!(n, 0, "radius too big for 10-unit sides");
    }

    #[test]
    fn fillet_with_arcs_and_circles() {
        use std::f64::consts::FRAC_PI_2;
        // Line y = 0 (x 0..20) and a circle of radius 5 at (10, 10): fillet r = 3 on the left
        // (r = 2 can't reach: the gap is 5).
        let line = Shape::Line { a: v2(0., 0.), b: v2(20., 0.) };
        let circle = Shape::Circle { center: v2(10., 10.), radius: 5.0 };
        assert!(fillet_curves(&line, v2(2., 0.), &circle, v2(5.5, 8.), 2.0).is_err());
        let (l, c, arc) = fillet_curves(&line, v2(2., 0.), &circle, v2(5.5, 8.), 3.0).unwrap();
        let Some(Shape::Arc { center, radius, .. }) = arc else { panic!() };
        assert_eq!(radius, 3.0);
        assert!((center.y - 3.0).abs() < 1e-9, "tangent to the line from above");
        assert!((center.dist(v2(10., 10.)) - 8.0).abs() < 1e-9, "outside tangent to the circle");
        assert!(center.x < 10.0, "on the picked (left) side");
        let Shape::Line { a, b } = l else { panic!() };
        assert_eq!(a, v2(0., 0.));
        assert!((b.x - center.x).abs() < 1e-9 && b.y == 0.0, "line trimmed to the tangent point");
        assert_eq!(c, circle, "circles stay whole");
        // Arc + line, radius 0: the arc is extended to meet the line.
        let arc = Shape::Arc { center: v2(0., 10.), radius: 5.0, start: 0.0, end: FRAC_PI_2 };
        let wall = Shape::Line { a: v2(-20., 7.), b: v2(20., 7.) };
        let (a2, _, link) = fillet_curves(&arc, v2(5., 10.), &wall, v2(10., 7.), 0.0).unwrap();
        assert!(link.is_none());
        let pr = a2.prims()[0];
        assert!(pr.start_point().dist(v2(4., 7.)) < 1e-9, "arc now starts on the wall: {:?}", pr.start_point());
        assert!(pr.end_point().dist(v2(0., 15.)) < 1e-9);
    }
}

#[cfg(test)]
mod break_join_tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    #[test]
    fn break_join_lengthen() {
        // BREAK a line in the middle, and at a point.
        let l = Shape::Line { a: v2(0., 0.), b: v2(10., 0.) };
        let parts = break_between(&l, v2(3., 0.1), v2(6., -0.1)).unwrap();
        assert_eq!(
            parts,
            vec![Shape::Line { a: v2(0., 0.), b: v2(3., 0.) }, Shape::Line { a: v2(6., 0.), b: v2(10., 0.) }]
        );
        assert_eq!(break_between(&l, v2(4., 0.), v2(4., 0.)).unwrap().len(), 2);
        // A circle loses the CCW part from the first point to the second.
        let c = Shape::Circle { center: v2(0., 0.), radius: 5.0 };
        let arc = &break_between(&c, v2(5., 0.), v2(0., 5.)).unwrap()[0];
        let Shape::Arc { start, end, .. } = *arc else { panic!() };
        assert!((start - FRAC_PI_2).abs() < 1e-9 && end.abs() < 1e-9, "kept 90°→0° the long way");
        assert!(break_between(&c, v2(5., 0.), v2(5., 0.)).is_none());

        // JOIN collinear lines, arcs of one circle, and a touching chain.
        let a = Shape::Line { a: v2(0., 0.), b: v2(4., 0.) };
        let b = Shape::Line { a: v2(6., 0.), b: v2(9., 0.) };
        assert_eq!(join(&[a.clone(), b], 1e-9), Some(Shape::Line { a: v2(0., 0.), b: v2(9., 0.) }));
        let q1 = Shape::Arc { center: v2(0., 0.), radius: 2.0, start: 0.0, end: FRAC_PI_2 };
        let q2 = Shape::Arc { center: v2(0., 0.), radius: 2.0, start: FRAC_PI_2, end: PI };
        let Some(Shape::Arc { start, end, .. }) = join(&[q1.clone(), q2.clone()], 1e-9) else { panic!() };
        assert!(start.abs() < 1e-9 && (end - PI).abs() < 1e-9);
        let q3 = Shape::Arc { center: v2(0., 0.), radius: 2.0, start: PI, end: 0.0 };
        assert_eq!(join(&[q1, q2, q3], 1e-9), Some(Shape::Circle { center: v2(0., 0.), radius: 2.0 }));
        let up = Shape::Line { a: v2(4., 2.), b: v2(4., 0.) }; // touches a's end, reversed
        let Some(Shape::Polyline { vertices, closed, .. }) = join(&[a, up], 1e-9) else { panic!() };
        assert!(!closed);
        assert_eq!(vertices.iter().map(|v| v.p).collect::<Vec<_>>(), vec![v2(0., 0.), v2(4., 0.), v2(4., 2.)]);

        // LENGTHEN: lines, arcs, polyline end segments.
        assert_eq!(
            lengthen(&l, v2(9., 0.), LengthenMode::Delta(2.0)),
            Some(Shape::Line { a: v2(0., 0.), b: v2(12., 0.) })
        );
        assert_eq!(
            lengthen(&l, v2(1., 0.), LengthenMode::Total(4.0)),
            Some(Shape::Line { a: v2(6., 0.), b: v2(10., 0.) })
        );
        let arc = Shape::Arc { center: v2(0., 0.), radius: 2.0, start: 0.0, end: FRAC_PI_2 };
        let longer = lengthen(&arc, v2(0., 2.), LengthenMode::Percent(200.0)).unwrap();
        assert!((path_length(&longer).unwrap() - PI * 2.0).abs() < 1e-9, "doubled from π");
        let pl = Shape::Polyline {
            vertices: vec![PolyVertex { p: v2(0., 0.), bulge: 0.0 }, PolyVertex { p: v2(5., 0.), bulge: 0.0 }],
            closed: false,
            width: 0.0,
        };
        let Some(Shape::Polyline { vertices, .. }) = lengthen(&pl, v2(5., 0.), LengthenMode::Delta(-1.0)) else {
            panic!()
        };
        assert_eq!(vertices[1].p, v2(4., 0.));
        assert!(lengthen(&l, v2(9., 0.), LengthenMode::Delta(-20.0)).is_none(), "can't shorten to nothing");
    }
}
