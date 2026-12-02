//! Entity geometry. Each shape decomposes into kernel primitives ([`Prim`]); every query
//! (bbox, distance, crossing test, snap candidates, flattening) is derived from those, so a new
//! shape only has to say what it is made of.

use crate::curve::{angle_in_sweep, bulge_arc, normalize_angle, sweep_between, Prim};
use crate::geom::{segment_distance, segment_touches_rect, v2, Aabb, Vec2};
use crate::nurbs::Nurbs;
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, TAU};

/// Character advance as a fraction of text height (monospace text model). The renderer fits
/// its font to this width, so picking, snapping and drawing all agree on the text box.
/// Average advance of a character, as a multiple of the text height: only for estimates
/// where no text exists yet (real widths come from `font::text_width`).
pub const TEXT_ADVANCE: f64 = 0.82;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PolyVertex {
    pub p: Vec2,
    /// tan(included angle / 4) of the segment *starting* at this vertex; 0 = straight.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bulge: f64,
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum HAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum VAlign {
    #[default]
    Baseline,
    Bottom,
    Middle,
    Top,
}

/// Geometry of an entity. Strictly 2D. Angles in radians, CCW.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Shape {
    Line {
        a: Vec2,
        b: Vec2,
    },
    Circle {
        center: Vec2,
        radius: f64,
    },
    /// CCW from `start` to `end`.
    Arc {
        center: Vec2,
        radius: f64,
        start: f64,
        end: f64,
    },
    Polyline {
        vertices: Vec<PolyVertex>,
        closed: bool,
        /// Constant width (display of widths arrives with lineweights in Phase 3).
        #[serde(default, skip_serializing_if = "is_zero")]
        width: f64,
    },
    /// `center + major·cos t + ratio·perp(major)·sin t`, t from `start` to `end` (CCW).
    Ellipse {
        center: Vec2,
        major: Vec2,
        ratio: f64,
        start: f64,
        end: f64,
    },
    Spline {
        curve: Nurbs,
        /// Fit points the curve was interpolated through (kept for editing and DXF).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        fit: Vec<Vec2>,
    },
    Point {
        p: Vec2,
    },
    Text {
        /// The justification point (meaning depends on `halign`/`valign`).
        pos: Vec2,
        height: f64,
        rotation: f64,
        value: String,
        style: String,
        width_factor: f64,
        halign: HAlign,
        valign: VAlign,
    },
    /// Multi-line text. `contents` keeps the raw inline format codes.
    MText {
        /// The attachment point.
        pos: Vec2,
        height: f64,
        /// Wrap width (0 = no wrapping).
        width: f64,
        rotation: f64,
        /// 1..=9: top/middle/bottom × left/center/right.
        attach: u8,
        contents: String,
        style: String,
        /// Multiplier on the standard 5/3 × height line pitch.
        line_spacing: f64,
    },
    /// A block reference. `cache` holds the block's entities in world space (rebuilt by
    /// `Drawing::resolve`, never saved).
    Insert {
        block: String,
        pos: Vec2,
        scale: Vec2,
        rotation: f64,
        #[serde(default)]
        attribs: Vec<crate::block::Attrib>,
        #[serde(skip)]
        cache: Vec<crate::model::Entity>,
    },
    /// Area fill: closed boundary loops (even-odd) with a solid fill or pattern lines.
    Hatch {
        loops: Vec<Vec<PolyVertex>>,
        solid: bool,
        pattern: String,
        /// Pattern angle (radians) and scale, as chosen by the user (for editing/DXF).
        angle: f64,
        scale: f64,
        /// The pattern's line families in world units.
        #[serde(default)]
        lines: Vec<crate::hatch::PatLine>,
        /// Associative hatch: the boundary objects it follows (empty = not associative).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        assoc: Vec<crate::model::Handle>,
    },
    /// A dimension: definition points plus generated graphics in `cache` (never saved).
    Dimension {
        kind: crate::dim::DimKind,
        /// Text override; `<>` stands for the measured value.
        #[serde(default)]
        text: Option<String>,
        /// User-placed text position.
        #[serde(default)]
        text_pos: Option<Vec2>,
        style: String,
        #[serde(skip)]
        cache: Vec<Shape>,
    },
    /// A paper-space window onto model space (see `layout.rs`).
    Viewport {
        center: Vec2,
        width: f64,
        height: f64,
        /// Model-space point shown at the center.
        view_center: Vec2,
        /// Paper units per model unit.
        scale: f64,
        /// Layers frozen in this viewport only (VP Freeze).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        frozen: Vec<crate::model::Handle>,
    },
    /// A raster image (PNG/JPEG) referenced by file: `pos` is its lower-left corner, `u` its
    /// bottom edge and `v` its left edge (so scale and rotation are in the vectors).
    Image {
        path: String,
        pos: Vec2,
        u: Vec2,
        v: Vec2,
    },
    /// Attribute definition (inside blocks). `text` is a `Text` whose value is the default.
    AttDef {
        tag: String,
        prompt: String,
        text: Box<Shape>,
        #[serde(default)]
        invisible: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SnapKind {
    Endpoint,
    Midpoint,
    Center,
    Node,
    Quadrant,
    Intersection,
    Insertion,
    Perpendicular,
    Tangent,
    Nearest,
}

impl SnapKind {
    pub const ALL: [SnapKind; 10] = [
        SnapKind::Endpoint,
        SnapKind::Midpoint,
        SnapKind::Center,
        SnapKind::Node,
        SnapKind::Quadrant,
        SnapKind::Intersection,
        SnapKind::Insertion,
        SnapKind::Perpendicular,
        SnapKind::Tangent,
        SnapKind::Nearest,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SnapKind::Endpoint => "Endpoint",
            SnapKind::Midpoint => "Midpoint",
            SnapKind::Center => "Center",
            SnapKind::Node => "Node",
            SnapKind::Quadrant => "Quadrant",
            SnapKind::Intersection => "Intersection",
            SnapKind::Insertion => "Insertion",
            SnapKind::Perpendicular => "Perpendicular",
            SnapKind::Tangent => "Tangent",
            SnapKind::Nearest => "Nearest",
        }
    }

    /// Typed override abbreviations (e.g. `END` at a point prompt).
    pub fn abbrev(self) -> &'static str {
        match self {
            SnapKind::Endpoint => "END",
            SnapKind::Midpoint => "MID",
            SnapKind::Center => "CEN",
            SnapKind::Node => "NOD",
            SnapKind::Quadrant => "QUA",
            SnapKind::Intersection => "INT",
            SnapKind::Insertion => "INS",
            SnapKind::Perpendicular => "PER",
            SnapKind::Tangent => "TAN",
            SnapKind::Nearest => "NEA",
        }
    }
}

