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
            frozen: vec![],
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
    Confirm,
}

pub struct PlotCmd {
    state: PlState,
    path: PathBuf,
    /// PREVIEW: show the plot instead of asking for a file first.
    preview_only: bool,
    job: Option<crate::plot::PlotJob>,
}

impl Default for PlotCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl PlotCmd {
    pub fn new() -> PlotCmd {
        PlotCmd { state: PlState::File, path: PathBuf::new(), preview_only: false, job: None }
    }

    /// PREVIEW: the PLOT questions without the file name, ending in the preview window
    /// (which can still write the plot).
    pub fn preview() -> PlotCmd {
        PlotCmd { preview_only: true, ..PlotCmd::new() }
    }

    fn default_path(doc: &Document) -> PathBuf {
        doc.path.as_ref().map(|p| p.with_extension("pdf")).unwrap_or_else(|| "plot.pdf".into())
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
            PlState::Confirm => {
                Prompt::point("Plot now? (Preview shows it first)").keywords(&["Yes", "Preview"]).default_value("Yes")
            }
            PlState::Mono(_) => Prompt::point("Plot style table")
                .keywords(&["None", "Monochrome", "Grayscale", "Pens"])
                .default_value(if doc.drawing().pens.is_empty() { "None" } else { "Pens" }),
        })
    }

    /// Build the plot, then preview it, ask, or write it.
    fn write(
        &mut self,
        cx: &mut Ctx,
        model: Option<(usize, bool, Option<f64>)>,
        styles: crate::plot::PlotStyles,
    ) -> Step {
        let Some(job) = self.build(cx, model, styles) else { return Step::Done };
        if self.preview_only {
            cx.requests.push(crate::command::Request::PlotPreview { job, path: self.path.clone() });
            return Step::Done;
        }
        self.job = Some(job);
        self.state = PlState::Confirm;
        self.prompt(cx.doc)
    }

    fn save(&self, cx: &mut Ctx, job: &crate::plot::PlotJob) -> Step {
        let svg = self.path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"));
        let bytes = if svg { to_svg(job).into_bytes() } else { to_pdf(job) };
        match std::fs::write(&self.path, bytes) {
            Ok(()) => cx.message(format!("Plot written to {}", self.path.display())),
            Err(e) => cx.message(format!("Cannot write {}: {e}", self.path.display())),
        }
        Step::Done
    }

    fn build(
        &self,
        cx: &mut Ctx,
        model: Option<(usize, bool, Option<f64>)>,
        styles: crate::plot::PlotStyles,
    ) -> Option<crate::plot::PlotJob> {
        let opts = PlotOptions { styles };
        let d = cx.doc.drawing();
        let job = match model {
            Some((paper, landscape, scale)) => {
                let Some(area) = d.extents_in(MODEL) else {
                    cx.message("Nothing to plot.");
                    return None;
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
            None => plot_layout(d, cx.doc.active_space, opts)?,
        };
        Some(job)
    }
}

impl Command for PlotCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        if self.preview_only {
            self.path = Self::default_path(cx.doc);
            self.state = if cx.doc.active_space == MODEL { PlState::Paper } else { PlState::Mono(None) };
        }
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use PlState::*;
        match (self.state, input) {
            (File, input) => {
                let p = match input {
                    Input::Text(t) => PathBuf::from(t.trim().trim_matches('"')),
                    _ => Self::default_path(cx.doc),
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
            (Mono(m), i) => {
                use crate::plot::PlotStyles as S;
                let styles = match i {
                    Input::Keyword("Monochrome") => S::Monochrome,
                    Input::Keyword("Grayscale") => S::Grayscale,
                    Input::Keyword("Pens") => S::Pens,
                    Input::Keyword(_) => S::None,
                    _ if cx.doc.drawing().pens.is_empty() => S::None,
                    _ => S::Pens,
                };
                return self.write(cx, m, styles);
            }
            (Confirm, i) => {
                let Some(job) = self.job.take() else { return Step::Done };
                if matches!(i, Input::Keyword("Preview")) {
                    cx.requests.push(crate::command::Request::PlotPreview { job, path: self.path.clone() });
                    return Step::Done;
                }
                return self.save(cx, &job);
            }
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
        for t in ["plot", &pdf.display().to_string(), "m", ""] {
            p.submit_text(t, &mut doc, None);
        }
        assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF"));
        // Back to model space and plot at 1:1 to SVG.
        for t in ["layout", "s", "model"] {
            p.submit_text(t, &mut doc, None);
        }
        assert_eq!(doc.active_space, 0);
        let svg = dir.join(format!("lwk-plot-{}.svg", std::process::id()));
        for t in ["plot", &svg.display().to_string(), "a3", "", "1:1", "", ""] {
            p.submit_text(t, &mut doc, None);
        }
        let s = std::fs::read_to_string(&svg).unwrap();
        assert!(s.contains("width=\"420mm\""));
        assert!(p.log.iter().any(|l| l.contains("1:1")), "{:?}", p.log);
        let _ = (std::fs::remove_file(pdf), std::fs::remove_file(svg));
    }
}

// ------------------------------------------------------------------- VPLAYER

/// VPLAYER: freeze or thaw layers in viewports only. Layer names are comma-separated and
/// may use `*` and `?` wildcards; the viewports are the current one (MSPACE), all on this
/// layout, or one picked.
pub struct VpLayerCmd {
    state: VpState,
    freeze: bool,
    names: String,
}

#[derive(Clone, Copy, PartialEq)]
enum VpState {
    Option,
    Names,
    Which,
    Pick,
}

impl VpLayerCmd {
    pub fn new() -> VpLayerCmd {
        VpLayerCmd { state: VpState::Option, freeze: true, names: String::new() }
    }

    fn prompt(&self, doc: &Document) -> Step {
        Step::Next(match self.state {
            VpState::Option => Prompt::point("Enter an option").keywords(&["Freeze", "Thaw"]).default_value("Freeze"),
            VpState::Names => Prompt::text(format!(
                "Enter layer name(s) to {} (comma-separated, wildcards * ?)",
                if self.freeze { "freeze" } else { "thaw" }
            )),
            VpState::Which => {
                let p = Prompt::point("Apply to viewports").keywords(&["All", "Current", "Select"]);
                if doc.active_viewport.is_some() {
                    p.default_value("Current")
                } else {
                    p.default_value("Select")
                }
            }
            VpState::Pick => Prompt::entity("Select a viewport"),
        })
    }

    fn apply(&self, cx: &mut Ctx, vps: Vec<Handle>) -> Step {
        let d = cx.doc.drawing();
        let layers: Vec<Handle> = d
            .layers
            .iter()
            .filter(|(_, l)| self.names.split(',').any(|n| wildcard(n.trim(), &l.name)))
            .map(|(h, _)| *h)
            .collect();
        if layers.is_empty() {
            cx.message("No matching layers.");
            return Step::Done;
        }
        let mut n = 0;
        for vp in vps {
            let Some(mut e) = cx.doc.drawing().entities.get(&vp).cloned() else { continue };
            let Shape::Viewport { frozen, .. } = &mut e.shape else { continue };
            for l in &layers {
                match (self.freeze, frozen.iter().position(|f| f == l)) {
                    (true, None) => frozen.push(*l),
                    (false, Some(i)) => {
                        frozen.remove(i);
                    }
                    _ => {}
                }
            }
            cx.doc.replace_entity(vp, e);
            n += 1;
        }
        cx.message(format!(
            "{} layer(s) {} in {n} viewport(s).",
            layers.len(),
            if self.freeze { "frozen" } else { "thawed" }
        ));
        Step::Done
    }
}

impl Default for VpLayerCmd {
    fn default() -> Self {
        Self::new()
    }
}

/// Case-insensitive match with `*` (any run) and `?` (any one character).
pub fn wildcard(pattern: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match (p.first(), n.first()) {
            (None, None) => true,
            (Some('*'), _) => go(&p[1..], n) || (!n.is_empty() && go(p, &n[1..])),
            (Some('?'), Some(_)) => go(&p[1..], &n[1..]),
            (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => go(&p[1..], &n[1..]),
            _ => false,
        }
    }
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    go(&p, &n)
}

impl Command for VpLayerCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match (self.state, input) {
            (VpState::Option, Input::Keyword(k)) => {
                self.freeze = k == "Freeze";
                self.state = VpState::Names;
            }
            (VpState::Option, Input::Enter) => self.state = VpState::Names,
            (VpState::Names, Input::Text(t)) if !t.trim().is_empty() => {
                self.names = t.trim().to_string();
                self.state = VpState::Which;
            }
            (VpState::Names, _) => return Step::Done,
            (VpState::Which, input) => {
                let current = cx.doc.active_viewport;
                let which = match input {
                    Input::Keyword(k) => k,
                    _ if current.is_some() => "Current",
                    _ => "Select",
                };
                match which {
                    "Current" => match current {
                        Some(vp) => return self.apply(cx, vec![vp]),
                        None => cx.message("No current viewport: double-click inside one, or use Select or All."),
                    },
                    "All" => {
                        let space = cx
                            .doc
                            .drawing()
                            .entities
                            .get(&current.unwrap_or(0))
                            .map_or(cx.doc.active_space, |e| e.space);
                        let vps: Vec<Handle> = cx
                            .doc
                            .drawing()
                            .entities
                            .iter()
                            .filter(|(_, e)| e.space == space && matches!(e.shape, Shape::Viewport { .. }))
                            .map(|(h, _)| *h)
                            .collect();
                        return self.apply(cx, vps);
                    }
                    _ => self.state = VpState::Pick,
                }
            }
            (VpState::Pick, Input::Entity { handle, .. }) => {
                if matches!(cx.doc.drawing().entities.get(&handle).map(|e| &e.shape), Some(Shape::Viewport { .. })) {
                    return self.apply(cx, vec![handle]);
                }
                cx.message("That is not a viewport.");
            }
            (VpState::Pick, Input::Enter) => return Step::Done,
            _ => cx.message("Invalid input."),
        }
        self.prompt(cx.doc)
    }
}

