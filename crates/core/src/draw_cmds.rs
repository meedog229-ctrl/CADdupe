//! Phase 1 drawing commands: ARC, PLINE, ELLIPSE, SPLINE, POINT, TEXT.

use crate::command::{Command, Ctx, Input, Prompt, Step};
use crate::commands::fmt_len;
use crate::curve::{arc_center_from_chord, bulge_end_tangent, normalize_angle, tangent_bulge};
use crate::document::Document;
use crate::geom::{circle_from_3_points, v2, Vec2};
use crate::model::{HAlign, Handle, PolyVertex, Shape, VAlign};
use crate::nurbs;
use std::f64::consts::TAU;

fn arc_shape(center: Vec2, radius: f64, start: f64, end: f64) -> Shape {
    Shape::Arc { center, radius, start: normalize_angle(start), end: normalize_angle(end) }
}

/// Arc through three points, oriented so it passes s → m → e. None if collinear.
pub fn arc_3p(s: Vec2, m: Vec2, e: Vec2) -> Option<Shape> {
    let (c, r) = circle_from_3_points(s, m, e)?;
    let (a, b) = if (m - s).cross(e - m) > 0.0 { (s, e) } else { (e, s) };
    Some(arc_shape(c, r, (a - c).angle(), (b - c).angle()))
}

/// Arc from start to end with signed included angle (positive = CCW).
pub fn arc_sea(s: Vec2, e: Vec2, included: f64) -> Option<Shape> {
    if s == e || included.abs() < 1e-12 || included.abs() >= TAU {
        return None;
    }
    let (a, b, th) = if included > 0.0 { (s, e, included) } else { (e, s, -included) };
    let c = arc_center_from_chord(a, b, th);
    Some(arc_shape(c, c.dist(a), (a - c).angle(), (b - c).angle()))
}

/// Arc from start to end with radius: positive = minor arc CCW from start, negative = major arc.
pub fn arc_ser(s: Vec2, e: Vec2, radius: f64) -> Option<Shape> {
    let half = s.dist(e) / 2.0;
    if half == 0.0 || radius.abs() < half - 1e-12 {
        return None;
    }
    let minor = 2.0 * (half / radius.abs()).min(1.0).asin();
    arc_sea(s, e, if radius > 0.0 { minor } else { TAU - minor })
}

// ------------------------------------------------------------------- ARC

#[derive(Clone, Copy)]
enum ArcState {
    Start,
    Second(Vec2),
    End3(Vec2, Vec2),
    CenterFirst,
    StartAfterCenter(Vec2),
    CenterAfterStart(Vec2),
    EndWithCenter { c: Vec2, s: Vec2 },
    AngleWithCenter { c: Vec2, s: Vec2 },
    EndAfterStart(Vec2),
    StartEnd { s: Vec2, e: Vec2 },
    StartEndAngle { s: Vec2, e: Vec2 },
    StartEndRadius { s: Vec2, e: Vec2 },
}

pub struct ArcCmd {
    state: ArcState,
}

impl Default for ArcCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl ArcCmd {
    pub fn new() -> ArcCmd {
        ArcCmd { state: ArcState::Start }
    }

    fn prompt(&self) -> Step {
        use ArcState::*;
        Step::Next(match self.state {
            Start => Prompt::point("Specify start point of arc").keywords(&["Center"]),
            Second(s) => Prompt::point("Specify second point of arc").keywords(&["Center", "End"]).base(s),
            End3(_, m) => Prompt::point("Specify end point of arc").base(m),
            CenterFirst => Prompt::point("Specify center point of arc"),
            StartAfterCenter(c) => Prompt::point("Specify start point of arc").base(c),
            CenterAfterStart(s) => Prompt::point("Specify center point of arc").base(s),
            EndWithCenter { c, .. } => Prompt::point("Specify end point of arc").keywords(&["Angle"]).base(c),
            AngleWithCenter { c, .. } => Prompt::angle("Specify included angle (negative = clockwise)", c),
            EndAfterStart(s) => Prompt::point("Specify end point of arc").base(s),
            StartEnd { e, .. } => Prompt::point("Specify center point of arc").keywords(&["Angle", "Radius"]).base(e),
            StartEndAngle { s, .. } => Prompt::angle("Specify included angle (negative = clockwise)", s),
            StartEndRadius { s, .. } => Prompt::distance("Specify radius of arc (negative = major arc)", s),
        })
    }

    fn shape_for(&self, cursor: Vec2) -> Option<Shape> {
        use ArcState::*;
        match self.state {
            End3(s, m) => arc_3p(s, m, cursor),
            EndWithCenter { c, s } => Some(arc_shape(c, c.dist(s), (s - c).angle(), (cursor - c).angle())),
            AngleWithCenter { c, s } => {
                let a = normalize_angle((cursor - c).angle() - (s - c).angle());
                Some(arc_shape(c, c.dist(s), (s - c).angle(), (s - c).angle() + a))
            }
            StartEnd { s, e } => Some(arc_shape(cursor, cursor.dist(s), (s - cursor).angle(), (e - cursor).angle())),
            StartEndRadius { s, e } => arc_ser(s, e, cursor.dist(s)),
            _ => None,
        }
    }

    fn finish(&self, cx: &mut Ctx, shape: Option<Shape>) -> Step {
        match shape.filter(Shape::is_valid) {
            Some(s) => {
                cx.doc.add_shape(s);
                Step::Done
            }
            None => {
                cx.message("Invalid arc for those points.");
                self.prompt()
            }
        }
    }
}

