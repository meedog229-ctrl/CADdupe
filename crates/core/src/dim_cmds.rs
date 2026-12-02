//! Dimension commands and dimension-style variables.

use crate::command::{Command, Ctx, Input, Prompt, Step};
use crate::commands::fmt_len;
use crate::dim::{DimKind, DimStyle};
use crate::document::Document;
use crate::geom::{line_line, v2, LineLine, Vec2};
use crate::model::{Handle, Shape};
use std::f64::consts::FRAC_PI_2;

fn dim_shape(doc: &Document, kind: DimKind, text: Option<String>) -> Shape {
    let mut s =
        Shape::Dimension { kind, text, text_pos: None, style: doc.drawing().current_dimstyle.clone(), cache: vec![] };
    doc.drawing().resolve(&mut s);
    s
}

/// Horizontal or vertical, from where the dimension line is placed relative to the points.
fn auto_angle(a: Vec2, b: Vec2, p: Vec2) -> f64 {
    let in_x = p.x >= a.x.min(b.x) && p.x <= a.x.max(b.x);
    let in_y = p.y >= a.y.min(b.y) && p.y <= a.y.max(b.y);
    match (in_x, in_y) {
        (true, false) => 0.0,
        (false, true) => FRAC_PI_2,
        _ if (b.x - a.x).abs() >= (b.y - a.y).abs() => 0.0,
        _ => FRAC_PI_2,
    }
}

/// End points of a picked object, for "select object" dimensioning.
fn object_ends(s: &Shape) -> Option<(Vec2, Vec2)> {
    match s {
        Shape::Line { a, b } => Some((*a, *b)),
        Shape::Arc { .. } => {
            let p = s.prims()[0];
            Some((p.start_point(), p.end_point()))
        }
        Shape::Circle { center, radius } => {
            Some((*center - Vec2 { x: *radius, y: 0.0 }, *center + Vec2 { x: *radius, y: 0.0 }))
        }
        _ => None,
    }
}

// ------------------------------------------------------ DIMLINEAR/ALIGNED

#[derive(Clone, Copy)]
enum LinState {
    First,
    Object,
    Second(Vec2),
    Location(Vec2, Vec2),
    Text(Vec2, Vec2),
    Angle(Vec2, Vec2),
}

#[derive(Clone, Copy, PartialEq)]
enum Orient {
    Auto,
    Fixed(f64),
}

pub struct DimLinearCmd {
    aligned: bool,
    state: LinState,
    orient: Orient,
    text: Option<String>,
}

impl DimLinearCmd {
    pub fn new(aligned: bool) -> DimLinearCmd {
        DimLinearCmd { aligned, state: LinState::First, orient: Orient::Auto, text: None }
    }

    fn kind(&self, a: Vec2, b: Vec2, p: Vec2) -> DimKind {
        if self.aligned {
            DimKind::Aligned { a, b, line: p }
        } else {
            let angle = match self.orient {
                Orient::Auto => auto_angle(a, b, p),
                Orient::Fixed(x) => x,
            };
            DimKind::Linear { a, b, line: p, angle }
        }
    }

    fn prompt(&self) -> Step {
        use LinState::*;
        Step::Next(match self.state {
            First => Prompt::point("Specify first extension line origin or <select object>"),
            Object => Prompt::entity("Select object to dimension"),
            Second(a) => Prompt::point("Specify second extension line origin").base(a),
            Location(..) if self.aligned => Prompt::point("Specify dimension line location").keywords(&["Text"]),
            Location(..) => {
                Prompt::point("Specify dimension line location").keywords(&["Text", "Angle", "Horizontal", "Vertical"])
            }
            Text(..) => Prompt::text("Enter dimension text (<> = measured value)"),
            Angle(a, _) => Prompt::angle("Specify angle of dimension line", a),
        })
    }
}

