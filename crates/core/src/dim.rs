//! Dimensions: linear (rotated), aligned, angular (3-point), radius and diameter.
//!
//! A dimension stores only its *definition points* (DXF semantics) plus an optional text
//! override and position. Its graphics — extension lines, dimension line or arc, arrowheads
//! and text — are generated from those points and a dimension style, and cached on the shape
//! like a block reference's geometry, so snapping, picking and rendering need no special
//! cases and the dimension follows its points whenever they move.

use crate::curve::{normalize_angle, sweep_between};
use crate::geom::{v2, Vec2};
use crate::model::{HAlign, PolyVertex, Shape, VAlign};
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, PI, TAU};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DimStyle {
    pub name: String,
    /// DIMSCALE: overall scale of sizes below.
    pub scale: f64,
    /// DIMASZ: arrowhead length.
    pub arrow: f64,
    /// DIMTXT: text height.
    pub text_height: f64,
    /// DIMEXO: gap between the object and the extension line.
    pub ext_offset: f64,
    /// DIMEXE: extension beyond the dimension line.
    pub ext_extend: f64,
    /// DIMGAP: gap between the dimension line and the text.
    pub gap: f64,
    /// DIMDEC: decimal places for lengths (angles use the same).
    pub decimals: u8,
    /// DIMCEN: center mark size for radius/diameter (0 = none).
    pub center_mark: f64,
    /// DIMDLI: spacing between stacked baseline dimensions.
    pub baseline: f64,
}