impl Command for ArcCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use ArcState::*;
        self.state = match (self.state, input) {
            (_, Input::Enter) => return Step::Done,
            (Start, Input::Point(s)) => Second(s),
            (Start, Input::Keyword("Center")) => CenterFirst,
            (Second(s), Input::Point(m)) => End3(s, m),
            (Second(s), Input::Keyword("Center")) => CenterAfterStart(s),
            (Second(s), Input::Keyword("End")) => EndAfterStart(s),
            (End3(s, m), Input::Point(e)) => return self.finish(cx, arc_3p(s, m, e)),
            (CenterFirst, Input::Point(c)) => StartAfterCenter(c),
            (StartAfterCenter(c), Input::Point(s)) | (CenterAfterStart(s), Input::Point(c)) => EndWithCenter { c, s },
            (EndWithCenter { c, s }, Input::Point(e)) => {
                return self.finish(cx, Some(arc_shape(c, c.dist(s), (s - c).angle(), (e - c).angle())))
            }
            (EndWithCenter { c, s }, Input::Keyword("Angle")) => AngleWithCenter { c, s },
            (AngleWithCenter { c, s }, Input::Angle(a)) => {
                let a0 = (s - c).angle();
                let shape = (a.abs() > 1e-12 && a.abs() < TAU).then(|| {
                    if a > 0.0 {
                        arc_shape(c, c.dist(s), a0, a0 + a)
                    } else {
                        arc_shape(c, c.dist(s), a0 + a, a0)
                    }
                });
                return self.finish(cx, shape);
            }
            (EndAfterStart(s), Input::Point(e)) => StartEnd { s, e },
            (StartEnd { s, e }, Input::Point(c)) => {
                return self.finish(cx, Some(arc_shape(c, c.dist(s), (s - c).angle(), (e - c).angle())))
            }
            (StartEnd { s, e }, Input::Keyword("Angle")) => StartEndAngle { s, e },
            (StartEnd { s, e }, Input::Keyword("Radius")) => StartEndRadius { s, e },
            (StartEndAngle { s, e }, Input::Angle(a)) => return self.finish(cx, arc_sea(s, e, a)),
            (StartEndRadius { s, e }, Input::Distance(r)) => return self.finish(cx, arc_ser(s, e, r)),
            (st, _) => {
                cx.message("Invalid input.");
                st
            }
        };
        self.prompt()
    }

    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        use ArcState::*;
        let mut out = vec![];
        let base = match self.state {
            Second(s) | CenterAfterStart(s) | EndAfterStart(s) => Some(s),
            StartAfterCenter(c) | EndWithCenter { c, .. } | AngleWithCenter { c, .. } => Some(c),
            StartEnd { s, .. } | StartEndAngle { s, .. } | StartEndRadius { s, .. } => Some(s),
            _ => None,
        };
        if let Some(b) = base {
            out.push(Shape::Line { a: b, b: cursor });
        }
        out.extend(self.shape_for(cursor).filter(Shape::is_valid));
        out
    }
}

// ----------------------------------------------------------------- PLINE

pub struct PlineCmd {
    verts: Vec<PolyVertex>,
    arc_mode: bool,
    handle: Option<Handle>,
    width: f64,
    asking_width: bool,
}

impl Default for PlineCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl PlineCmd {
    pub fn new() -> PlineCmd {
        PlineCmd { verts: vec![], arc_mode: false, handle: None, width: 0.0, asking_width: false }
    }

    /// Direction the pen is travelling at the last vertex (arc segments start tangent to it).
    fn end_tangent(&self) -> Vec2 {
        let n = self.verts.len();
        if n < 2 {
            return v2(1.0, 0.0);
        }
        let (a, b) = (self.verts[n - 2], self.verts[n - 1]);
        bulge_end_tangent(a.p, b.p, a.bulge).unwrap_or(v2(1.0, 0.0))
    }

    fn bulge_to(&self, p: Vec2) -> f64 {
        if self.arc_mode {
            tangent_bulge(self.verts.last().unwrap().p, self.end_tangent(), p)
        } else {
            0.0
        }
    }

    fn prompt(&self) -> Step {
        if self.asking_width {
            return Step::Next(Prompt::new_distance_free("Specify width").default_value(fmt_len(self.width)));
        }
        let Some(last) = self.verts.last() else {
            return Step::Next(Prompt::point("Specify start point"));
        };
        let can_close = self.verts.len() >= 3;
        let p = if self.arc_mode {
            let kw: &[&str] = if can_close { &["Close", "Line", "Undo", "Width"] } else { &["Line", "Undo", "Width"] };
            Prompt::point("Specify end point of arc").keywords(kw)
        } else {
            let kw: &[&str] = if can_close { &["Arc", "Close", "Undo", "Width"] } else { &["Arc", "Undo", "Width"] };
            Prompt::point("Specify next point").keywords(kw)
        };
        Step::Next(p.base(last.p))
    }

    fn shape(&self, closed: bool) -> Shape {
        Shape::Polyline { vertices: self.verts.clone(), closed, width: self.width }
    }

    fn sync(&mut self, cx: &mut Ctx, closed: bool) {
        match (self.handle, self.verts.len() >= 2) {
            (None, true) => self.handle = Some(cx.doc.add_shape(self.shape(closed))),
            (Some(h), true) => {
                let mut e = cx.doc.drawing().entities[&h].clone();
                e.shape = self.shape(closed);
                cx.doc.replace_entity(h, e);
            }
            (Some(h), false) => {
                cx.doc.erase(h);
                self.handle = None;
            }
            (None, false) => {}
        }
    }
}

impl Command for PlineCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.width = cx.doc.pline_width;
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.asking_width {
            self.asking_width = false;
            if let Input::Distance(w) = input {
                if w >= 0.0 {
                    self.width = w;
                    cx.doc.pline_width = w;
                    self.sync(cx, false);
                }
            }
            return self.prompt();
        }
        match input {
            Input::Keyword("Width") => self.asking_width = true,
            Input::Point(p) if self.verts.is_empty() => self.verts.push(PolyVertex { p, bulge: 0.0 }),
            Input::Point(p) => {
                if self.verts.last().unwrap().p == p {
                    cx.message("Zero-length segment ignored.");
                } else {
                    let b = self.bulge_to(p);
                    self.verts.last_mut().unwrap().bulge = b;
                    self.verts.push(PolyVertex { p, bulge: 0.0 });
                    self.sync(cx, false);
                }
            }
            Input::Keyword("Arc") => self.arc_mode = true,
            Input::Keyword("Line") => self.arc_mode = false,
            Input::Keyword("Undo") => {
                if self.verts.pop().is_some() {
                    if let Some(l) = self.verts.last_mut() {
                        l.bulge = 0.0;
                    }
                    self.sync(cx, false);
                    cx.doc.last_point = self.verts.last().map(|v| v.p);
                }
            }
            Input::Keyword("Close") => {
                let first = self.verts[0].p;
                let b = self.bulge_to(first);
                self.verts.last_mut().unwrap().bulge = b;
                self.sync(cx, true);
                return Step::Done;
            }
            Input::Enter => return Step::Done,
            _ => {}
        }
        self.prompt()
    }

    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        let Some(last) = self.verts.last() else { return vec![] };
        if last.p == cursor {
            return vec![];
        }
        vec![Shape::Polyline {
            vertices: vec![
                PolyVertex { p: last.p, bulge: self.bulge_to(cursor) },
                PolyVertex { p: cursor, bulge: 0.0 },
            ],
            closed: false,
            width: 0.0,
        }]
    }
}

// --------------------------------------------------------------- ELLIPSE

#[derive(Clone, Copy)]
enum EllState {
    Axis1,
    Axis2(Vec2),
    CenterPt,
    CenterAxis(Vec2),
    OtherAxis { c: Vec2, major: Vec2 },
    StartAngle { c: Vec2, major: Vec2, ratio: f64 },
    EndAngle { c: Vec2, major: Vec2, ratio: f64, t0: f64 },
}

pub struct EllipseCmd {
    state: EllState,
    arc: bool,
}

