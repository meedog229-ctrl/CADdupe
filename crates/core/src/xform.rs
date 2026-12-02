//! Similarity transforms (move, rotate, uniform scale, mirror) and grip editing.
//!
//! Every editing transform in CAD is a *similarity*: it maps circles to circles and arcs to
//! arcs, so each shape stays the same kind. Mirroring (negative determinant) reverses curve
//! direction, which matters for arcs (swap ends), bulges (negate) and ellipses (negate params).

use crate::curve::{normalize_angle, sweep_between};
use crate::draw_cmds::arc_3p;
use crate::geom::{v2, Aabb, Vec2};
use crate::model::{HAlign, Shape, VAlign};
use crate::nurbs;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

/// `p ↦ M·p + t` with M = [[a, b], [c, d]].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Affine2 {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub t: Vec2,
}

impl Affine2 {
    pub const IDENTITY: Affine2 = Affine2 { a: 1.0, b: 0.0, c: 0.0, d: 1.0, t: Vec2::ZERO };

    pub fn translate(d: Vec2) -> Affine2 {
        Affine2 { t: d, ..Affine2::IDENTITY }
    }

    pub fn rotate_about(center: Vec2, angle: f64) -> Affine2 {
        let (s, c) = angle.sin_cos();
        Affine2::linear_about(center, c, -s, s, c)
    }

    pub fn scale_about(center: Vec2, k: f64) -> Affine2 {
        Affine2::linear_about(center, k, 0.0, 0.0, k)
    }

    /// Reflection across the line through `p` and `q`.
    pub fn mirror(p: Vec2, q: Vec2) -> Affine2 {
        let a2 = 2.0 * (q - p).angle();
        let (s, c) = a2.sin_cos();
        Affine2::linear_about(p, c, s, s, -c)
    }

    fn linear_about(o: Vec2, a: f64, b: f64, c: f64, d: f64) -> Affine2 {
        // M·(p − o) + o  =  M·p + (o − M·o)
        let m = Affine2 { a, b, c, d, t: Vec2::ZERO };
        Affine2 { t: o - m.apply_vec(o), ..m }
    }

    /// `self ∘ first`: apply `first`, then `self`.
    pub fn compose(&self, first: &Affine2) -> Affine2 {
        // Columns of the combined matrix: where the axes go under `first`, then `self`.
        let ex = self.apply_vec(v2(first.a, first.c));
        let ey = self.apply_vec(v2(first.b, first.d));
        Affine2 { a: ex.x, b: ey.x, c: ex.y, d: ey.y, t: self.apply(first.t) }
    }

    pub fn apply(&self, p: Vec2) -> Vec2 {
        self.apply_vec(p) + self.t
    }

    pub fn apply_vec(&self, v: Vec2) -> Vec2 {
        v2(self.a * v.x + self.b * v.y, self.c * v.x + self.d * v.y)
    }

