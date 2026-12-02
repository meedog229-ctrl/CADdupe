//! HATCH: pick internal points (boundary detection) or select closed objects.

use crate::command::{Command, Ctx, Input, Prompt, Step};
use crate::commands::fmt_len;
use crate::document::Document;
use crate::geom::{v2, Aabb, Vec2};
use crate::hatch;
use crate::model::{Handle, PolyVertex, Shape};

#[derive(Clone, Copy, PartialEq)]
enum HState {
    Main,
    Pattern,
    Scale,
    Angle,
    Select,
}

pub struct HatchCmd {
    state: HState,
    loops: Vec<Vec<PolyVertex>>,
    /// Objects the boundary came from (the new hatch is associative with them).
    assoc: Vec<Handle>,
}

impl Default for HatchCmd {
    fn default() -> Self {
        Self::new()
    }
}

/// Shapes that can bound a hatch (curves, including those inside block references).
/// Visible boundary candidates of the active space whose boxes touch `region`.
fn boundary_shapes(doc: &Document, region: Aabb) -> Vec<Shape> {
    boundary_candidates(doc, region).into_iter().map(|(_, s)| s).collect()
}

fn boundary_candidates(doc: &Document, region: Aabb) -> Vec<(Handle, Shape)> {
    let d = doc.drawing();
    let mut handles: Vec<_> = doc.index().query(region).collect();
    handles.sort_unstable();
    handles
        .into_iter()
        .filter_map(|h| d.entities.get(&h).map(|e| (h, e)))
        .filter(|(_, e)| e.space == doc.active_space && d.is_visible(e))
        .filter(|(_, e)| {
            !matches!(e.shape, Shape::Hatch { .. } | Shape::Text { .. } | Shape::MText { .. } | Shape::Point { .. })
        })
        .map(|(h, e)| (h, e.shape.clone()))
        .collect()
}

/// The objects a detected boundary runs along: every candidate that a loop vertex lies on
/// (detected loops are made of points on the curves and their crossings).
fn boundary_sources(doc: &Document, loops: &[Vec<PolyVertex>]) -> Vec<Handle> {
    let pts: Vec<Vec2> = loops.iter().flatten().map(|v| v.p).collect();
    let Some(bb) = pts.iter().map(|p| Aabb::around(*p, 0.0)).reduce(Aabb::union) else { return vec![] };
    let tol = bb.size().len().max(1.0) * 1e-7;
    boundary_candidates(doc, bb.inflate(tol))
        .into_iter()
        .filter(|(_, s)| {
            let b = s.bbox().inflate(tol);
            pts.iter().filter(|p| b.contains_point(**p)).any(|p| s.distance_to(*p) <= tol)
        })
        .map(|(h, _)| h)
        .collect()
}

/// Boundary detection that grows outward from the pick point instead of building the
/// planar graph of the whole drawing.
///
/// Only objects whose boxes touch a square `R` around the point take part. If the loop
/// found lies strictly inside `R`, it is the answer for the whole drawing too: every object
/// left out is disjoint from `R`, so none can cut that face, sit in it as an island, or join
/// one of its dangling edges into a cycle through it. Otherwise `R` grows ×4 until it
/// covers the drawing, where the result is exact by definition.
pub fn boundary_at(doc: &Document, p: Vec2) -> Option<Vec<Vec<PolyVertex>>> {
    // The index's root box bounds the active space's objects (it may be larger: it covers
    // every space and hidden layers), which is all both uses below need.
    let ext = doc.index().bounds()?;
    // Quick rejections: an enclosed point is inside the extents, and a ray from it in any
    // direction must cross some boundary candidate before leaving the drawing.
    if !ext.contains_point(p) {
        return None;
    }
    let far = ext.size().len() * 2.0;
    for dir in [v2(1., 0.), v2(-1., 0.), v2(0., 1.), v2(0., -1.)] {
        let ray = crate::curve::Prim::Seg(p, p + dir * far);
        let hit = boundary_shapes(doc, Aabb::from_points(p, p + dir * far))
            .iter()
            .any(|s| s.prims().iter().any(|pr| !crate::curve::intersect(&ray, pr).is_empty()));
        if !hit {
            return None;
        }
    }
    let mut half = (ext.size().len() / 64.0).max(1e-6);
    loop {
        let region = Aabb::around(p, half);
        let everything = region.contains(&ext);
        let found = hatch::detect_boundary(&boundary_shapes(doc, region), p);
        if everything {
            return found;
        }
        if let Some(loops) = &found {
            let outer = Shape::Polyline { vertices: loops[0].clone(), closed: true, width: 0.0 }.bbox();
            if region.inflate(-half * 1e-6).contains(&outer) {
                return found;
            }
        }
        half *= 4.0;
    }
}

