//! Everyday drawing helpers (RECTANG, POLYGON, DONUT, REVCLOUD, DIVIDE, MEASURE, PEDIT) and
//! inquiry commands (ID, DIST, AREA, LIST).

use crate::command::{Command, Ctx, Input, Prompt, Step};
use crate::commands::{fmt_deg, fmt_len};
use crate::curve::sweep_between;
use crate::document::Document;
use crate::edit;
use crate::geom::{v2, Vec2};
use crate::model::{Handle, Shape};
use crate::shape::PolyVertex;
use std::f64::consts::{PI, TAU};

fn vx(p: Vec2) -> PolyVertex {
    PolyVertex { p, bulge: 0.0 }
}

fn closed_poly(vertices: Vec<PolyVertex>, width: f64) -> Shape {
    Shape::Polyline { vertices, closed: true, width }
}

// ------------------------------------------------------------------- RECTANG

/// A rectangle as a closed polyline from two opposite corners, with corners rounded by
/// `fillet` (when it fits) and a constant width.
pub fn rectangle(a: Vec2, b: Vec2, fillet: f64, width: f64) -> Option<Shape> {
    let (lo, hi) = (v2(a.x.min(b.x), a.y.min(b.y)), v2(a.x.max(b.x), a.y.max(b.y)));
    let size = hi - lo;
    if size.x <= 0.0 || size.y <= 0.0 {
        return None;
    }
    let corners = [lo, v2(hi.x, lo.y), hi, v2(lo.x, hi.y)];
    let r = fillet;
    if r <= 0.0 || 2.0 * r > size.x.min(size.y) + 1e-12 {
        return Some(closed_poly(corners.iter().map(|&p| vx(p)).collect(), width));
    }
    // Counter-clockwise; each corner becomes a quarter arc (bulge tan(90°/4)).
    let q = (PI / 8.0).tan();
    let dirs = [v2(1., 0.), v2(0., 1.), v2(-1., 0.), v2(0., -1.)];
    let mut vs = vec![];
    for i in 0..4 {
        let c = corners[i];
        let (into, out) = (dirs[(i + 3) % 4], dirs[i]);
        vs.push(PolyVertex { p: c - into * r, bulge: q });
        vs.push(vx(c + out * r));
    }
    Some(closed_poly(vs, width))
}

#[derive(Default)]
pub struct RectangCmd {
    first: Option<Vec2>,
    fillet: f64,
    width: f64,
    asking: Option<&'static str>,
}

impl RectangCmd {
    fn first_prompt() -> Step {
        Step::Next(Prompt::point("Specify first corner point").keywords(&["Fillet", "Width"]))
    }
}

impl Command for RectangCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        RectangCmd::first_prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Some(what) = self.asking.take() {
            if let Input::Distance(d) = input {
                if d >= 0.0 {
                    if what == "Fillet" {
                        self.fillet = d;
                    } else {
                        self.width = d;
                    }
                }
            }
            return RectangCmd::first_prompt();
        }
        match (self.first, input) {
            (None, Input::Keyword(k)) => {
                self.asking = Some(k);
                let (msg, cur) = if k == "Fillet" {
                    ("Specify fillet radius for rectangles", self.fillet)
                } else {
                    ("Specify line width for rectangles", self.width)
                };
                Step::Next(Prompt::new_distance_free(msg).default_value(fmt_len(cur)))
            }
            (None, Input::Point(p)) => {
                self.first = Some(p);
                Step::Next(Prompt::point("Specify other corner point").base(p))
            }
            (Some(a), Input::Point(b)) => match rectangle(a, b, self.fillet, self.width) {
                Some(s) => {
                    cx.doc.add_shape(s);
                    Step::Done
                }
                None => {
                    cx.message("The rectangle has no area.");
                    Step::Next(Prompt::point("Specify other corner point").base(a))
                }
            },
            _ => Step::Done,
        }
    }

    fn preview(&self, cursor: Vec2, _doc: &Document) -> Vec<Shape> {
        self.first.and_then(|a| rectangle(a, cursor, self.fillet, 0.0)).into_iter().collect()
    }
}

// ------------------------------------------------------------------- POLYGON

/// A regular polygon with `n` sides, one vertex at `first` and its center at `center`.
pub fn regular_polygon(center: Vec2, first: Vec2, n: usize) -> Option<Shape> {
    let r = first.dist(center);
    if n < 3 || r <= 0.0 {
        return None;
    }
    let a0 = (first - center).angle();
    let vs = (0..n).map(|i| vx(center + Vec2::from_polar(r, a0 + TAU * i as f64 / n as f64))).collect();
    Some(closed_poly(vs, 0.0))
}

#[derive(Default)]
pub struct PolygonCmd {
    sides: usize,
    center: Option<Vec2>,
    edge_start: Option<Vec2>,
    by_edge: bool,
    circumscribed: Option<bool>,
}

impl PolygonCmd {
    fn shape_for(&self, p: Vec2) -> Option<Shape> {
        let n = self.sides;
        if let Some(a) = self.edge_start {
            // The polygon lies to the left of the edge a → p.
            let edge = p - a;
            let half = PI / n as f64;
            let inr = edge.len() / 2.0 / half.tan();
            let center = a + edge * 0.5 + edge.perp().normalized()? * inr;
            return regular_polygon(center, a, n);
        }
        let c = self.center?;
        if self.circumscribed == Some(true) {
            // The point is the midpoint of an edge.
            let d = p - c;
            let half = PI / n as f64;
            let v = c + Vec2::from_polar(d.len() / half.cos(), d.angle() - half);
            regular_polygon(c, v, n)
        } else {
            regular_polygon(c, p, n)
        }
    }
}