#[cfg(test)]
mod vplayer_tests {
    use crate::command::Processor;
    use crate::model::Shape;

    #[test]
    fn freeze_and_thaw_in_viewports() {
        let mut doc = crate::document::Document::new(crate::testutil::sample_drawing());
        let walls = doc.drawing().layer_by_name("Walls").unwrap();
        let vps: Vec<_> = doc
            .drawing()
            .entities
            .iter()
            .filter(|(_, e)| matches!(e.shape, Shape::Viewport { .. }))
            .map(|(h, _)| *h)
            .collect();
        assert_eq!(vps.len(), 2);
        let frozen = |doc: &crate::document::Document, h| match &doc.drawing().entities[&h].shape {
            Shape::Viewport { frozen, .. } => frozen.clone(),
            _ => unreachable!(),
        };
        // Current viewport (as the app sets it in MSPACE), wildcard name.
        doc.active_viewport = Some(vps[0]);
        let mut p = Processor::default();
        for t in ["vplayer", "f", "wa*", "c"] {
            p.submit_text(t, &mut doc, None);
        }
        assert_eq!(frozen(&doc, vps[0]), vec![walls]);
        assert!(frozen(&doc, vps[1]).is_empty(), "other viewports unaffected");
        // The plot of layout 1 leaves out the frozen layer inside that viewport.
        let job = crate::plot::plot_layout(
            doc.drawing(),
            1,
            crate::plot::PlotOptions { styles: crate::plot::PlotStyles::None },
        )
        .unwrap();
        let red = job.items.iter().any(|i| matches!(i, crate::plot::Item::Path { rgb, .. } if *rgb == [255, 0, 0]));
        assert!(!red, "Walls (red) is frozen in the only viewport of layout 1");
        // Round trip through DXF keeps the list (layer handles remapped).
        let (back, _) = crate::dxf::read_dxf(crate::dxf::write_dxf(doc.drawing()).as_bytes()).unwrap();
        let bw = back.layer_by_name("Walls").unwrap();
        assert!(back
            .entities
            .values()
            .any(|e| matches!(&e.shape, Shape::Viewport { frozen, .. } if frozen == &vec![bw])));
        // Thaw it again.
        for t in ["vplayer", "t", "Walls", "c"] {
            p.submit_text(t, &mut doc, None);
        }
        assert!(frozen(&doc, vps[0]).is_empty());
        assert!(super::wildcard("w?ll*", "Walls") && !super::wildcard("x*", "Walls"));
    }
}

