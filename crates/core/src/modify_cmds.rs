//! Phase 2 editing commands: MOVE, COPY, ROTATE, SCALE, MIRROR, ARRAY, OFFSET, TRIM,
//! EXTEND, FILLET, CHAMFER, and grip stretching.

use crate::command::{Command, Ctx, Input, Prompt, Step};
use crate::commands::fmt_len;
use crate::curve::Prim;
use crate::document::Document;
use crate::edit::{self, TrimResult};
use crate::geom::{Aabb, Vec2};
use crate::model::{Entity, Handle, Shape};
use crate::xform::Affine2;
use std::f64::consts::TAU;

/// Selected entities' current state.
fn entities(doc: &Document, sel: &[Handle]) -> Vec<(Handle, Entity)> {
    sel.iter().filter_map(|h| doc.drawing().entities.get(h).map(|e| (*h, e.clone()))).collect()
}

fn apply_transform(cx: &mut Ctx, sel: &[Handle], m: &Affine2, copy: bool) {
    for (h, mut e) in entities(cx.doc, sel) {
        e.shape = e.shape.transformed(m);
        if copy {
            cx.doc.add_entity(e);
        } else {
            cx.doc.replace_entity(h, e);
        }
    }
}

fn preview_transform(doc: &Document, sel: &[Handle], m: &Affine2) -> Vec<Shape> {
    entities(doc, sel).into_iter().map(|(_, e)| e.shape.transformed(m)).collect()
}

fn selection_bbox(doc: &Document, sel: &[Handle]) -> Option<Aabb> {
    entities(doc, sel).into_iter().map(|(_, e)| e.shape.bbox()).reduce(Aabb::union)
}

/// Pickfirst-or-prompt: returns the selection if one exists, else None (and the caller
/// shows the Select objects prompt).
fn pickfirst(cx: &mut Ctx) -> Option<Vec<Handle>> {
    if cx.doc.selection.is_empty() {
        None
    } else {
        let sel = cx.doc.take_selection();
        cx.message(format!("{} found", sel.len()));
        Some(sel)
    }
}

fn int_value(d: f64) -> Option<usize> {
    (d >= 1.0 && d.fract() == 0.0 && d <= 100_000.0).then_some(d as usize)
}

// ------------------------------------------------- MOVE/COPY/ROTATE/SCALE/MIRROR

#[derive(Clone, Copy, PartialEq)]
pub enum XKind {
    Move,
    Copy,
    Rotate,
    Scale,
    Mirror,
}

#[derive(Clone, Copy)]
enum XState {
    Select,
    Base,
    Second(Vec2),
    Angle(Vec2),
    RefAngle(Vec2),
    NewAngle(Vec2, f64),
    Factor(Vec2),
    RefLen(Vec2),
    NewLen(Vec2, f64),
    Mirror2(Vec2),
    EraseSource(Vec2, Vec2),
}

pub struct TransformCmd {
    kind: XKind,
    state: XState,
    sel: Vec<Handle>,
    copy: bool,
}

impl TransformCmd {
    pub fn new(kind: XKind) -> TransformCmd {
        TransformCmd { kind, state: XState::Select, sel: vec![], copy: kind == XKind::Copy }
    }

    fn after_selection(&mut self) -> Step {
        self.state = XState::Base;
        self.prompt()
    }

    fn prompt(&self) -> Step {
        use XState::*;
        let copy_kw: &[&str] = &["Copy", "Reference"];
        Step::Next(match self.state {
            Select => Prompt::selection(),
            Base if self.kind == XKind::Mirror => Prompt::point("Specify first point of mirror line"),
            Base => Prompt::point("Specify base point"),
            Second(b) if self.kind == XKind::Copy => Prompt::point("Specify second point or <exit>").base(b),
            Second(b) => Prompt::point("Specify second point or <use first point as displacement>").base(b),
            Angle(b) => Prompt::angle("Specify rotation angle", b).keywords(copy_kw),
            RefAngle(b) => Prompt::angle("Specify the reference angle", b).default_value("0"),
            NewAngle(b, _) => Prompt::angle("Specify the new angle", b),
            Factor(b) => Prompt::distance("Specify scale factor", b).keywords(copy_kw),
            RefLen(b) => Prompt::distance("Specify reference length", b).default_value("1"),
            NewLen(b, _) => Prompt::distance("Specify new length", b),
            Mirror2(p) => Prompt::point("Specify second point of mirror line").base(p),
            EraseSource(..) => Prompt::point("Erase source objects?").keywords(&["Yes", "No"]).default_value("No"),
        })
    }

    fn finish(&self, cx: &mut Ctx, m: Affine2, copy: bool) -> Step {
        apply_transform(cx, &self.sel, &m, copy);
        Step::Done
    }

    fn matrix_for(&self, cursor: Vec2) -> Option<Affine2> {
        use XState::*;
        Some(match self.state {
            Second(b) => Affine2::translate(cursor - b),
            Angle(b) if cursor != b => Affine2::rotate_about(b, (cursor - b).angle()),
            NewAngle(b, r) if cursor != b => Affine2::rotate_about(b, (cursor - b).angle() - r),
            Factor(b) if cursor != b => Affine2::scale_about(b, cursor.dist(b)),
            NewLen(b, r) if cursor != b && r > 0.0 => Affine2::scale_about(b, cursor.dist(b) / r),
            Mirror2(p) if cursor != p => Affine2::mirror(p, cursor),
            _ => return None,
        })
    }
}

impl Command for TransformCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        match pickfirst(cx) {
            Some(sel) => {
                self.sel = sel;
                self.after_selection()
            }
            None => self.prompt(),
        }
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use XState::*;
        let k = self.kind;
        self.state = match (self.state, input) {
            (Select, Input::Enter) => {
                self.sel = cx.doc.take_selection();
                if self.sel.is_empty() {
                    return Step::Done;
                }
                return self.after_selection();
            }
            (Select, _) => Select,
            (Base, Input::Point(p)) => match k {
                XKind::Move | XKind::Copy => Second(p),
                XKind::Rotate => Angle(p),
                XKind::Scale => Factor(p),
                XKind::Mirror => Mirror2(p),
            },
            (Second(b), Input::Point(p)) => {
                apply_transform(cx, &self.sel, &Affine2::translate(p - b), k == XKind::Copy);
                if k == XKind::Copy {
                    Second(b) // multiple copies until Enter
                } else {
                    return Step::Done;
                }
            }
            (Second(b), Input::Enter) if k == XKind::Move => {
                // Base point used as the displacement vector.
                return self.finish(cx, Affine2::translate(b), false);
            }
            (Angle(b), Input::Angle(a)) => return self.finish(cx, Affine2::rotate_about(b, a), self.copy),
            (Factor(b), Input::Distance(f)) if f > 0.0 => {
                return self.finish(cx, Affine2::scale_about(b, f), self.copy)
            }
            (Angle(_) | Factor(_), Input::Keyword("Copy")) => {
                self.copy = true;
                cx.message("Rotating/scaling a copy of the selected objects.");
                self.state
            }
            (Angle(b), Input::Keyword("Reference")) => RefAngle(b),
            (Factor(b), Input::Keyword("Reference")) => RefLen(b),
            (RefAngle(b), Input::Angle(r)) => NewAngle(b, r),
            (RefAngle(b), Input::Enter) => NewAngle(b, 0.0),
            (NewAngle(b, r), Input::Angle(a)) => return self.finish(cx, Affine2::rotate_about(b, a - r), self.copy),
            (RefLen(b), Input::Distance(r)) if r > 0.0 => NewLen(b, r),
            (RefLen(b), Input::Enter) => NewLen(b, 1.0),
            (NewLen(b, r), Input::Distance(n)) if n > 0.0 => {
                return self.finish(cx, Affine2::scale_about(b, n / r), self.copy)
            }
            (Mirror2(p), Input::Point(q)) if p != q => EraseSource(p, q),
            (EraseSource(p, q), input) => {
                let erase = matches!(input, Input::Keyword("Yes"));
                return self.finish(cx, Affine2::mirror(p, q), !erase);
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
        let mut out = vec![];
        if let XState::Second(b) | XState::Angle(b) | XState::Factor(b) | XState::Mirror2(b) = self.state {
            out.push(Shape::Line { a: b, b: cursor });
        }
        if let Some(m) = self.matrix_for(cursor) {
            out.extend(preview_transform(doc, &self.sel, &m));
        }
        out
    }
}