impl HatchCmd {
    pub fn new() -> HatchCmd {
        HatchCmd { state: HState::Main, loops: vec![], assoc: vec![] }
    }

    fn prompt(&self, doc: &Document) -> Step {
        Step::Next(match self.state {
            HState::Main => Prompt::point(format!(
                "Pick internal point [{} scale {} angle {}°]",
                doc.hatch_pattern,
                fmt_len(doc.hatch_scale),
                crate::commands::fmt_deg(doc.hatch_angle)
            ))
            .keywords(&["Select", "Pattern", "sCale", "Angle"]),
            HState::Pattern => Prompt::text("Enter a pattern name or [?]").default_value(doc.hatch_pattern.clone()),
            HState::Scale => {
                Prompt::new_distance_free("Specify a scale for the pattern").default_value(fmt_len(doc.hatch_scale))
            }
            HState::Angle => {
                let mut p = Prompt::new_distance_free("Specify an angle for the pattern (degrees)");
                p.default = Some(crate::commands::fmt_deg(doc.hatch_angle));
                p
            }
            HState::Select => {
                let mut p = Prompt::selection();
                p.message = "Select closed objects".into();
                p
            }
        })
    }

    fn create(&mut self, cx: &mut Ctx) -> Step {
        if self.loops.is_empty() {
            return Step::Done;
        }
        let d = &*cx.doc;
        let solid = d.hatch_pattern.eq_ignore_ascii_case("SOLID");
        let lines = if solid {
            vec![]
        } else {
            hatch::builtin_lines(&d.hatch_pattern, d.hatch_angle, d.hatch_scale).unwrap_or_default()
        };
        let shape = Shape::Hatch {
            loops: std::mem::take(&mut self.loops),
            solid,
            pattern: d.hatch_pattern.to_uppercase(),
            angle: d.hatch_angle,
            scale: d.hatch_scale,
            lines,
            assoc: std::mem::take(&mut self.assoc),
        };
        // A pattern so fine it would produce millions of lines is refused, as CAD programs do.
        if !solid
            && hatch::pattern_segments(
                &shape.hatch_polygons(),
                match &shape {
                    Shape::Hatch { lines, .. } => lines,
                    _ => unreachable!(),
                },
                200_000,
            )
            .is_none()
        {
            cx.message("Hatch pattern too dense for this area; increase the scale.");
            return Step::Done;
        }
        cx.doc.add_shape(shape);
        Step::Done
    }
}