impl Command for PolygonCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::new_distance_free("Enter number of sides").default_value("4"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.sides == 0 {
            let n = match input {
                Input::Distance(n) => n.round(),
                Input::Enter => 4.0,
                _ => return Step::Done,
            };
            if !(3.0..=1024.0).contains(&n) {
                cx.message("Requires an integer between 3 and 1024.");
                return Step::Next(Prompt::new_distance_free("Enter number of sides").default_value("4"));
            }
            self.sides = n as usize;
            return Step::Next(Prompt::point("Specify center of polygon").keywords(&["Edge"]));
        }
        if self.by_edge {
            let Input::Point(p) = input else { return Step::Done };
            if self.edge_start.is_none() {
                self.edge_start = Some(p);
                return Step::Next(Prompt::point("Specify second endpoint of edge").base(p));
            }
            if let Some(s) = self.shape_for(p) {
                cx.doc.add_shape(s);
            }
            return Step::Done;
        }
        match (self.center, self.circumscribed, input) {
            (None, _, Input::Keyword("Edge")) => {
                self.by_edge = true;
                Step::Next(Prompt::point("Specify first endpoint of edge"))
            }
            (None, _, Input::Point(c)) => {
                self.center = Some(c);
                Step::Next(
                    Prompt::point("Enter an option")
                        .keywords(&["Inscribed", "Circumscribed"])
                        .default_value("Inscribed"),
                )
            }
            (Some(c), None, Input::Keyword(k)) => {
                self.circumscribed = Some(k == "Circumscribed");
                Step::Next(Prompt::point("Specify radius of circle").base(c))
            }
            (Some(c), None, Input::Enter) => {
                self.circumscribed = Some(false);
                Step::Next(Prompt::point("Specify radius of circle").base(c))
            }
            (Some(_), Some(_), Input::Point(p)) => {
                if let Some(s) = self.shape_for(p) {
                    cx.doc.add_shape(s);
                }
                Step::Done
            }
            _ => Step::Done,
        }
    }

    fn preview(&self, cursor: Vec2, _doc: &Document) -> Vec<Shape> {
        if self.edge_start.is_some() || self.circumscribed.is_some() {
            self.shape_for(cursor).into_iter().collect()
        } else {
            vec![]
        }
    }
}

// ------------------------------------------------------------------- DONUT

/// A donut: a closed two-arc polyline on the mean circle, as wide as the ring (a filled disc
/// when the inside diameter is 0).
pub fn donut(center: Vec2, inside: f64, outside: f64) -> Option<Shape> {
    if outside <= inside || inside < 0.0 {
        return None;
    }
    let r = (inside + outside) / 4.0;
    let vs = vec![PolyVertex { p: center + v2(r, 0.), bulge: 1.0 }, PolyVertex { p: center - v2(r, 0.), bulge: 1.0 }];
    Some(closed_poly(vs, (outside - inside) / 2.0))
}

#[derive(Default)]
pub struct DonutCmd {
    inside: Option<f64>,
    outside: Option<f64>,
}

impl Command for DonutCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::new_distance_free("Specify inside diameter of donut").default_value("0.5"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.inside, self.outside, input) {
            (None, _, Input::Distance(d)) if d >= 0.0 => self.inside = Some(d),
            (None, _, Input::Enter) => self.inside = Some(0.5),
            (Some(_), None, Input::Distance(d)) => self.outside = Some(d),
            (Some(_), None, Input::Enter) => self.outside = Some(1.0),
            (Some(i), Some(o), Input::Point(c)) => {
                if let Some(s) = donut(c, i, o) {
                    cx.doc.add_shape(s);
                }
                return Step::Next(Prompt::point("Specify center of donut or <exit>"));
            }
            _ => return Step::Done,
        }
        match (self.inside, self.outside) {
            (Some(_), None) => {
                Step::Next(Prompt::new_distance_free("Specify outside diameter of donut").default_value("1"))
            }
            (Some(i), Some(o)) if o > i => Step::Next(Prompt::point("Specify center of donut or <exit>")),
            _ => {
                cx.message("The outside diameter must be larger than the inside diameter.");
                Step::Done
            }
        }
    }

    fn preview(&self, cursor: Vec2, _doc: &Document) -> Vec<Shape> {
        match (self.inside, self.outside) {
            (Some(i), Some(o)) => donut(cursor, i, o).into_iter().collect(),
            _ => vec![],
        }
    }
}

// ------------------------------------------------------------------- REVCLOUD