// ------------------------------------------------------------------- ARRAY

#[derive(Clone, Copy)]
enum ArrState {
    Select,
    Type,
    Rows,
    Cols(usize),
    RowDist(usize, usize),
    ColDist(usize, usize, f64),
    Center,
    Items(Vec2),
    Fill(Vec2, usize),
    Rotate(Vec2, usize, f64),
}

pub struct ArrayCmd {
    state: ArrState,
    sel: Vec<Handle>,
}

impl ArrayCmd {
    pub fn new() -> ArrayCmd {
        ArrayCmd { state: ArrState::Select, sel: vec![] }
    }

    fn prompt(&self) -> Step {
        use ArrState::*;
        let num = |m: &str, d: &str| Prompt::new_distance_free(m).default_value(d);
        Step::Next(match self.state {
            Select => Prompt::selection(),
            Type => Prompt::point("Enter the type of array")
                .keywords(&["Rectangular", "Polar"])
                .default_value("Rectangular"),
            Rows => num("Enter the number of rows", "3"),
            Cols(_) => num("Enter the number of columns", "4"),
            RowDist(..) => num("Specify the distance between rows (+ = up)", "10"),
            ColDist(..) => num("Specify the distance between columns (+ = right)", "10"),
            Center => Prompt::point("Specify center point of array"),
            Items(_) => num("Enter the number of items in the array", "6"),
            Fill(c, _) => Prompt::angle("Specify the angle to fill (+ = ccw, − = cw)", c).default_value("360"),
            Rotate(..) => Prompt::point("Rotate arrayed objects?").keywords(&["Yes", "No"]).default_value("Yes"),
        })
    }
}

impl Default for ArrayCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for ArrayCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        if let Some(sel) = pickfirst(cx) {
            self.sel = sel;
            self.state = ArrState::Type;
        }
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use ArrState::*;
        self.state = match (self.state, input) {
            (Select, Input::Enter) => {
                self.sel = cx.doc.take_selection();
                if self.sel.is_empty() {
                    return Step::Done;
                }
                Type
            }
            (Select, _) => Select,
            (Type, Input::Keyword("Polar")) => Center,
            (Type, Input::Keyword("Rectangular") | Input::Enter) => Rows,
            (Rows, Input::Enter) => Cols(3),
            (Rows, Input::Distance(d)) if int_value(d).is_some() => Cols(int_value(d).unwrap()),
            (Cols(r), Input::Enter) => RowDist(r, 4),
            (Cols(r), Input::Distance(d)) if int_value(d).is_some() => RowDist(r, int_value(d).unwrap()),
            (RowDist(r, c), Input::Enter) => ColDist(r, c, 10.0),
            (RowDist(r, c), Input::Distance(d)) => ColDist(r, c, d),
            (ColDist(r, c, dy), input) => {
                let dx = match input {
                    Input::Distance(d) => d,
                    _ => 10.0,
                };
                if r * c > 100_000 {
                    cx.message("Too many items (limit 100 000).");
                    return Step::Done;
                }
                for i in 0..r {
                    for j in 0..c {
                        if i + j > 0 {
                            let m = Affine2::translate(Vec2 { x: j as f64 * dx, y: i as f64 * dy });
                            apply_transform(cx, &self.sel, &m, true);
                        }
                    }
                }
                return Step::Done;
            }
            (Center, Input::Point(c)) => Items(c),
            (Items(c), Input::Enter) => Fill(c, 6),
            (Items(c), Input::Distance(d)) if int_value(d).is_some_and(|n| n >= 2) => Fill(c, int_value(d).unwrap()),
            (Fill(c, n), Input::Enter) => Rotate(c, n, TAU),
            (Fill(c, n), Input::Angle(a)) if a != 0.0 => {
                Rotate(c, n, if a.abs() >= TAU - 1e-12 { TAU.copysign(a) } else { a })
            }
            (Rotate(c, n, fill), input) => {
                let rotate = !matches!(input, Input::Keyword("No"));
                let step = if (fill.abs() - TAU).abs() < 1e-12 { fill / n as f64 } else { fill / (n - 1) as f64 };
                // Without rotation, items keep their orientation: move the selection's center.
                let anchor = selection_bbox(cx.doc, &self.sel).map_or(c, |b| b.center());
                for i in 1..n {
                    let rot = Affine2::rotate_about(c, step * i as f64);
                    let m = if rotate { rot } else { Affine2::translate(rot.apply(anchor) - anchor) };
                    apply_transform(cx, &self.sel, &m, true);
                }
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
}

// ------------------------------------------------------------------ OFFSET

#[derive(Clone, Copy)]
enum OffState {
    Distance,
    Pick,
    Side(Handle),
}

pub struct OffsetCmd {
    state: OffState,
    through: bool,
}

impl OffsetCmd {
    pub fn new() -> OffsetCmd {
        OffsetCmd { state: OffState::Distance, through: false }
    }

    fn prompt(&self, doc: &Document) -> Step {
        Step::Next(match self.state {
            OffState::Distance => Prompt::new_distance_free("Specify offset distance")
                .keywords(&["Through"])
                .default_value(if self.through { "Through".to_string() } else { fmt_len(doc.offset_dist) }),
            OffState::Pick => Prompt::entity("Select object to offset or <exit>"),
            OffState::Side(_) if self.through => Prompt::point("Specify through point"),
            OffState::Side(_) => Prompt::point("Specify point on side to offset"),
        })
    }

    fn make(&self, doc: &Document, h: Handle, p: Vec2) -> Option<Entity> {
        let mut e = doc.drawing().entities.get(&h)?.clone();
        let d = if self.through { e.shape.distance_to(p) } else { doc.offset_dist };
        e.shape = edit::offset(&e.shape, d, p)?;
        Some(e)
    }
}

impl Default for OffsetCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for OffsetCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        self.state = match (self.state, input) {
            (OffState::Distance, Input::Keyword("Through")) => {
                self.through = true;
                OffState::Pick
            }
            (OffState::Distance, Input::Distance(d)) if d > 0.0 => {
                cx.doc.offset_dist = d;
                self.through = false;
                OffState::Pick
            }
            (OffState::Distance, Input::Enter) => OffState::Pick,
            (OffState::Pick, Input::Entity { handle, .. }) => {
                if edit::path_info(&cx.doc.drawing().entities[&handle].shape).is_none() {
                    cx.message("Points and text can't be offset.");
                    OffState::Pick
                } else {
                    OffState::Side(handle)
                }
            }
            (OffState::Side(h), Input::Point(p)) => {
                match self.make(cx.doc, h, p) {
                    Some(e) => {
                        cx.doc.add_entity(e);
                    }
                    None => cx.message("Cannot offset that object by that distance."),
                }
                OffState::Pick
            }
            (OffState::Pick, Input::Enter) => return Step::Done,
            (OffState::Side(_), Input::Enter) => OffState::Pick,
            (st, _) => {
                cx.message("Invalid input.");
                st
            }
        };
        self.prompt(cx.doc)
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        match self.state {
            OffState::Side(h) => self.make(doc, h, cursor).map(|e| vec![e.shape]).unwrap_or_default(),
            _ => vec![],
        }
    }
}

// ------------------------------------------------------------ TRIM/EXTEND

/// One undoable step inside TRIM/EXTEND: the prior state of every handle it touched.
type EditStep = Vec<(Handle, Option<Entity>)>;

pub struct TrimExtendCmd {
    extend: bool,
    /// None = quick mode: every visible object is a cutting edge / boundary.
    edges: Option<Vec<Handle>>,
    selecting_edges: bool,
    steps: Vec<EditStep>,
}

impl TrimExtendCmd {
    pub fn new(extend: bool) -> TrimExtendCmd {
        TrimExtendCmd { extend, edges: None, selecting_edges: false, steps: vec![] }
    }