impl Command for DimLinearCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use LinState::*;
        self.state = match (self.state, input) {
            (First, Input::Point(a)) => Second(a),
            (First, Input::Enter) => Object,
            (Object, Input::Entity { handle, .. }) => match object_ends(&cx.doc.drawing().entities[&handle].shape) {
                Some((a, b)) => Location(a, b),
                None => {
                    cx.message("Select a line, arc or circle.");
                    Object
                }
            },
            (Second(a), Input::Point(b)) if a != b => Location(a, b),
            (Location(a, b), Input::Point(p)) => {
                let s = dim_shape(cx.doc, self.kind(a, b, p), self.text.clone());
                cx.doc.add_shape(s);
                return Step::Done;
            }
            (Location(a, b), Input::Keyword("Text")) => Text(a, b),
            (Location(a, b), Input::Keyword("Angle")) => Angle(a, b),
            (Location(a, b), Input::Keyword("Horizontal")) => {
                self.orient = Orient::Fixed(0.0);
                Location(a, b)
            }
            (Location(a, b), Input::Keyword("Vertical")) => {
                self.orient = Orient::Fixed(FRAC_PI_2);
                Location(a, b)
            }
            (Text(a, b), input) => {
                if let Input::Text(t) = input {
                    self.text = Some(t);
                }
                Location(a, b)
            }
            (Angle(a, b), Input::Angle(x)) => {
                self.orient = Orient::Fixed(x);
                Location(a, b)
            }
            (_, Input::Enter) => return Step::Done,
            (st, _) => {
                cx.message("Invalid input.");
                st
            }
        };
        self.prompt()
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        match self.state {
            LinState::Second(a) => vec![Shape::Line { a, b: cursor }],
            LinState::Location(a, b) => {
                let k = self.kind(a, b, cursor);
                if k.measure() > 0.0 {
                    vec![dim_shape(doc, k, self.text.clone())]
                } else {
                    vec![]
                }
            }
            _ => vec![],
        }
    }
}

// ------------------------------------------------------------- DIMANGULAR

#[derive(Clone, Copy)]
enum AngState {
    Pick,
    SecondLine(Handle, Vec2),
    CircleSecond(Vec2, Vec2),
    Vertex,
    VA(Vec2),
    VB(Vec2, Vec2),
    Location(Vec2, Vec2, Vec2),
}

pub struct DimAngularCmd {
    state: AngState,
}

impl Default for DimAngularCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl DimAngularCmd {
    pub fn new() -> DimAngularCmd {
        DimAngularCmd { state: AngState::Pick }
    }

    fn prompt(&self) -> Step {
        use AngState::*;
        Step::Next(match self.state {
            Pick => Prompt::entity("Select arc, circle, line, or <specify vertex>"),
            SecondLine(..) => Prompt::entity("Select second line"),
            CircleSecond(c, _) => Prompt::point("Specify second angle endpoint").base(c),
            Vertex => Prompt::point("Specify angle vertex"),
            VA(c) => Prompt::point("Specify first angle endpoint").base(c),
            VB(c, _) => Prompt::point("Specify second angle endpoint").base(c),
            Location(c, ..) => Prompt::point("Specify dimension arc line location").base(c),
        })
    }
}

