//! LAYOUT, MVIEW, VPSCALE, VPCENTER and PLOT.

use crate::command::{Command, Ctx, Input, Prompt, Step};
use crate::document::Document;
use crate::geom::{v2, Aabb, Vec2};
use crate::layout::{fit_scale, paper_size, parse_scale, scale_label, MODEL};
use crate::model::{Handle, Shape};
use crate::plot::{plot_layout, plot_model, to_pdf, to_svg, PlotOptions};
use std::path::PathBuf;

const PAPERS: &[&str] = &["A4", "A3", "A2", "A1", "A0", "Letter", "Tabloid"];

fn layout_name(doc: &Document, id: u32) -> String {
    if id == MODEL {
        return "Model".into();
    }
    doc.drawing().layouts.iter().find(|l| l.id == id).map_or("?".into(), |l| l.name.clone())
}

// ----------------------------------------------------------------- LAYOUT

#[derive(Clone, Copy, PartialEq)]
enum LoState {
    Option,
    New,
    RenameWhich,
    RenameTo(u32),
    Delete,
    Set,
    Paper,
    Orientation(usize),
}

pub struct LayoutCmd {
    state: LoState,
}

impl Default for LayoutCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl LayoutCmd {
    pub fn new() -> LayoutCmd {
        LayoutCmd { state: LoState::Option }
    }

    fn prompt(&self, doc: &Document) -> Step {
        use LoState::*;
        let cur = layout_name(doc, doc.active_space);
        Step::Next(match self.state {
            Option => Prompt::point("Enter layout option")
                .keywords(&["New", "Rename", "Delete", "Set", "Paper", "?"])
                .default_value("Set"),
            New => {
                let n = (doc.drawing().layouts.len() + 1..)
                    .map(|i| format!("Layout{i}"))
                    .find(|n| doc.layout_by_name(n).is_none())
                    .unwrap();
                Prompt::text("Enter new layout name").default_value(n)
            }
            RenameWhich => Prompt::text("Enter layout to rename").default_value(cur),
            RenameTo(_) => Prompt::text("Enter new layout name"),
            Delete => Prompt::text("Enter layout to delete").default_value(cur),
            Set => Prompt::text("Enter layout to make current (Model for model space)").default_value(cur),
            Paper => Prompt::point("Paper size").keywords(PAPERS).default_value("A3"),
            Orientation(_) => {
                Prompt::point("Orientation").keywords(&["Landscape", "Portrait"]).default_value("Landscape")
            }
        })
    }
}