    fn prompt(&self) -> Step {
        if self.selecting_edges {
            let mut p = Prompt::selection();
            p.message = if self.extend { "Select boundary edges" } else { "Select cutting edges" }.into();
            return Step::Next(p);
        }
        let (msg, kw): (&str, &[&str]) = if self.extend {
            ("Select object to extend or <exit>", &["Boundary", "Undo"])
        } else {
            ("Select object to trim or <exit>", &["cuTting", "Undo"])
        };
        Step::Next(Prompt::entity(msg).keywords(kw))
    }

    /// Cutting edges/boundaries for `target`. In quick mode only objects near the target can
    /// cut it, so the R-tree narrows the set; extending needs everything.
    fn edges_for(&self, doc: &Document, target: Handle) -> Vec<Handle> {
        let d = doc.drawing();
        let candidates: Vec<Handle> = match &self.edges {
            Some(list) => list.iter().copied().filter(|h| *h != target && d.entities.contains_key(h)).collect(),
            None if !self.extend => {
                let b = d.entities[&target].shape.bbox();
                doc.index().query(b.inflate(b.size().len() * 1e-9)).filter(|h| *h != target).collect()
            }
            None => d.entities.keys().copied().filter(|h| *h != target).collect(),
        };
        candidates
            .into_iter()
            .filter(|h| d.entities.get(h).is_some_and(|e| e.space == doc.active_space && d.is_visible(e)))
            .collect()
    }

    fn edit(&mut self, cx: &mut Ctx, h: Handle, at: Vec2) {
        let Some(ent) = cx.doc.drawing().entities.get(&h).cloned() else { return };
        if edit::path_info(&ent.shape).is_none() {
            cx.message("Points and text can't be trimmed or extended.");
            return;
        }
        let edge_handles = self.edges_for(cx.doc, h);
        let shapes: Vec<Shape> = edge_handles.iter().map(|e| cx.doc.drawing().entities[e].shape.clone()).collect();
        let prims: Vec<Prim> = shapes.iter().flat_map(|s| s.prims()).collect();
        let mut step: EditStep = vec![(h, Some(ent.clone()))];
        if self.extend {
            match edit::extend(&ent.shape, at, &prims) {
                Some(s) => cx.doc.replace_entity(h, Entity { shape: s, ..ent }),
                None => {
                    cx.message("Object does not reach a boundary edge.");
                    return;
                }
            }
        } else {
            match edit::trim(&ent.shape, at, &prims) {
                TrimResult::NoCut if self.edges.is_some() => {
                    cx.message("Object does not intersect a cutting edge.");
                    return;
                }
                // Quick mode: an object that nothing crosses is deleted.
                TrimResult::NoCut => cx.doc.erase(h),
                TrimResult::Replace(pieces) => {
                    let mut it = pieces.into_iter();
                    match it.next() {
                        Some(first) => cx.doc.replace_entity(h, Entity { shape: first, ..ent.clone() }),
                        None => cx.doc.erase(h),
                    }
                    for s in it {
                        let nh = cx.doc.add_entity(Entity { shape: s, ..ent.clone() });
                        step.push((nh, None));
                    }
                }
            }
        }
        self.steps.push(step);
    }
}

impl Command for TrimExtendCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        cx.message(if self.extend {
            "Quick mode: every visible object is a boundary. Use Boundary to choose edges."
        } else {
            "Quick mode: every visible object is a cutting edge. Use cuTting to choose edges."
        });
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.selecting_edges {
            if input == Input::Enter {
                let sel = cx.doc.take_selection();
                self.edges = (!sel.is_empty()).then_some(sel);
                self.selecting_edges = false;
            }
            return self.prompt();
        }
        match input {
            Input::Entity { handle, at } => self.edit(cx, handle, at),
            Input::Keyword("cuTting" | "Boundary") => self.selecting_edges = true,
            Input::Keyword("Undo") => match self.steps.pop() {
                Some(step) => {
                    for (h, before) in step.into_iter().rev() {
                        cx.doc.set_entity(h, before);
                    }
                }
                None => cx.message("Nothing to undo."),
            },
            Input::Enter => return Step::Done,
            _ => {}
        }
        self.prompt()
    }
}

// --------------------------------------------------------- FILLET/CHAMFER

#[derive(Clone, Copy)]
enum FilState {
    First,
    Param1,
    Param2,
    Second(Handle, Vec2),
    Poly,
}

pub struct FilletCmd {
    chamfer: bool,
    state: FilState,
}

impl FilletCmd {
    pub fn new(chamfer: bool) -> FilletCmd {
        FilletCmd { chamfer, state: FilState::First }
    }

    fn prompt(&self, doc: &Document) -> Step {
        let (d1, d2) = doc.chamfer;
        Step::Next(match (self.state, self.chamfer) {
            (FilState::First, false) => Prompt::entity("Select first object").keywords(&["Polyline", "Radius"]),
            (FilState::First, true) => Prompt::entity("Select first line").keywords(&["Polyline", "Distance"]),
            (FilState::Param1, false) => {
                Prompt::new_distance_free("Specify fillet radius").default_value(fmt_len(doc.fillet_radius))
            }
            (FilState::Param1, true) => {
                Prompt::new_distance_free("Specify first chamfer distance").default_value(fmt_len(d1))
            }
            (FilState::Param2, _) => {
                Prompt::new_distance_free("Specify second chamfer distance").default_value(fmt_len(d2))
            }
            (FilState::Second(..), false) => Prompt::entity("Select second object"),
            (FilState::Second(..), true) => Prompt::entity("Select second line"),
            (FilState::Poly, _) => Prompt::entity("Select 2D polyline"),
        })
    }

    fn curve_of(doc: &Document, h: Handle) -> Option<Shape> {
        let s = &doc.drawing().entities.get(&h)?.shape;
        matches!(s, Shape::Line { .. } | Shape::Arc { .. } | Shape::Circle { .. }).then(|| s.clone())
    }

    fn line_of(doc: &Document, h: Handle) -> Option<(Vec2, Vec2)> {
        match doc.drawing().entities.get(&h)?.shape {
            Shape::Line { a, b } => Some((a, b)),
            _ => None,
        }
    }
}