/// A revision cloud along a closed outline: arcs of about `arc` chord length bulging outward.
pub fn cloud(outline: &[Vec2], arc: f64) -> Option<Shape> {
    let mut pts: Vec<Vec2> = outline.to_vec();
    if pts.len() > 1 && pts[0].dist(*pts.last().unwrap()) < 1e-12 {
        pts.pop();
    }
    if pts.len() < 3 || arc <= 0.0 {
        return None;
    }
    if crate::hatch::polygon_area(&pts) < 0.0 {
        pts.reverse();
    }
    let n = pts.len();
    let mut stations = vec![];
    if n <= 16 {
        // Few edges (a rectangle, a polygon): split each edge evenly so corners stay.
        for i in 0..n {
            let (a, b) = (pts[i], pts[(i + 1) % n]);
            let k = (a.dist(b) / arc).round().max(1.0) as usize;
            stations.extend((0..k).map(|j| a.lerp(b, j as f64 / k as f64)));
        }
    } else {
        // A flattened curve: equal spacing around the perimeter.
        let mut ring = pts.clone();
        ring.push(pts[0]);
        let total: f64 = ring.windows(2).map(|w| w[0].dist(w[1])).sum();
        let k = (total / arc).round().max(3.0) as usize;
        stations = stations_along(&ring, &(0..k).map(|j| total * j as f64 / k as f64).collect::<Vec<_>>());
    }
    if stations.len() < 2 {
        return None;
    }
    // Positive bulge = the arc swells to the right of travel: outward on a CCW outline.
    Some(closed_poly(stations.into_iter().map(|p| PolyVertex { p, bulge: 0.45 }).collect(), 0.0))
}

/// Points at the given distances along a polyline path (clamped to its ends).
fn stations_along(pts: &[Vec2], at: &[f64]) -> Vec<Vec2> {
    let mut cum = vec![0.0];
    for w in pts.windows(2) {
        cum.push(cum.last().unwrap() + w[0].dist(w[1]));
    }
    at.iter()
        .map(|&s| {
            let i = cum.partition_point(|&c| c < s).clamp(1, pts.len() - 1);
            let seg = cum[i] - cum[i - 1];
            let f = if seg > 0.0 { ((s - cum[i - 1]) / seg).clamp(0.0, 1.0) } else { 0.0 };
            pts[i - 1].lerp(pts[i], f)
        })
        .collect()
}

/// A closed shape's outline, finely flattened (None if the shape isn't closed).
fn closed_outline(s: &Shape) -> Option<Vec<Vec2>> {
    let closed = match s {
        Shape::Circle { .. } => true,
        Shape::Hatch { .. } => false,
        _ => edit::path_info(s).is_some_and(|i| i.closed),
    };
    if !closed {
        return None;
    }
    let size = s.bbox().size().len().max(1e-12);
    s.flatten(size * 1e-4).into_iter().next()
}

#[derive(Default)]
pub struct RevCloudCmd {
    arc: Option<f64>,
    first: Option<Vec2>,
    setting_arc: bool,
}

impl RevCloudCmd {
    fn arc_for(&self, size: f64) -> f64 {
        self.arc.unwrap_or(size / 8.0)
    }

    fn first_prompt() -> Step {
        Step::Next(Prompt::point("Specify first corner point").keywords(&["Arc", "Object"]))
    }

    fn rect_cloud(&self, a: Vec2, b: Vec2) -> Option<Shape> {
        let (lo, hi) = (v2(a.x.min(b.x), a.y.min(b.y)), v2(a.x.max(b.x), a.y.max(b.y)));
        let size = hi - lo;
        if size.x <= 0.0 || size.y <= 0.0 {
            return None;
        }
        cloud(&[lo, v2(hi.x, lo.y), hi, v2(lo.x, hi.y)], self.arc_for(size.x.max(size.y)))
    }
}

impl Command for RevCloudCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        RevCloudCmd::first_prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.setting_arc {
            self.setting_arc = false;
            if let Input::Distance(d) = input {
                if d > 0.0 {
                    self.arc = Some(d);
                }
            }
            return RevCloudCmd::first_prompt();
        }
        match (self.first, input) {
            (None, Input::Keyword("Arc")) => {
                self.setting_arc = true;
                let cur = self.arc.map_or_else(|| "auto".into(), fmt_len);
                Step::Next(Prompt::new_distance_free("Specify arc length").default_value(cur))
            }
            (None, Input::Keyword("Object")) => Step::Next(Prompt::entity("Select a closed object")),
            (None, Input::Entity { handle, .. }) => {
                let Some(e) = cx.doc.drawing().entities.get(&handle).cloned() else { return Step::Done };
                let size = e.shape.bbox().size();
                match closed_outline(&e.shape).and_then(|o| cloud(&o, self.arc_for(size.x.max(size.y)))) {
                    Some(c) => {
                        let mut e = e;
                        e.shape = c;
                        cx.doc.replace_entity(handle, e);
                        cx.message("Revision cloud finished.");
                    }
                    None => cx.message("The object must be closed (circle, ellipse, closed polyline or spline)."),
                }
                Step::Done
            }
            (None, Input::Point(p)) => {
                self.first = Some(p);
                Step::Next(Prompt::point("Specify opposite corner").base(p))
            }
            (Some(a), Input::Point(b)) => {
                if let Some(s) = self.rect_cloud(a, b) {
                    cx.doc.add_shape(s);
                    cx.message("Revision cloud finished.");
                }
                Step::Done
            }
            _ => Step::Done,
        }
    }

    fn preview(&self, cursor: Vec2, _doc: &Document) -> Vec<Shape> {
        self.first.and_then(|a| self.rect_cloud(a, cursor)).into_iter().collect()
    }
}

// ------------------------------------------------------------------- DIVIDE / MEASURE