impl Command for DimAngularCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use AngState::*;
        self.state = match (self.state, input) {
            (Pick, Input::Entity { handle, at }) => match &cx.doc.drawing().entities[&handle].shape {
                Shape::Line { .. } => SecondLine(handle, at),
                s @ Shape::Arc { center, .. } => {
                    let p = s.prims()[0];
                    Location(*center, p.start_point(), p.end_point())
                }
                Shape::Circle { center, radius } => {
                    let a = *center + (at - *center).normalized().unwrap_or(Vec2 { x: 1.0, y: 0.0 }) * *radius;
                    CircleSecond(*center, a)
                }
                _ => {
                    cx.message("Select an arc, circle or line.");
                    Pick
                }
            },
            (Pick, Input::Enter) => Vertex,
            (SecondLine(h1, at1), Input::Entity { handle, at }) => {
                let shapes = (&cx.doc.drawing().entities[&h1].shape, &cx.doc.drawing().entities[&handle].shape);
                let (Shape::Line { a: p1, b: p2 }, Shape::Line { a: q1, b: q2 }) = shapes else {
                    cx.message("Select a line.");
                    return self.prompt();
                };
                let LineLine::Point { t, .. } = line_line(*p1, *p2, *q1, *q2) else {
                    cx.message("Lines are parallel.");
                    return self.prompt();
                };
                let x = p1.lerp(*p2, t);
                // The rays go from the vertex towards the picked points.
                let proj = |a: Vec2, b: Vec2, q: Vec2| a.lerp(b, crate::geom::segment_closest_param(a, b, q));
                Location(x, proj(*p1, *p2, at1), proj(*q1, *q2, at))
            }
            (CircleSecond(c, a), Input::Point(b)) => Location(c, a, b),
            (Vertex, Input::Point(c)) => VA(c),
            (VA(c), Input::Point(a)) => VB(c, a),
            (VB(c, a), Input::Point(b)) => Location(c, a, b),
            (Location(center, a, b), Input::Point(arc)) => {
                let s = dim_shape(cx.doc, DimKind::Angular { center, a, b, arc }, None);
                cx.doc.add_shape(s);
                return Step::Done;
            }
            (_, Input::Enter) => return Step::Done,
            (st, _) => {
                cx.message("Invalid input.");
                st
            }
        };
        self.prompt()
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        match self.state {
            AngState::Location(center, a, b) if cursor != center => {
                vec![dim_shape(doc, DimKind::Angular { center, a, b, arc: cursor }, None)]
            }
            AngState::VA(c) | AngState::VB(c, _) | AngState::CircleSecond(c, _) => {
                vec![Shape::Line { a: c, b: cursor }]
            }
            _ => vec![],
        }
    }
}

// --------------------------------------------------- DIMRADIUS/DIAMETER

pub struct DimRadialCmd {
    diameter: bool,
    target: Option<(Vec2, f64)>,
}

impl DimRadialCmd {
    pub fn new(diameter: bool) -> DimRadialCmd {
        DimRadialCmd { diameter, target: None }
    }

    /// Placed outside the circle, the text goes where the user clicked (with a leader).
    fn shape(&self, doc: &Document, kind: DimKind, at: Vec2) -> Shape {
        let mut s = dim_shape(doc, kind, None);
        if let (Some((c, r)), Shape::Dimension { text_pos, .. }) = (self.target, &mut s) {
            if at.dist(c) > r * 1.05 {
                *text_pos = Some(at);
                doc.drawing().resolve(&mut s);
            }
        }
        s
    }

    fn kind(&self, cursor: Vec2) -> Option<DimKind> {
        let (c, r) = self.target?;
        let point = c + (cursor - c).normalized()? * r;
        Some(if self.diameter { DimKind::Diameter { center: c, point } } else { DimKind::Radius { center: c, point } })
    }
}

impl Command for DimRadialCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        Step::Next(Prompt::entity("Select arc or circle"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.target, input) {
            (None, Input::Entity { handle, .. }) => match cx.doc.drawing().entities[&handle].shape {
                Shape::Circle { center, radius } | Shape::Arc { center, radius, .. } => {
                    self.target = Some((center, radius))
                }
                _ => cx.message("Select an arc or circle."),
            },
            (Some(_), Input::Point(p)) => {
                if let Some(k) = self.kind(p) {
                    let s = self.shape(cx.doc, k, p);
                    cx.doc.add_shape(s);
                }
                return Step::Done;
            }
            (_, Input::Enter) => return Step::Done,
            _ => {}
        }
        Step::Next(match self.target {
            None => Prompt::entity("Select arc or circle"),
            Some((c, _)) => Prompt::point("Specify dimension line location").base(c),
        })
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        self.kind(cursor).map(|k| vec![self.shape(doc, k, cursor)]).unwrap_or_default()
    }
}

// ------------------------------------------------- style variables, DIMSTYLE