/// Text box in world space: baseline-left origin, unit direction, unit up, width, height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextFrame {
    pub origin: Vec2,
    pub dir: Vec2,
    pub up: Vec2,
    pub width: f64,
    pub height: f64,
}

impl TextFrame {
    pub fn corners(&self) -> [Vec2; 4] {
        let (o, w, h) = (self.origin, self.dir * self.width, self.up * self.height);
        [o, o + w, o + w + h, o + h]
    }
    fn contains(&self, p: Vec2) -> bool {
        let q = p - self.origin;
        let (x, y) = (q.dot(self.dir), q.dot(self.up));
        (0.0..=self.width).contains(&x) && (0.0..=self.height).contains(&y)
    }
}

impl Shape {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Shape::Line { .. } => "LINE",
            Shape::Circle { .. } => "CIRCLE",
            Shape::Arc { .. } => "ARC",
            Shape::Polyline { .. } => "LWPOLYLINE",
            Shape::Ellipse { .. } => "ELLIPSE",
            Shape::Spline { .. } => "SPLINE",
            Shape::Point { .. } => "POINT",
            Shape::Text { .. } => "TEXT",
            Shape::MText { .. } => "MTEXT",
            Shape::Insert { .. } => "INSERT",
            Shape::Hatch { .. } => "HATCH",
            Shape::Dimension {
                kind: crate::dim::DimKind::Leader { .. } | crate::dim::DimKind::MLeader { .. }, ..
            } => "LEADER",
            Shape::Dimension { .. } => "DIMENSION",
            Shape::Viewport { .. } => "VIEWPORT",
            Shape::Image { .. } => "IMAGE",
            Shape::AttDef { .. } => "ATTDEF",
        }
    }

    /// Kernel primitives making up the curve(s). Points and text have none.
    pub fn prims(&self) -> Vec<Prim<'_>> {
        match self {
            // An image's frame (for picking, snapping and its box).
            Shape::Image { pos, u, v, .. } => {
                let c = [*pos, *pos + *u, *pos + *u + *v, *pos + *v];
                (0..4).map(|i| Prim::Seg(c[i], c[(i + 1) % 4])).collect()
            }
            Shape::Insert { cache, .. } => cache.iter().flat_map(|e| e.shape.prims()).collect(),
            Shape::Dimension { cache, .. } => cache.iter().flat_map(|s| s.prims()).collect(),
            Shape::Viewport { center, width, height, .. } => {
                let r = crate::layout::viewport_rect(*center, *width, *height);
                r.edges().into_iter().map(|(a, b)| Prim::Seg(a, b)).collect()
            }
            Shape::AttDef { .. } => vec![],
            Shape::Hatch { loops, .. } => loops
                .iter()
                .flat_map(|l| {
                    let n = l.len();
                    (0..n).filter_map(move |i| {
                        let (v, w) = (l[i], l[(i + 1) % n]);
                        if v.p == w.p {
                            return None;
                        }
                        Some(match bulge_arc(v.p, w.p, v.bulge) {
                            Some((c, r, start, sweep)) => Prim::Arc { c, r, start, sweep },
                            None => Prim::Seg(v.p, w.p),
                        })
                    })
                })
                .collect(),
            Shape::Line { a, b } => vec![Prim::Seg(*a, *b)],
            Shape::Circle { center, radius } => vec![Prim::Arc { c: *center, r: *radius, start: 0.0, sweep: TAU }],
            Shape::Arc { center, radius, start, end } => {
                vec![Prim::Arc {
                    c: *center,
                    r: *radius,
                    start: normalize_angle(*start),
                    sweep: sweep_between(*start, *end),
                }]
            }
            Shape::Polyline { vertices, closed, .. } => {
                let n = vertices.len();
                let segs = if *closed { n } else { n.saturating_sub(1) };
                (0..segs)
                    .filter_map(|i| {
                        let (v, w) = (vertices[i], vertices[(i + 1) % n]);
                        if v.p == w.p {
                            return None;
                        }
                        Some(match bulge_arc(v.p, w.p, v.bulge) {
                            Some((c, r, start, sweep)) => Prim::Arc { c, r, start, sweep },
                            None => Prim::Seg(v.p, w.p),
                        })
                    })
                    .collect()
            }
            Shape::Ellipse { center, major, ratio, start, end } => {
                let t0 = normalize_angle(*start);
                vec![Prim::Ell { c: *center, major: *major, ratio: *ratio, t0, t1: t0 + sweep_between(*start, *end) }]
            }
            Shape::Spline { curve, .. } => vec![Prim::Spline(curve)],
            Shape::Point { .. } | Shape::Text { .. } | Shape::MText { .. } => vec![],
        }
    }

    /// Shapes nested in a block reference (its expanded geometry and visible attributes).
    pub fn children(&self) -> Box<dyn Iterator<Item = &Shape> + '_> {
        match self {
            Shape::Insert { cache, attribs, .. } => {
                Box::new(cache.iter().map(|e| &e.shape).chain(attribs.iter().filter(|a| !a.invisible).map(|a| &a.text)))
            }
            Shape::Dimension { cache, .. } => Box::new(cache.iter()),
            _ => Box::new(std::iter::empty()),
        }
    }

    /// Hatch loops as closed polygons, flattened finely relative to the hatch's size.
    pub fn hatch_polygons(&self) -> Vec<Vec<Vec2>> {
        let Shape::Hatch { loops, .. } = self else { return vec![] };
        let size = loops
            .iter()
            .flatten()
            .fold(Aabb::from_points(v2(0., 0.), v2(0., 0.)), |b, v| b.union(Aabb::from_points(v.p, v.p)));
        crate::hatch::loop_polygons(loops, (size.size().len() * 1e-4).max(1e-9))
    }

    /// How an attribute definition looks in a drawing: its tag, in its text style.
    pub fn attdef_display(&self) -> Option<Shape> {
        let Shape::AttDef { tag, text, .. } = self else { return None };
        let mut t = (**text).clone();
        if let Shape::Text { value, .. } = &mut t {
            *value = tag.clone();
        }
        Some(t)
    }

    /// The box text occupies: one line for TEXT, all lines for MTEXT.
    pub fn box_frame(&self) -> Option<TextFrame> {
        match self {
            Shape::Text { .. } => self.text_frame(),
            Shape::MText { rotation, height, .. } => {
                let lines = crate::mtext::layout(self);
                let dir = Vec2::from_polar(1.0, *rotation);
                let up = dir.perp();
                let o = lines.first().and_then(Shape::text_frame)?.origin;
                let (mut x0, mut x1, mut y0, mut y1) = (0.0f64, 0.0f64, 0.0f64, *height);
                for f in lines.iter().filter_map(Shape::text_frame) {
                    for c in f.corners() {
                        let q = c - o;
                        (x0, x1) = (x0.min(q.dot(dir)), x1.max(q.dot(dir)));
                        (y0, y1) = (y0.min(q.dot(up)), y1.max(q.dot(up)));
                    }
                }
                Some(TextFrame { origin: o + dir * x0 + up * y0, dir, up, width: x1 - x0, height: y1 - y0 })
            }
            _ => None,
        }
    }

    /// The glyphs of a single-line text, in world coordinates (strokes for stroke fonts,
    /// filled outlines for TrueType fonts).
    pub fn text_geometry(&self) -> Option<crate::font::TextGeometry> {
        let Shape::Text { height, value, width_factor, style, .. } = self else { return None };
        let f = self.text_frame()?;
        Some(crate::font::layout_line(value, style).geometry(f.origin, f.dir, f.up, *height, *width_factor))
    }

    pub fn text_frame(&self) -> Option<TextFrame> {
        let Shape::Text { pos, height, rotation, value, width_factor, halign, valign, style } = self else {
            return None;
        };
        let dir = Vec2::from_polar(1.0, *rotation);
        let up = dir.perp();
        let width = crate::font::text_width(value, style, *height, *width_factor);
        let dx = match halign {
            HAlign::Left => 0.0,
            HAlign::Center => -width / 2.0,
            HAlign::Right => -width,
        };
        let dy = match valign {
            VAlign::Baseline => 0.0,
            VAlign::Bottom => 0.3 * height, // descender depth
            VAlign::Middle => -height / 2.0,
            VAlign::Top => -height,
        };
        Some(TextFrame { origin: *pos + dir * dx + up * dy, dir, up, width, height: *height })
    }

    pub fn bbox(&self) -> Aabb {
        match self {
            Shape::Insert { pos, .. } => {
                self.children().map(Shape::bbox).reduce(Aabb::union).unwrap_or(Aabb::from_points(*pos, *pos))
            }
            Shape::Dimension { kind, .. } => {
                let p = kind.points();
                let b = p.iter().fold(Aabb::from_points(p[0], p[0]), |b, q| b.union(Aabb::from_points(*q, *q)));
                self.children().map(Shape::bbox).fold(b, Aabb::union)
            }
            Shape::AttDef { .. } => {
                self.attdef_display().map_or(Aabb::from_points(v2(0., 0.), v2(0., 0.)), |t| t.bbox())
            }
            Shape::Point { p } => Aabb::from_points(*p, *p),
            // A wide polyline's band reaches half its width beyond the centerline.
            Shape::Polyline { width, .. } if *width > 0.0 => self
                .prims()
                .iter()
                .map(Prim::bbox)
                .reduce(Aabb::union)
                .unwrap_or(Aabb::from_points(v2(0., 0.), v2(0., 0.)))
                .inflate(width / 2.0),
            Shape::Text { .. } | Shape::MText { .. } => {
                let Some(f) = self.box_frame() else { return Aabb::from_points(v2(0., 0.), v2(0., 0.)) };
                let c = f.corners();
                c.iter().fold(Aabb::from_points(c[0], c[0]), |b, p| b.union(Aabb::from_points(*p, *p)))
            }
            Shape::Spline { curve, .. } => {
                // Tight box from a fine flattening (control polygons can bulge far out).
                let size = Prim::Spline(curve).bbox().size().len();
                let pts = Prim::Spline(curve).flatten(size * 1e-4);
                pts.iter().fold(Aabb::from_points(pts[0], pts[0]), |b, p| b.union(Aabb::from_points(*p, *p)))
            }
            _ => self
                .prims()
                .iter()
                .map(Prim::bbox)
                .reduce(Aabb::union)
                .unwrap_or(Aabb::from_points(v2(0., 0.), v2(0., 0.))),
        }
    }

    /// Distance from `p` to the curve itself (text: 0 inside its box).
    pub fn distance_to(&self, p: Vec2) -> f64 {
        match self {
            Shape::Insert { pos, .. } => self.children().map(|c| c.distance_to(p)).fold(pos.dist(p), f64::min),
            Shape::Dimension { .. } => self.children().map(|c| c.distance_to(p)).fold(f64::MAX, f64::min),
            Shape::AttDef { .. } => self.attdef_display().map_or(f64::MAX, |t| t.distance_to(p)),
            // Clicking anywhere inside a hatch picks it.
            Shape::Hatch { .. } if crate::hatch::inside(&self.hatch_polygons(), p) => 0.0,
            Shape::Point { p: q } => q.dist(p),
            Shape::Text { .. } | Shape::MText { .. } => {
                let Some(f) = self.box_frame() else { return f64::MAX };
                if f.contains(p) {
                    return 0.0;
                }
                let c = f.corners();
                (0..4).map(|i| segment_distance(c[i], c[(i + 1) % 4], p)).fold(f64::MAX, f64::min)
            }
            _ => self.prims().iter().map(|pr| pr.distance_to(p)).fold(f64::MAX, f64::min),
        }
    }

    /// Does the shape lie inside or cross the rectangle? (crossing selection)
    pub fn touches_rect(&self, r: &Aabb) -> bool {
        if r.contains(&self.bbox()) {
            return true;
        }
        if !r.intersects(&self.bbox()) {
            return false;
        }
        match self {
            Shape::Insert { pos, .. } => r.contains_point(*pos) || self.children().any(|c| c.touches_rect(r)),
            Shape::Dimension { .. } => self.children().any(|c| c.touches_rect(r)),
            Shape::AttDef { .. } => self.attdef_display().is_some_and(|t| t.touches_rect(r)),
            Shape::Hatch { .. } if crate::hatch::inside(&self.hatch_polygons(), r.center()) => true,
            Shape::Point { p } => r.contains_point(*p),
            Shape::Text { .. } | Shape::MText { .. } => {
                let Some(f) = self.box_frame() else { return false };
                let c = f.corners();
                (0..4).any(|i| segment_touches_rect(c[i], c[(i + 1) % 4], r))
                    || [r.min, r.max, v2(r.min.x, r.max.y), v2(r.max.x, r.min.y)].iter().any(|q| f.contains(*q))
            }
            Shape::Line { a, b } => segment_touches_rect(*a, *b, r),
            Shape::Circle { center, radius } => crate::geom::circle_touches_rect(*center, *radius, r),
            _ => {
                let tol = r.size().len().max(1e-9) * 1e-4;
                self.prims().iter().any(|pr| {
                    let pts = pr.flatten(tol);
                    pts.windows(2).any(|w| segment_touches_rect(w[0], w[1], r))
                })
            }
        }
    }

    /// Fixed object-snap points: endpoints, midpoints, quadrants, nodes, insertion points.
    /// (Center, intersection, perpendicular, tangent and nearest depend on the cursor or the
    /// base point and are computed by the snap engine from [`Shape::prims`].)
    pub fn snap_points(&self, out: &mut Vec<(SnapKind, Vec2)>) {
        use SnapKind::*;
        match self {
            Shape::Point { p } => out.push((Node, *p)),
            Shape::Text { pos, .. } | Shape::MText { pos, .. } => out.push((Insertion, *pos)),
            Shape::Insert { pos, .. } => {
                out.push((Insertion, *pos));
                for c in self.children() {
                    c.snap_points(out);
                }
            }
            Shape::AttDef { text, .. } => text.snap_points(out),
            Shape::Dimension { kind, .. } => {
                // Definition points snap as nodes; the graphics add their own points.
                out.extend(kind.points().into_iter().map(|p| (Node, p)));
                for c in self.children() {
                    c.snap_points(out);
                }
            }
            Shape::Polyline { vertices, .. } => {
                out.extend(vertices.iter().map(|v| (Endpoint, v.p)));
                for pr in self.prims() {
                    let (a, b) = pr.range();
                    out.push((Midpoint, pr.point(0.5 * (a + b))));
                }
            }
            _ => {
                for pr in self.prims() {
                    let (a, b) = pr.range();
                    if !pr.is_closed() {
                        out.push((Endpoint, pr.start_point()));
                        out.push((Endpoint, pr.end_point()));
                    }
                    match pr {
                        Prim::Seg(..) => out.push((Midpoint, pr.point(0.5))),
                        Prim::Arc { c, r, start, sweep } => {
                            if sweep < TAU {
                                out.push((Midpoint, pr.point(0.5 * (a + b))));
                            }
                            for k in 0..4 {
                                let ang = k as f64 * FRAC_PI_2;
                                if angle_in_sweep(ang, start, sweep) {
                                    out.push((Quadrant, c + Vec2::from_polar(r, ang)));
                                }
                            }
                        }
                        Prim::Ell { t0, t1, .. } => {
                            for k in -4..8 {
                                let t = k as f64 * FRAC_PI_2;
                                if t >= t0 - 1e-12 && t <= t1 + 1e-12 && (t < t0 + TAU - 1e-9) {
                                    out.push((Quadrant, pr.point(t)));
                                }
                            }
                        }
                        Prim::Spline(_) => {}
                    }
                }
            }
        }
    }

    /// Polylines to draw, with chord error ≤ `tol` (world units).
    /// A wide polyline as convex filled pieces: one quad per (flattened) segment plus a
    /// mitered join at each corner (bevelled when the miter would exceed 4 × the half
    /// width). Pieces may overlap, so each is filled on its own (never even-odd together).
    /// None unless this is a polyline with a width.
    pub fn width_band(&self) -> Option<Vec<Vec<Vec2>>> {
        let Shape::Polyline { width, closed, .. } = self else { return None };
        if *width <= 0.0 {
            return None;
        }
        let hw = width / 2.0;
        let tol = (self.bbox().size().len() * 1e-4).max(hw * 0.02).max(1e-9);
        let mut out = vec![];
        for mut path in self.flatten(tol) {
            path.dedup_by(|a, b| a.dist(*b) < 1e-12);
            let closed_path = *closed && path.len() > 2 && path[0].dist(*path.last().unwrap()) < 1e-9;
            if closed_path {
                path.pop();
            }
            let n = path.len();
            let segs = if closed_path { n } else { n.saturating_sub(1) };
            let normal = |i: usize| (path[(i + 1) % n] - path[i]).perp().normalized();
            for i in 0..segs {
                let Some(nm) = normal(i) else { continue };
                let (a, b) = (path[i], path[(i + 1) % n]);
                out.push(vec![a + nm * hw, a - nm * hw, b - nm * hw, b + nm * hw]);
            }
            // Joins at interior corners (all corners when closed).
            let corners: Vec<usize> = if closed_path { (0..n).collect() } else { (1..n.saturating_sub(1)).collect() };
            for i in corners {
                let prev = (i + n - 1) % n;
                let (Some(n0), Some(n1)) = (normal(prev), normal(i)) else { continue };
                let p = path[i];
                let turn = n0.cross(n1); // > 0: turning left, so the outer side is the right (−normal)
                if turn.abs() < 1e-12 && n0.dot(n1) > 0.0 {
                    continue; // straight on
                }
                let s = if turn > 0.0 { -1.0 } else { 1.0 };
                let (e0, e1) = (p + n0 * (s * hw), p + n1 * (s * hw));
                let bis = (n0 + n1).normalized();
                let miter = bis.and_then(|m| {
                    let c = m.dot(n0);
                    (c > 0.25).then(|| p + m * (s * hw / c))
                });
                match miter {
                    Some(m) => out.push(vec![p, e0, m, e1]),
                    None => out.push(vec![p, e0, e1]),
                }
            }
        }
        Some(out)
    }

    pub fn flatten(&self, tol: f64) -> Vec<Vec<Vec2>> {
        match self {
            Shape::Point { .. } | Shape::Text { .. } | Shape::MText { .. } | Shape::AttDef { .. } => vec![],
            Shape::Insert { .. } | Shape::Dimension { .. } => self.children().flat_map(|c| c.flatten(tol)).collect(),
            // The boundary (renderers draw the fill/pattern instead).
            Shape::Hatch { loops, .. } => crate::hatch::loop_polygons(loops, tol)
                .into_iter()
                .map(|mut p| {
                    if let Some(&f) = p.first() {
                        p.push(f);
                    }
                    p
                })
                .collect(),
            Shape::Polyline { closed, .. } => {
                let mut path: Vec<Vec2> = vec![];
                for pr in self.prims() {
                    let mut pts = pr.flatten(tol);
                    if let Prim::Arc { .. } = pr {
                        // Bulge arcs come back CCW; orient them along the polyline.
                        if let Some(last) = path.last() {
                            if pts[0].dist(*last) > pts.last().unwrap().dist(*last) {
                                pts.reverse();
                            }
                        }
                    }
                    if path.last().is_some_and(|l| l.dist(pts[0]) < 1e-12) {
                        pts.remove(0);
                    }
                    path.extend(pts);
                }
                let _ = closed;
                vec![path]
            }
            _ => self.prims().iter().map(|p| p.flatten(tol)).collect(),
        }
    }

    pub fn is_valid(&self) -> bool {
        let fin = |v: &Vec2| v.is_finite();
        match self {
            Shape::Line { a, b } => fin(a) && fin(b),
            Shape::Image { pos, u, v, path } => {
                fin(pos) && fin(u) && fin(v) && u.cross(*v).abs() > 1e-18 && !path.is_empty()
            }
            Shape::Circle { center, radius } | Shape::Arc { center, radius, .. } => {
                fin(center) && radius.is_finite() && *radius > 0.0
            }
            Shape::Polyline { vertices, .. } => {
                vertices.len() >= 2 && vertices.iter().all(|v| fin(&v.p) && v.bulge.is_finite())
            }
            Shape::Ellipse { center, major, ratio, start, end } => {
                fin(center)
                    && fin(major)
                    && major.len() > 0.0
                    && *ratio > 0.0
                    && *ratio <= 1.0 + 1e-9
                    && start.is_finite()
                    && end.is_finite()
            }
            Shape::Spline { curve, .. } => curve.is_valid(),
            Shape::Point { p } => fin(p),
            Shape::Text { pos, height, rotation, width_factor, .. } => {
                fin(pos) && *height > 0.0 && rotation.is_finite() && *width_factor > 0.0
            }
            Shape::Insert { pos, scale, rotation, .. } => {
                fin(pos) && fin(scale) && scale.x != 0.0 && scale.y != 0.0 && rotation.is_finite()
            }
            Shape::AttDef { tag, text, .. } => !tag.is_empty() && !tag.contains(' ') && text.is_valid(),
            Shape::Dimension { kind: crate::dim::DimKind::Leader { points }, .. } => {
                points.iter().all(fin) && points.windows(2).any(|w| w[0] != w[1])
            }
            Shape::Dimension { kind: crate::dim::DimKind::MLeader { lines, landing }, .. } => {
                fin(landing)
                    && !lines.is_empty()
                    && lines.iter().all(|l| !l.is_empty() && l.iter().all(fin) && l[0] != *landing)
            }
            Shape::Dimension { kind, .. } => kind.points().iter().all(fin) && kind.measure() > 0.0,
            Shape::Viewport { center, width, height, view_center, scale, .. } => {
                fin(center) && fin(view_center) && *width > 0.0 && *height > 0.0 && *scale > 0.0 && scale.is_finite()
            }
            Shape::Hatch { loops, scale, .. } => {
                !loops.is_empty() && loops.iter().all(|l| l.len() >= 2 && l.iter().all(|v| fin(&v.p))) && *scale > 0.0
            }
            Shape::MText { pos, height, width, rotation, line_spacing, .. } => {
                fin(pos) && *height > 0.0 && *width >= 0.0 && rotation.is_finite() && *line_spacing > 0.0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn kinds(s: &Shape) -> Vec<(SnapKind, Vec2)> {
        let mut v = vec![];
        s.snap_points(&mut v);
        v
    }

    #[test]
    fn arc_entity() {
        let a = Shape::Arc { center: v2(0., 0.), radius: 1.0, start: 0.0, end: PI / 2.0 };
        let pts = kinds(&a);
        assert!(pts.iter().any(|(k, p)| *k == SnapKind::Midpoint && p.dist(Vec2::from_polar(1.0, PI / 4.0)) < 1e-12));
        assert_eq!(pts.iter().filter(|(k, _)| *k == SnapKind::Quadrant).count(), 2);
        assert!((a.distance_to(v2(0., 0.)) - 1.0).abs() < 1e-12);
        // Arc crossing angle 0: from 350° to 10°.
        let w = Shape::Arc { center: v2(0., 0.), radius: 1.0, start: 350f64.to_radians(), end: 10f64.to_radians() };
        assert!((w.bbox().max.x - 1.0).abs() < 1e-12 && w.bbox().min.x > 0.98);
    }

    #[test]
    fn polyline_with_bulge() {
        // Square 10×10 whose top edge is a semicircle bulging outwards (CCW order).
        let pl = Shape::Polyline {
            vertices: vec![
                PolyVertex { p: v2(0., 0.), bulge: 0.0 },
                PolyVertex { p: v2(10., 0.), bulge: 0.0 },
                PolyVertex { p: v2(10., 10.), bulge: 1.0 },
                PolyVertex { p: v2(0., 10.), bulge: 0.0 },
            ],
            closed: true,
            width: 0.0,
        };
        let b = pl.bbox();
        assert!((b.max.y - 15.0).abs() < 1e-9, "semicircle apex at y=15, got {:?}", b);
        let mids: Vec<_> = kinds(&pl).into_iter().filter(|(k, _)| *k == SnapKind::Midpoint).collect();
        assert_eq!(mids.len(), 4);
        assert!(mids.iter().any(|(_, p)| p.dist(v2(5., 15.)) < 1e-9));
        let path = &pl.flatten(0.01)[0];
        assert!(path.first().unwrap().dist(v2(0., 0.)) < 1e-12);
        assert!(path.last().unwrap().dist(v2(0., 0.)) < 1e-12, "closed path returns to start");
        // Three 10-unit edges plus a radius-5 semicircle; a mis-oriented arc would add a jump.
        let len: f64 = path.windows(2).map(|w| w[0].dist(w[1])).sum();
        assert!((len - (30.0 + 5.0 * PI)).abs() < 0.05, "path length {len}");
    }

    #[test]
    fn text_box() {
        let t = Shape::Text {
            pos: v2(10., 0.),
            height: 2.0,
            rotation: PI / 2.0,
            value: "ABCD".into(),
            style: "Standard".into(),
            width_factor: 1.0,
            halign: HAlign::Right,
            valign: VAlign::Baseline,
        };
        let f = t.text_frame().unwrap();
        let w = crate::font::text_width("ABCD", "Standard", 2.0, 1.0);
        assert!(w > 4.0 && w < 12.0, "{w}");
        assert!(f.origin.dist(v2(10., -w)) < 1e-9, "right-aligned, rotated 90°");
        assert_eq!(t.distance_to(v2(9.0, -1.0)), 0.0);
        assert!(t.touches_rect(&Aabb::from_points(v2(9.5, -1.), v2(20., -0.5))));
    }

    #[test]
    fn ellipse_arc_quadrants() {
        let e = Shape::Ellipse { center: v2(0., 0.), major: v2(2., 0.), ratio: 0.5, start: 0.0, end: PI };
        let q: Vec<_> = kinds(&e).into_iter().filter(|(k, _)| *k == SnapKind::Quadrant).map(|(_, p)| p).collect();
        assert_eq!(q.len(), 3, "{q:?}"); // (2,0), (0,1), (-2,0)
    }
}

#[cfg(test)]
mod width_tests {
    use super::*;
    use crate::geom::v2;

    #[test]
    fn wide_polyline_band_covers_its_area() {
        let v = |x: f64, y: f64| PolyVertex { p: v2(x, y), bulge: 0.0 };
        // An L of two 10-long legs, width 2: area = 2·(10·2) − overlap handled by the miter.
        let l = Shape::Polyline { vertices: vec![v(0., 0.), v(10., 0.), v(10., 10.)], closed: false, width: 2.0 };
        let pieces = l.width_band().unwrap();
        assert_eq!(pieces.len(), 3, "two quads and one join");
        let join = &pieces[2];
        // Left turn at (10,0): the outer corner is (11,−1), reached by the miter.
        assert!(join.iter().any(|p| p.dist(v2(11., -1.)) < 1e-9), "{join:?}");
        let all: Vec<Vec2> = pieces.iter().flatten().copied().collect();
        let bb = all.iter().fold(Aabb::from_points(all[0], all[0]), |b, p| b.union(Aabb::from_points(*p, *p)));
        assert!(bb.min.dist(v2(0., -1.)) < 1e-9 && bb.max.dist(v2(11., 10.)) < 1e-9, "{bb:?}");
        assert!(Shape::Polyline { vertices: vec![v(0., 0.), v(1., 0.)], closed: false, width: 0.0 }
            .width_band()
            .is_none());
    }
}