/// Points along a curve at the given distances from its start.
pub fn points_at_lengths(s: &Shape, at: &[f64]) -> Option<Vec<Vec2>> {
    edit::path_info(s)?;
    let size = s.bbox().size().len().max(1e-12);
    let pts = s.flatten(size * 1e-8).into_iter().next()?;
    (pts.len() >= 2).then(|| stations_along(&pts, at))
}

/// DIVIDE (`measure: false`): points splitting a curve into N equal parts. MEASURE: points
/// every given length from the end nearest the pick.
pub struct DivideCmd {
    measure: bool,
    target: Option<(Handle, Vec2)>,
}

impl DivideCmd {
    pub fn new(measure: bool) -> DivideCmd {
        DivideCmd { measure, target: None }
    }
}

impl Command for DivideCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        let what = if self.measure { "measure" } else { "divide" };
        Step::Next(Prompt::entity(format!("Select object to {what}")))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.target, input) {
            (None, Input::Entity { handle, at }) => {
                let ok = cx.doc.drawing().entities.get(&handle).and_then(|e| edit::path_length(&e.shape)).is_some();
                if !ok {
                    cx.message("Cannot divide that object (pick a line, arc, circle, polyline, ellipse or spline).");
                    return self.start(cx);
                }
                self.target = Some((handle, at));
                Step::Next(if self.measure {
                    Prompt::new_distance_free("Specify length of segment")
                } else {
                    Prompt::new_distance_free("Enter the number of segments")
                })
            }
            (Some((h, at)), Input::Distance(v)) if v > 0.0 => {
                let Some(e) = cx.doc.drawing().entities.get(&h) else { return Step::Done };
                let shape = e.shape.clone();
                let total = edit::path_length(&shape).unwrap_or(0.0);
                let closed = edit::path_info(&shape).is_some_and(|i| i.closed);
                let dists: Vec<f64> = if self.measure {
                    let n = (total / v + 1e-9).floor() as usize;
                    let ds: Vec<f64> = (1..=n).map(|k| k as f64 * v).filter(|d| *d < total - 1e-9).collect();
                    // From the end nearest the pick.
                    let ends = points_at_lengths(&shape, &[0.0, total]).unwrap_or_default();
                    let from_end = !closed && ends.len() == 2 && at.dist(ends[1]) < at.dist(ends[0]);
                    if from_end {
                        ds.into_iter().map(|d| total - d).collect()
                    } else {
                        ds
                    }
                } else {
                    let n = v.round() as usize;
                    if !(2..=32767).contains(&n) {
                        cx.message("Requires an integer between 2 and 32767.");
                        return Step::Next(Prompt::new_distance_free("Enter the number of segments"));
                    }
                    let first = if closed { 0 } else { 1 };
                    (first..n).map(|k| total * k as f64 / n as f64).collect()
                };
                let pts = points_at_lengths(&shape, &dists).unwrap_or_default();
                for p in &pts {
                    cx.doc.add_shape(Shape::Point { p: *p });
                }
                cx.message(format!("{} point(s) placed.", pts.len()));
                Step::Done
            }
            _ => Step::Done,
        }
    }
}

// ------------------------------------------------------------------- PEDIT

/// A line or arc as a two-vertex polyline.
pub fn to_polyline(s: &Shape) -> Option<Shape> {
    match s {
        Shape::Polyline { .. } => Some(s.clone()),
        Shape::Line { a, b } => Some(Shape::Polyline { vertices: vec![vx(*a), vx(*b)], closed: false, width: 0.0 }),
        Shape::Arc { center, radius, start, end } => {
            let sweep = sweep_between(*start, *end);
            Some(Shape::Polyline {
                vertices: vec![
                    PolyVertex { p: *center + Vec2::from_polar(*radius, *start), bulge: (sweep / 4.0).tan() },
                    vx(*center + Vec2::from_polar(*radius, *end)),
                ],
                closed: false,
                width: 0.0,
            })
        }
        _ => None,
    }
}

/// The same polyline traversed the other way.
pub fn reversed(s: &Shape) -> Option<Shape> {
    let Shape::Polyline { vertices, closed, width } = s else { return None };
    let n = vertices.len();
    let seg_count = if *closed { n } else { n - 1 };
    // Segment i runs from vertex i to i+1; reversed, it starts at vertex i+1 with -bulge.
    let mut out: Vec<PolyVertex> = vertices.iter().rev().map(|v| vx(v.p)).collect();
    for (i, v) in vertices.iter().enumerate().take(seg_count) {
        let new_start = n - 1 - ((i + 1) % n);
        out[new_start].bulge = -v.bulge;
    }
    if *closed {
        // Keep the old start vertex first.
        out.rotate_right(1);
    }
    Some(Shape::Polyline { vertices: out, closed: *closed, width: *width })
}

#[derive(Default)]
pub struct PeditCmd {
    target: Option<Handle>,
    convert: Option<Handle>,
    width: bool,
    joining: bool,
}

const PEDIT_OPTS: &[&str] = &["Close", "Open", "Join", "Width", "Decurve", "Reverse"];

impl PeditCmd {
    fn options(&self, cx: &Ctx) -> Step {
        let closed = self
            .target
            .and_then(|h| cx.doc.drawing().entities.get(&h))
            .is_some_and(|e| matches!(e.shape, Shape::Polyline { closed: true, .. }));
        let opts: Vec<&'static str> =
            PEDIT_OPTS.iter().copied().filter(|o| *o != if closed { "Close" } else { "Open" }).collect();
        Step::Next(Prompt::point("Enter an option").keywords(&opts))
    }