impl Command for FilletCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        let (d1, d2) = cx.doc.chamfer;
        cx.message(if self.chamfer {
            format!("Current chamfer distances: {} and {}", fmt_len(d1), fmt_len(d2))
        } else {
            format!("Current fillet radius: {}", fmt_len(cx.doc.fillet_radius))
        });
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use FilState::*;
        self.state = match (self.state, input) {
            (First, Input::Keyword("Radius" | "Distance")) => Param1,
            (First, Input::Keyword("Polyline")) => Poly,
            (Param1, Input::Distance(d)) if d >= 0.0 => {
                if self.chamfer {
                    cx.doc.chamfer = (d, d);
                    Param2
                } else {
                    cx.doc.fillet_radius = d;
                    First
                }
            }
            (Param1, Input::Enter) => {
                if self.chamfer {
                    Param2
                } else {
                    First
                }
            }
            (Param2, Input::Distance(d)) if d >= 0.0 => {
                cx.doc.chamfer.1 = d;
                First
            }
            (Param2, Input::Enter) => First,
            (First, Input::Entity { handle, at }) => {
                if Self::line_of(cx.doc, handle).is_some()
                    || (!self.chamfer && Self::curve_of(cx.doc, handle).is_some())
                {
                    Second(handle, at)
                } else {
                    cx.message(if self.chamfer {
                        "Select a line (use Polyline for polyline corners)."
                    } else {
                        "Select a line, arc or circle (use Polyline for polyline corners)."
                    });
                    First
                }
            }
            // Fillet with an arc or circle involved.
            (Second(h1, at1), Input::Entity { handle: h2, at: at2 })
                if !self.chamfer && (Self::line_of(cx.doc, h1).is_none() || Self::line_of(cx.doc, h2).is_none()) =>
            {
                let (Some(s1), Some(s2)) = (Self::curve_of(cx.doc, h1), Self::curve_of(cx.doc, h2)) else {
                    cx.message("Select a line, arc or circle.");
                    return self.prompt(cx.doc);
                };
                if h1 == h2 {
                    cx.message("Select a different object.");
                    return self.prompt(cx.doc);
                }
                match edit::fillet_curves(&s1, at1, &s2, at2, cx.doc.fillet_radius) {
                    Ok((a, b, link)) => {
                        let e1 = cx.doc.drawing().entities[&h1].clone();
                        let e2 = cx.doc.drawing().entities[&h2].clone();
                        cx.doc.replace_entity(h1, Entity { shape: a, ..e1.clone() });
                        cx.doc.replace_entity(h2, Entity { shape: b, ..e2 });
                        if let Some(s) = link {
                            cx.doc.add_entity(Entity { shape: s, ..e1 });
                        }
                        return Step::Done;
                    }
                    Err(m) => {
                        cx.message(m);
                        First
                    }
                }
            }
            (Second(h1, at1), Input::Entity { handle: h2, at: at2 }) => {
                let (Some(l1), Some(l2)) = (Self::line_of(cx.doc, h1), Self::line_of(cx.doc, h2)) else {
                    cx.message("Select a line.");
                    return self.prompt(cx.doc);
                };
                if h1 == h2 {
                    cx.message("Select a different line.");
                    return self.prompt(cx.doc);
                }
                let result = if self.chamfer {
                    let (d1, d2) = cx.doc.chamfer;
                    edit::chamfer_lines(l1, at1, l2, at2, d1, d2)
                } else {
                    edit::fillet_lines(l1, at1, l2, at2, cx.doc.fillet_radius)
                };
                match result {
                    Ok((a, b, link)) => {
                        let e1 = cx.doc.drawing().entities[&h1].clone();
                        let e2 = cx.doc.drawing().entities[&h2].clone();
                        cx.doc.replace_entity(h1, Entity { shape: a, ..e1.clone() });
                        cx.doc.replace_entity(h2, Entity { shape: b, ..e2 });
                        if let Some(s) = link {
                            cx.doc.add_entity(Entity { shape: s, ..e1 });
                        }
                        return Step::Done;
                    }
                    Err(e) => {
                        cx.message(e);
                        First
                    }
                }
            }
            (Poly, Input::Entity { handle, .. }) => {
                let e = cx.doc.drawing().entities[&handle].clone();
                let Shape::Polyline { vertices, closed, width } = &e.shape else {
                    cx.message("Not a polyline.");
                    return self.prompt(cx.doc);
                };
                let chamfer = self.chamfer.then_some(cx.doc.chamfer);
                let (v, n) = edit::round_polyline(vertices, *closed, cx.doc.fillet_radius, chamfer);
                let what = if self.chamfer { "chamfered" } else { "filleted" };
                cx.message(format!("{n} corner(s) {what}"));
                if n > 0 {
                    let shape = Shape::Polyline { vertices: v, closed: *closed, width: *width };
                    cx.doc.replace_entity(handle, Entity { shape, ..e });
                }
                return Step::Done;
            }
            (_, Input::Enter) => return Step::Done,
            (st, _) => {
                cx.message("Invalid input.");
                st
            }
        };
        self.prompt(cx.doc)
    }
}

// ------------------------------------------------------------------- GRIPS

/// Grip editing. The hot grip starts in STRETCH mode (the grip, possibly shared by several
/// selected objects, follows the cursor); Enter/Space cycles to MOVE, ROTATE, SCALE and
/// MIRROR, which act on the whole selection about the grip. Options: Base point, Copy (keep
/// the originals and repeat until Enter), eXit.
pub struct GripCmd {
    targets: Vec<(Handle, usize)>,
    base: Vec2,
    mode: GripMode,
    sel: Vec<Handle>,
    copy: bool,
    picking_base: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum GripMode {
    Stretch,
    Move,
    Rotate,
    Scale,
    Mirror,
}

impl GripMode {
    fn next(self) -> GripMode {
        match self {
            GripMode::Stretch => GripMode::Move,
            GripMode::Move => GripMode::Rotate,
            GripMode::Rotate => GripMode::Scale,
            GripMode::Scale => GripMode::Mirror,
            GripMode::Mirror => GripMode::Stretch,
        }
    }
}

const GRIP_KW: &[&str] = &["Base point", "Copy", "Undo", "eXit"];

impl GripCmd {
    pub fn new(targets: Vec<(Handle, usize)>, base: Vec2) -> GripCmd {
        GripCmd { targets, base, mode: GripMode::Stretch, sel: vec![], copy: false, picking_base: false }
    }

    pub fn mode(&self) -> GripMode {
        self.mode
    }

    fn prompt(&self) -> Step {
        let tag = format!("** {:?}{} **", self.mode, if self.copy { " (multiple)" } else { "" }).to_uppercase();
        if self.picking_base {
            return Step::Next(Prompt::point(format!("{tag} Specify base point")));
        }
        let p = match self.mode {
            GripMode::Stretch => Prompt::point(format!("{tag} Specify stretch point")).base(self.base),
            GripMode::Move => Prompt::point(format!("{tag} Specify move point")).base(self.base),
            GripMode::Rotate => Prompt::angle(format!("{tag} Specify rotation angle"), self.base),
            GripMode::Scale => Prompt::distance(format!("{tag} Specify scale factor"), self.base),
            GripMode::Mirror => Prompt::point(format!("{tag} Specify second point")).base(self.base),
        };
        Step::Next(p.keywords(GRIP_KW))
    }

    /// The edited objects for a cursor point (or typed angle/factor through `m`).
    fn edited(&self, doc: &Document, m: Option<Affine2>, p: Vec2) -> Vec<(Handle, Entity)> {
        if let Some(m) = m {
            return entities(doc, &self.sel)
                .into_iter()
                .map(|(h, mut e)| {
                    e.shape = e.shape.transformed(&m);
                    doc.drawing().resolve(&mut e.shape);
                    (h, e)
                })
                .collect();
        }
        self.targets
            .iter()
            .filter_map(|&(h, i)| {
                let e = doc.drawing().entities.get(&h)?;
                let mut shape = e.shape.with_grip_moved(i, p)?;
                doc.drawing().resolve(&mut shape); // regenerate dimension/block graphics
                Some((h, Entity { shape, ..e.clone() }))
            })
            .collect()
    }

    fn matrix_at(&self, p: Vec2) -> Option<Affine2> {
        let b = self.base;
        match self.mode {
            GripMode::Stretch => None,
            GripMode::Move => Some(Affine2::translate(p - b)),
            GripMode::Rotate => (p != b).then(|| Affine2::rotate_about(b, (p - b).angle())),
            GripMode::Scale => (p != b).then(|| Affine2::scale_about(b, p.dist(b))),
            GripMode::Mirror => (p != b).then(|| Affine2::mirror(b, p)),
        }
    }

    fn apply(&mut self, cx: &mut Ctx, m: Option<Affine2>, p: Vec2) -> Step {
        if self.mode != GripMode::Stretch && m.is_none() {
            return self.prompt();
        }
        for (h, e) in self.edited(cx.doc, m, p) {
            if self.copy {
                cx.doc.add_entity(e);
            } else {
                cx.doc.replace_entity(h, e);
            }
        }
        if self.copy {
            self.prompt() // multiple: keep placing copies until Enter
        } else {
            Step::Done
        }
    }
}

impl Command for GripCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        cx.doc.last_point = Some(self.base);
        self.sel = cx.doc.selection.iter().copied().collect();
        for (h, _) in &self.targets {
            if !self.sel.contains(h) {
                self.sel.push(*h);
            }
        }
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if self.picking_base {
            if let Input::Point(p) = input {
                self.base = p;
            }
            self.picking_base = false;
            return self.prompt();
        }
        match input {
            Input::Enter if self.copy => Step::Done,
            Input::Enter => {
                self.mode = self.mode.next();
                self.prompt()
            }
            Input::Keyword("eXit") => Step::Done,
            Input::Keyword("Base point") => {
                self.picking_base = true;
                self.prompt()
            }
            Input::Keyword("Copy") => {
                self.copy = true;
                self.prompt()
            }
            Input::Keyword("Undo") => {
                cx.message("Nothing to undo inside the grip edit; use U afterwards.");
                self.prompt()
            }
            Input::Point(p) => {
                let m = self.matrix_at(p);
                self.apply(cx, m, p)
            }
            Input::Angle(a) if self.mode == GripMode::Rotate => {
                let m = Some(Affine2::rotate_about(self.base, a));
                self.apply(cx, m, self.base)
            }
            Input::Distance(f) if self.mode == GripMode::Scale && f > 0.0 => {
                let m = Some(Affine2::scale_about(self.base, f));
                self.apply(cx, m, self.base)
            }
            _ => self.prompt(),
        }
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        if self.picking_base {
            return vec![];
        }
        let m = self.matrix_at(cursor);
        if self.mode != GripMode::Stretch && m.is_none() {
            return vec![];
        }
        let mut out: Vec<Shape> = self.edited(doc, m, cursor).into_iter().map(|(_, e)| e.shape).collect();
        if self.mode != GripMode::Stretch {
            out.push(Shape::Line { a: self.base, b: cursor });
        }
        out
    }
}