impl Default for DimStyle {
    fn default() -> Self {
        DimStyle {
            name: "Standard".into(),
            scale: 1.0,
            arrow: 2.5,
            text_height: 2.5,
            ext_offset: 0.625,
            ext_extend: 1.25,
            gap: 0.625,
            decimals: 2,
            center_mark: 2.5,
            baseline: 3.75,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum DimKind {
    /// Distance between `a` and `b` measured along `angle` (0 = horizontal); the dimension
    /// line passes through `line`.
    Linear {
        a: Vec2,
        b: Vec2,
        line: Vec2,
        angle: f64,
    },
    /// True distance between `a` and `b`; dimension line parallel to a→b through `line`.
    Aligned {
        a: Vec2,
        b: Vec2,
        line: Vec2,
    },
    /// Angle at `center` between the rays to `a` and `b`, on the side where `arc` lies.
    Angular {
        center: Vec2,
        a: Vec2,
        b: Vec2,
        arc: Vec2,
    },
    /// Radius of a circle/arc: `point` is where the dimension touches it.
    Radius {
        center: Vec2,
        point: Vec2,
    },
    Diameter {
        center: Vec2,
        point: Vec2,
    },
    /// Ordinate: the X (`x_datum`) or Y distance of `feature` from `origin`, on a leader
    /// from the feature to `leader`.
    Ordinate {
        origin: Vec2,
        feature: Vec2,
        leader: Vec2,
        x_datum: bool,
    },
    /// A multileader: several leader lines (each from its arrow tip through any bends) that
    /// all end at `landing`, where the dogleg and the note (the dimension's text) start.
    MLeader {
        lines: Vec<Vec<Vec2>>,
        landing: Vec2,
    },
    /// A leader: an arrow at `points[0]`, a path through the points, and the annotation
    /// text (the dimension's text, MTEXT codes allowed) beside the last point.
    Leader {
        points: Vec<Vec2>,
    },
}

impl DimKind {
    pub fn points(&self) -> Vec<Vec2> {
        match self {
            DimKind::Linear { a, b, line, .. } | DimKind::Aligned { a, b, line } => vec![*a, *b, *line],
            DimKind::Angular { center, a, b, arc } => vec![*center, *a, *b, *arc],
            DimKind::Radius { center, point } | DimKind::Diameter { center, point } => vec![*center, *point],
            DimKind::Leader { points } => points.clone(),
            DimKind::Ordinate { origin, feature, leader, .. } => vec![*origin, *feature, *leader],
            DimKind::MLeader { lines, landing } => {
                lines.iter().flatten().copied().chain(std::iter::once(*landing)).collect()
            }
        }
    }

    pub fn points_mut(&mut self) -> Vec<&mut Vec2> {
        match self {
            DimKind::Linear { a, b, line, .. } | DimKind::Aligned { a, b, line } => vec![a, b, line],
            DimKind::Angular { center, a, b, arc } => vec![center, a, b, arc],
            DimKind::Radius { center, point } | DimKind::Diameter { center, point } => vec![center, point],
            DimKind::Leader { points } => points.iter_mut().collect(),
            DimKind::Ordinate { origin, feature, leader, .. } => vec![origin, feature, leader],
            DimKind::MLeader { lines, landing } => lines.iter_mut().flatten().chain(std::iter::once(landing)).collect(),
        }
    }

    /// Any point on the dimension line is equivalent; keep the one at the second extension
    /// line (as DXF writes it) so representations compare equal.
    pub fn canonicalize(&mut self) {
        match self {
            DimKind::Linear { b, line, angle, .. } => {
                let d = Vec2::from_polar(1.0, *angle);
                *line = *line + d * (*b - *line).dot(d);
            }
            DimKind::Aligned { a, b, line } => {
                if let Some(u) = (*b - *a).normalized() {
                    let n = u.perp();
                    *line = *b + n * (*line - *a).dot(n);
                }
            }
            _ => {}
        }
    }

    /// The measured value (length, or angle in radians).
    pub fn measure(&self) -> f64 {
        match self {
            DimKind::Linear { a, b, angle, .. } => (*b - *a).dot(Vec2::from_polar(1.0, *angle)).abs(),
            DimKind::Aligned { a, b, .. } => a.dist(*b),
            DimKind::Angular { center, a, b, arc } => angular_sweep(*center, *a, *b, *arc).1,
            DimKind::Radius { center, point } => center.dist(*point),
            DimKind::Diameter { center, point } => 2.0 * center.dist(*point),
            DimKind::Leader { .. } | DimKind::MLeader { .. } => 0.0,
            DimKind::Ordinate { origin, feature, x_datum, .. } => {
                if *x_datum {
                    (feature.x - origin.x).abs()
                } else {
                    (feature.y - origin.y).abs()
                }
            }
        }
    }
}

/// (start angle, sweep) of the angular dimension's arc: the CCW sweep a→b if the arc point
/// lies inside it, otherwise b→a.
fn angular_sweep(c: Vec2, a: Vec2, b: Vec2, arc: Vec2) -> (f64, f64) {
    let (aa, ab, ap) = ((a - c).angle(), (b - c).angle(), (arc - c).angle());
    let s = sweep_between(aa, ab);
    if normalize_angle(ap - aa) <= s {
        (aa, s)
    } else {
        (ab, sweep_between(ab, aa))
    }
}

/// Measurement text with the style's precision, honoring an override (`<>` = the value).
pub fn format_value(kind: &DimKind, style: &DimStyle, text: Option<&str>) -> String {
    if let DimKind::Leader { .. } | DimKind::MLeader { .. } = kind {
        return text.unwrap_or("").to_string(); // a leader's text is its annotation
    }
    let v = kind.measure();
    let dec = style.decimals as usize;
    let mut s = match kind {
        DimKind::Angular { .. } => format!("{:.*}°", dec.min(4), v.to_degrees()),
        DimKind::Radius { .. } => format!("R{v:.dec$}"),
        DimKind::Diameter { .. } => format!("⌀{v:.dec$}"),
        _ => format!("{v:.dec$}"),
    };
    if let Some(t) = text.filter(|t| !t.is_empty()) {
        s = if t.contains("<>") { t.replace("<>", &s) } else { t.to_string() };
    }
    s
}

/// Rotation that keeps text readable (never upside down), for a baseline along `dir`.
fn readable(dir: Vec2) -> f64 {
    let a = normalize_angle(dir.angle());
    if a > FRAC_PI_2 + 1e-9 && a <= 3.0 * FRAC_PI_2 + 1e-9 {
        a - PI
    } else {
        a
    }
}

fn arrow(tip: Vec2, toward: Vec2, size: f64) -> Option<Shape> {
    let u = (toward - tip).normalized()?;
    let base = tip + u * size;
    let w = u.perp() * (size / 6.0);
    Some(Shape::Hatch {
        loops: vec![vec![
            PolyVertex { p: tip, bulge: 0.0 },
            PolyVertex { p: base + w, bulge: 0.0 },
            PolyVertex { p: base - w, bulge: 0.0 },
        ]],
        solid: true,
        pattern: "SOLID".into(),
        assoc: vec![],
        angle: 0.0,
        scale: 1.0,
        lines: vec![],
    })
}

fn text(pos: Vec2, rotation: f64, value: String, height: f64, valign: VAlign) -> Shape {
    Shape::Text {
        pos,
        height,
        rotation: normalize_angle(rotation),
        value,
        style: "Standard".into(),
        width_factor: 1.0,
        halign: HAlign::Center,
        valign,
    }
}

fn ext_line(from: Vec2, to: Vec2, exo: f64, exe: f64, out: &mut Vec<Shape>) {
    if let Some(u) = (to - from).normalized() {
        if from.dist(to) > exo {
            out.push(Shape::Line { a: from + u * exo, b: to + u * exe });
        }
    }
}

/// Graphics of a dimension (lines, arrowheads as solid fills, and text).
pub fn geometry(kind: &DimKind, style: &DimStyle, text_override: Option<&str>, text_pos: Option<Vec2>) -> Vec<Shape> {
    let k = style.scale.max(1e-9);
    let (asz, th, exo, exe, gap) =
        (style.arrow * k, style.text_height * k, style.ext_offset * k, style.ext_extend * k, style.gap * k);
    let label = format_value(kind, style, text_override);
    let mut out = vec![];
    match kind {
        DimKind::Ordinate { feature, leader, x_datum, .. } => {
            // Leader: along the measured axis' perpendicular from the feature, with a jog
            // when the end is offset sideways (as CAD ordinate dimensions do).
            let (along, side) = if *x_datum { (v2(0., 1.), v2(1., 0.)) } else { (v2(1., 0.), v2(0., 1.)) };
            let dist = (*leader - *feature).dot(along);
            let dir = if dist >= 0.0 { along } else { -along };
            let start = *feature + dir * exo;
            let offset = (*leader - *feature).dot(side);
            if offset.abs() > 1e-9 && dist.abs() > 4.0 * asz {
                let j1 = *feature + along * (dist - dir.dot(along) * 2.0 * asz);
                let j2 = *leader - dir * asz;
                out.push(Shape::Line { a: start, b: j1 });
                out.push(Shape::Line { a: j1, b: j2 });
                out.push(Shape::Line { a: j2, b: *leader });
            } else {
                let end = *feature + side * offset + along * dist;
                out.push(Shape::Line { a: start, b: end });
            }
            // Text beyond the leader end, along the leader, readable.
            let tw = crate::font::text_width(&label, "Standard", th, 1.0);
            let rot = readable(dir);
            let tdir = Vec2::from_polar(1.0, rot);
            let center = *leader + dir * (gap + tw / 2.0);
            let pos = center - tdir.perp() * (th / 2.0);
            let _ = tdir;
            out.push(text(pos, rot, label, th, VAlign::Bottom));
        }
        DimKind::MLeader { lines, landing } => {
            // Each line: its path to the landing and an arrow at its tip.
            for l in lines {
                let path: Vec<Vec2> = l.iter().copied().chain(std::iter::once(*landing)).collect();
                out.extend(path.windows(2).filter(|w| w[0] != w[1]).map(|w| Shape::Line { a: w[0], b: w[1] }));
                if let [tip, next, ..] = path[..] {
                    out.extend(arrow(tip, next, asz));
                }
            }
            // The dogleg runs away from the first line's tip; the note sits at its end.
            let tip = lines.first().and_then(|l| l.first()).copied().unwrap_or(*landing - v2(1.0, 0.0));
            let dir = if landing.x >= tip.x { 1.0 } else { -1.0 };
            let dogleg_end = *landing + v2(dir * 2.0 * asz, 0.0);
            out.push(Shape::Line { a: *landing, b: dogleg_end });
            if !label.is_empty() {
                out.extend(crate::mtext::layout(&Shape::MText {
                    pos: dogleg_end + v2(dir * gap, th / 2.0),
                    height: th,
                    width: 0.0,
                    rotation: 0.0,
                    attach: if dir > 0.0 { 1 } else { 3 },
                    contents: label.clone(),
                    style: "Standard".into(),
                    line_spacing: 1.0,
                }));
            }
        }
        DimKind::Leader { points } => {
            out.extend(points.windows(2).map(|w| Shape::Line { a: w[0], b: w[1] }));
            if let [tip, next, ..] = points[..] {
                out.extend(arrow(tip, next, asz));
            }
            if let Some(note) = leader_note(points, &label, style) {
                let (hook_from, hook_to, mtext) = note;
                if hook_from != hook_to {
                    out.push(Shape::Line { a: hook_from, b: hook_to });
                }
                out.extend(crate::mtext::layout(&mtext));
            }
        }
        DimKind::Linear { .. } | DimKind::Aligned { .. } => {
            let (a, b, line, d) = match kind {
                DimKind::Linear { a, b, line, angle } => (*a, *b, *line, Vec2::from_polar(1.0, *angle)),
                DimKind::Aligned { a, b, line } => (*a, *b, *line, (*b - *a).normalized().unwrap_or(v2(1.0, 0.0))),
                _ => unreachable!(),
            };
            // Feet of the extension lines on the dimension line.
            let fa = line + d * (a - line).dot(d);
            let fb = line + d * (b - line).dot(d);
            ext_line(a, fa, exo, exe, &mut out);
            ext_line(b, fb, exo, exe, &mut out);
            out.push(Shape::Line { a: fa, b: fb });
            out.extend(arrow(fa, fb, asz));
            out.extend(arrow(fb, fa, asz));
            let rot = readable(fb - fa);
            let up = Vec2::from_polar(1.0, rot).perp();
            let pos = text_pos.unwrap_or(fa.mid(fb) + up * gap);
            out.push(text(pos, rot, label, th, VAlign::Bottom));
        }
        DimKind::Angular { center, a, b, arc } => {
            let r = center.dist(*arc);
            let (start, sweep) = angular_sweep(*center, *a, *b, *arc);
            let end = start + sweep;
            let pa = *center + Vec2::from_polar(r, start);
            let pb = *center + Vec2::from_polar(r, end);
            // Extension lines only where the arc lies beyond the picked points.
            for (p, q) in [(*a, pa), (*b, pb)] {
                if q.dist(*center) > p.dist(*center) + exo {
                    ext_line(p, q, exo, exe, &mut out);
                }
            }
            out.push(Shape::Arc {
                center: *center,
                radius: r,
                start: normalize_angle(start),
                end: normalize_angle(end),
            });
            // Arrowheads along the arc's tangents, pointing at its ends.
            let ta = Vec2::from_polar(1.0, start + FRAC_PI_2);
            let tb = Vec2::from_polar(1.0, end - FRAC_PI_2);
            out.extend(arrow(pa, pa + ta, asz));
            out.extend(arrow(pb, pb + tb, asz));
            let mid = start + sweep / 2.0;
            let radial = Vec2::from_polar(1.0, mid);
            let rot = readable(radial.perp());
            let pos = text_pos.unwrap_or(*center + radial * (r + gap));
            let valign =
                if Vec2::from_polar(1.0, rot).perp().dot(radial) >= 0.0 { VAlign::Bottom } else { VAlign::Top };
            out.push(text(pos, rot, label, th, valign));
        }
        DimKind::Radius { center, point } | DimKind::Diameter { center, point } => {
            let r = center.dist(*point);
            let Some(u) = (*point - *center).normalized() else { return out };
            let diameter = matches!(kind, DimKind::Diameter { .. });
            let from = if diameter { *center - u * r } else { *center };
            out.push(Shape::Line { a: from, b: *point });
            out.extend(arrow(*point, *center, asz));
            if diameter {
                out.extend(arrow(from, *center, asz));
            }
            let cm = style.center_mark * k;
            if cm > 0.0 {
                out.push(Shape::Line { a: *center - v2(cm / 2.0, 0.0), b: *center + v2(cm / 2.0, 0.0) });
                out.push(Shape::Line { a: *center - v2(0.0, cm / 2.0), b: *center + v2(0.0, cm / 2.0) });
            }
            let rot = readable(u);
            let up = Vec2::from_polar(1.0, rot).perp();
            match text_pos {
                // Placed outside: the leader continues to the text, which sits beyond it.
                Some(tp) if tp.dist(*center) > r => {
                    let end = *center + u * tp.dist(*center);
                    out.push(Shape::Line { a: *point, b: end });
                    let tw = crate::font::text_width(&label, "Standard", th, 1.0);
                    let side = if Vec2::from_polar(1.0, rot).dot(u) >= 0.0 { 1.0 } else { -1.0 };
                    let pos = end + Vec2::from_polar(1.0, rot) * (side * (tw / 2.0 + gap)) - up * (th / 2.0);
                    out.push(text(pos, rot, label, th, VAlign::Bottom));
                }
                _ => {
                    let along = if diameter { *center + u * (r / 2.0) } else { center.mid(*point) };
                    out.push(text(text_pos.unwrap_or(along + up * gap), rot, label, th, VAlign::Bottom));
                }
            }
        }
    }
    out
}

/// A leader's landing ("hook") line and its annotation as MTEXT: the text sits beside the
/// last point, on the side the leader arrives from, with the middle of its first line level
/// with the landing. The landing is a horizontal stub one arrow long, drawn unless the last
/// segment is already horizontal.
pub fn leader_note(points: &[Vec2], text: &str, style: &DimStyle) -> Option<(Vec2, Vec2, Shape)> {
    let k = style.scale.max(1e-9);
    let (asz, th, gap) = (style.arrow * k, style.text_height * k, style.gap * k);
    let last = *points.last()?;
    let prev = points.get(points.len().wrapping_sub(2)).copied().unwrap_or(last - v2(1.0, 0.0));
    let dir = if last.x >= prev.x { 1.0 } else { -1.0 };
    let horizontal = (last.y - prev.y).abs() <= 1e-9 * (1.0 + last.x.abs());
    let hook_to = if horizontal { last } else { last + v2(dir * asz, 0.0) };
    if text.is_empty() {
        return Some((
            last,
            hook_to,
            Shape::MText {
                pos: hook_to,
                height: th,
                width: 0.0,
                rotation: 0.0,
                attach: 1,
                contents: String::new(),
                style: "Standard".into(),
                line_spacing: 1.0,
            },
        ));
    }
    let mtext = Shape::MText {
        pos: hook_to + v2(dir * gap, th / 2.0),
        height: th,
        width: 0.0,
        rotation: 0.0,
        attach: if dir > 0.0 { 1 } else { 3 }, // top-left / top-right
        contents: text.to_string(),
        style: "Standard".into(),
        line_spacing: 1.0,
    };
    Some((last, hook_to, mtext))
}

/// Every dimension angle stays in [0, 2π).
pub fn rotate_angle(angle: f64, by: f64) -> f64 {
    normalize_angle(angle + by).rem_euclid(TAU)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(g: &[Shape]) -> Vec<(String, Vec2, f64)> {
        g.iter()
            .filter_map(|s| match s {
                Shape::Text { value, pos, rotation, .. } => Some((value.clone(), *pos, *rotation)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn linear_aligned_measure_and_text() {
        let st = DimStyle::default();
        let lin = DimKind::Linear { a: v2(0., 0.), b: v2(30., 40.), line: v2(0., 50.), angle: 0.0 };
        assert_eq!(format_value(&lin, &st, None), "30.00");
        let g = geometry(&lin, &st, None, None);
        assert_eq!(g.iter().filter(|s| matches!(s, Shape::Hatch { .. })).count(), 2, "two arrowheads");
        let t = texts(&g);
        assert!((t[0].1.y - (50.0 + st.gap)).abs() < 1e-12, "text sits above the dimension line");
        let al = DimKind::Aligned { a: v2(0., 0.), b: v2(30., 40.), line: v2(-8., 6.) };
        assert_eq!(format_value(&al, &st, Some("about <> mm")), "about 50.00 mm");
        // Vertical dimension text is readable (rotated +90°, not −90°).
        let v = DimKind::Linear { a: v2(0., 0.), b: v2(0., 10.), line: v2(-5., 0.), angle: FRAC_PI_2 };
        let r = texts(&geometry(&v, &st, None, None))[0].2;
        assert!((r - FRAC_PI_2).abs() < 1e-12, "{r}");
    }

    #[test]
    fn angular_side_follows_the_arc_point() {
        let st = DimStyle::default();
        let k = DimKind::Angular { center: v2(0., 0.), a: v2(10., 0.), b: v2(0., 10.), arc: v2(5., 5.) };
        assert_eq!(format_value(&k, &st, None), "90.00°");
        let other = DimKind::Angular { center: v2(0., 0.), a: v2(10., 0.), b: v2(0., 10.), arc: v2(-5., -5.) };
        assert_eq!(format_value(&other, &st, None), "270.00°");
    }

    #[test]
    fn radius_diameter() {
        let st = DimStyle { decimals: 1, ..Default::default() };
        let r = DimKind::Radius { center: v2(0., 0.), point: v2(3., 4.) };
        assert_eq!(format_value(&r, &st, None), "R5.0");
        let d = DimKind::Diameter { center: v2(0., 0.), point: v2(3., 4.) };
        assert_eq!(format_value(&d, &st, None), "⌀10.0");
        assert_eq!(geometry(&d, &st, None, None).iter().filter(|s| matches!(s, Shape::Hatch { .. })).count(), 2);
    }
}