/// Ellipse parameter of the point in world direction `angle` from the center.
fn ell_param(major: Vec2, ratio: f64, angle: f64) -> f64 {
    let th = angle - major.angle();
    th.sin().atan2(ratio * th.cos())
}

/// Normalise so the stored major axis is the longer one (ratio ≤ 1).
fn ellipse_axes(major: Vec2, other: f64) -> (Vec2, f64) {
    let a = major.len();
    if other <= a {
        (major, other / a)
    } else {
        (major.perp() / a * other, a / other)
    }
}

impl Default for EllipseCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl EllipseCmd {
    pub fn new() -> EllipseCmd {
        EllipseCmd { state: EllState::Axis1, arc: false }
    }

    fn prompt(&self) -> Step {
        use EllState::*;
        Step::Next(match self.state {
            Axis1 if self.arc => Prompt::point("Specify axis endpoint of elliptical arc").keywords(&["Center"]),
            Axis1 => Prompt::point("Specify axis endpoint of ellipse").keywords(&["Arc", "Center"]),
            Axis2(p) => Prompt::point("Specify other endpoint of axis").base(p),
            CenterPt => Prompt::point("Specify center of ellipse"),
            CenterAxis(c) => Prompt::point("Specify endpoint of axis").base(c),
            OtherAxis { c, .. } => Prompt::distance("Specify distance to other axis", c),
            StartAngle { c, .. } => Prompt::angle("Specify start angle", c),
            EndAngle { c, .. } => Prompt::angle("Specify end angle", c),
        })
    }

    fn after_axes(&mut self, cx: &mut Ctx, c: Vec2, major: Vec2, d: f64) -> Step {
        if d <= 0.0 || major.len() == 0.0 {
            cx.message("Value must be positive and nonzero.");
            return self.prompt();
        }
        let (major, ratio) = ellipse_axes(major, d);
        if self.arc {
            self.state = EllState::StartAngle { c, major, ratio };
            return self.prompt();
        }
        cx.doc.add_shape(Shape::Ellipse { center: c, major, ratio, start: 0.0, end: TAU });
        Step::Done
    }
}

impl Command for EllipseCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use EllState::*;
        self.state = match (self.state, input) {
            (_, Input::Enter) => return Step::Done,
            (Axis1, Input::Keyword("Arc")) => {
                self.arc = true;
                Axis1
            }
            (Axis1, Input::Keyword("Center")) => CenterPt,
            (Axis1, Input::Point(p)) => Axis2(p),
            (Axis2(p1), Input::Point(p2)) if p1 != p2 => {
                let c = p1.mid(p2);
                OtherAxis { c, major: p2 - c }
            }
            (CenterPt, Input::Point(c)) => CenterAxis(c),
            (CenterAxis(c), Input::Point(p)) if p != c => OtherAxis { c, major: p - c },
            (OtherAxis { c, major }, Input::Distance(d)) => return self.after_axes(cx, c, major, d),
            (StartAngle { c, major, ratio }, Input::Angle(a)) => {
                EndAngle { c, major, ratio, t0: ell_param(major, ratio, a) }
            }
            (EndAngle { c, major, ratio, t0 }, Input::Angle(a)) => {
                let t1 = ell_param(major, ratio, a);
                cx.doc.add_shape(Shape::Ellipse {
                    center: c,
                    major,
                    ratio,
                    start: normalize_angle(t0),
                    end: normalize_angle(t1),
                });
                return Step::Done;
            }
            (st, _) => {
                cx.message("Invalid input.");
                st
            }
        };
        self.prompt()
    }

    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        use EllState::*;
        match self.state {
            Axis2(p) | CenterAxis(p) => vec![Shape::Line { a: p, b: cursor }],
            OtherAxis { c, major } => {
                let d = cursor.dist(c);
                if d <= 0.0 {
                    return vec![];
                }
                let (major, ratio) = ellipse_axes(major, d);
                vec![Shape::Line { a: c, b: cursor }, Shape::Ellipse { center: c, major, ratio, start: 0.0, end: TAU }]
            }
            StartAngle { c, major, ratio } => {
                vec![Shape::Line { a: c, b: cursor }, Shape::Ellipse { center: c, major, ratio, start: 0.0, end: TAU }]
            }
            EndAngle { c, major, ratio, t0 } if cursor != c => {
                let t1 = ell_param(major, ratio, (cursor - c).angle());
                vec![
                    Shape::Line { a: c, b: cursor },
                    Shape::Ellipse { center: c, major, ratio, start: normalize_angle(t0), end: normalize_angle(t1) },
                ]
            }
            _ => vec![],
        }
    }
}

// ---------------------------------------------------------------- SPLINE

pub struct SplineCmd {
    points: Vec<Vec2>,
    cv: bool,
    choosing_method: bool,
}

impl Default for SplineCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl SplineCmd {
    pub fn new() -> SplineCmd {
        SplineCmd { points: vec![], cv: false, choosing_method: false }
    }

    fn build(&self, pts: &[Vec2], closed: bool) -> Option<Shape> {
        let curve = match (self.cv, closed) {
            (false, false) => nurbs::interpolate(pts)?,
            (false, true) => nurbs::interpolate_closed(pts)?,
            (true, false) => nurbs::clamped(pts.to_vec(), 3)?,
            (true, true) => nurbs::periodic(pts, 3)?,
        };
        let fit = if self.cv { vec![] } else { pts.to_vec() };
        Some(Shape::Spline { curve, fit })
    }

    fn prompt(&self) -> Step {
        if self.choosing_method {
            return Step::Next(Prompt::point("Enter spline creation method").keywords(&["Fit", "CV"]));
        }
        let what = if self.cv { "control vertex" } else { "point" };
        Step::Next(match self.points.last() {
            None => Prompt::point(format!("Specify first {what}")).keywords(&["Method"]),
            Some(&l) if self.points.len() >= 3 => {
                Prompt::point(format!("Enter next {what}")).keywords(&["Close", "Undo"]).base(l)
            }
            Some(&l) => Prompt::point(format!("Enter next {what}")).keywords(&["Undo"]).base(l),
        })
    }

    fn finish(&self, cx: &mut Ctx, closed: bool) -> Step {
        if let Some(s) = self.build(&self.points, closed) {
            cx.doc.add_shape(s);
        } else if self.points.len() >= 2 {
            cx.message("Could not build a spline through those points.");
        }
        Step::Done
    }
}