// ------------------------------------------------------------------- ARRAYPATH

/// Points and directions at equal arc-length spacing along a curve (`n` items, from its
/// start to its end; closed curves don't repeat the start).
pub fn path_stations(path: &Shape, n: usize) -> Option<Vec<(Vec2, f64)>> {
    let info = edit::path_info(path)?;
    let size = path.bbox().size().len().max(1e-12);
    let pts: Vec<Vec2> = path.flatten(size * 1e-8).into_iter().next()?;
    if pts.len() < 2 || n == 0 {
        return None;
    }
    let mut cum = vec![0.0];
    for w in pts.windows(2) {
        cum.push(cum.last().unwrap() + w[0].dist(w[1]));
    }
    let total = *cum.last().unwrap();
    if total <= 0.0 {
        return None;
    }
    let steps = if info.closed { n } else { n.saturating_sub(1).max(1) };
    let point = |s: f64| -> Vec2 {
        let i = cum.partition_point(|&c| c < s).clamp(1, pts.len() - 1);
        let (a, b) = (pts[i - 1], pts[i]);
        let seg = cum[i] - cum[i - 1];
        let f = if seg > 0.0 { ((s - cum[i - 1]) / seg).clamp(0.0, 1.0) } else { 0.0 };
        a.lerp(b, f)
    };
    // Direction from a short span centered on the station (one-sided at the ends).
    let h = total * 1e-4;
    let at = |s: f64| -> (Vec2, f64) {
        let (s0, s1) = ((s - h).max(0.0), (s + h).min(total));
        (point(s), (point(s1) - point(s0)).angle())
    };
    Some((0..n).map(|k| at(total * k as f64 / steps as f64)).collect())
}

/// ARRAYPATH: copies of the selection along a path curve, evenly spaced from its start to its
/// end; the selection is the first item (it should sit at the path's start). With Align,
/// each copy turns with the path's direction.
pub struct ArrayPathCmd {
    sel: Vec<Handle>,
    path: Option<Handle>,
    count: Option<usize>,
}

impl ArrayPathCmd {
    pub fn new() -> ArrayPathCmd {
        ArrayPathCmd { sel: vec![], path: None, count: None }
    }

    fn prompt(&self) -> Step {
        Step::Next(if self.sel.is_empty() {
            Prompt::selection()
        } else if self.path.is_none() {
            Prompt::entity("Select path curve")
        } else if self.count.is_none() {
            Prompt::new_distance_free("Enter number of items along the path").default_value("6")
        } else {
            Prompt::point("Align items to the path").keywords(&["Yes", "No"]).default_value("Yes")
        })
    }

    fn build(&self, doc: &Document, align: bool) -> Vec<Entity> {
        let (Some(ph), Some(n)) = (self.path, self.count) else { return vec![] };
        let Some(path) = doc.drawing().entities.get(&ph).map(|e| e.shape.clone()) else { return vec![] };
        let Some(st) = path_stations(&path, n) else { return vec![] };
        let (p0, a0) = st[0];
        let mut out = vec![];
        for &(p, a) in &st[1..] {
            let mut m = Affine2::translate(p - p0);
            if align {
                m = Affine2::rotate_about(p, a - a0).compose(&m);
            }
            for (_, e) in entities(doc, &self.sel) {
                let mut c = e.clone();
                c.shape = c.shape.transformed(&m);
                out.push(c);
            }
        }
        out
    }
}