    fn edit(&self, cx: &mut Ctx, f: impl FnOnce(&Shape) -> Option<Shape>) {
        let Some(h) = self.target else { return };
        let Some(mut e) = cx.doc.drawing().entities.get(&h).cloned() else { return };
        if let Some(s) = f(&e.shape) {
            e.shape = s;
            cx.doc.replace_entity(h, e);
        }
    }
}

impl Command for PeditCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let sel: Vec<Handle> = cx.doc.selection.iter().copied().collect();
        if let [h] = sel[..] {
            cx.doc.selection.clear();
            return self.input(Input::Entity { handle: h, at: Vec2::ZERO }, cx);
        }
        Step::Next(Prompt::entity("Select polyline"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Some(h) = self.convert.take() {
            if matches!(input, Input::Enter | Input::Keyword("Yes")) {
                self.target = Some(h);
                self.edit(cx, to_polyline);
                return self.options(cx);
            }
            return Step::Done;
        }
        if self.width {
            self.width = false;
            if let Input::Distance(w) = input {
                if w >= 0.0 {
                    self.edit(cx, |s| match s {
                        Shape::Polyline { vertices, closed, .. } => {
                            Some(Shape::Polyline { vertices: vertices.clone(), closed: *closed, width: w })
                        }
                        _ => None,
                    });
                }
            }
            return self.options(cx);
        }
        if self.joining {
            if !matches!(input, Input::Enter) {
                return Step::Next(Prompt::selection());
            }
            self.joining = false;
            let Some(h) = self.target else { return Step::Done };
            let others: Vec<Handle> = cx.doc.take_selection().into_iter().filter(|o| *o != h).collect();
            let d = cx.doc.drawing();
            let mut shapes = vec![d.entities[&h].shape.clone()];
            shapes.extend(others.iter().filter_map(|o| d.entities.get(o)).map(|e| e.shape.clone()));
            let size = shapes.iter().map(|s| s.bbox().size().len()).fold(0.0, f64::max);
            match edit::join(&shapes, size * 1e-9 + 1e-9).and_then(|j| to_polyline(&j)) {
                Some(j) => {
                    self.edit(cx, |_| Some(j));
                    for o in &others {
                        cx.doc.erase(*o);
                    }
                    cx.message(format!("{} segment(s) added to polyline", others.len()));
                }
                None => cx.message("Nothing joined: the objects must meet end to end."),
            }
            return self.options(cx);
        }
        let Some(_) = self.target else {
            let Input::Entity { handle, .. } = input else { return Step::Done };
            let Some(e) = cx.doc.drawing().entities.get(&handle) else { return Step::Done };
            return match &e.shape {
                Shape::Polyline { .. } => {
                    self.target = Some(handle);
                    self.options(cx)
                }
                Shape::Line { .. } | Shape::Arc { .. } => {
                    self.convert = Some(handle);
                    Step::Next(
                        Prompt::point("Object selected is not a polyline. Do you want to turn it into one?")
                            .keywords(&["Yes", "No"])
                            .default_value("Y"),
                    )
                }
                _ => {
                    cx.message("Object selected is not a polyline, line or arc.");
                    Step::Next(Prompt::entity("Select polyline"))
                }
            };
        };
        let Input::Keyword(k) = input else { return Step::Done };
        match k {
            "Close" | "Open" => self.edit(cx, |s| match s {
                Shape::Polyline { vertices, width, .. } => {
                    Some(Shape::Polyline { vertices: vertices.clone(), closed: k == "Close", width: *width })
                }
                _ => None,
            }),
            "Decurve" => self.edit(cx, |s| match s {
                Shape::Polyline { vertices, closed, width } => Some(Shape::Polyline {
                    vertices: vertices.iter().map(|v| vx(v.p)).collect(),
                    closed: *closed,
                    width: *width,
                }),
                _ => None,
            }),
            "Reverse" => self.edit(cx, reversed),
            "Width" => {
                self.width = true;
                return Step::Next(Prompt::new_distance_free("Specify new width for all segments"));
            }
            "Join" => {
                self.joining = true;
                cx.doc.selection.clear();
                return Step::Next(Prompt::selection());
            }
            _ => {}
        }
        self.options(cx)
    }
}

// ------------------------------------------------------------------- inquiry

/// Area (positive) and perimeter of a closed polyline, exact for arc segments.
pub fn polyline_area_perimeter(vertices: &[PolyVertex]) -> (f64, f64) {
    let n = vertices.len();
    let (mut twice, mut per) = (0.0, 0.0);
    for i in 0..n {
        let (a, b, bulge) = (vertices[i].p, vertices[(i + 1) % n].p, vertices[i].bulge);
        twice += a.cross(b);
        let c = a.dist(b);
        if bulge.abs() < 1e-12 || c == 0.0 {
            per += c;
            continue;
        }
        let theta = 4.0 * bulge.atan(); // signed included angle
        let r = c / (2.0 * (theta / 2.0).sin()).abs();
        per += r * theta.abs();
        // Circular segment between chord and arc; positive bulges add area on a CCW ring.
        twice += 2.0 * 0.5 * r * r * (theta - theta.sin());
    }
    (twice.abs() / 2.0, per)
}