/// DIMSCALE, DIMASZ, DIMTXT, DIMDEC, DIMGAP, DIMEXO, DIMEXE, DIMCEN on the current style.
pub struct DimVarCmd(pub &'static str);

fn get_var(ds: &DimStyle, v: &str) -> f64 {
    match v {
        "DIMSCALE" => ds.scale,
        "DIMASZ" => ds.arrow,
        "DIMTXT" => ds.text_height,
        "DIMDEC" => ds.decimals as f64,
        "DIMGAP" => ds.gap,
        "DIMEXO" => ds.ext_offset,
        "DIMEXE" => ds.ext_extend,
        "DIMDLI" => ds.baseline,
        _ => ds.center_mark,
    }
}

impl Command for DimVarCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let d = cx.doc.drawing();
        let ds = d.dimstyle(&d.current_dimstyle);
        let mut p = Prompt::new_distance_free(format!("Enter new value for {} (style {})", self.0, ds.name));
        p.default = Some(fmt_len(get_var(&ds, self.0)));
        Step::Next(p)
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let Input::Distance(v) = input else { return Step::Done };
        let d = cx.doc.drawing();
        let mut ds = d.dimstyle(&d.current_dimstyle);
        let ok = match self.0 {
            "DIMSCALE" if v > 0.0 => {
                ds.scale = v;
                true
            }
            "DIMASZ" if v >= 0.0 => {
                ds.arrow = v;
                true
            }
            "DIMTXT" if v > 0.0 => {
                ds.text_height = v;
                true
            }
            "DIMDEC" if (0.0..=8.0).contains(&v) => {
                ds.decimals = v as u8;
                true
            }
            "DIMGAP" if v >= 0.0 => {
                ds.gap = v;
                true
            }
            "DIMEXO" if v >= 0.0 => {
                ds.ext_offset = v;
                true
            }
            "DIMEXE" if v >= 0.0 => {
                ds.ext_extend = v;
                true
            }
            "DIMCEN" if v >= 0.0 => {
                ds.center_mark = v;
                true
            }
            "DIMDLI" if v >= 0.0 => {
                ds.baseline = v;
                true
            }
            _ => false,
        };
        if ok {
            cx.doc.set_dimstyle(ds);
        } else {
            cx.message("Value out of range.");
        }
        Step::Done
    }
}

pub struct DimStyleCmd;

impl Command for DimStyleCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let d = cx.doc.drawing();
        let names: Vec<String> = d.dimstyles.values().map(|s| s.name.clone()).collect();
        let current = d.current_dimstyle.clone();
        cx.message(format!("Dimension styles: {}", names.join(", ")));
        Step::Next(
            Prompt::text("Enter style name to make current (a new name copies the current style)")
                .default_value(current),
        )
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Input::Text(t) = input {
            let name = t.trim().to_string();
            let d = cx.doc.drawing();
            if !d.dimstyles.contains_key(&name.to_ascii_uppercase()) {
                let ds = DimStyle { name: name.clone(), ..d.dimstyle(&d.current_dimstyle) };
                cx.doc.set_dimstyle(ds);
                cx.message(format!("Created dimension style \"{name}\"."));
            }
            cx.doc.set_current_dimstyle(&name);
        }
        Step::Done
    }
}

// ------------------------------------------------------------------- QLEADER

/// QLEADER: pick the arrow point and further points (Enter ends), then type the annotation
/// one line at a time (an empty line ends; no text gives a bare leader).
pub struct LeaderCmd {
    points: Vec<Vec2>,
    lines: Vec<String>,
    typing: bool,
}

impl LeaderCmd {
    pub fn new() -> LeaderCmd {
        LeaderCmd { points: vec![], lines: vec![], typing: false }
    }

    fn prompt(&self) -> Step {
        Step::Next(if self.typing {
            if self.lines.is_empty() {
                Prompt::text("Enter first line of annotation text <none>")
            } else {
                Prompt::text("Enter next line of annotation text")
            }
        } else {
            match self.points.last() {
                None => Prompt::point("Specify first leader point (arrow)"),
                Some(&p) => Prompt::point("Specify next point").base(p),
            }
        })
    }

    fn shape(&self, doc: &Document, extra: Option<Vec2>) -> Option<Shape> {
        let mut points = self.points.clone();
        points.extend(extra);
        (points.len() >= 2).then(|| {
            let text = (!self.lines.is_empty()).then(|| self.lines.join("\\P"));
            dim_shape(doc, DimKind::Leader { points }, text)
        })
    }
}