impl Command for SplineCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.choosing_method {
            match input {
                Input::Keyword("Fit") => self.cv = false,
                Input::Keyword("CV") => self.cv = true,
                _ => {}
            }
            self.choosing_method = false;
            return self.prompt();
        }
        match input {
            Input::Keyword("Method") => self.choosing_method = true,
            Input::Point(p) => {
                if self.points.last() != Some(&p) {
                    self.points.push(p);
                }
            }
            Input::Keyword("Undo") => {
                self.points.pop();
                cx.doc.last_point = self.points.last().copied();
            }
            Input::Keyword("Close") => return self.finish(cx, true),
            Input::Enter => return self.finish(cx, false),
            _ => {}
        }
        self.prompt()
    }

    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        if self.points.is_empty() {
            return vec![];
        }
        let mut pts = self.points.clone();
        if pts.last() != Some(&cursor) {
            pts.push(cursor);
        }
        let mut out: Vec<Shape> = vec![];
        if self.cv {
            out.extend(pts.windows(2).map(|w| Shape::Line { a: w[0], b: w[1] }));
        }
        out.extend(self.build(&pts, false));
        out
    }
}

// ----------------------------------------------------------------- POINT

pub struct PointCmd;

impl Command for PointCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        Step::Next(Prompt::point("Specify a point"))
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Input::Point(p) = input {
            cx.doc.add_shape(Shape::Point { p });
        }
        Step::Done
    }
}

// ------------------------------------------------------------------ TEXT

#[derive(Clone, Copy)]
enum TextState {
    Start,
    Justify,
    Height(Vec2),
    Rotation { pos: Vec2, height: f64 },
    Content { pos: Vec2, height: f64, rotation: f64 },
}

pub struct TextCmd {
    state: TextState,
    halign: HAlign,
    valign: VAlign,
}

const JUSTIFY: &[(&str, HAlign, VAlign)] = &[
    ("Left", HAlign::Left, VAlign::Baseline),
    ("Center", HAlign::Center, VAlign::Baseline),
    ("Right", HAlign::Right, VAlign::Baseline),
    ("Middle", HAlign::Center, VAlign::Middle),
    ("TL", HAlign::Left, VAlign::Top),
    ("TC", HAlign::Center, VAlign::Top),
    ("TR", HAlign::Right, VAlign::Top),
    ("ML", HAlign::Left, VAlign::Middle),
    ("MC", HAlign::Center, VAlign::Middle),
    ("MR", HAlign::Right, VAlign::Middle),
    ("BL", HAlign::Left, VAlign::Bottom),
    ("BC", HAlign::Center, VAlign::Bottom),
    ("BR", HAlign::Right, VAlign::Bottom),
];

/// Replace the classic `%%` control codes: %%d → °, %%p → ±, %%c → ⌀, %%% → %.
/// (%%u/%%o underline/overline toggles are dropped; they need MTEXT-style formatting.)
pub fn decode_percent_codes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '%' && it.peek() == Some(&'%') {
            it.next();
            match it.next() {
                Some('d' | 'D') => out.push('°'),
                Some('p' | 'P') => out.push('±'),
                Some('c' | 'C') => out.push('⌀'),
                Some('%') => out.push('%'),
                Some('u' | 'U' | 'o' | 'O') => {}
                Some(other) => {
                    out.push_str("%%");
                    out.push(other);
                }
                None => out.push_str("%%"),
            }
        } else {
            out.push(c);
        }
    }
    out
}

impl Default for TextCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl TextCmd {
    pub fn new() -> TextCmd {
        TextCmd { state: TextState::Start, halign: HAlign::Left, valign: VAlign::Baseline }
    }

    fn prompt(&self, doc: &Document) -> Step {
        use TextState::*;
        Step::Next(match self.state {
            Start => {
                let what = if (self.halign, self.valign) == (HAlign::Left, VAlign::Baseline) {
                    "Specify start point of text"
                } else {
                    "Specify justification point of text"
                };
                Prompt::point(what).keywords(&["Justify"])
            }
            Justify => {
                Prompt::point("Enter a justification option").keywords(&JUSTIFY.iter().map(|j| j.0).collect::<Vec<_>>())
            }
            Height(p) => Prompt::distance("Specify height", p).default_value(fmt_len(doc.text_height)),
            Rotation { pos, .. } => Prompt::angle("Specify rotation angle of text", pos)
                .default_value(crate::commands::fmt_deg(doc.text_rotation)),
            Content { .. } => Prompt::text("Enter text (empty line to finish)"),
        })
    }
}