impl Command for LayoutCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use LoState::*;
        let text = |input: &Input, default: String| match input {
            Input::Text(t) => t.trim().to_string(),
            _ => default,
        };
        let cur = layout_name(cx.doc, cx.doc.active_space);
        match (self.state, &input) {
            (Option, Input::Keyword("New")) => self.state = New,
            (Option, Input::Keyword("Rename")) => self.state = RenameWhich,
            (Option, Input::Keyword("Delete")) => self.state = Delete,
            (Option, Input::Keyword("Set") | Input::Enter) => self.state = Set,
            (Option, Input::Keyword("Paper")) => {
                if cx.doc.active_space == MODEL {
                    cx.message("Switch to a layout first (LAYOUT → Set).");
                    return Step::Done;
                }
                self.state = Paper;
            }
            (Option, Input::Keyword("?")) => {
                let names: Vec<String> = cx
                    .doc
                    .drawing()
                    .layouts
                    .iter()
                    .map(|l| format!("{} ({:.0}×{:.0} mm)", l.name, l.width, l.height))
                    .collect();
                cx.message(format!("Layouts: {}", names.join(", ")));
                return Step::Done;
            }
            (New, i) => {
                let name = text(i, String::new());
                let name = if name.is_empty() {
                    (cx.doc.drawing().layouts.len() + 1..)
                        .map(|i| format!("Layout{i}"))
                        .find(|n| cx.doc.layout_by_name(n).is_none())
                        .unwrap()
                } else {
                    name
                };
                if cx.doc.layout_by_name(&name).is_some() || name.eq_ignore_ascii_case("Model") {
                    cx.message("That name is taken.");
                    return Step::Done;
                }
                let id = cx.doc.add_layout(&name);
                cx.doc.set_active_space(id);
                return Step::Done;
            }
            (RenameWhich, i) => match cx.doc.layout_by_name(&text(i, cur)) {
                Some(id) => self.state = RenameTo(id),
                None => {
                    cx.message("No such layout.");
                    return Step::Done;
                }
            },
            (RenameTo(id), Input::Text(t)) => {
                let t = t.trim().to_string();
                if t.is_empty() || cx.doc.layout_by_name(&t).is_some() || t.eq_ignore_ascii_case("Model") {
                    cx.message("Invalid or duplicate name.");
                } else {
                    cx.doc.update_layout(id, |l| l.name = t);
                }
                return Step::Done;
            }
            (Delete, i) => {
                match cx.doc.layout_by_name(&text(i, cur)) {
                    Some(id) => {
                        if let Err(e) = cx.doc.delete_layout(id) {
                            cx.message(e);
                        }
                    }
                    None => cx.message("No such layout."),
                }
                return Step::Done;
            }
            (Set, i) => {
                let name = text(i, cur);
                let id = if name.eq_ignore_ascii_case("Model") { Some(MODEL) } else { cx.doc.layout_by_name(&name) };
                match id {
                    Some(id) => {
                        cx.doc.set_active_space(id);
                    }
                    None => cx.message("No such layout."),
                }
                return Step::Done;
            }
            (Paper, Input::Keyword(k)) => self.state = Orientation(PAPERS.iter().position(|p| p == k).unwrap()),
            (Paper, Input::Enter) => self.state = Orientation(1),
            (Orientation(i), input) => {
                let landscape = !matches!(input, Input::Keyword("Portrait"));
                let (w, h) = paper_size(PAPERS[i], landscape).unwrap();
                let id = cx.doc.active_space;
                cx.doc.update_layout(id, |l| (l.width, l.height) = (w, h));
                return Step::Done;
            }
            _ => cx.message("Invalid input."),
        }
        self.prompt(cx.doc)
    }

    fn transactional(&self) -> bool {
        true
    }
}

// ------------------------------------------------------------------ MVIEW

pub struct MViewCmd {
    first: Option<Vec2>,
}

impl Default for MViewCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl MViewCmd {
    pub fn new() -> MViewCmd {
        MViewCmd { first: None }
    }

    /// A viewport over `r` showing the whole model.
    fn viewport(doc: &Document, r: Aabb) -> Shape {
        let ext = doc.drawing().extents_in(MODEL).unwrap_or(Aabb::from_points(v2(0., 0.), v2(100., 100.)));
        let (w, h) = (r.size().x, r.size().y);
        Shape::Viewport {
            center: r.center(),
            width: w,
            height: h,
            view_center: ext.center(),
            scale: fit_scale(ext, w * 0.95, h * 0.95),
        }
    }
}

impl Command for MViewCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        if cx.doc.active_space == MODEL {
            cx.message("Viewports go on a layout: switch with LAYOUT → Set or the tabs.");
            return Step::Done;
        }
        Step::Next(Prompt::point("Specify corner of viewport").keywords(&["Fit"]))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let rect = match (self.first, input) {
            (None, Input::Keyword("Fit")) => {
                let l = cx.doc.drawing().layouts.iter().find(|l| l.id == cx.doc.active_space).cloned();
                let Some(l) = l else { return Step::Done };
                Aabb::from_points(v2(10., 10.), v2(l.width - 10.0, l.height - 10.0))
            }
            (None, Input::Point(p)) => {
                self.first = Some(p);
                return Step::Next(Prompt::point("Specify opposite corner").base(p));
            }
            (Some(a), Input::Point(b)) if (a.x - b.x).abs() > 1e-6 && (a.y - b.y).abs() > 1e-6 => {
                Aabb::from_points(a, b)
            }
            _ => return Step::Done,
        };
        let vp = Self::viewport(cx.doc, rect);
        cx.doc.add_shape(vp);
        Step::Done
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        match self.first {
            Some(a) if (a.x - cursor.x).abs() > 1e-6 && (a.y - cursor.y).abs() > 1e-6 => {
                vec![Self::viewport(doc, Aabb::from_points(a, cursor))]
            }
            _ => vec![],
        }
    }
}

// -------------------------------------------------------- VPSCALE/VPCENTER

pub struct VpEditCmd {
    center_mode: bool,
    target: Option<Handle>,
}

impl VpEditCmd {
    pub fn new(center_mode: bool) -> VpEditCmd {
        VpEditCmd { center_mode, target: None }
    }
}