    pub fn det(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    /// Uniform scale factor of a similarity.
    pub fn scale(&self) -> f64 {
        self.det().abs().sqrt()
    }

    pub fn is_mirror(&self) -> bool {
        self.det() < 0.0
    }

    /// Rotation angle of the linear part (for mirrors: the angle the +X axis is sent to).
    pub fn rotation(&self) -> f64 {
        self.apply_vec(v2(1.0, 0.0)).angle()
    }
}

impl Shape {
    /// The shape under a similarity transform. Text follows the "readable mirror" convention:
    /// mirrored text is repositioned but never reads backwards or upside down.
    pub fn transformed(&self, m: &Affine2) -> Shape {
        let s = m.scale();
        let flip = m.is_mirror();
        match self {
            Shape::Line { a, b } => Shape::Line { a: m.apply(*a), b: m.apply(*b) },
            Shape::Image { path, pos, u, v } => {
                // Keep the lower-left corner at `pos` with u, v right-handed after a mirror.
                let (p, mu, mv) = (m.apply(*pos), m.apply_vec(*u), m.apply_vec(*v));
                if mu.cross(mv) >= 0.0 {
                    Shape::Image { path: path.clone(), pos: p, u: mu, v: mv }
                } else {
                    Shape::Image { path: path.clone(), pos: p + mu, u: -mu, v: mv }
                }
            }
            Shape::Circle { center, radius } => Shape::Circle { center: m.apply(*center), radius: radius * s },
            Shape::Arc { center, radius, .. } => {
                let pr = self.prims()[0];
                let c = m.apply(*center);
                let (ps, pe) = (m.apply(pr.start_point()), m.apply(pr.end_point()));
                let (ps, pe) = if flip { (pe, ps) } else { (ps, pe) };
                Shape::Arc {
                    center: c,
                    radius: radius * s,
                    start: normalize_angle((ps - c).angle()),
                    end: normalize_angle((pe - c).angle()),
                }
            }
            Shape::Polyline { vertices, closed, width } => Shape::Polyline {
                vertices: vertices
                    .iter()
                    .map(|v| crate::model::PolyVertex { p: m.apply(v.p), bulge: if flip { -v.bulge } else { v.bulge } })
                    .collect(),
                closed: *closed,
                width: width * s,
            },
            Shape::Ellipse { center, major, ratio, start, end } => {
                let full = sweep_between(*start, *end) >= TAU - 1e-12;
                let (start, end) = match (full, flip) {
                    (true, _) => (0.0, TAU),
                    (false, false) => (*start, *end),
                    (false, true) => (normalize_angle(-end), normalize_angle(-start)),
                };
                Shape::Ellipse { center: m.apply(*center), major: m.apply_vec(*major), ratio: *ratio, start, end }
            }
            Shape::Spline { curve, fit } => {
                // NURBS are affine invariant: transforming control points transforms the curve.
                let mut c = curve.clone();
                c.ctrl.iter_mut().for_each(|p| *p = m.apply(*p));
                Shape::Spline { curve: c, fit: fit.iter().map(|p| m.apply(*p)).collect() }
            }
            Shape::Point { p } => Shape::Point { p: m.apply(*p) },
            Shape::Insert { block, pos, scale, rotation, attribs, cache } => {
                // M·R(θ)·S: a rotation adds; a mirror R(2α)·diag(1,−1) gives R(2α−θ)·diag(sx, −sy).
                let phi = m.rotation();
                let (rot, sc) = if flip {
                    (phi - rotation, v2(scale.x * s, -scale.y * s))
                } else {
                    (phi + rotation, v2(scale.x * s, scale.y * s))
                };
                Shape::Insert {
                    block: block.clone(),
                    pos: m.apply(*pos),
                    scale: sc,
                    rotation: normalize_angle(rot),
                    attribs: attribs
                        .iter()
                        .map(|a| crate::block::Attrib { text: a.text.transformed(m), ..a.clone() })
                        .collect(),
                    cache: cache
                        .iter()
                        .map(|e| crate::model::Entity { shape: e.shape.transformed(m), ..e.clone() })
                        .collect(),
                }
            }
            // Viewports stay axis-aligned: move and scale the frame, keep the model view.
            Shape::Viewport { center, width, height, view_center, scale, frozen } => Shape::Viewport {
                center: m.apply(*center),
                width: width * s,
                height: height * s,
                view_center: *view_center,
                scale: scale * s,
                frozen: frozen.clone(),
            },
            Shape::Dimension { kind, text, text_pos, style, cache } => {
                let mut kind = kind.clone();
                if let crate::dim::DimKind::Linear { angle, .. } = &mut kind {
                    *angle = normalize_angle(m.apply_vec(Vec2::from_polar(1.0, *angle)).angle());
                }
                for p in kind.points_mut() {
                    *p = m.apply(*p);
                }
                Shape::Dimension {
                    kind,
                    text: text.clone(),
                    text_pos: text_pos.map(|p| m.apply(p)),
                    style: style.clone(),
                    cache: cache.iter().map(|s| s.transformed(m)).collect(),
                }
            }
            Shape::Hatch { loops, solid, pattern, angle, scale, lines, assoc } => Shape::Hatch {
                assoc: assoc.clone(),
                loops: loops
                    .iter()
                    .map(|l| {
                        l.iter()
                            .map(|v| crate::model::PolyVertex {
                                p: m.apply(v.p),
                                bulge: if flip { -v.bulge } else { v.bulge },
                            })
                            .collect()
                    })
                    .collect(),
                solid: *solid,
                pattern: pattern.clone(),
                angle: normalize_angle(m.apply_vec(Vec2::from_polar(1.0, *angle)).angle()),
                scale: scale * s,
                lines: lines.iter().map(|l| crate::hatch::map_patline(l, m)).collect(),
            },
            Shape::AttDef { tag, prompt, text, invisible } => Shape::AttDef {
                tag: tag.clone(),
                prompt: prompt.clone(),
                text: Box::new(text.transformed(m)),
                invisible: *invisible,
            },
            Shape::MText { pos, height, width, rotation, attach, contents, style, line_spacing } => {
                // Same readable-mirror rule as TEXT: flip the column or the row of the attachment.
                let dir = m.apply_vec(Vec2::from_polar(1.0, *rotation));
                let up = m.apply_vec(Vec2::from_polar(1.0, rotation + FRAC_PI_2));
                let (row, col) = crate::mtext::attach_parts(*attach);
                let (row, col, angle) = if !flip {
                    (row, col, dir.angle())
                } else if up.y >= -1e-9 {
                    (row, 2 - col, (-dir).angle())
                } else {
                    (2 - row, col, dir.angle())
                };
                Shape::MText {
                    pos: m.apply(*pos),
                    height: height * s,
                    width: width * s,
                    rotation: normalize_angle(angle),
                    attach: (row * 3 + col + 1) as u8,
                    contents: contents.clone(),
                    style: style.clone(),
                    line_spacing: *line_spacing,
                }
            }
            Shape::Text { pos, height, rotation, value, style, width_factor, halign, valign } => {
                let dir = m.apply_vec(Vec2::from_polar(1.0, *rotation));
                let up = m.apply_vec(Vec2::from_polar(1.0, rotation + FRAC_PI_2));
                let (mut ha, mut va, angle) = (*halign, *valign, dir.angle());
                let angle = if !flip {
                    angle
                } else if (-dir).perp().dot(up) > 0.0 && up.y >= -1e-9 {
                    // Reverse the reading direction: the box flips left-right.
                    ha = match ha {
                        HAlign::Left => HAlign::Right,
                        HAlign::Right => HAlign::Left,
                        c => c,
                    };
                    (-dir).angle()
                } else {
                    // Turn the text over: the box flips top-bottom.
                    va = match va {
                        VAlign::Top => VAlign::Bottom,
                        VAlign::Bottom => VAlign::Top,
                        v => v,
                    };
                    angle
                };
                Shape::Text {
                    pos: m.apply(*pos),
                    height: height * s,
                    rotation: normalize_angle(angle),
                    value: value.clone(),
                    style: style.clone(),
                    width_factor: *width_factor,
                    halign: ha,
                    valign: va,
                }
            }
        }
    }