impl Default for LeaderCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for LeaderCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.typing, input) {
            (false, Input::Point(p)) => {
                if self.points.last() != Some(&p) {
                    self.points.push(p);
                }
            }
            (false, Input::Enter) if self.points.len() >= 2 => self.typing = true,
            (false, Input::Enter) => return Step::Done,
            (true, Input::Text(t)) => self.lines.push(crate::draw_cmds::decode_percent_codes(t.trim_end())),
            (true, _) => {
                if let Some(s) = self.shape(cx.doc, None) {
                    cx.doc.add_shape(s);
                }
                return Step::Done;
            }
            _ => cx.message("Invalid input."),
        }
        self.prompt()
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        let extra = (!self.typing).then_some(cursor);
        self.shape(doc, extra).into_iter().collect()
    }
}

// ------------------------------------------------------------------- DIMORDINATE

/// DIMORDINATE: the X or Y coordinate of a feature (from the origin), on a leader. The
/// datum follows the leader's direction: mostly vertical → X datum, mostly horizontal → Y
/// datum, unless chosen with the Xdatum/Ydatum options.
pub struct DimOrdinateCmd {
    feature: Option<Vec2>,
    forced: Option<bool>,
}

impl DimOrdinateCmd {
    pub fn new() -> DimOrdinateCmd {
        DimOrdinateCmd { feature: None, forced: None }
    }

    fn kind(&self, leader: Vec2) -> Option<DimKind> {
        let f = self.feature?;
        let d = leader - f;
        let x_datum = self.forced.unwrap_or(d.y.abs() >= d.x.abs());
        Some(DimKind::Ordinate { origin: Vec2::ZERO, feature: f, leader, x_datum })
    }
}

impl Default for DimOrdinateCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for DimOrdinateCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::point("Specify feature location"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.feature, input) {
            (None, Input::Point(p)) => self.feature = Some(p),
            (Some(_), Input::Keyword(k)) => self.forced = Some(k == "Xdatum"),
            (Some(_), Input::Point(p)) => {
                if let Some(k) = self.kind(p) {
                    let s = dim_shape(cx.doc, k, None);
                    cx.doc.add_shape(s);
                }
                return Step::Done;
            }
            (_, Input::Enter) => return Step::Done,
            _ => {}
        }
        Step::Next(
            Prompt::point("Specify leader endpoint")
                .keywords(&["Xdatum", "Ydatum"])
                .base(self.feature.unwrap_or(Vec2::ZERO)),
        )
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        self.kind(cursor).map(|k| dim_shape(doc, k, None)).into_iter().collect()
    }
}

// ------------------------------------------------------- DIMBASELINE / DIMCONTINUE

/// DIMBASELINE / DIMCONTINUE: more dimensions from the last linear, aligned or ordinate
/// dimension (or one picked with Select). Baseline dimensions share the first extension
/// line and stack outward by DIMDLI; continued ones start where the previous one ended,
/// on the same dimension line. Each new dimension becomes the base for the next.
pub struct DimChainCmd {
    cont: bool,
    base: Option<Shape>,
    picking: bool,
}

impl DimChainCmd {
    pub fn new(cont: bool) -> DimChainCmd {
        DimChainCmd { cont, base: None, picking: false }
    }

    fn chainable(s: &Shape) -> bool {
        matches!(
            s,
            Shape::Dimension { kind: DimKind::Linear { .. } | DimKind::Aligned { .. } | DimKind::Ordinate { .. }, .. }
        )
    }

    fn prompt(&self) -> Step {
        Step::Next(if self.picking || self.base.is_none() {
            Prompt::entity(if self.cont { "Select continued dimension" } else { "Select base dimension" })
        } else {
            Prompt::point("Specify a second extension line origin").keywords(&["Select"])
        })
    }