/// Area and perimeter of a closed object (None for open ones).
pub fn object_area(s: &Shape) -> Option<(f64, f64)> {
    match s {
        Shape::Circle { radius, .. } => Some((PI * radius * radius, TAU * radius)),
        Shape::Polyline { vertices, closed: true, .. } => Some(polyline_area_perimeter(vertices)),
        Shape::Hatch { .. } => {
            let polys = s.hatch_polygons();
            let area = polys.iter().map(|p| crate::hatch::polygon_area(p)).sum::<f64>().abs();
            let per = polys.iter().map(|p| ring_length(p)).sum();
            Some((area, per))
        }
        _ => {
            let pts = closed_outline(s)?;
            Some((crate::hatch::polygon_area(&pts).abs(), ring_length(&pts)))
        }
    }
}

fn ring_length(p: &[Vec2]) -> f64 {
    let n = p.len();
    (0..n).map(|i| p[i].dist(p[(i + 1) % n])).sum()
}

fn fmt_pt(p: Vec2) -> String {
    format!("X = {}  Y = {}", fmt_len(p.x), fmt_len(p.y))
}

/// ID: a point's coordinates.
pub struct IdCmd;

impl Command for IdCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::point("Specify point"))
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Input::Point(p) = input {
            cx.message(fmt_pt(p));
        }
        Step::Done
    }
    fn transactional(&self) -> bool {
        false
    }
}

/// DIST: distance, angle and deltas between two points.
#[derive(Default)]
pub struct DistCmd {
    first: Option<Vec2>,
}

impl Command for DistCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::point("Specify first point"))
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let Input::Point(p) = input else { return Step::Done };
        let Some(a) = self.first else {
            self.first = Some(p);
            return Step::Next(Prompt::point("Specify second point").base(p));
        };
        let d = p - a;
        let ang = if d.len() > 0.0 { d.angle().rem_euclid(TAU) } else { 0.0 };
        cx.message(format!("Distance = {},  Angle in XY Plane = {}°", fmt_len(d.len()), fmt_deg(ang)));
        cx.message(format!("Delta X = {},  Delta Y = {}", fmt_len(d.x), fmt_len(d.y)));
        Step::Done
    }
    fn transactional(&self) -> bool {
        false
    }
}

/// AREA: area and perimeter of points picked in turn, or of a closed object.
#[derive(Default)]
pub struct AreaCmd {
    pts: Vec<Vec2>,
}

impl Command for AreaCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::point("Specify first corner point").keywords(&["Object"]))
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Keyword("Object") if self.pts.is_empty() => Step::Next(Prompt::entity("Select objects")),
            Input::Entity { handle, .. } => {
                let shape = cx.doc.drawing().entities.get(&handle).map(|e| e.shape.clone());
                match shape.as_ref().and_then(object_area) {
                    Some((a, p)) => {
                        let what =
                            if matches!(shape, Some(Shape::Circle { .. })) { "Circumference" } else { "Perimeter" };
                        cx.message(format!("Area = {}, {what} = {}", fmt_len(a), fmt_len(p)));
                    }
                    None => cx.message("The object is not closed: it has no area."),
                }
                Step::Done
            }
            Input::Point(p) => {
                self.pts.push(p);
                Step::Next(Prompt::point("Specify next point or press ENTER for total").base(p))
            }
            _ => {
                if self.pts.len() >= 3 {
                    let vs: Vec<PolyVertex> = self.pts.iter().map(|&p| vx(p)).collect();
                    let (a, p) = polyline_area_perimeter(&vs);
                    cx.message(format!("Area = {}, Perimeter = {}", fmt_len(a), fmt_len(p)));
                } else if !self.pts.is_empty() {
                    cx.message("Pick at least three points.");
                }
                Step::Done
            }
        }
    }
    fn preview(&self, cursor: Vec2, _doc: &Document) -> Vec<Shape> {
        if self.pts.len() < 2 {
            return vec![];
        }
        let mut vs: Vec<PolyVertex> = self.pts.iter().map(|&p| vx(p)).collect();
        vs.push(vx(cursor));
        vec![closed_poly(vs, 0.0)]
    }
    fn transactional(&self) -> bool {
        false
    }
}