impl Command for TextCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use TextState::*;
        self.state = match (self.state, input) {
            (Start, Input::Keyword("Justify")) => Justify,
            // A style with a fixed height doesn't ask for one.
            (Start, Input::Point(p)) => match cx.doc.drawing().current_style().height {
                h if h > 0.0 => Rotation { pos: p, height: h },
                _ => Height(p),
            },
            (Justify, Input::Keyword(k)) => {
                let j = JUSTIFY.iter().find(|j| j.0 == k).unwrap();
                (self.halign, self.valign) = (j.1, j.2);
                Start
            }
            (Height(pos), Input::Distance(h)) if h > 0.0 => {
                cx.doc.text_height = h;
                Rotation { pos, height: h }
            }
            (Height(pos), Input::Enter) => Rotation { pos, height: cx.doc.text_height },
            (Rotation { pos, height }, Input::Angle(r)) => {
                cx.doc.text_rotation = r;
                Content { pos, height, rotation: r }
            }
            (Rotation { pos, height }, Input::Enter) => Content { pos, height, rotation: cx.doc.text_rotation },
            (Content { pos, height, rotation }, Input::Text(t)) => {
                cx.doc.add_shape(Shape::Text {
                    pos,
                    height,
                    rotation,
                    value: decode_percent_codes(&t),
                    style: cx.doc.drawing().current_style().name.clone(),
                    width_factor: cx.doc.drawing().current_style().width,
                    halign: self.halign,
                    valign: self.valign,
                });
                // Next line goes below, at 5/3 of the height (the usual line spacing).
                let down = -Vec2::from_polar(1.0, rotation).perp() * (height * 5.0 / 3.0);
                Content { pos: pos + down, height, rotation }
            }
            (Start | Justify | Content { .. }, Input::Enter) => return Step::Done,
            (st, _) => {
                cx.message("Invalid input.");
                st
            }
        };
        self.prompt(cx.doc)
    }

    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        match self.state {
            TextState::Height(p) | TextState::Rotation { pos: p, .. } => vec![Shape::Line { a: p, b: cursor }],
            _ => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::Processor;
    use crate::document::Document;
    use std::f64::consts::PI;

    fn run(cmds: &[&str]) -> Document {
        let mut doc = Document::default();
        let mut p = Processor::default();
        for c in cmds {
            p.submit_text(c, &mut doc, None);
        }
        assert!(!p.is_active(), "command still running: {:?}", p.prompt());
        doc
    }

    fn only(doc: &Document) -> Shape {
        let v: Vec<_> = doc.drawing().entities.values().collect();
        assert_eq!(v.len(), 1, "{v:?}");
        v[0].shape.clone()
    }

    fn arc_points(s: &Shape) -> (Vec2, Vec2, f64) {
        let pr = s.prims()[0];
        let (a, b) = pr.range();
        (pr.start_point(), pr.end_point(), b - a)
    }

    #[test]
    fn arc_methods() {
        let close = |a: Vec2, b: Vec2| a.dist(b) < 1e-9;
        // 3P clockwise s→m→e is stored CCW e→s.
        let s = only(&run(&["arc", "0,10", "10,0", "0,-10"]));
        let (a, b, sweep) = arc_points(&s);
        assert!(close(a, v2(0., -10.)) && close(b, v2(0., 10.)) && (sweep - PI).abs() < 1e-9);
        // Start, Center, End.
        let s = only(&run(&["a", "10,0", "c", "0,0", "0,10"]));
        assert!((arc_points(&s).2 - PI / 2.0).abs() < 1e-9);
        // Center, Start, Angle (negative = CW).
        let s = only(&run(&["a", "c", "0,0", "10,0", "a", "-90"]));
        let (a, b, _) = arc_points(&s);
        assert!(close(a, v2(0., -10.)) && close(b, v2(10., 0.)));
        // Start, End, Angle 180 → semicircle centered between them.
        let s = only(&run(&["a", "0,0", "e", "10,0", "a", "180"]));
        assert!(
            matches!(s, Shape::Arc { center, radius, .. } if close(center, v2(5., 0.)) && (radius - 5.0).abs() < 1e-9)
        );
        // Start, End, Radius: negative picks the major arc.
        let minor = only(&run(&["a", "0,0", "e", "10,0", "r", "10"]));
        let major = only(&run(&["a", "0,0", "e", "10,0", "r", "-10"]));
        assert!(arc_points(&minor).2 < PI && arc_points(&major).2 > PI);
    }

    #[test]
    fn pline_lines_arcs_close_undo() {
        let s = only(&run(&["pl", "0,0", "10,0", "a", "10,10", "l", "0,10", "5,5", "u", "c"]));
        let Shape::Polyline { vertices, closed, .. } = &s else { panic!() };
        assert!(*closed);
        assert_eq!(vertices.len(), 4);
        // The arc from (10,0) to (10,10) leaves tangent to +X: a semicircle bulging right.
        assert!((vertices[1].bulge - 1.0).abs() < 1e-9);
        assert!((s.bbox().max.x - 15.0).abs() < 1e-9);
        // Line after an arc continues; closing segment is straight.
        assert_eq!(vertices[3].bulge, 0.0);
        // A single point makes nothing; Undo back to nothing erases the entity.
        assert!(run(&["pl", "0,0", ""]).drawing().entities.is_empty());
        assert!(run(&["pl", "0,0", "5,5", "u", ""]).drawing().entities.is_empty());
    }

    #[test]
    fn ellipse_variants() {
        let s = only(&run(&["el", "0,0", "20,0", "5"]));
        let Shape::Ellipse { center, major, ratio, .. } = s else { panic!() };
        assert_eq!(center, v2(10., 0.));
        assert_eq!(major, v2(10., 0.));
        assert_eq!(ratio, 0.5);
        // Other axis longer than the first → axes swap so ratio ≤ 1.
        let s = only(&run(&["el", "c", "0,0", "5,0", "10"]));
        let Shape::Ellipse { major, ratio, .. } = s else { panic!() };
        assert!((major.len() - 10.0).abs() < 1e-12 && (ratio - 0.5).abs() < 1e-12);
        // Elliptical arc: upper half.
        let s = only(&run(&["el", "a", "-10,0", "10,0", "5", "0", "180"]));
        let b = s.bbox();
        assert!(b.min.y > -1e-9 && (b.max.y - 5.0).abs() < 1e-9, "{b:?}");
    }

    #[test]
    fn spline_fit_cv_closed() {
        let s = only(&run(&["spl", "0,0", "10,10", "20,0", "30,10", ""]));
        let Shape::Spline { curve, fit } = &s else { panic!() };
        assert_eq!(fit.len(), 4);
        assert!(curve.point(curve.domain().1).dist(v2(30., 10.)) < 1e-9);
        let s = only(&run(&["spl", "m", "cv", "0,0", "10,10", "20,0", "c"]));
        let Shape::Spline { curve, fit } = &s else { panic!() };
        assert!(fit.is_empty());
        let (a, b) = curve.domain();
        assert!(curve.point(a).dist(curve.point(b)) < 1e-9);
    }

    #[test]
    fn text_lines_and_justify() {
        let doc = run(&["text", "j", "mc", "0,0", "5", "90", "Hello %%d world", "Line two", ""]);
        let texts: Vec<_> = doc.drawing().entities.values().map(|e| e.shape.clone()).collect();
        assert_eq!(texts.len(), 2);
        let Shape::Text { value, pos, valign, halign, rotation, .. } = &texts[0] else { panic!() };
        assert_eq!(value, "Hello ° world");
        assert_eq!((*halign, *valign), (HAlign::Center, VAlign::Middle));
        assert!((rotation - PI / 2.0).abs() < 1e-12);
        assert_eq!(*pos, v2(0., 0.));
        let Shape::Text { pos, .. } = &texts[1] else { panic!() };
        assert!(pos.dist(v2(5.0 * 5.0 / 3.0, 0.)) < 1e-9, "next line is 'below' in rotated space: {pos:?}");
        // Defaults: Enter accepts height and rotation.
        let doc = run(&["dt", "1,1", "", "", "abc", ""]);
        let Shape::Text { height, .. } = only(&doc) else { panic!() };
        assert_eq!(height, 2.5);
    }

    #[test]
    fn mtext_box_and_edit() {
        let doc = run(&["mt", "0,0", "j", "br", "40,-10", "First paragraph", "Second", ""]);
        let Shape::MText { pos, width, attach, contents, .. } = only(&doc) else { panic!() };
        assert_eq!((pos, width, attach), (v2(40., -10.), 40.0, 9));
        assert_eq!(contents, "First paragraph\\PSecond");
        let mut doc = doc;
        let mut p = Processor::default();
        let h = *doc.drawing().entities.keys().next().unwrap();
        p.run_with("TEXTEDIT", Box::new(TextEditCmd::new(Some(h))), &mut doc);
        p.submit_text("Replaced", &mut doc, None);
        assert!(!p.is_active());
        let Shape::MText { contents, .. } = only(&doc) else { panic!() };
        assert_eq!(contents, "Replaced");
    }

    #[test]
    fn point_and_snap_override() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        p.submit_text("po", &mut doc, None);
        p.submit_text("mid", &mut doc, None);
        assert_eq!(p.snap_override(), Some(crate::model::SnapKind::Midpoint));
        p.submit_point(v2(5., 0.), &mut doc);
        assert_eq!(p.snap_override(), None);
        assert!(doc.drawing().entities.values().any(|e| e.shape == Shape::Point { p: v2(5., 0.) }));
    }
}