// ------------------------------------------------------------------- PENS

/// PENS: edit the drawing's pen table (used by PLOT with the "Pens" plot style): for a
/// palette color, what it prints as (another color, black, or itself), with which pen
/// width, and how intense. `List` shows the table; `Reset` clears it.
pub struct PensCmd {
    state: PenState,
    color: u8,
    pen: crate::model::Pen,
}

#[derive(Clone, Copy, PartialEq)]
enum PenState {
    Color,
    Output,
    Weight,
    Screen,
}

impl PensCmd {
    pub fn new() -> PensCmd {
        PensCmd {
            state: PenState::Color,
            color: 1,
            pen: crate::model::Pen { color: None, lineweight: None, screening: 100 },
        }
    }

    fn prompt(&self) -> Step {
        let p = &self.pen;
        Step::Next(match self.state {
            PenState::Color => Prompt::text("Enter color number to set (1-255) or [List/Reset]"),
            PenState::Output => {
                Prompt::text("Plot as color number (0 = black) or Object").default_value(match p.color {
                    Some(c) => c.to_string(),
                    None => "Object".into(),
                })
            }
            PenState::Weight => Prompt::text("Pen width in mm or Object").default_value(match p.lineweight {
                Some(w) => fmt_mm(w),
                None => "Object".into(),
            }),
            PenState::Screen => {
                Prompt::text("Screening percent (100 = full ink)").default_value(p.screening.to_string())
            }
        })
    }
}