/// What LIST says about an object's geometry.
pub fn describe(s: &Shape) -> Vec<String> {
    let mut out = vec![];
    match s {
        Shape::Line { a, b } => {
            out.push(format!("from point, {}", fmt_pt(*a)));
            out.push(format!("to point,   {}", fmt_pt(*b)));
            let d = *b - *a;
            out.push(format!(
                "Length = {},  Angle in XY Plane = {}°",
                fmt_len(d.len()),
                fmt_deg(d.angle().rem_euclid(TAU))
            ));
        }
        Shape::Circle { center, radius } => {
            out.push(format!("center point, {}", fmt_pt(*center)));
            out.push(format!("radius {}", fmt_len(*radius)));
        }
        Shape::Arc { center, radius, start, end } => {
            out.push(format!("center point, {}", fmt_pt(*center)));
            out.push(format!("radius {}", fmt_len(*radius)));
            out.push(format!("start angle {}°  end angle {}°", fmt_deg(*start), fmt_deg(*end)));
        }
        Shape::Polyline { vertices, closed, width } => {
            out.push(if *closed { "Closed".into() } else { "Open".into() });
            if *width > 0.0 {
                out.push(format!("Constant width {}", fmt_len(*width)));
            }
            for v in vertices.iter().take(50) {
                out.push(format!("at point {}{}", fmt_pt(v.p), if v.bulge != 0.0 { "  (arc)" } else { "" }));
            }
            if vertices.len() > 50 {
                out.push(format!("… {} more vertices", vertices.len() - 50));
            }
        }
        Shape::Text { value, pos, height, .. } => {
            out.push(format!("text \"{value}\""));
            out.push(format!("start point, {}  height {}", fmt_pt(*pos), fmt_len(*height)));
        }
        Shape::Insert { block, pos, scale, rotation, .. } => {
            out.push(format!("block name \"{block}\""));
            out.push(format!("at point, {}", fmt_pt(*pos)));
            out.push(format!(
                "X scale {}  Y scale {}  rotation {}°",
                fmt_len(scale.x),
                fmt_len(scale.y),
                fmt_deg(*rotation)
            ));
        }
        Shape::Point { p } => out.push(format!("at point, {}", fmt_pt(*p))),
        Shape::Image { path, pos, u, v } => {
            out.push(format!("file \"{path}\""));
            out.push(format!("insertion point, {}", fmt_pt(*pos)));
            out.push(format!("width {}  height {}", fmt_len(u.len()), fmt_len(v.len())));
        }
        _ => {
            let b = s.bbox();
            out.push(format!("extents from {} to {}", fmt_pt(b.min), fmt_pt(b.max)));
        }
    }
    if let Some((a, p)) = object_area(s) {
        out.push(format!("area {}  perimeter {}", fmt_len(a), fmt_len(p)));
    } else if !matches!(s, Shape::Line { .. }) {
        if let Some(l) = edit::path_length(s) {
            out.push(format!("length {}", fmt_len(l)));
        }
    }
    out
}

/// LIST: the selected objects' type, layer and geometry.
pub struct ListCmd;

impl ListCmd {
    fn list(cx: &mut Ctx) -> Step {
        let sel: Vec<Handle> = cx.doc.take_selection();
        for h in sel {
            let d = cx.doc.drawing();
            let Some(e) = d.entities.get(&h) else { continue };
            let layer = d.layers.get(&e.layer).map_or("?", |l| l.name.as_str());
            let space = if e.space == 0 { "Model space" } else { "Paper space" };
            let mut lines =
                vec![format!("{}  Layer: \"{layer}\"  Space: {space}  Handle = {h:X}", e.shape.kind_name())];
            lines.extend(describe(&e.shape).into_iter().map(|l| format!("    {l}")));
            for l in lines {
                cx.message(l);
            }
        }
        Step::Done
    }
}