// ----------------------------------------------------------------- MTEXT

#[derive(Clone, Copy)]
enum MtState {
    Corner1,
    Corner2(Vec2),
    Height(Vec2),
    Justify(Vec2),
    Rotation(Vec2),
    Content { pos: Vec2, width: f64 },
}

pub struct MTextCmd {
    state: MtState,
    attach: u8,
    rotation: f64,
    paragraphs: Vec<String>,
}

const MT_JUSTIFY: [&str; 9] = ["TL", "TC", "TR", "ML", "MC", "MR", "BL", "BC", "BR"];

impl Default for MTextCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl MTextCmd {
    pub fn new() -> MTextCmd {
        MTextCmd { state: MtState::Corner1, attach: 1, rotation: 0.0, paragraphs: vec![] }
    }

    /// Width and attachment point of the box spanned by two corners in the text's frame.
    fn frame(&self, a: Vec2, b: Vec2) -> (Vec2, f64) {
        let dir = Vec2::from_polar(1.0, self.rotation);
        let up = dir.perp();
        let d = b - a;
        let (x0, x1) = (0f64.min(d.dot(dir)), 0f64.max(d.dot(dir)));
        let (y0, y1) = (0f64.min(d.dot(up)), 0f64.max(d.dot(up)));
        let (row, col) = crate::mtext::attach_parts(self.attach);
        let x = [x0, (x0 + x1) / 2.0, x1][col];
        let y = [y1, (y0 + y1) / 2.0, y0][row];
        (a + dir * x + up * y, x1 - x0)
    }

    fn prompt(&self, doc: &Document) -> Step {
        use MtState::*;
        Step::Next(match self.state {
            Corner1 => Prompt::point("Specify first corner"),
            Corner2(p) => Prompt::point("Specify opposite corner").keywords(&["Height", "Justify", "Rotation"]).base(p),
            Height(p) => Prompt::distance("Specify height", p).default_value(fmt_len(doc.text_height)),
            Justify(_) => Prompt::point("Enter justification").keywords(&MT_JUSTIFY),
            Rotation(p) => Prompt::angle("Specify rotation angle", p).default_value("0"),
            Content { .. } => Prompt::text("Enter text (empty line to finish)"),
        })
    }
}

impl Command for MTextCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        cx.message(format!("Current text height: {}", fmt_len(cx.doc.text_height)));
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use MtState::*;
        self.state = match (self.state, input) {
            (Corner1, Input::Point(p)) => Corner2(p),
            (Corner2(p), Input::Keyword("Height")) => Height(p),
            (Corner2(p), Input::Keyword("Justify")) => Justify(p),
            (Corner2(p), Input::Keyword("Rotation")) => Rotation(p),
            (Height(p), Input::Distance(h)) if h > 0.0 => {
                cx.doc.text_height = h;
                Corner2(p)
            }
            (Justify(p), Input::Keyword(k)) => {
                self.attach = MT_JUSTIFY.iter().position(|j| *j == k).unwrap() as u8 + 1;
                Corner2(p)
            }
            (Rotation(p), Input::Angle(a)) => {
                self.rotation = a;
                Corner2(p)
            }
            (Height(p) | Rotation(p) | Justify(p), Input::Enter) => Corner2(p),
            (Corner2(a), Input::Point(b)) => {
                let (pos, width) = self.frame(a, b);
                Content { pos, width }
            }
            (Content { pos, width }, Input::Text(t)) => {
                self.paragraphs.push(t);
                Content { pos, width }
            }
            (Content { pos, width }, Input::Enter) => {
                if !self.paragraphs.is_empty() {
                    cx.doc.add_shape(Shape::MText {
                        pos,
                        height: cx.doc.text_height,
                        width,
                        rotation: self.rotation,
                        attach: self.attach,
                        contents: self.paragraphs.join("\\P"),
                        style: cx.doc.drawing().current_style().name.clone(),
                        line_spacing: 1.0,
                    });
                }
                return Step::Done;
            }
            (Corner1, Input::Enter) => return Step::Done,
            (st, _) => {
                cx.message("Invalid input.");
                st
            }
        };
        self.prompt(cx.doc)
    }

    fn preview(&self, cursor: Vec2, _: &Document) -> Vec<Shape> {
        let MtState::Corner2(a) = self.state else { return vec![] };
        let dir = Vec2::from_polar(1.0, self.rotation);
        let up = dir.perp();
        let d = cursor - a;
        let (w, h) = (dir * d.dot(dir), up * d.dot(up));
        let c = [a, a + w, a + w + h, a + h];
        (0..4).map(|i| Shape::Line { a: c[i], b: c[(i + 1) % 4] }).collect()
    }
}

// -------------------------------------------------------------- TEXTEDIT

/// Edit the contents of TEXT and MTEXT (and, later, block attributes).
pub struct TextEditCmd {
    target: Option<Handle>,
    preset: bool,
    /// For block references: which attribute is being edited.
    attr: usize,
}

impl TextEditCmd {
    /// `target`: edit this object directly (e.g. from a double-click), then finish.
    pub fn new(target: Option<Handle>) -> TextEditCmd {
        TextEditCmd { target, preset: target.is_some(), attr: 0 }
    }

    fn prompt(&self, doc: &Document) -> Step {
        let Some(h) = self.target else { return Step::Next(Prompt::entity("Select text to edit or <exit>")) };
        if let Some(Shape::Insert { attribs, .. }) = doc.drawing().entities.get(&h).map(|e| &e.shape) {
            if let Some(a) = attribs.get(self.attr) {
                return Step::Next(
                    Prompt::text(format!("Enter value for {}", a.tag)).default_value(a.value().to_string()),
                );
            }
        }
        let current = match doc.drawing().entities.get(&h).map(|e| &e.shape) {
            Some(Shape::Text { value, .. }) => value.clone(),
            Some(Shape::MText { contents, .. }) => contents.clone(),
            _ => String::new(),
        };
        let msg = match doc.drawing().entities.get(&h).map(|e| &e.shape) {
            Some(Shape::MText { .. }) => "Enter new text (\\P starts a paragraph)",
            _ => "Enter new text",
        };
        Step::Next(Prompt::text(msg).default_value(current))
    }
}

