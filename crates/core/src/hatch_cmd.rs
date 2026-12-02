//! HATCH: pick internal points (boundary detection) or select closed objects.

use crate::command::{Command, Ctx, Input, Prompt, Step};
use crate::commands::fmt_len;
use crate::document::Document;
use crate::geom::Vec2;
use crate::hatch;
use crate::model::{PolyVertex, Shape};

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
}

impl Default for HatchCmd {
    fn default() -> Self {
        Self::new()
    }
}

/// Shapes that can bound a hatch (curves, including those inside block references).
fn boundary_shapes(doc: &Document) -> Vec<Shape> {
    let d = doc.drawing();
    d.entities
        .values()
        .filter(|e| e.space == doc.active_space && d.is_visible(e))
        .filter(|e| {
            !matches!(e.shape, Shape::Hatch { .. } | Shape::Text { .. } | Shape::MText { .. } | Shape::Point { .. })
        })
        .map(|e| e.shape.clone())
        .collect()
}

impl HatchCmd {
    pub fn new() -> HatchCmd {
        HatchCmd { state: HState::Main, loops: vec![] }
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
            (Main, Input::Point(p)) => match hatch::detect_boundary(&boundary_shapes(cx.doc), p) {
                Some(l) => {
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