impl Command for HatchCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use HState::*;
        match (self.state, input) {
            (Main, Input::Point(p)) => match boundary_at(cx.doc, p) {
                Some(l) => {
                    for h in boundary_sources(cx.doc, &l) {
                        if !self.assoc.contains(&h) {
                            self.assoc.push(h);
                        }
                    }
                    cx.message(format!("Boundary found ({} loop(s), {} island(s)).", l.len(), l.len() - 1));
                    self.loops.extend(l);
                }
                None => cx.message("No closed boundary around that point."),
            },
            (Main, Input::Keyword("Select")) => self.state = Select,
            (Main, Input::Keyword("Pattern")) => self.state = Pattern,
            (Main, Input::Keyword("sCale")) => self.state = Scale,
            (Main, Input::Keyword("Angle")) => self.state = Angle,
            (Main, Input::Enter) => return self.create(cx),
            (Pattern, Input::Text(t)) => {
                let t = t.trim();
                if t == "?" {
                    let list: Vec<String> = hatch::builtin_names().iter().map(|(n, d)| format!("{n} ({d})")).collect();
                    cx.message(list.join(", "));
                    return self.prompt(cx.doc);
                }
                if t.eq_ignore_ascii_case("SOLID") || hatch::builtin_lines(t, 0.0, 1.0).is_some() {
                    cx.doc.hatch_pattern = t.to_uppercase();
                } else {
                    cx.message(format!("Unknown pattern \"{t}\". Type ? for the list."));
                    return self.prompt(cx.doc);
                }
                self.state = Main;
            }
            (Scale, Input::Distance(s)) if s > 0.0 => {
                cx.doc.hatch_scale = s;
                self.state = Main;
            }
            (Angle, Input::Distance(a)) => {
                cx.doc.hatch_angle = a.to_radians();
                self.state = Main;
            }
            (Pattern | Scale | Angle, Input::Enter) => self.state = Main,
            (Select, Input::Enter) => {
                let sel = cx.doc.take_selection();
                let shapes: Vec<Shape> =
                    sel.iter().filter_map(|h| cx.doc.drawing().entities.get(h)).map(|e| e.shape.clone()).collect();
                // Each closed object selected becomes a loop the hatch follows.
                let tol = shapes.iter().map(|s| s.bbox().size().len()).fold(0.0, f64::max).max(1e-9) * 1e-4;
                for (h, s) in sel.iter().zip(&shapes) {
                    if !hatch::loops_from_shapes(std::slice::from_ref(s), tol).is_empty() && !self.assoc.contains(h) {
                        self.assoc.push(*h);
                    }
                }
                let size = shapes.iter().map(|s| s.bbox().size().len()).fold(0.0, f64::max);
                let l = hatch::loops_from_shapes(&shapes, (size * 1e-4).max(1e-9));
                if l.len() < shapes.len() {
                    cx.message(format!("{} object(s) are not closed and were ignored.", shapes.len() - l.len()));
                }
                self.loops.extend(l);
                return self.create(cx);
            }
            _ => cx.message("Invalid input."),
        }
        self.prompt(cx.doc)
    }

    fn preview(&self, _cursor: Vec2, _doc: &Document) -> Vec<Shape> {
        self.loops.iter().map(|l| Shape::Polyline { vertices: l.clone(), closed: true, width: 0.0 }).collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::v2;
    use crate::model::Shape;

    /// The neighbourhood search must agree with detection over the whole drawing, including
    /// loops much larger than the first search square and islands far from the pick point.
    #[test]
    fn local_boundary_search_matches_global() {
        let mut doc = Document::default();
        let l = |a: (f64, f64), b: (f64, f64)| Shape::Line { a: v2(a.0, a.1), b: v2(b.0, b.1) };
        doc.add_shape(l((0., 0.), (1000., 0.))); // big frame made of four lines
        doc.add_shape(l((1000., 0.), (1000., 800.)));
        doc.add_shape(l((1000., 800.), (0., 800.)));
        doc.add_shape(l((0., 800.), (0., 0.)));
        doc.add_shape(Shape::Circle { center: v2(900., 700.), radius: 20. }); // far island
        for i in 0..20 {
            for j in 0..20 {
                let c = v2(100. + i as f64 * 20., 100. + j as f64 * 20.);
                doc.add_shape(Shape::Circle { center: c, radius: 4. });
            }
        }
        doc.add_shape(l((50., 50.), (60., 60.))); // dangling
        let all: Vec<Shape> = doc.drawing().entities.values().map(|e| e.shape.clone()).collect();
        for pick in [v2(5., 5.), v2(101., 100.), v2(110., 110.), v2(900., 700.), v2(950., 750.), v2(-5., 5.)] {
            let norm = |r: Option<Vec<Vec<crate::model::PolyVertex>>>| {
                r.map(|mut ls| {
                    ls[1..].sort_by(|a, b| a[0].p.x.total_cmp(&b[0].p.x).then(a[0].p.y.total_cmp(&b[0].p.y)));
                    ls.iter().map(|l| l.len()).collect::<Vec<_>>()
                })
            };
            assert_eq!(
                norm(super::boundary_at(&doc, pick)),
                norm(crate::hatch::detect_boundary(&all, pick)),
                "pick {pick:?}"
            );
        }
        assert_eq!(super::boundary_at(&doc, v2(5., 5.)).unwrap().len(), 402, "frame + 401 islands");
    }

    #[test]
    fn hatch_pick_point_with_island_and_select_mode() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        for t in ["pl", "0,0", "20,0", "20,10", "0,10", "c", "c", "10,5", "2"] {
            p.submit_text(t, &mut doc, None);
        }
        for t in ["h", "p", "cross", "c", "0.5"] {
            p.submit_text(t, &mut doc, None);
        }
        p.submit_point(v2(3., 3.), &mut doc);
        p.submit_text("", &mut doc, None);
        let h = doc.drawing().entities.values().last().unwrap().shape.clone();
        let Shape::Hatch { loops, pattern, scale, .. } = &h else { panic!("{h:?}") };
        assert_eq!((loops.len(), pattern.as_str(), *scale), (2, "CROSS", 0.5));
        assert_eq!(h.distance_to(v2(3., 3.)), 0.0, "inside the hatch picks it");
        assert!(h.distance_to(v2(10., 5.)) > 0.5, "the island is a hole");
        // Select-objects mode on the circle, solid.
        let circle = *doc.drawing().entities.keys().nth(1).unwrap();
        doc.selection.insert(circle);
        for t in ["h", "p", "solid", "s"] {
            p.submit_text(t, &mut doc, None);
        }
        // The circle is pre-selected, so Enter finishes the selection.
        p.submit_text("", &mut doc, None);
        let Shape::Hatch { solid, loops, .. } = &doc.drawing().entities.values().last().unwrap().shape else {
            panic!()
        };
        assert!(*solid && loops.len() == 1);
    }
}