impl Command for TextEditCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.target, input) {
            (None, Input::Entity { handle, .. }) => match &cx.doc.drawing().entities[&handle].shape {
                Shape::Text { .. } | Shape::MText { .. } => self.target = Some(handle),
                Shape::Insert { attribs, .. } if !attribs.is_empty() => {
                    self.target = Some(handle);
                    self.attr = 0;
                }
                _ => cx.message("Not a text object or a block with attributes."),
            },
            (None, Input::Enter) => return Step::Done,
            (Some(h), input) => {
                let attr_count = match cx.doc.drawing().entities.get(&h).map(|e| &e.shape) {
                    Some(Shape::Insert { attribs, .. }) => attribs.len(),
                    _ => 0,
                };
                if attr_count > 0 {
                    if let (Input::Text(t), Some(mut e)) = (input, cx.doc.drawing().entities.get(&h).cloned()) {
                        if let Shape::Insert { attribs, .. } = &mut e.shape {
                            if let Shape::Text { value, .. } = &mut attribs[self.attr].text {
                                *value = decode_percent_codes(&t);
                            }
                        }
                        cx.doc.replace_entity(h, e);
                    }
                    self.attr += 1;
                    if self.attr < attr_count {
                        return self.prompt(cx.doc);
                    }
                    if self.preset {
                        return Step::Done;
                    }
                    self.target = None;
                    return self.prompt(cx.doc);
                }
                if let Input::Text(t) = input {
                    if let Some(mut e) = cx.doc.drawing().entities.get(&h).cloned() {
                        match &mut e.shape {
                            Shape::Text { value, .. } => *value = decode_percent_codes(&t),
                            Shape::MText { contents, .. } => *contents = t,
                            _ => {}
                        }
                        cx.doc.replace_entity(h, e);
                    }
                }
                if self.preset {
                    return Step::Done;
                }
                self.target = None;
            }
            _ => {}
        }
        self.prompt(cx.doc)
    }
}

/// STYLE (command-line form): create or change a text style and make it current.
/// `?` lists the styles; the font may be a TrueType file (`arial.ttf`) or a stroke font
/// (`simplex.shx`, `romand.shx`, `txt` …).
pub struct StyleCmd {
    state: StyleState,
    style: crate::font::TextStyle,
}

#[derive(Clone, Copy, PartialEq)]
enum StyleState {
    Name,
    Font,
    Height,
    Width,
    Oblique,
}

impl StyleCmd {
    pub fn new() -> StyleCmd {
        StyleCmd { state: StyleState::Name, style: crate::font::TextStyle::default() }
    }

    fn prompt(&self, doc: &Document) -> Step {
        let s = &self.style;
        Step::Next(match self.state {
            StyleState::Name => Prompt::text("Enter name of text style or [?]")
                .default_value(doc.drawing().current_style().name.clone()),
            StyleState::Font => Prompt::text("Specify font file name (TrueType or SHX, e.g. arial.ttf, simplex.shx)")
                .default_value(s.font.clone()),
            StyleState::Height => {
                Prompt::new_distance_free("Specify height of text (0 = ask each time)").default_value(fmt_len(s.height))
            }
            StyleState::Width => Prompt::new_distance_free("Specify width factor").default_value(fmt_len(s.width)),
            StyleState::Oblique => Prompt::new_distance_free("Specify obliquing angle (degrees)")
                .default_value(crate::commands::fmt_deg(s.oblique)),
        })
    }

    fn finish(&mut self, cx: &mut Ctx) -> Step {
        let st = self.style.clone();
        let font = crate::font::resolve_font(&st.font);
        cx.doc.set_text_style(st.clone());
        cx.doc.set_current_text_style(&st.name);
        cx.message(format!("{} is now the current text style ({}).", st.name, font.label));
        Step::Done
    }
}

impl Default for StyleCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for StyleCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use StyleState::*;
        match (self.state, input) {
            (Name, Input::Text(t)) if t.trim() == "?" => {
                let list: Vec<String> =
                    cx.doc.drawing().text_styles.values().map(|s| format!("{} ({})", s.name, s.font)).collect();
                cx.message(format!("Text styles: {}", list.join(", ")));
            }
            (Name, input @ (Input::Text(_) | Input::Enter)) => {
                let name = match input {
                    Input::Text(t) if !t.trim().is_empty() => t.trim().to_string(),
                    _ => cx.doc.drawing().current_style().name.clone(),
                };
                self.style = match cx.doc.drawing().text_styles.get(&name.to_ascii_uppercase()) {
                    Some(s) => s.clone(),
                    None => {
                        cx.message(format!("New style {name}."));
                        crate::font::TextStyle { name, ..cx.doc.drawing().current_style().clone() }
                    }
                };
                self.state = Font;
            }
            (Font, Input::Text(t)) if !t.trim().is_empty() => {
                self.style.font = t.trim().trim_matches('"').to_string();
                self.state = Height;
            }
            (Font, _) => self.state = Height,
            (Height, Input::Distance(h)) if h >= 0.0 => {
                self.style.height = h;
                self.state = Width;
            }
            (Height, Input::Enter) => self.state = Width,
            (Width, Input::Distance(w)) if w > 0.0 => {
                self.style.width = w;
                self.state = Oblique;
            }
            (Width, Input::Enter) => self.state = Oblique,
            (Oblique, Input::Distance(a)) if a.abs() <= 85.0 => {
                self.style.oblique = a.to_radians();
                return self.finish(cx);
            }
            (Oblique, Input::Enter) => return self.finish(cx),
            _ => cx.message("Invalid value."),
        }
        self.prompt(cx.doc)
    }

    fn transactional(&self) -> bool {
        false // the style change makes its own (refresh-only) transaction
    }
}

#[cfg(test)]
mod style_tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::model::Shape;

    #[test]
    fn style_command_creates_style_and_text_uses_it() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        for t in ["style", "Notes", "romans.shx", "0", "0.8", "15"] {
            p.submit_text(t, &mut doc, None);
        }
        let st = doc.drawing().current_style().clone();
        assert_eq!((st.name.as_str(), st.font.as_str(), st.width), ("Notes", "romans.shx", 0.8));
        assert!((st.oblique - 15f64.to_radians()).abs() < 1e-12);
        assert!(p.log.iter().any(|l| l.contains("Roman Simplex")), "{:?}", p.log);
        for t in ["text", "0,0", "2", "0", "HELLO", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let t = doc.drawing().entities.values().last().unwrap();
        let Shape::Text { style, width_factor, .. } = &t.shape else { panic!() };
        assert_eq!((style.as_str(), *width_factor), ("Notes", 0.8));
        let g = t.shape.text_geometry().unwrap();
        assert!(!g.strokes.is_empty() && g.tri_indices.is_empty(), "stroke font: lines, no fill");
        // Changing the style's width factor default doesn't touch existing text; changing
        // the font refreshes its box.
        let before = t.shape.bbox();
        for t in ["style", "Notes", "romant.shx", "", "", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let after = doc.drawing().entities.values().last().unwrap().shape.bbox();
        let h = *doc.drawing().entities.keys().last().unwrap();
        assert_eq!(doc.index().box_of(h), Some(after));
        assert!(after != before, "triplex is wider than simplex");
    }
}

// ------------------------------------------------------------------- TABLE