impl Command for VpEditCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        // Pickfirst: a single selected viewport.
        let sel: Vec<Handle> = cx.doc.selection.iter().copied().collect();
        if let [h] = sel.as_slice() {
            if matches!(cx.doc.drawing().entities[h].shape, Shape::Viewport { .. }) {
                self.target = Some(*h);
                cx.doc.selection.clear();
                return self.next(cx);
            }
        }
        Step::Next(Prompt::entity("Select viewport"))
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.target, input) {
            (None, Input::Entity { handle, .. }) => {
                if matches!(cx.doc.drawing().entities[&handle].shape, Shape::Viewport { .. }) {
                    self.target = Some(handle);
                    return self.next(cx);
                }
                cx.message("That is not a viewport.");
                Step::Next(Prompt::entity("Select viewport"))
            }
            (Some(h), input) => {
                let mut e = cx.doc.drawing().entities[&h].clone();
                if let Shape::Viewport { center, view_center, scale, .. } = &mut e.shape {
                    match input {
                        Input::Text(t) if !self.center_mode => match parse_scale(&t) {
                            Some(k) => *scale = k,
                            None => {
                                cx.message("Enter a scale like 1:50, 2:1 or 0.02.");
                                return self.next(cx);
                            }
                        },
                        Input::Point(p) if self.center_mode => {
                            // Paper point → model point under it becomes the new view center.
                            let inv = 1.0 / *scale;
                            *view_center += (p - *center) * inv;
                        }
                        _ => return Step::Done,
                    }
                }
                cx.doc.replace_entity(h, e);
                Step::Done
            }
            (None, _) => Step::Done,
        }
    }
}

impl VpEditCmd {
    fn next(&self, cx: &mut Ctx) -> Step {
        let Some(Shape::Viewport { scale, .. }) = self.target.map(|h| cx.doc.drawing().entities[&h].shape.clone())
        else {
            return Step::Done;
        };
        Step::Next(if self.center_mode {
            Prompt::point("Pick the new view center inside the viewport")
        } else {
            Prompt::text("Enter viewport scale (1:50, 2:1, or a factor)").default_value(scale_label(scale))
        })
    }
}

// ------------------------------------------------------------------- PLOT

#[derive(Clone, Copy)]
enum PlState {
    File,
    Paper,
    Orientation(usize),
    Scale(usize, bool),
    Mono(Option<(usize, bool, Option<f64>)>),
}

pub struct PlotCmd {
    state: PlState,
    path: PathBuf,
}

impl Default for PlotCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl PlotCmd {
    pub fn new() -> PlotCmd {
        PlotCmd { state: PlState::File, path: PathBuf::new() }
    }

    fn prompt(&self, doc: &Document) -> Step {
        Step::Next(match self.state {
            PlState::File => {
                let def = doc
                    .path
                    .as_ref()
                    .map(|p| p.with_extension("pdf").display().to_string())
                    .unwrap_or_else(|| "plot.pdf".into());
                Prompt::text("Enter plot file name (.pdf or .svg)").default_value(def)
            }
            PlState::Paper => Prompt::point("Paper size").keywords(PAPERS).default_value("A3"),
            PlState::Orientation(_) => {
                Prompt::point("Orientation").keywords(&["Landscape", "Portrait"]).default_value("Landscape")
            }
            PlState::Scale(..) => Prompt::text("Plot scale (1:50, 2:1, factor) or Fit").default_value("Fit"),
            PlState::Mono(_) => Prompt::point("Plot in black only?").keywords(&["Yes", "No"]).default_value("No"),
        })
    }

    fn write(&self, cx: &mut Ctx, model: Option<(usize, bool, Option<f64>)>, mono: bool) -> Step {
        let opts = PlotOptions { monochrome: mono };
        let d = cx.doc.drawing();
        let job = match model {
            Some((paper, landscape, scale)) => {
                let Some(area) = d.extents_in(MODEL) else {
                    cx.message("Nothing to plot.");
                    return Step::Done;
                };
                let size = paper_size(PAPERS[paper], landscape).unwrap();
                let (job, k) = plot_model(d, area, size, scale, opts);
                cx.message(format!(
                    "Plotting model space at {} on {} {}.",
                    scale_label(k),
                    PAPERS[paper],
                    if landscape { "landscape" } else { "portrait" }
                ));
                job
            }
            None => match plot_layout(d, cx.doc.active_space, opts) {
                Some(j) => j,
                None => return Step::Done,
            },
        };
        let svg = self.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        let bytes = if svg { to_svg(&job).into_bytes() } else { to_pdf(&job) };
        match std::fs::write(&self.path, bytes) {
            Ok(()) => cx.message(format!("Plot written to {}", self.path.display())),
            Err(e) => cx.message(format!("Cannot write {}: {e}", self.path.display())),
        }
        Step::Done
    }
}