    /// Grip points, in a fixed order per shape type (see [`Shape::with_grip_moved`]).
    pub fn grips(&self) -> Vec<Vec2> {
        match self {
            Shape::Line { a, b } => vec![*a, a.mid(*b), *b],
            Shape::Image { pos, u, v, .. } => vec![*pos, *pos + *u, *pos + *u + *v, *pos + *v],
            Shape::Circle { center, radius } => {
                let mut g = vec![*center];
                g.extend((0..4).map(|k| *center + Vec2::from_polar(*radius, k as f64 * FRAC_PI_2)));
                g
            }
            Shape::Arc { center, .. } => {
                let pr = self.prims()[0];
                let (a, b) = pr.range();
                vec![pr.start_point(), pr.point(0.5 * (a + b)), pr.end_point(), *center]
            }
            Shape::Polyline { vertices, .. } => vertices.iter().map(|v| v.p).collect(),
            Shape::Ellipse { center, major, ratio, .. } => {
                let minor = major.perp() * *ratio;
                vec![*center, *center + *major, *center - *major, *center + minor, *center - minor]
            }
            Shape::Spline { curve, fit } => {
                if !fit.is_empty() {
                    fit.clone()
                } else {
                    curve.ctrl[..unique_ctrl_count(curve)].to_vec()
                }
            }
            Shape::Point { p } => vec![*p],
            Shape::Text { pos, .. } | Shape::MText { pos, .. } | Shape::Insert { pos, .. } => vec![*pos],
            Shape::AttDef { text, .. } => text.grips(),
            Shape::Hatch { .. } => vec![self.bbox().center()],
            Shape::Viewport { center, width, height, .. } => {
                let r = crate::layout::viewport_rect(*center, *width, *height);
                vec![r.min, v2(r.max.x, r.min.y), r.max, v2(r.min.x, r.max.y), *center]
            }
            Shape::Dimension { kind, text_pos, .. } => {
                let mut g = kind.points();
                g.extend(*text_pos);
                g
            }
        }
    }