impl Default for ArrayPathCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for ArrayPathCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        if let Some(sel) = pickfirst(cx) {
            self.sel = sel;
        }
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Enter if self.sel.is_empty() => {
                self.sel = cx.doc.take_selection();
                if self.sel.is_empty() {
                    return Step::Done;
                }
            }
            Input::Entity { handle, .. } if self.path.is_none() => {
                let ok = cx.doc.drawing().entities.get(&handle).is_some_and(|e| edit::path_info(&e.shape).is_some());
                if ok && !self.sel.contains(&handle) {
                    self.path = Some(handle);
                } else {
                    cx.message("Select a line, arc, circle, polyline, ellipse or spline (not one of the items).");
                }
            }
            Input::Distance(n) if self.path.is_some() && self.count.is_none() => match int_value(n) {
                Some(n) if n >= 2 => self.count = Some(n),
                _ => cx.message("Enter a whole number of at least 2."),
            },
            Input::Enter if self.path.is_some() && self.count.is_none() => self.count = Some(6),
            i if self.count.is_some() => {
                let align = !matches!(i, Input::Keyword("No"));
                let items = self.build(cx.doc, align);
                let n = items.len();
                for e in items {
                    cx.doc.add_entity(e);
                }
                cx.message(format!("{n} object(s) added along the path."));
                return Step::Done;
            }
            Input::Enter => return Step::Done,
            _ => {}
        }
        self.prompt()
    }

    fn preview(&self, _cursor: Vec2, doc: &Document) -> Vec<Shape> {
        self.build(doc, true).into_iter().map(|e| e.shape).collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::v2;
    use crate::model::Shape;

    fn shapes(doc: &Document) -> Vec<Shape> {
        doc.drawing().entities.values().map(|e| e.shape.clone()).collect()
    }

    fn run(doc: &mut Document, p: &mut Processor, cmds: &[&str]) {
        for c in cmds {
            p.submit_text(c, doc, None);
        }
    }

    #[test]
    fn move_copy_rotate_scale_mirror_with_pickfirst_and_prompt() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let h = doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        doc.selection.insert(h);
        run(&mut doc, &mut p, &["m", "0,0", "5,5"]);
        assert_eq!(shapes(&doc), vec![Shape::Line { a: v2(5., 5.), b: v2(15., 5.) }]);
        // Selection prompt + "P" (previous), multiple copies.
        run(&mut doc, &mut p, &["co", "p", "", "0,0", "0,10", "0,20", ""]);
        assert_eq!(doc.drawing().entities.len(), 3);
        // Rotate the original 90° about its start; the whole command is one undo step.
        doc.selection.insert(h);
        run(&mut doc, &mut p, &["ro", "5,5", "90"]);
        let Shape::Line { a, b } = doc.drawing().entities[&h].shape else { panic!() };
        assert!(a.dist(v2(5., 5.)) < 1e-12 && b.dist(v2(5., 15.)) < 1e-9);
        // Scale by reference: 10 units → 25 units.
        doc.selection.insert(h);
        run(&mut doc, &mut p, &["sc", "5,5", "r", "10", "25"]);
        let Shape::Line { b, .. } = doc.drawing().entities[&h].shape else { panic!() };
        assert!(b.dist(v2(5., 30.)) < 1e-9);
        // Mirror across x = 0, keep the source.
        doc.selection.insert(h);
        run(&mut doc, &mut p, &["mi", "0,0", "0,1", ""]);
        assert_eq!(doc.drawing().entities.len(), 4);
        assert!(shapes(&doc).iter().any(|s| matches!(s, Shape::Line { a, .. } if a.dist(v2(-5., 5.)) < 1e-9)));
        p.submit_text("u", &mut doc, None);
        assert_eq!(doc.drawing().entities.len(), 3, "MIRROR undone as one step");
    }

    #[test]
    fn arrays() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let h = doc.add_shape(Shape::Circle { center: v2(0., 0.), radius: 1. });
        doc.selection.insert(h);
        run(&mut doc, &mut p, &["ar", "r", "2", "3", "5", "4"]);
        assert_eq!(doc.drawing().entities.len(), 6);
        assert!(shapes(&doc).contains(&Shape::Circle { center: v2(8., 5.), radius: 1. }));
        let mut doc = Document::default();
        let h = doc.add_shape(Shape::Line { a: v2(10., 0.), b: v2(12., 0.) });
        doc.selection.insert(h);
        run(&mut doc, &mut p, &["ar", "p", "0,0", "4", "", ""]);
        assert_eq!(doc.drawing().entities.len(), 4);
        assert!(shapes(&doc).iter().any(|s| matches!(s, Shape::Line { a, .. } if a.dist(v2(0., 10.)) < 1e-9)));
    }

    #[test]
    fn offset_trim_extend_fillet_via_processor() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let l = doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        run(&mut doc, &mut p, &["o", "2"]);
        p.submit_entity(l, v2(5., 0.), &mut doc);
        p.submit_point(v2(5., 3.), &mut doc);
        p.submit_text("", &mut doc, None);
        assert!(shapes(&doc).contains(&Shape::Line { a: v2(0., 2.), b: v2(10., 2.) }));

        // A vertical wall; TRIM the two horizontals' right parts (quick mode), then undo one.
        let wall = doc.add_shape(Shape::Line { a: v2(6., -5.), b: v2(6., 5.) });
        run(&mut doc, &mut p, &["tr"]);
        p.submit_entity(l, v2(8., 0.), &mut doc);
        let top = *doc
            .drawing()
            .entities
            .iter()
            .find(|(_, e)| matches!(e.shape, Shape::Line { a, .. } if a.y == 2.0))
            .unwrap()
            .0;
        p.submit_entity(top, v2(8., 2.), &mut doc);
        run(&mut doc, &mut p, &["u", ""]);
        assert_eq!(doc.drawing().entities[&l].shape, Shape::Line { a: v2(0., 0.), b: v2(6., 0.) });
        assert_eq!(doc.drawing().entities[&top].shape, Shape::Line { a: v2(0., 2.), b: v2(10., 2.) });

        // EXTEND the trimmed line back past the wall? It already touches it; extend a short one.
        let short = doc.add_shape(Shape::Line { a: v2(0., -3.), b: v2(2., -3.) });
        run(&mut doc, &mut p, &["ex"]);
        p.submit_entity(short, v2(1.9, -3.), &mut doc);
        p.submit_text("", &mut doc, None);
        assert_eq!(doc.drawing().entities[&short].shape, Shape::Line { a: v2(0., -3.), b: v2(6., -3.) });

        // FILLET radius 1 between the short line and the wall.
        run(&mut doc, &mut p, &["f", "r", "1"]);
        p.submit_entity(short, v2(1., -3.), &mut doc);
        p.submit_entity(wall, v2(6., 4.), &mut doc);
        assert!(!p.is_active());
        assert!(shapes(&doc).iter().any(|s| matches!(s, Shape::Arc { radius, .. } if (*radius - 1.0).abs() < 1e-12)));
    }

    #[test]
    fn grip_stretch_moves_shared_corner() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let a = doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        let b = doc.add_shape(Shape::Line { a: v2(10., 0.), b: v2(10., 10.) });
        let cmd = super::GripCmd::new(vec![(a, 2), (b, 0)], v2(10., 0.));
        p.run_with("GRIP", Box::new(cmd), &mut doc);
        p.submit_point(v2(12., -2.), &mut doc);
        assert_eq!(doc.drawing().entities[&a].shape, Shape::Line { a: v2(0., 0.), b: v2(12., -2.) });
        assert_eq!(doc.drawing().entities[&b].shape, Shape::Line { a: v2(12., -2.), b: v2(10., 10.) });
        p.submit_text("u", &mut doc, None);
        assert_eq!(doc.drawing().entities[&a].shape, Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
    }
}

// ------------------------------------------------------------------- STRETCH

#[derive(Clone, Copy)]
enum StState {
    Corner1,
    Corner2(Vec2),
    Base,
    Second(Vec2),
}

/// STRETCH: objects crossing a window have the points inside the window moved; objects
/// entirely inside move. The window is the crossing window that made the current selection,
/// or two corners asked for here.
pub struct StretchCmd {
    state: StState,
    win: Aabb,
    sel: Vec<Handle>,
}

impl StretchCmd {
    pub fn new() -> StretchCmd {
        StretchCmd { state: StState::Corner1, win: Aabb::from_points(Vec2::ZERO, Vec2::ZERO), sel: vec![] }
    }

    fn prompt(&self) -> Step {
        Step::Next(match self.state {
            StState::Corner1 => Prompt::point("Select objects to stretch by crossing-window: specify first corner"),
            StState::Corner2(a) => Prompt::point("Specify opposite corner").base(a),
            StState::Base => Prompt::point("Specify base point"),
            StState::Second(b) => Prompt::point("Specify second point or <use first point as displacement>").base(b),
        })
    }

    fn apply(&self, cx: &mut Ctx, d: Vec2) -> Step {
        let mut n = 0;
        for (h, mut e) in entities(cx.doc, &self.sel) {
            if let Some(s) = e.shape.stretched(&self.win, d) {
                e.shape = s;
                cx.doc.replace_entity(h, e);
                n += 1;
            }
        }
        cx.message(format!("{n} object(s) stretched."));
        Step::Done
    }
}

impl Default for StretchCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for StretchCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        if let (false, Some(w)) = (cx.doc.selection.is_empty(), cx.doc.last_crossing) {
            self.win = w;
            self.sel = cx.doc.take_selection();
            self.state = StState::Base;
        }
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        self.state = match (self.state, input) {
            (StState::Corner1, Input::Point(p)) => StState::Corner2(p),
            (StState::Corner2(a), Input::Point(b)) => {
                self.win = Aabb::from_points(a, b);
                self.sel = cx.doc.select_rect(self.win, true);
                cx.message(format!("{} found", self.sel.len()));
                if self.sel.is_empty() {
                    return Step::Done;
                }
                StState::Base
            }
            (StState::Base, Input::Point(p)) => StState::Second(p),
            (StState::Second(b), Input::Point(p)) => return self.apply(cx, p - b),
            (StState::Second(b), Input::Enter) => return self.apply(cx, b),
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
            StState::Corner2(a) => {
                let r = Aabb::from_points(a, cursor);
                let v = |x: f64, y: f64| crate::model::PolyVertex { p: Vec2 { x, y }, bulge: 0.0 };
                vec![Shape::Polyline {
                    vertices: vec![v(r.min.x, r.min.y), v(r.max.x, r.min.y), v(r.max.x, r.max.y), v(r.min.x, r.max.y)],
                    closed: true,
                    width: 0.0,
                }]
            }
            StState::Second(b) => {
                let mut out = vec![Shape::Line { a: b, b: cursor }];
                out.extend(
                    entities(doc, &self.sel).into_iter().filter_map(|(_, e)| e.shape.stretched(&self.win, cursor - b)),
                );
                out
            }
            _ => vec![],
        }
    }
}

// ------------------------------------------------------------------- MATCHPROP

/// MATCHPROP: copy a source object's properties to destination objects: layer, color,
/// linetype, linetype scale and lineweight; plus text style (text), dimension style
/// (dimensions) and pattern/scale/angle (hatches) between objects of the same kind.
pub struct MatchPropCmd {
    source: Option<crate::model::Entity>,
}

impl MatchPropCmd {
    pub fn new() -> MatchPropCmd {
        MatchPropCmd { source: None }
    }
}

impl Default for MatchPropCmd {
    fn default() -> Self {
        Self::new()
    }
}