    /// The next dimension in the chain for a new point.
    fn next(&self, doc: &Document, p: Vec2) -> Option<Shape> {
        let Shape::Dimension { kind, style, .. } = self.base.as_ref()? else { return None };
        let ds = doc.drawing().dimstyle(style);
        let step = ds.baseline * ds.scale.max(1e-9);
        let kind = match kind {
            DimKind::Linear { a, b, line, angle } => {
                let d = Vec2::from_polar(1.0, *angle);
                let n = d.perp();
                // Side of the dimension line relative to the measured points.
                let side = if (*line - *a).dot(n) >= 0.0 { 1.0 } else { -1.0 };
                if self.cont {
                    DimKind::Linear { a: *b, b: p, line: *line, angle: *angle }
                } else {
                    DimKind::Linear { a: *a, b: p, line: *line + n * (side * step), angle: *angle }
                }
            }
            DimKind::Aligned { a, b, line } => {
                let n = (*b - *a).normalized()?.perp();
                let off = (*line - *a).dot(n);
                if self.cont {
                    // Same distance from the new pair's own line.
                    let n2 = (p - *b).normalized()?.perp();
                    DimKind::Aligned { a: *b, b: p, line: *b + n2 * off }
                } else {
                    let n2 = (p - *a).normalized()?.perp();
                    let side = if off >= 0.0 { 1.0 } else { -1.0 };
                    DimKind::Aligned { a: *a, b: p, line: *a + n2 * (off + side * step) }
                }
            }
            DimKind::Ordinate { origin, leader, x_datum, .. } => {
                // Leaders end level with the previous one.
                let leader = if *x_datum { v2(p.x, leader.y) } else { v2(leader.x, p.y) };
                DimKind::Ordinate { origin: *origin, feature: p, leader, x_datum: *x_datum }
            }
            _ => return None,
        };
        let mut s = Shape::Dimension { kind, text: None, text_pos: None, style: style.clone(), cache: vec![] };
        doc.drawing().resolve(&mut s);
        Some(s)
    }
}

impl Command for DimChainCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let space = cx.doc.active_space;
        self.base = cx
            .doc
            .drawing()
            .entities
            .values()
            .rev()
            .find(|e| e.space == space && Self::chainable(&e.shape))
            .map(|e| e.shape.clone());
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Keyword("Select") => self.picking = true,
            Input::Entity { handle, .. } => match cx.doc.drawing().entities.get(&handle) {
                Some(e) if Self::chainable(&e.shape) => {
                    self.base = Some(e.shape.clone());
                    self.picking = false;
                }
                _ => cx.message("Select a linear, aligned or ordinate dimension."),
            },
            Input::Point(p) => match self.next(cx.doc, p) {
                Some(s) => {
                    cx.doc.add_shape(s.clone());
                    self.base = Some(s);
                }
                None => cx.message("Cannot dimension to that point."),
            },
            Input::Enter => return Step::Done,
            _ => {}
        }
        self.prompt()
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        if self.picking {
            return vec![];
        }
        self.next(doc, cursor).into_iter().collect()
    }
}

// ------------------------------------------------------------------- MLEADER

/// MLEADER: arrowhead location, landing location, then the note line by line (an empty
/// line ends; no text gives a bare multileader).
pub struct MLeaderCmd {
    tip: Option<Vec2>,
    landing: Option<Vec2>,
    lines: Vec<String>,
}

impl MLeaderCmd {
    pub fn new() -> MLeaderCmd {
        MLeaderCmd { tip: None, landing: None, lines: vec![] }
    }

    fn shape(&self, doc: &Document, landing: Vec2) -> Option<Shape> {
        let tip = self.tip?;
        (tip != landing).then(|| {
            let text = (!self.lines.is_empty()).then(|| self.lines.join("\\P"));
            dim_shape(doc, DimKind::MLeader { lines: vec![vec![tip]], landing }, text)
        })
    }
}

impl Default for MLeaderCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for MLeaderCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::point("Specify leader arrowhead location"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.tip, self.landing, input) {
            (None, _, Input::Point(p)) => {
                self.tip = Some(p);
                return Step::Next(Prompt::point("Specify leader landing location").base(p));
            }
            (Some(t), None, Input::Point(p)) if p != t => self.landing = Some(p),
            (Some(_), Some(_), Input::Text(t)) => self.lines.push(crate::draw_cmds::decode_percent_codes(t.trim_end())),
            (Some(_), Some(l), _) => {
                if let Some(s) = self.shape(cx.doc, l) {
                    cx.doc.add_shape(s);
                }
                return Step::Done;
            }
            (_, _, Input::Enter) => return Step::Done,
            _ => {}
        }
        Step::Next(if self.lines.is_empty() {
            Prompt::text("Enter first line of the note <none>")
        } else {
            Prompt::text("Enter next line of the note")
        })
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        let landing = self.landing.unwrap_or(cursor);
        self.shape(doc, landing).into_iter().collect()
    }
}