    /// Move grip `i` to `p`. Returns None when the result would be degenerate.
    pub fn with_grip_moved(&self, i: usize, p: Vec2) -> Option<Shape> {
        let g = self.grips();
        let delta = p - *g.get(i)?;
        let moved = |s: &Shape| s.transformed(&Affine2::translate(delta));
        let out = match self {
            // Any corner moves the whole image (scale and rotate it with SCALE / ROTATE).
            Shape::Image { .. } => moved(self),
            Shape::Line { a, b } => match i {
                0 => Shape::Line { a: p, b: *b },
                1 => moved(self),
                _ => Shape::Line { a: *a, b: p },
            },
            Shape::Circle { center, .. } => match i {
                0 => moved(self),
                _ => Shape::Circle { center: *center, radius: p.dist(*center) },
            },
            Shape::Arc { .. } => match i {
                0 => arc_3p(p, g[1], g[2])?,
                1 => arc_3p(g[0], p, g[2])?,
                2 => arc_3p(g[0], g[1], p)?,
                _ => moved(self),
            },
            Shape::Polyline { vertices, closed, width } => {
                let mut v = vertices.clone();
                v[i].p = p;
                Shape::Polyline { vertices: v, closed: *closed, width: *width }
            }
            Shape::Ellipse { center, major, ratio, start, end } => {
                let minor_len = major.len() * ratio;
                match i {
                    0 => moved(self),
                    1 | 2 => {
                        let new_major = if i == 1 { p - *center } else { *center - p };
                        let a = new_major.len();
                        if a == 0.0 {
                            return None;
                        }
                        if minor_len <= a {
                            Shape::Ellipse {
                                center: *center,
                                major: new_major,
                                ratio: minor_len / a,
                                start: *start,
                                end: *end,
                            }
                        } else {
                            // The dragged axis became the short one: swap axes (full ellipses only).
                            Shape::Ellipse {
                                center: *center,
                                major: new_major.perp() / a * minor_len,
                                ratio: a / minor_len,
                                start: 0.0,
                                end: TAU,
                            }
                        }
                    }
                    _ => {
                        let b = (p - *center).dot(major.perp() / major.len()).abs();
                        let a = major.len();
                        if b <= a {
                            Shape::Ellipse { center: *center, major: *major, ratio: b / a, start: *start, end: *end }
                        } else {
                            Shape::Ellipse {
                                center: *center,
                                major: major.perp() / a * b,
                                ratio: a / b,
                                start: 0.0,
                                end: TAU,
                            }
                        }
                    }
                }
            }
            Shape::Spline { curve, fit } => {
                let closed = crate::curve::Prim::Spline(curve).is_closed();
                if !fit.is_empty() {
                    let mut f = fit.clone();
                    f[i] = p;
                    let c = if closed { nurbs::interpolate_closed(&f)? } else { nurbs::interpolate(&f)? };
                    Shape::Spline { curve: c, fit: f }
                } else {
                    let mut c = curve.clone();
                    let n = unique_ctrl_count(curve);
                    // Periodic curves repeat their first control points at the end; keep copies in sync.
                    let mut j = i;
                    while j < c.ctrl.len() {
                        c.ctrl[j] = p;
                        j += n;
                    }
                    Shape::Spline { curve: c, fit: vec![] }
                }
            }
            Shape::Point { .. } => Shape::Point { p },
            Shape::Viewport { width, height, view_center, scale, frozen, .. } => {
                if i == 4 {
                    moved(self)
                } else {
                    // Corner grips resize; the opposite corner stays put.
                    let opp = g[(i + 2) % 4];
                    let (w, h) = ((p.x - opp.x).abs(), (p.y - opp.y).abs());
                    let _ = (width, height);
                    Shape::Viewport {
                        center: p.mid(opp),
                        width: w,
                        height: h,
                        view_center: *view_center,
                        scale: *scale,
                        frozen: frozen.clone(),
                    }
                }
            }
            Shape::Dimension { kind, text, text_pos, style, .. } => {
                let mut kind = kind.clone();
                let mut tp = *text_pos;
                let n = kind.points().len();
                if i < n {
                    *kind.points_mut()[i] = p;
                } else {
                    tp = Some(p);
                }
                Shape::Dimension { kind, text: text.clone(), text_pos: tp, style: style.clone(), cache: vec![] }
            }
            Shape::Text { .. }
            | Shape::MText { .. }
            | Shape::Insert { .. }
            | Shape::AttDef { .. }
            | Shape::Hatch { .. } => moved(self),
        };
        out.is_valid().then_some(out)
    }
}

impl Shape {
    /// STRETCH: move the definition points that lie inside the crossing window `win` by `d`.
    /// An object whose points are all inside simply moves. Otherwise:
    /// - lines, polylines (bulges kept), splines (fit points, else control points), hatch
    ///   boundary vertices and dimension definition points move individually;
    /// - an arc's endpoints move and its *sagitta* (chord height) is kept, so it stays an
    ///   arc of the same bow;
    /// - circles, ellipses, text, blocks and points move if their center or insertion point
    ///   is inside, and are left alone otherwise.
    ///
    /// Returns None if nothing is affected (or the result would be degenerate).
    pub fn stretched(&self, win: &Aabb, d: Vec2) -> Option<Shape> {
        let inside = |p: Vec2| win.contains_point(p);
        let moved = || self.transformed(&Affine2::translate(d));
        let out = match self {
            Shape::Image { .. } => {
                if !self.grips().iter().all(|p| inside(*p)) {
                    return None;
                }
                moved()
            }
            Shape::Line { a, b } => match (inside(*a), inside(*b)) {
                (false, false) => return None,
                (ia, ib) => Shape::Line { a: if ia { *a + d } else { *a }, b: if ib { *b + d } else { *b } },
            },
            Shape::Arc { center, radius, start, end } => {
                let pr = self.prims()[0];
                let (a, b) = (pr.start_point(), pr.end_point());
                match (inside(a), inside(b)) {
                    (false, false) => return None,
                    (true, true) => moved(),
                    (ia, ib) => {
                        let sweep = sweep_between(*start, *end);
                        let sagitta = radius * (1.0 - (sweep / 2.0).cos());
                        let (na, nb) = (if ia { a + d } else { a }, if ib { b + d } else { b });
                        let chord = na.dist(nb);
                        if chord < 1e-12 {
                            return None;
                        }
                        let (c, r, st, sw) = crate::curve::bulge_arc(na, nb, 2.0 * sagitta / chord)?;
                        let _ = center;
                        Shape::Arc { center: c, radius: r, start: st, end: normalize_angle(st + sw) }
                    }
                }
            }
            Shape::Polyline { vertices, closed, width } => {
                if !vertices.iter().any(|v| inside(v.p)) {
                    return None;
                }
                let v = vertices
                    .iter()
                    .map(|v| crate::model::PolyVertex { p: if inside(v.p) { v.p + d } else { v.p }, bulge: v.bulge })
                    .collect();
                Shape::Polyline { vertices: v, closed: *closed, width: *width }
            }
            Shape::Spline { .. } => {
                let g = self.grips();
                if !g.iter().any(|p| inside(*p)) {
                    return None;
                }
                let mut s = self.clone();
                for (i, p) in g.iter().enumerate().filter(|(_, p)| inside(**p)) {
                    s = s.with_grip_moved(i, *p + d)?;
                }
                s
            }
            Shape::Hatch { loops, solid, pattern, angle, scale, lines, assoc } => {
                let pts: Vec<Vec2> = loops.iter().flatten().map(|v| v.p).collect();
                if !pts.iter().any(|p| inside(*p)) {
                    return None;
                }
                if pts.iter().all(|p| inside(*p)) {
                    moved()
                } else {
                    let loops = loops
                        .iter()
                        .map(|l| {
                            l.iter()
                                .map(|v| crate::model::PolyVertex {
                                    p: if inside(v.p) { v.p + d } else { v.p },
                                    bulge: v.bulge,
                                })
                                .collect()
                        })
                        .collect();
                    Shape::Hatch {
                        loops,
                        solid: *solid,
                        pattern: pattern.clone(),
                        angle: *angle,
                        scale: *scale,
                        lines: lines.clone(),
                        assoc: assoc.clone(),
                    }
                }
            }
            Shape::Dimension { kind, text, text_pos, style, .. } => {
                let mut kind = kind.clone();
                let mut any = false;
                for p in kind.points_mut() {
                    if inside(*p) {
                        *p += d;
                        any = true;
                    }
                }
                let tp = match text_pos {
                    Some(t) if inside(*t) => {
                        any = true;
                        Some(*t + d)
                    }
                    t => *t,
                };
                if !any {
                    return None;
                }
                Shape::Dimension { kind, text: text.clone(), text_pos: tp, style: style.clone(), cache: vec![] }
            }
            Shape::Viewport { .. } => {
                if !self.grips().iter().all(|p| inside(*p)) {
                    return None;
                }
                moved()
            }
            // Anchored objects: center or insertion point decides.
            Shape::Circle { center: c, .. } | Shape::Ellipse { center: c, .. } => {
                if !inside(*c) {
                    return None;
                }
                moved()
            }
            Shape::Point { p }
            | Shape::Text { pos: p, .. }
            | Shape::MText { pos: p, .. }
            | Shape::Insert { pos: p, .. } => {
                if !inside(*p) {
                    return None;
                }
                moved()
            }
            Shape::AttDef { text, .. } => {
                if !text.grips().first().is_some_and(|p| inside(*p)) {
                    return None;
                }
                moved()
            }
        };
        out.is_valid().then_some(out)
    }
}

/// Control points that are not periodic wrap-around copies.
fn unique_ctrl_count(c: &nurbs::Nurbs) -> usize {
    let n = c.ctrl.len();
    let p = c.degree;
    if n > 2 * p && (0..p).all(|k| c.ctrl[k] == c.ctrl[n - p + k]) {
        n - p
    } else {
        n
    }
}

/// Angle helper for tests and commands: rotation of `v` relative to +X, in (−π, π].
pub fn angle_of(v: Vec2) -> f64 {
    let a = v.angle();
    if a <= -PI {
        a + TAU
    } else {
        a
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PolyVertex;

    fn close(a: Vec2, b: Vec2) -> bool {
        a.dist(b) < 1e-9
    }

    #[test]
    fn affine_basics() {
        let r = Affine2::rotate_about(v2(1., 1.), FRAC_PI_2);
        assert!(close(r.apply(v2(2., 1.)), v2(1., 2.)));
        let m = Affine2::mirror(v2(0., 0.), v2(0., 10.)); // the Y axis
        assert!(close(m.apply(v2(3., 4.)), v2(-3., 4.)));
        assert!(m.is_mirror());
        let s = Affine2::scale_about(v2(1., 0.), 3.0);
        assert!(close(s.apply(v2(2., 0.)), v2(4., 0.)));
        assert!((s.scale() - 3.0).abs() < 1e-12);
    }

    #[test]
    fn mirrored_arc_keeps_its_points() {
        let arc = Shape::Arc { center: v2(0., 0.), radius: 2.0, start: 0.0, end: FRAC_PI_2 };
        let m = Affine2::mirror(v2(5., -1.), v2(5., 1.)); // x = 5
        let out = arc.transformed(&m);
        let pr = out.prims()[0];
        // Endpoints (2,0) and (0,2) map to (8,0) and (10,2); the arc is still the quarter between them.
        let ends = [pr.start_point(), pr.end_point()];
        assert!(ends.iter().any(|p| close(*p, v2(8., 0.))) && ends.iter().any(|p| close(*p, v2(10., 2.))));
        let (a, b) = pr.range();
        assert!((b - a - FRAC_PI_2).abs() < 1e-9);
        assert!(close(pr.point(0.5 * (a + b)), v2(10. - 2f64.sqrt(), 2f64.sqrt())));
    }

    #[test]
    fn mirrored_polyline_and_ellipse_match_pointwise() {
        let m = Affine2::mirror(v2(0., 0.), v2(1., 2.));
        let shapes = vec![
            Shape::Polyline {
                vertices: vec![
                    PolyVertex { p: v2(0., 0.), bulge: 0.5 },
                    PolyVertex { p: v2(4., 1.), bulge: -0.3 },
                    PolyVertex { p: v2(6., 5.), bulge: 0.0 },
                ],
                closed: false,
                width: 0.0,
            },
            Shape::Ellipse { center: v2(3., 1.), major: v2(4., 1.), ratio: 0.5, start: 0.4, end: 2.9 },
            Shape::Spline { curve: nurbs::interpolate(&[v2(0., 0.), v2(2., 3.), v2(5., -1.)]).unwrap(), fit: vec![] },
        ];
        for s in shapes {
            let t = s.transformed(&m);
            // Every point of the original, mirrored, lies on the transformed shape.
            for path in s.flatten(1e-3) {
                for p in path {
                    let d = t.distance_to(m.apply(p));
                    assert!(d < 1e-6, "{} off by {d}", s.kind_name());
                }
            }
        }
    }

    #[test]
    fn mirrored_text_stays_readable() {
        let t = Shape::Text {
            pos: v2(2., 0.),
            height: 1.0,
            rotation: 0.0,
            value: "AB".into(),
            style: "Standard".into(),
            width_factor: 1.0,
            halign: HAlign::Left,
            valign: VAlign::Baseline,
        };
        let Shape::Text { pos, rotation, halign, .. } = t.transformed(&Affine2::mirror(v2(0., 0.), v2(0., 1.))) else {
            panic!()
        };
        assert!(close(pos, v2(-2., 0.)) && rotation.abs() < 1e-12 && halign == HAlign::Right);
        let Shape::Text { rotation, valign, .. } = t.transformed(&Affine2::mirror(v2(0., 0.), v2(1., 0.))) else {
            panic!()
        };
        assert!(rotation.abs() < 1e-12 && valign == VAlign::Baseline);
    }

    #[test]
    fn grips_edit_shapes() {
        let l = Shape::Line { a: v2(0., 0.), b: v2(10., 0.) };
        assert_eq!(l.with_grip_moved(2, v2(10., 5.)).unwrap(), Shape::Line { a: v2(0., 0.), b: v2(10., 5.) });
        assert_eq!(l.with_grip_moved(1, v2(5., 1.)).unwrap(), Shape::Line { a: v2(0., 1.), b: v2(10., 1.) });
        let c = Shape::Circle { center: v2(0., 0.), radius: 1.0 };
        assert_eq!(c.with_grip_moved(3, v2(0., -4.)).unwrap(), Shape::Circle { center: v2(0., 0.), radius: 4.0 });
        let a = Shape::Arc { center: v2(0., 0.), radius: 1.0, start: 0.0, end: PI };
        let a2 = a.with_grip_moved(1, v2(0., 3.)).unwrap(); // pull the midpoint up
        assert!(a2.distance_to(v2(0., 3.)) < 1e-9 && a2.distance_to(v2(1., 0.)) < 1e-9);
        let e = Shape::Ellipse { center: v2(0., 0.), major: v2(4., 0.), ratio: 0.5, start: 0.0, end: TAU };
        let Shape::Ellipse { ratio, .. } = e.with_grip_moved(3, v2(0., 3.)).unwrap() else { panic!() };
        assert!((ratio - 0.75).abs() < 1e-12);
        let sp = Shape::Spline {
            curve: nurbs::periodic(&[v2(0., 0.), v2(4., 0.), v2(4., 4.), v2(0., 4.)], 3).unwrap(),
            fit: vec![],
        };
        assert_eq!(sp.grips().len(), 4);
        let moved = sp.with_grip_moved(0, v2(-2., -2.)).unwrap();
        let Shape::Spline { curve, .. } = &moved else { panic!() };
        let (a, b) = curve.domain();
        assert!(close(curve.point(a), curve.point(b)), "periodic copies stay in sync");
    }
}