/// `dst` with `src`'s matchable properties.
pub fn match_properties(src: &crate::model::Entity, dst: &crate::model::Entity) -> crate::model::Entity {
    let mut e = dst.clone();
    e.layer = src.layer;
    e.color = src.color;
    e.linetype = src.linetype.clone();
    e.ltscale = src.ltscale;
    e.lineweight = src.lineweight;
    match (&src.shape, &mut e.shape) {
        (
            Shape::Text { style: s, .. } | Shape::MText { style: s, .. },
            Shape::Text { style, .. } | Shape::MText { style, .. },
        ) => {
            *style = s.clone();
        }
        (Shape::Dimension { style: s, .. }, Shape::Dimension { style, cache, .. }) => {
            *style = s.clone();
            cache.clear();
        }
        (
            Shape::Hatch { solid: so, pattern: p, angle: a, scale: sc, lines: l, .. },
            Shape::Hatch { solid, pattern, angle, scale, lines, .. },
        ) => {
            (*solid, *pattern, *angle, *scale, *lines) = (*so, p.clone(), *a, *sc, l.clone());
        }
        _ => {}
    }
    e
}

impl Command for MatchPropCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        Step::Next(Prompt::entity("Select source object"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (&self.source, input) {
            (None, Input::Entity { handle, .. }) => {
                self.source = cx.doc.drawing().entities.get(&handle).cloned();
                cx.doc.selection.clear();
                let mut p = Prompt::selection();
                p.message = "Select destination object(s)".into();
                Step::Next(p)
            }
            (Some(src), Input::Enter) => {
                let src = src.clone();
                let sel = cx.doc.take_selection();
                for (h, e) in entities(cx.doc, &sel) {
                    cx.doc.replace_entity(h, match_properties(&src, &e));
                }
                cx.message(format!("Properties matched on {} object(s).", sel.len()));
                Step::Done
            }
            (None, Input::Enter) => Step::Done,
            (None, _) => Step::Next(Prompt::entity("Select source object")),
            (Some(_), _) => {
                let mut p = Prompt::selection();
                p.message = "Select destination object(s)".into();
                Step::Next(p)
            }
        }
    }
}

#[cfg(test)]
mod stretch_tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::{v2, Aabb};
    use crate::model::{Color, PolyVertex, Shape};

    fn run(doc: &mut Document, inputs: &[&str]) -> Processor {
        let mut p = Processor::default();
        for t in inputs {
            p.submit_text(t, doc, None);
        }
        p
    }

    #[test]
    fn stretch_moves_points_inside_the_window() {
        let mut doc = Document::default();
        let v = |x: f64, y: f64| PolyVertex { p: v2(x, y), bulge: 0.0 };
        let rect = doc.add_shape(Shape::Polyline {
            vertices: vec![v(0., 0.), v(10., 0.), v(10., 5.), v(0., 5.)],
            closed: true,
            width: 0.0,
        });
        let line = doc.add_shape(Shape::Line { a: v2(10., 2.), b: v2(20., 2.) });
        let circle = doc.add_shape(Shape::Circle { center: v2(11., 4.), radius: 0.5 });
        let far = doc.add_shape(Shape::Circle { center: v2(50., 50.), radius: 1.0 });
        // Half arc over the chord (10,−1)→(10,−3)… simpler: an arc whose end is inside.
        let arc = doc.add_shape(Shape::Arc { center: v2(5., -5.), radius: 5.0, start: 0.0, end: std::f64::consts::PI });
        // Window around the rectangle's right edge (x 8..12), the circle and the arc's start.
        run(&mut doc, &["stretch", "8,-6", "12,6", "0,0", "@3,0"]);
        let d = doc.drawing();
        let Shape::Polyline { vertices, .. } = &d.entities[&rect].shape else { panic!() };
        let xs: Vec<f64> = vertices.iter().map(|v| v.p.x).collect();
        assert_eq!(xs, vec![0., 13., 13., 0.], "right edge moved, left edge stayed");
        assert_eq!(d.entities[&line].shape, Shape::Line { a: v2(13., 2.), b: v2(20., 2.) });
        assert_eq!(d.entities[&circle].shape, Shape::Circle { center: v2(14., 4.), radius: 0.5 });
        assert_eq!(d.entities[&far].shape, Shape::Circle { center: v2(50., 50.), radius: 1.0 });
        // Arc: start (10,−5) moved to (13,−5), end (0,−5) fixed, same sagitta (5).
        let Shape::Arc { center, radius, .. } = d.entities[&arc].shape else { panic!() };
        let pr = d.entities[&arc].shape.prims()[0];
        assert!(pr.start_point().dist(v2(13., -5.)) < 1e-9 && pr.end_point().dist(v2(0., -5.)) < 1e-9);
        let mid = pr.point(0.5 * (pr.range().0 + pr.range().1));
        assert!((mid.y - 0.0).abs() < 1e-9, "sagitta kept: {mid:?} (center {center:?}, r {radius})");
        // One undo step restores everything.
        doc.undo();
        assert_eq!(doc.drawing().entities[&line].shape, Shape::Line { a: v2(10., 2.), b: v2(20., 2.) });
    }

    #[test]
    fn stretch_uses_a_crossing_preselection() {
        let mut doc = Document::default();
        let line = doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        let w = Aabb::from_points(v2(8., -1.), v2(12., 1.));
        doc.selection = doc.select_rect(w, true).into_iter().collect();
        doc.last_crossing = Some(w);
        run(&mut doc, &["s", "0,0", "0,5"]);
        assert_eq!(doc.drawing().entities[&line].shape, Shape::Line { a: v2(0., 0.), b: v2(10., 5.) });
    }

    #[test]
    fn matchprop_copies_properties() {
        let mut doc = Document::default();
        let src = doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(1., 0.) });
        let mut e = doc.drawing().entities[&src].clone();
        e.color = Color::Aci(3);
        e.lineweight = 50;
        e.linetype = Some("DASHED".into());
        doc.replace_entity(src, e);
        let dst = doc.add_shape(Shape::Circle { center: v2(5., 5.), radius: 1.0 });
        let mut p = run(&mut doc, &["ma"]);
        p.submit_entity(src, v2(0.5, 0.), &mut doc);
        doc.selection.insert(dst);
        p.submit_text("", &mut doc, None);
        let d = &doc.drawing().entities[&dst];
        assert_eq!((d.color, d.lineweight, d.linetype.as_deref()), (Color::Aci(3), 50, Some("DASHED")));
        assert!(matches!(d.shape, Shape::Circle { .. }), "geometry untouched");
    }

    #[test]
    fn grip_modes_cycle_and_copy() {
        let feed = |doc: &mut Document, p: &mut Processor, inputs: &[&str]| {
            for t in inputs {
                p.submit_text(t, doc, None);
            }
        };
        let mut doc = Document::default();
        let mut p = Processor::default();
        let h = doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        doc.selection.insert(h);
        // Hot grip at the start point; Enter → MOVE; move by (0,5).
        p.run_with("GRIP", Box::new(super::GripCmd::new(vec![(h, 0)], v2(0., 0.))), &mut doc);
        feed(&mut doc, &mut p, &["", "0,5"]);
        assert_eq!(doc.drawing().entities[&h].shape, Shape::Line { a: v2(0., 5.), b: v2(10., 5.) });
        // ROTATE (two Enters) about the grip at (0,5) with Copy: 90° and 180° copies.
        p.run_with("GRIP", Box::new(super::GripCmd::new(vec![(h, 0)], v2(0., 5.))), &mut doc);
        feed(&mut doc, &mut p, &["", "", "c", "90", "180", ""]);
        assert_eq!(doc.drawing().entities.len(), 3, "original + two rotated copies");
        assert!(doc.drawing().entities.values().any(|e| {
            matches!(e.shape, Shape::Line { a, b } if a.dist(v2(0., 5.)) < 1e-9 && b.dist(v2(0., 15.)) < 1e-9)
        }));
        // SCALE by 2 about the start grip; one Enter-cycle per mode.
        p.run_with("GRIP", Box::new(super::GripCmd::new(vec![(h, 0)], v2(0., 5.))), &mut doc);
        feed(&mut doc, &mut p, &["", "", "", "2"]);
        assert_eq!(doc.drawing().entities[&h].shape, Shape::Line { a: v2(0., 5.), b: v2(20., 5.) });
    }
}