impl Command for PlotCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use PlState::*;
        match (self.state, input) {
            (File, input) => {
                let p = match input {
                    Input::Text(t) => PathBuf::from(t.trim().trim_matches('"')),
                    _ => cx.doc.path.as_ref().map(|p| p.with_extension("pdf")).unwrap_or_else(|| "plot.pdf".into()),
                };
                self.path = if p.extension().is_none() { p.with_extension("pdf") } else { p };
                self.state = if cx.doc.active_space == MODEL { Paper } else { Mono(None) };
            }
            (Paper, Input::Keyword(k)) => self.state = Orientation(PAPERS.iter().position(|p| *p == k).unwrap()),
            (Paper, Input::Enter) => self.state = Orientation(1),
            (Orientation(p), i) => self.state = Scale(p, !matches!(i, Input::Keyword("Portrait"))),
            (Scale(p, l), i) => {
                let scale = match i {
                    Input::Text(t) if !t.trim().eq_ignore_ascii_case("fit") => match parse_scale(&t) {
                        Some(k) => Some(k),
                        None => {
                            cx.message("Enter a scale like 1:50, 2:1, 0.5, or Fit.");
                            return self.prompt(cx.doc);
                        }
                    },
                    _ => None,
                };
                self.state = Mono(Some((p, l, scale)));
            }
            (Mono(m), i) => return self.write(cx, m, matches!(i, Input::Keyword("Yes"))),
            _ => {}
        }
        self.prompt(cx.doc)
    }

    fn transactional(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::v2;
    use crate::model::Shape;

    #[test]
    fn layouts_viewports_and_plots() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        for t in ["c", "0,0", "50", "layout", "new", "Sheet A", "layout", "p", "a4", "p"] {
            p.submit_text(t, &mut doc, None);
        }
        let id = doc.layout_by_name("sheet a").unwrap();
        assert_eq!(doc.active_space, id);
        let l = doc.drawing().layouts.iter().find(|l| l.id == id).unwrap();
        assert_eq!((l.width, l.height), (210.0, 297.0));
        for t in ["mv", "f"] {
            p.submit_text(t, &mut doc, None);
        }
        let vp = *doc.drawing().entities.iter().find(|(_, e)| matches!(e.shape, Shape::Viewport { .. })).unwrap().0;
        assert_eq!(doc.drawing().entities[&vp].space, id);
        doc.selection.insert(vp);
        for t in ["vpscale", "1:2"] {
            p.submit_text(t, &mut doc, None);
        }
        let Shape::Viewport { scale, view_center, .. } = doc.drawing().entities[&vp].shape else { panic!() };
        assert_eq!((scale, view_center), (0.5, v2(0., 0.)));
        // Picking/selection only sees the active space: the model circle is invisible here.
        assert!(doc.pick(v2(50., 0.), 1.0).is_none());

        let dir = std::env::temp_dir();
        let pdf = dir.join(format!("lwk-plot-{}.pdf", std::process::id()));
        for t in ["plot", &pdf.display().to_string(), "y"] {
            p.submit_text(t, &mut doc, None);
        }
        assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF"));
        // Back to model space and plot at 1:1 to SVG.
        for t in ["layout", "s", "model"] {
            p.submit_text(t, &mut doc, None);
        }
        assert_eq!(doc.active_space, 0);
        let svg = dir.join(format!("lwk-plot-{}.svg", std::process::id()));
        for t in ["plot", &svg.display().to_string(), "a3", "", "1:1", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let s = std::fs::read_to_string(&svg).unwrap();
        assert!(s.contains("width=\"420mm\""));
        assert!(p.log.iter().any(|l| l.contains("1:1")), "{:?}", p.log);
        let _ = (std::fs::remove_file(pdf), std::fs::remove_file(svg));
    }
}