fn fmt_mm(w: f64) -> String {
    let s = format!("{w:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

impl Default for PensCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl Command for PensCmd {
    fn start(&mut self, _cx: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        let text = match input {
            Input::Text(t) => t.trim().to_string(),
            _ => String::new(),
        };
        let object = text.is_empty() || "object".starts_with(&text.to_ascii_lowercase());
        match self.state {
            PenState::Color => {
                let lower = text.to_ascii_lowercase();
                if text.is_empty() {
                    return Step::Done;
                } else if "list".starts_with(&lower) {
                    let pens = cx.doc.drawing().pens.clone();
                    if pens.is_empty() {
                        cx.message("The pen table is empty (every color plots as itself).");
                    }
                    for (c, p) in &pens {
                        cx.message(format!(
                            "  color {c}: plots as {}, width {}, {} %",
                            p.color.map_or("object color".into(), |o| if o == 0 {
                                "black".into()
                            } else {
                                format!("color {o}")
                            }),
                            p.lineweight.map_or("object lineweight".into(), |w| format!("{} mm", fmt_mm(w))),
                            p.screening
                        ));
                    }
                } else if "reset".starts_with(&lower) {
                    let colors: Vec<u8> = cx.doc.drawing().pens.keys().copied().collect();
                    for c in colors {
                        cx.doc.set_pen(c, None);
                    }
                    cx.message("Pen table cleared.");
                    return Step::Done;
                } else {
                    match text.parse::<u8>() {
                        Ok(c) if c >= 1 => {
                            self.color = c;
                            if let Some(p) = cx.doc.drawing().pens.get(&c) {
                                self.pen = *p;
                            }
                            self.state = PenState::Output;
                        }
                        _ => cx.message("Enter a color number from 1 to 255."),
                    }
                }
            }
            PenState::Output => {
                if object {
                    self.pen.color = None;
                    self.state = PenState::Weight;
                } else if let Ok(c) = text.parse::<u8>() {
                    self.pen.color = Some(c);
                    self.state = PenState::Weight;
                } else {
                    cx.message("Enter a color number (0 = black) or Object.");
                }
            }
            PenState::Weight => {
                if object {
                    self.pen.lineweight = None;
                    self.state = PenState::Screen;
                } else if let Some(w) =
                    text.trim_end_matches("mm").trim().parse::<f64>().ok().filter(|w| *w >= 0.0 && *w <= 10.0)
                {
                    self.pen.lineweight = Some(w);
                    self.state = PenState::Screen;
                } else {
                    cx.message("Enter a width in mm (0 to 10) or Object.");
                }
            }
            PenState::Screen => {
                let s = if text.is_empty() {
                    Some(self.pen.screening)
                } else {
                    text.trim_end_matches('%').trim().parse::<u8>().ok()
                };
                match s.filter(|s| *s <= 100) {
                    Some(s) => {
                        self.pen.screening = s;
                        cx.doc.set_pen(self.color, Some(self.pen));
                        cx.message(format!("Color {} set; PLOT with the Pens style to use it.", self.color));
                        return Step::Done;
                    }
                    None => cx.message("Enter a percentage from 0 to 100."),
                }
            }
        }
        self.prompt()
    }

    fn transactional(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod pen_tests {
    use crate::command::Processor;
    use crate::plot::{plot_model, Item, PlotOptions, PlotStyles};

    #[test]
    fn pens_change_plotted_color_and_width() {
        let mut doc = crate::document::Document::default();
        let mut e = crate::model::Entity::new(
            doc.drawing().layer_zero(),
            crate::model::Shape::Line { a: crate::geom::v2(0., 0.), b: crate::geom::v2(10., 0.) },
        );
        e.color = crate::model::Color::Aci(1); // red
        doc.add_entity(e);
        let mut p = Processor::default();
        for t in ["pens", "1", "0", "0.7", "50"] {
            p.submit_text(t, &mut doc, None);
        }
        let pen = doc.drawing().pens[&1];
        assert_eq!((pen.color, pen.lineweight, pen.screening), (Some(0), Some(0.7), 50));
        let area = doc.drawing().extents_in(0).unwrap();
        let path = |styles| {
            let (job, _) = plot_model(doc.drawing(), area, (297.0, 210.0), Some(1.0), PlotOptions { styles });
            job.items
                .into_iter()
                .find_map(|i| match i {
                    Item::Path { rgb, width, .. } => Some((rgb, width)),
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(path(PlotStyles::None).0, [255, 0, 0]);
        assert_eq!(path(PlotStyles::Pens), ([128, 128, 128], 0.7), "black at 50 % screening, 0.7 mm");
        assert_eq!(path(PlotStyles::Monochrome).0, [0, 0, 0]);
        let g = path(PlotStyles::Grayscale).0;
        assert!(g[0] == g[1] && g[1] == g[2] && g[0] > 0 && g[0] < 255);
        // The table is saved with the drawing.
        let dir = std::env::temp_dir().join(format!("lwk-pens-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.lwk");
        crate::store::save(doc.drawing(), &doc.settings, &file).unwrap();
        let (back, _) = crate::store::load(&file).unwrap();
        assert_eq!(back.pens, doc.drawing().pens);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