// ------------------------------------------------------------ BREAK / JOIN / LENGTHEN

/// BREAK: pick the object (the pick is the first break point unless First is chosen), then
/// the second point; `@` (or the same point) splits it there.
pub struct BreakCmd {
    target: Option<Handle>,
    first: Option<Vec2>,
    asking_first: bool,
}

impl BreakCmd {
    pub fn new() -> BreakCmd {
        BreakCmd { target: None, first: None, asking_first: false }
    }

    fn prompt(&self) -> Step {
        Step::Next(match (self.target, self.asking_first) {
            (None, _) => Prompt::entity("Select object"),
            (Some(_), true) => Prompt::point("Specify first break point"),
            (Some(_), false) => {
                let p = Prompt::point("Specify second break point or [First point] (@ = same point)")
                    .keywords(&["First point"]);
                match self.first {
                    Some(f) => p.base(f),
                    None => p,
                }
            }
        })
    }
}

impl Default for BreakCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for BreakCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.target, input) {
            (None, Input::Entity { handle, at }) => {
                if edit::path_info(&cx.doc.drawing().entities[&handle].shape).is_some() {
                    self.target = Some(handle);
                    self.first = Some(at);
                    cx.doc.last_point = Some(at);
                } else {
                    cx.message("That object can't be broken.");
                }
            }
            (Some(_), Input::Keyword("First point")) => self.asking_first = true,
            (Some(_), Input::Point(p)) if self.asking_first => {
                self.first = Some(p);
                self.asking_first = false;
                cx.doc.last_point = Some(p);
            }
            (Some(h), Input::Point(p2)) => {
                let Some(e) = cx.doc.drawing().entities.get(&h).cloned() else { return Step::Done };
                let p1 = self.first.unwrap_or(p2);
                match edit::break_between(&e.shape, p1, p2) {
                    Some(pieces) => {
                        let mut it = pieces.into_iter();
                        match it.next() {
                            Some(first) => cx.doc.replace_entity(h, Entity { shape: first, ..e.clone() }),
                            None => cx.doc.erase(h),
                        }
                        for s in it {
                            cx.doc.add_entity(Entity { shape: s, ..e.clone() });
                        }
                    }
                    None => cx.message("Can't break there (a closed object needs two different points)."),
                }
                return Step::Done;
            }
            (_, Input::Enter) => return Step::Done,
            _ => {}
        }
        self.prompt()
    }
}

/// JOIN: the selected lines, arcs and open polylines become one object (see `edit::join`).
pub struct JoinCmd;

impl Command for JoinCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        match pickfirst(cx) {
            Some(sel) => self.join(cx, sel),
            None => {
                let mut p = Prompt::selection();
                p.message = "Select objects to join".into();
                Step::Next(p)
            }
        }
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Enter => {
                let sel = cx.doc.take_selection();
                self.join(cx, sel)
            }
            _ => Step::Next(Prompt::selection()),
        }
    }
}

impl JoinCmd {
    fn join(&mut self, cx: &mut Ctx, sel: Vec<Handle>) -> Step {
        let ents = entities(cx.doc, &sel);
        if ents.len() < 2 {
            cx.message("Select at least two objects.");
            return Step::Done;
        }
        let shapes: Vec<Shape> = ents.iter().map(|(_, e)| e.shape.clone()).collect();
        let size = shapes.iter().map(|s| s.bbox().size().len()).fold(0.0, f64::max).max(1.0);
        match edit::join(&shapes, size * 1e-7) {
            Some(joined) => {
                let (h0, e0) = ents[0].clone();
                cx.doc.replace_entity(h0, Entity { shape: joined, ..e0 });
                for (h, _) in &ents[1..] {
                    cx.doc.erase(*h);
                }
                cx.message(format!("{} objects joined into 1.", ents.len()));
            }
            None => {
                cx.message("These objects can't be joined (they must be collinear, on one circle, or meet end to end).")
            }
        }
        Step::Done
    }
}

/// LENGTHEN: pick an object to see its length, or choose DElta/Percent/Total and then pick
/// the ends to change (the end nearest each pick moves).
pub struct LengthenCmd {
    mode: Option<edit::LengthenMode>,
    asking: Option<&'static str>,
}

impl LengthenCmd {
    pub fn new() -> LengthenCmd {
        LengthenCmd { mode: None, asking: None }
    }

    fn prompt(&self) -> Step {
        Step::Next(match (self.asking, self.mode) {
            (Some("DElta"), _) => Prompt::new_distance_free("Enter delta length (negative shortens)"),
            (Some("Percent"), _) => Prompt::new_distance_free("Enter percentage length").default_value("100"),
            (Some(_), _) => Prompt::new_distance_free("Specify total length"),
            (None, None) => Prompt::entity("Select an object to measure or [DElta/Percent/Total]")
                .keywords(&["DElta", "Percent", "Total"]),
            (None, Some(_)) => Prompt::entity("Select an object to change"),
        })
    }
}

impl Default for LengthenCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for LengthenCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.asking, input) {
            (None, Input::Keyword(k)) => self.asking = Some(k),
            (Some(k), Input::Distance(v)) => {
                let ok = match k {
                    "DElta" => Some(edit::LengthenMode::Delta(v)),
                    "Percent" if v > 0.0 => Some(edit::LengthenMode::Percent(v)),
                    "Total" if v > 0.0 => Some(edit::LengthenMode::Total(v)),
                    _ => None,
                };
                match ok {
                    Some(m) => {
                        self.mode = Some(m);
                        self.asking = None;
                    }
                    None => cx.message("Enter a positive value."),
                }
            }
            (None, Input::Entity { handle, at }) => {
                let Some(e) = cx.doc.drawing().entities.get(&handle).cloned() else { return self.prompt() };
                match self.mode {
                    None => match edit::path_length(&e.shape) {
                        Some(l) => cx.message(format!("Current length: {}", fmt_len(l))),
                        None => cx.message("That object has no length."),
                    },
                    Some(m) => match edit::lengthen(&e.shape, at, m) {
                        Some(s) => cx.doc.replace_entity(handle, Entity { shape: s, ..e }),
                        None => cx.message("Can't lengthen that object that way."),
                    },
                }
            }
            (_, Input::Enter) => return Step::Done,
            _ => {}
        }
        self.prompt()
    }
}

#[cfg(test)]
mod arraypath_tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::v2;
    use crate::model::Shape;

    #[test]
    fn copies_along_an_arc_aligned() {
        let mut doc = Document::default();
        // Quarter circle of radius 10 from (10,0) to (0,10); a short radial tick at its start.
        let path = doc.add_shape(Shape::Arc {
            center: v2(0., 0.),
            radius: 10.0,
            start: 0.0,
            end: std::f64::consts::FRAC_PI_2,
        });
        let tick = doc.add_shape(Shape::Line { a: v2(10., 0.), b: v2(11., 0.) });
        doc.selection.insert(tick);
        let mut p = Processor::default();
        p.run("ARRAYPATH", &mut doc);
        p.submit_entity(path, v2(7.07, 7.07), &mut doc);
        for t in ["3", "y"] {
            p.submit_text(t, &mut doc, None);
        }
        let ticks: Vec<(crate::geom::Vec2, crate::geom::Vec2)> = doc
            .drawing()
            .entities
            .values()
            .filter_map(|e| match e.shape {
                Shape::Line { a, b } => Some((a, b)),
                _ => None,
            })
            .collect();
        assert_eq!(ticks.len(), 3);
        // Middle copy at 45°, still pointing outward (radial); last at the arc's end.
        let mid = ticks[1];
        let s = 1.0 / 2f64.sqrt();
        assert!(mid.0.dist(v2(10. * s, 10. * s)) < 1e-3 && mid.1.dist(v2(11. * s, 11. * s)) < 1e-3, "{mid:?}");
        assert!(ticks[2].0.dist(v2(0., 10.)) < 1e-3 && ticks[2].1.dist(v2(0., 11.)) < 1e-3, "{:?}", ticks[2]);
    }
}