/// TABLE: a title (optional), column widths, a row height, then rows of cells separated by
/// `|` (the first row is the header), and finally the top-left corner. The table is made
/// of lines and centered MTEXT cells (edit a cell by double-clicking its text), kept
/// together as a group named TableN.
pub struct TableCmd {
    state: TableState,
    title: String,
    widths: Vec<f64>,
    row_h: f64,
    rows: Vec<Vec<String>>,
}

#[derive(Clone, Copy, PartialEq)]
enum TableState {
    Title,
    Widths,
    RowHeight,
    Rows,
    Place,
}

impl TableCmd {
    pub fn new() -> TableCmd {
        TableCmd { state: TableState::Title, title: String::new(), widths: vec![], row_h: 0.0, rows: vec![] }
    }

    fn prompt(&self, doc: &Document) -> Step {
        Step::Next(match self.state {
            TableState::Title => Prompt::text("Enter table title <none>"),
            TableState::Widths => Prompt::text("Enter column widths, comma-separated").default_value("30,30,30"),
            TableState::RowHeight => {
                Prompt::new_distance_free("Enter row height").default_value(fmt_len(doc.text_height * 3.0))
            }
            TableState::Rows => Prompt::text(if self.rows.is_empty() {
                "Enter header row: cells separated by | (empty line to finish)".to_string()
            } else {
                format!("Enter row {} (empty line to finish)", self.rows.len())
            }),
            TableState::Place => Prompt::point("Specify top-left corner of the table"),
        })
    }

    /// The table's lines and cell texts with its top-left corner at `at`.
    fn shapes(&self, doc: &Document, at: Vec2) -> Vec<Shape> {
        let ncol = self.widths.len().max(1);
        let total: f64 = self.widths.iter().sum();
        let h = self.row_h;
        let th = doc.text_height;
        let style = doc.drawing().current_style().name.clone();
        let has_title = !self.title.is_empty();
        let nrows = self.rows.len() + has_title as usize;
        let mut out = vec![];
        let x_at = |c: usize| at.x + self.widths[..c].iter().sum::<f64>();
        // Horizontal lines (top to bottom).
        for r in 0..=nrows {
            let y = at.y - r as f64 * h;
            out.push(Shape::Line { a: v2(at.x, y), b: v2(at.x + total, y) });
        }
        // Verticals: the outer ones full height; inner ones below the title row.
        let top_inner = at.y - if has_title { h } else { 0.0 };
        let bottom = at.y - nrows as f64 * h;
        for c in 0..=ncol {
            let y0 = if c == 0 || c == ncol { at.y } else { top_inner };
            out.push(Shape::Line { a: v2(x_at(c), y0), b: v2(x_at(c), bottom) });
        }
        let cell = |pos: Vec2, height: f64, text: &str| Shape::MText {
            pos,
            height,
            width: 0.0,
            rotation: 0.0,
            attach: 5, // middle center
            contents: text.to_string(),
            style: style.clone(),
            line_spacing: 1.0,
        };
        if has_title {
            out.push(cell(v2(at.x + total / 2.0, at.y - h / 2.0), th * 1.4, &self.title));
        }
        for (r, row) in self.rows.iter().enumerate() {
            let y = top_inner - (r as f64 + 0.5) * h;
            for (c, text) in row.iter().enumerate().take(ncol) {
                if !text.trim().is_empty() {
                    let x = x_at(c) + self.widths[c] / 2.0;
                    out.push(cell(v2(x, y), th, text.trim()));
                }
            }
        }
        out
    }
}

impl Default for TableCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for TableCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use TableState::*;
        match (self.state, input) {
            (Title, Input::Text(t)) => {
                self.title = decode_percent_codes(t.trim());
                self.state = Widths;
            }
            (Title, _) => self.state = Widths,
            (Widths, input) => {
                let text = match input {
                    Input::Text(t) => t,
                    _ => "30,30,30".into(),
                };
                let w: Option<Vec<f64>> =
                    text.split(',').map(|v| v.trim().parse::<f64>().ok().filter(|x| *x > 0.0)).collect();
                match w.filter(|w| !w.is_empty()) {
                    Some(w) => {
                        self.widths = w;
                        self.state = RowHeight;
                    }
                    None => cx.message("Enter positive widths like 30,40,20."),
                }
            }
            (RowHeight, Input::Distance(h)) if h > 0.0 => {
                self.row_h = h;
                self.state = Rows;
            }
            (RowHeight, Input::Enter) => {
                self.row_h = cx.doc.text_height * 3.0;
                self.state = Rows;
            }
            (Rows, Input::Text(t)) if !t.trim().is_empty() => {
                self.rows.push(t.split('|').map(decode_percent_codes).collect());
            }
            (Rows, _) => {
                if self.rows.is_empty() && self.title.is_empty() {
                    cx.message("The table needs a title or at least one row.");
                    return Step::Done;
                }
                self.state = Place;
            }
            (Place, Input::Point(p)) => {
                let handles: Vec<Handle> = self.shapes(cx.doc, p).into_iter().map(|s| cx.doc.add_shape(s)).collect();
                let name =
                    (1..).map(|i| format!("Table{i}")).find(|n| !cx.doc.drawing().groups.contains_key(n)).unwrap();
                cx.doc.set_group(&name, Some(handles));
                cx.message(format!(
                    "{name} created ({} rows × {} columns); it is grouped.",
                    self.rows.len(),
                    self.widths.len()
                ));
                return Step::Done;
            }
            (_, Input::Enter) => return Step::Done,
            _ => cx.message("Invalid input."),
        }
        self.prompt(cx.doc)
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        if self.state == TableState::Place {
            self.shapes(doc, cursor)
        } else {
            vec![]
        }
    }
}

#[cfg(test)]
mod table_tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::model::Shape;

    #[test]
    fn table_from_rows() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        for t in ["table", "PARTS", "10,30", "6", "No|Description", "1|Bolt M8", "2|Washer", "", "0,0"] {
            p.submit_text(t, &mut doc, None);
        }
        let d = doc.drawing();
        let lines = d.entities.values().filter(|e| matches!(e.shape, Shape::Line { .. })).count();
        let texts: Vec<String> = d
            .entities
            .values()
            .filter_map(|e| match &e.shape {
                Shape::MText { contents, .. } => Some(contents.clone()),
                _ => None,
            })
            .collect();
        // 4 rows (title + 3) → 5 horizontals; 2 columns → 3 verticals.
        assert_eq!(lines, 8);
        assert_eq!(texts, vec!["PARTS", "No", "Description", "1", "Bolt M8", "2", "Washer"]);
        assert_eq!(d.groups["Table1"].len(), 15, "everything grouped");
        let ext = d.extents().unwrap();
        assert!((ext.size().x - 40.0).abs() < 1e-9 && (ext.size().y - 24.0).abs() < 1e-9, "{ext:?}");
    }
}