#[cfg(test)]
mod assoc_tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::v2;
    use crate::model::{PolyVertex, Shape};

    fn run(doc: &mut Document, p: &mut Processor, inputs: &[&str]) {
        for t in inputs {
            p.submit_text(t, doc, None);
        }
    }

    fn hatch_box(doc: &Document) -> crate::geom::Aabb {
        let e = doc.drawing().entities.values().find(|e| matches!(e.shape, Shape::Hatch { .. })).unwrap();
        e.shape.bbox()
    }

    fn assoc(doc: &Document) -> usize {
        doc.drawing()
            .entities
            .values()
            .find_map(|e| match &e.shape {
                Shape::Hatch { assoc, .. } => Some(assoc.len()),
                _ => None,
            })
            .unwrap()
    }

    #[test]
    fn hatch_follows_its_boundary() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let v = |x: f64, y: f64| PolyVertex { p: v2(x, y), bulge: 0.0 };
        let rect = doc.add_shape(Shape::Polyline {
            vertices: vec![v(0., 0.), v(10., 0.), v(10., 10.), v(0., 10.)],
            closed: true,
            width: 0.0,
        });
        run(&mut doc, &mut p, &["hatch", "5,5", ""]);
        assert_eq!(assoc(&doc), 1);
        // STRETCH the right side: the hatch widens with it, in the same undo step.
        run(&mut doc, &mut p, &["stretch", "8,-1", "12,11", "0,0", "5,0"]);
        let b = hatch_box(&doc);
        assert!((b.max.x - 15.0).abs() < 1e-9, "{b:?}");
        doc.undo();
        assert!((hatch_box(&doc).max.x - 10.0).abs() < 1e-9, "one undo restores both");
        // MOVE only the boundary: the hatch goes with it.
        doc.selection.insert(rect);
        run(&mut doc, &mut p, &["move", "0,0", "100,0"]);
        assert!((hatch_box(&doc).min.x - 100.0).abs() < 1e-9);
        assert_eq!(assoc(&doc), 1);
        // MOVE only the hatch: it stops following.
        let h = *doc.drawing().entities.iter().find(|(_, e)| matches!(e.shape, Shape::Hatch { .. })).unwrap().0;
        doc.selection.insert(h);
        run(&mut doc, &mut p, &["move", "0,0", "0,50"]);
        assert_eq!(assoc(&doc), 0, "edited on its own → not associative");
    }

    #[test]
    fn picked_boundary_of_lines_follows_too() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let l = |a: (f64, f64), b: (f64, f64)| Shape::Line { a: v2(a.0, a.1), b: v2(b.0, b.1) };
        // Four overshooting lines make a 10×10 square around (5,5).
        doc.add_shape(l((-2., 0.), (12., 0.)));
        let right = doc.add_shape(l((10., -2.), (10., 12.)));
        doc.add_shape(l((12., 10.), (-2., 10.)));
        doc.add_shape(l((0., 12.), (0., -2.)));
        doc.add_shape(Shape::Circle { center: v2(50., 50.), radius: 1.0 }); // unrelated
        run(&mut doc, &mut p, &["hatch", "5,5", ""]);
        assert_eq!(assoc(&doc), 4, "the four lines, not the far circle");
        // Move the right line 1 to the right (still crossing the others): 11 wide now.
        doc.selection.insert(right);
        run(&mut doc, &mut p, &["move", "0,0", "1,0"]);
        let b = hatch_box(&doc);
        assert!((b.max.x - 11.0).abs() < 1e-9 && b.min.x.abs() < 1e-9, "{b:?}");
        assert_eq!(assoc(&doc), 4);
        // Erasing a boundary line leaves the hatch alone, no longer associative.
        let before = hatch_box(&doc);
        doc.erase(right);
        assert_eq!(hatch_box(&doc), before);
        assert_eq!(assoc(&doc), 0);
    }
}