/// MLEADERADD: add leader lines (arrowheads) to a multileader; each new line runs straight
/// to its landing.
pub struct MLeaderAddCmd {
    target: Option<Handle>,
}

impl MLeaderAddCmd {
    pub fn new() -> MLeaderAddCmd {
        MLeaderAddCmd { target: None }
    }

    fn with_line(doc: &Document, h: Handle, tip: Vec2) -> Option<(Shape, crate::model::Entity)> {
        let e = doc.drawing().entities.get(&h)?.clone();
        let Shape::Dimension { kind: DimKind::MLeader { lines, landing }, text, style, .. } = &e.shape else {
            return None;
        };
        let mut lines = lines.clone();
        lines.push(vec![tip]);
        let mut s = Shape::Dimension {
            kind: DimKind::MLeader { lines, landing: *landing },
            text: text.clone(),
            text_pos: None,
            style: style.clone(),
            cache: vec![],
        };
        doc.drawing().resolve(&mut s);
        Some((s, e))
    }
}

impl Default for MLeaderAddCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for MLeaderAddCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::entity("Select a multileader"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.target, input) {
            (None, Input::Entity { handle, .. }) => {
                if matches!(
                    cx.doc.drawing().entities.get(&handle).map(|e| &e.shape),
                    Some(Shape::Dimension { kind: DimKind::MLeader { .. }, .. })
                ) {
                    self.target = Some(handle);
                } else {
                    cx.message("Select a multileader (MLEADER).");
                    return Step::Next(Prompt::entity("Select a multileader"));
                }
            }
            (Some(h), Input::Point(p)) => {
                if let Some((s, e)) = Self::with_line(cx.doc, h, p) {
                    cx.doc.replace_entity(h, crate::model::Entity { shape: s, ..e });
                }
            }
            (_, Input::Enter) => return Step::Done,
            _ => {}
        }
        Step::Next(Prompt::point("Specify leader arrowhead location"))
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        self.target.and_then(|h| Self::with_line(doc, h, cursor)).map(|(s, _)| s).into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::v2;
    use crate::model::Shape;

    fn values(doc: &Document) -> Vec<String> {
        doc.drawing()
            .entities
            .values()
            .filter_map(|e| match &e.shape {
                Shape::Dimension { cache, .. } => cache.iter().find_map(|s| match s {
                    Shape::Text { value, .. } => Some(value.clone()),
                    _ => None,
                }),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn dimension_commands() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        for t in ["dli", "0,0", "30,40", "15,60", "dli", "0,0", "30,40", "-10,20", "dal", "0,0", "30,40", "-5,5"] {
            p.submit_text(t, &mut doc, None);
        }
        assert_eq!(values(&doc), vec!["30.00", "40.00", "50.00"], "auto horizontal, auto vertical, aligned");
        for t in ["dan", "", "0,0", "10,0", "0,10", "5,5"] {
            p.submit_text(t, &mut doc, None);
        }
        let c = doc.add_shape(Shape::Circle { center: v2(100., 0.), radius: 7.5 });
        p.submit_text("dra", &mut doc, None);
        p.submit_entity(c, v2(107.5, 0.), &mut doc);
        p.submit_point(v2(110., 10.), &mut doc);
        p.submit_text("ddi", &mut doc, None);
        p.submit_entity(c, v2(107.5, 0.), &mut doc);
        p.submit_point(v2(90., 0.), &mut doc);
        assert_eq!(values(&doc)[3..], ["90.00°".to_string(), "R7.50".into(), "⌀15.00".into()]);
        // Changing the style regenerates every dimension; it's one undo step per command.
        for t in ["dimdec", "0"] {
            p.submit_text(t, &mut doc, None);
        }
        assert_eq!(values(&doc)[..3], ["30".to_string(), "40".into(), "50".into()]);
    }

    #[test]
    fn ordinate_baseline_and_continue() {
        use crate::dim::DimKind;
        let mut doc = Document::default();
        let mut p = Processor::default();
        let dims = |doc: &Document| -> Vec<(DimKind, String)> {
            doc.drawing()
                .entities
                .values()
                .filter_map(|e| match &e.shape {
                    Shape::Dimension { kind, cache, .. } => {
                        let t = cache.iter().find_map(|c| match c {
                            Shape::Text { value, .. } => Some(value.clone()),
                            _ => None,
                        });
                        Some((kind.clone(), t.unwrap_or_default()))
                    }
                    _ => None,
                })
                .collect()
        };
        // Ordinate: leader mostly vertical → X datum, value 30.
        for t in ["dor", "30,12", "31,30"] {
            p.submit_text(t, &mut doc, None);
        }
        let (k, text) = dims(&doc).pop().unwrap();
        assert!(matches!(k, DimKind::Ordinate { x_datum: true, .. }));
        assert_eq!(text, "30.00");
        // Continued ordinates line up their leader ends.
        for t in ["dco", "45,5", "60,0", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let all = dims(&doc);
        assert_eq!(all.iter().map(|d| d.1.as_str()).collect::<Vec<_>>(), vec!["30.00", "45.00", "60.00"]);
        assert!(all.iter().all(|d| matches!(d.0, DimKind::Ordinate { leader, .. } if leader.y == 30.0)));

        // Linear 0..10 below; baseline to 25 and 40 stacks by DIMDLI (3.75); continue chains.
        let mut doc = Document::default();
        for t in ["dli", "0,0", "10,0", "5,-5"] {
            p.submit_text(t, &mut doc, None);
        }
        for t in ["dba", "25,0", "40,0", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let lines: Vec<(f64, f64, f64)> = dims(&doc)
            .into_iter()
            .map(|(k, _)| match k {
                DimKind::Linear { a, b, line, .. } => (a.x, b.x, line.y),
                _ => panic!(),
            })
            .collect();
        assert_eq!(lines, vec![(0., 10., -5.), (0., 25., -8.75), (0., 40., -12.5)]);
        for t in ["dco", "50,0", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let Some((DimKind::Linear { a, b, line, .. }, text)) = dims(&doc).pop() else { panic!() };
        assert_eq!((a.x, b.x, line.y, text.as_str()), (40., 50., -12.5, "10.00"));
    }

    #[test]
    fn multileader_with_added_lines() {
        use crate::dim::DimKind;
        let mut doc = Document::default();
        let mut p = Processor::default();
        for t in ["mld", "0,0", "10,10", "BOLT M8", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let (&h, e) = doc.drawing().entities.iter().next().unwrap();
        let Shape::Dimension { kind: DimKind::MLeader { lines, landing }, text, cache, .. } = &e.shape else {
            panic!()
        };
        assert_eq!((lines.len(), *landing, text.as_deref()), (1, v2(10., 10.), Some("BOLT M8")));
        assert_eq!(cache.iter().filter(|c| matches!(c, Shape::Hatch { .. })).count(), 1, "one arrowhead");
        // Two more arrows.
        p.run("MLEADERADD", &mut doc);
        p.submit_entity(h, v2(10., 10.), &mut doc);
        for t in ["0,20", "5,25", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let Shape::Dimension { kind: DimKind::MLeader { lines, .. }, cache, .. } = &doc.drawing().entities[&h].shape
        else {
            panic!()
        };
        assert_eq!(lines.len(), 3);
        assert_eq!(cache.iter().filter(|c| matches!(c, Shape::Hatch { .. })).count(), 3);
        // DXF: three LEADERs, one note.
        let text = crate::dxf::write_dxf(doc.drawing());
        assert_eq!(text.matches("\nLEADER\n").count(), 3);
        assert_eq!(text.matches("\nMTEXT\n").count(), 1);
    }
}
