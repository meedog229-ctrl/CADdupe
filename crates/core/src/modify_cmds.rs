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
            (FilState::First, false) => Prompt::entity("Select first line").keywords(&["Polyline", "Radius"]),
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
            (FilState::Second(..), _) => Prompt::entity("Select second line"),
            (FilState::Poly, _) => Prompt::entity("Select 2D polyline"),
        })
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
                if Self::line_of(cx.doc, handle).is_some() {
                    Second(handle, at)
                } else {
                    cx.message("Select a line (use Polyline for polyline corners).");
                    First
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

/// Stretch one grip (possibly shared by several selected objects) to a new point.
pub struct GripCmd {
    targets: Vec<(Handle, usize)>,
    base: Vec2,
}

impl GripCmd {
    pub fn new(targets: Vec<(Handle, usize)>, base: Vec2) -> GripCmd {
        GripCmd { targets, base }
    }

    fn moved(&self, doc: &Document, p: Vec2) -> Vec<(Handle, Entity)> {
        self.targets
            .iter()
            .filter_map(|&(h, i)| {
                let e = doc.drawing().entities.get(&h)?;
                let mut shape = e.shape.with_grip_moved(i, p)?;
                doc.drawing().resolve(&mut shape); // regenerate dimension/block graphics for the preview
                Some((h, Entity { shape, ..e.clone() }))
            })
            .collect()
    }
}

impl Command for GripCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        cx.doc.last_point = Some(self.base);
        Step::Next(Prompt::point("** STRETCH ** Specify stretch point").base(self.base))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        if let Input::Point(p) = input {
            for (h, e) in self.moved(cx.doc, p) {
                cx.doc.replace_entity(h, e);
            }
        }
        Step::Done
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        self.moved(doc, cursor).into_iter().map(|(_, e)| e.shape).collect()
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