impl Command for ListCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        if cx.doc.selection.is_empty() {
            Step::Next(Prompt::selection())
        } else {
            ListCmd::list(cx)
        }
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Enter => ListCmd::list(cx),
            _ => Step::Next(Prompt::selection()),
        }
    }
    fn transactional(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Processor;

    fn run(doc: &mut Document, p: &mut Processor, inputs: &[&str]) {
        for t in inputs {
            p.submit_text(t, doc, None);
        }
    }

    fn last(doc: &Document) -> Shape {
        doc.drawing().entities.values().next_back().unwrap().shape.clone()
    }

    #[test]
    fn rectangle_polygon_donut() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        run(&mut doc, &mut p, &["rectang", "0,0", "40,20"]);
        assert_eq!(object_area(&last(&doc)).unwrap(), (800.0, 120.0));
        // Filleted corners: area loses (4 - π)·r².
        run(&mut doc, &mut p, &["rec", "f", "5", "0,0", "40,20"]);
        let (a, per) = object_area(&last(&doc)).unwrap();
        assert!((a - (800.0 - (4.0 - PI) * 25.0)).abs() < 1e-9, "{a}");
        assert!((per - (120.0 - 40.0 + TAU * 5.0)).abs() < 1e-9, "{per}");

        // Hexagon inscribed in r = 10: area 3√3/2·r².
        run(&mut doc, &mut p, &["polygon", "6", "0,0", "i", "10,0"]);
        let (a, _) = object_area(&last(&doc)).unwrap();
        assert!((a - 1.5 * 3f64.sqrt() * 100.0).abs() < 1e-9);
        // Square circumscribed about r = 5: side 10.
        run(&mut doc, &mut p, &["pol", "", "0,0", "c", "5,0"]);
        assert!((object_area(&last(&doc)).unwrap().0 - 100.0).abs() < 1e-9);
        // Triangle by edge: to the left of 0,0 → 10,0.
        run(&mut doc, &mut p, &["pol", "3", "e", "0,0", "10,0"]);
        let b = last(&doc).bbox();
        assert!(b.min.y.abs() < 1e-9 && (b.max.y - 75f64.sqrt()).abs() < 1e-9, "{b:?}");

        // Donut 2/6 → mean radius 2, width 2: the band spans radii 1..3.
        run(&mut doc, &mut p, &["donut", "2", "6", "50,50", ""]);
        let Shape::Polyline { vertices, closed: true, width } = last(&doc) else { panic!() };
        assert_eq!(width, 2.0);
        assert!(vertices[0].p.dist(v2(52., 50.)) < 1e-12);
        let b = last(&doc).bbox();
        assert!(b.max.y > 51.9, "{b:?}");
    }

    #[test]
    fn cloud_divide_measure() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        run(&mut doc, &mut p, &["revcloud", "a", "10", "0,0", "40,20"]);
        let Shape::Polyline { vertices, closed: true, .. } = last(&doc) else { panic!() };
        assert_eq!(vertices.len(), 12); // 4 + 2 + 4 + 2 arcs
        let (a, _) = object_area(&last(&doc)).unwrap();
        assert!(a > 800.0, "arcs swell outward: {a}");

        let line = doc.add_shape(Shape::Line { a: v2(0., 100.), b: v2(10., 100.) });
        p.run("divide", &mut doc);
        p.submit_entity(line, v2(1., 100.), &mut doc);
        run(&mut doc, &mut p, &["5"]);
        let pts: Vec<Vec2> = doc
            .drawing()
            .entities
            .values()
            .filter_map(|e| match e.shape {
                Shape::Point { p } => Some(p),
                _ => None,
            })
            .collect();
        assert_eq!(pts.len(), 4);
        assert!(pts.iter().zip([2., 4., 6., 8.]).all(|(p, x)| p.dist(v2(x, 100.)) < 1e-6), "{pts:?}");

        // MEASURE from the end nearest the pick (the right end): 7, 4, 1.
        let line2 = doc.add_shape(Shape::Line { a: v2(0., 200.), b: v2(10., 200.) });
        p.run("measure", &mut doc);
        p.submit_entity(line2, v2(9., 200.), &mut doc);
        run(&mut doc, &mut p, &["3"]);
        let xs: Vec<f64> = doc
            .drawing()
            .entities
            .values()
            .filter_map(|e| match e.shape {
                Shape::Point { p } if p.y == 200.0 => Some(p.x),
                _ => None,
            })
            .collect();
        assert_eq!(xs.len(), 3);
        assert!(xs.iter().zip([7., 4., 1.]).all(|(a, b)| (a - b).abs() < 1e-6), "{xs:?}");
    }

    #[test]
    fn pedit_converts_joins_and_edits() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let l1 = doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        let l2 = doc.add_shape(Shape::Line { a: v2(10., 0.), b: v2(10., 10.) });
        let l3 = doc.add_shape(Shape::Line { a: v2(10., 10.), b: v2(0., 0.) });
        doc.commit();
        p.run("pedit", &mut doc);
        p.submit_entity(l1, v2(5., 0.), &mut doc);
        run(&mut doc, &mut p, &["", "j"]);
        doc.selection.extend([l2, l3]);
        run(&mut doc, &mut p, &["", "w", "0.5", "r", ""]);
        let d = doc.drawing();
        assert_eq!(d.entities.len(), 1, "{:?}", d.entities);
        let Shape::Polyline { vertices, closed, width } = &d.entities[&l1].shape else { panic!() };
        assert!(*closed, "ends meet → closed");
        assert_eq!(*width, 0.5);
        assert_eq!(vertices.len(), 3);
        // One undo step for the whole edit.
        doc.undo();
        assert_eq!(doc.drawing().entities.len(), 3);
    }

    #[test]
    fn reversing_keeps_arcs() {
        let s = Shape::Polyline {
            vertices: vec![
                PolyVertex { p: v2(0., 0.), bulge: 0.5 },
                vx(v2(10., 0.)),
                PolyVertex { p: v2(10., 10.), bulge: -0.3 },
            ],
            closed: true,
            width: 0.0,
        };
        let r = reversed(&s).unwrap();
        // Same geometry: equal area and perimeter, and reversing twice is the identity.
        let (a1, p1) = object_area(&s).unwrap();
        let (a2, p2) = object_area(&r).unwrap();
        assert!((a1 - a2).abs() < 1e-9 && (p1 - p2).abs() < 1e-9);
        assert_eq!(reversed(&r).unwrap(), s);
    }

    #[test]
    fn inquiry() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        run(&mut doc, &mut p, &["dist", "1,1", "4,5"]);
        assert!(p.log.iter().any(|l| l.contains("Distance = 5.0000") && l.contains("53.130102")), "{:?}", p.log);
        assert!(p.log.iter().any(|l| l.contains("Delta X = 3.0000,  Delta Y = 4.0000")));
        run(&mut doc, &mut p, &["id", "2,3"]);
        assert!(p.log.iter().any(|l| l == "X = 2.0000  Y = 3.0000"));
        run(&mut doc, &mut p, &["area", "0,0", "4,0", "4,3", ""]);
        assert!(p.log.iter().any(|l| l == "Area = 6.0000, Perimeter = 12.0000"), "{:?}", p.log);
        let c = doc.add_shape(Shape::Circle { center: v2(0., 0.), radius: 1.0 });
        doc.commit();
        p.run("area", &mut doc);
        p.submit_text("o", &mut doc, None);
        p.submit_entity(c, v2(1., 0.), &mut doc);
        assert!(p.log.iter().any(|l| l == "Area = 3.1416, Circumference = 6.2832"), "{:?}", p.log);
        doc.selection.insert(c);
        run(&mut doc, &mut p, &["list"]);
        assert!(p.log.iter().any(|l| l.starts_with("CIRCLE  Layer: \"0\"")), "{:?}", p.log);
        assert!(p.log.iter().any(|l| l.trim() == "radius 1.0000"));
        assert!(!doc.can_undo() || doc.drawing().entities.len() == 1);
    }
}
