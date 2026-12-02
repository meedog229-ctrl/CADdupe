//! Command processor.
//!
//! Commands are explicit state machines: `start` returns the first [`Prompt`]; each typed or
//! clicked answer arrives as an [`Input`] and the command returns the next prompt or `Done`.
//! (This is the Rust-friendly equivalent of `await ctx.get_point(...)` coroutines — no async
//! runtime, trivially cancellable, and the state is inspectable for previews.)
//!
//! The processor owns the generic parts every command gets for free:
//! - coordinate parsing (`x,y`, `@dx,dy`, `@d<a`), direct distance entry, keywords,
//! - LASTPOINT tracking, transaction begin/commit/rollback, Enter-to-repeat,
//! - a history log in the familiar "prompt: answer" form.

use crate::coords::{parse_coord, Coord};
use crate::document::Document;
use crate::geom::{Aabb, Vec2};
use crate::model::{Shape, SnapKind};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptKind {
    /// Wants a point (click, typed coordinate, or a number = direct distance along the cursor).
    Point,
    /// Wants a length (typed number, or a point whose distance from `base` is used).
    Distance,
    /// Wants an angle (typed degrees, or a point whose direction from `base` is used).
    Angle,
    /// Canvas clicks/windows edit the selection; Enter finishes.
    Selection,
    /// Pick one object on the canvas (TRIM, OFFSET, FILLET…). Enter usually exits.
    Entity,
    /// Free text (file names, layer names). Space is a literal character here.
    Text,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Prompt {
    pub message: String,
    pub kind: PromptKind,
    pub keywords: Vec<&'static str>,
    /// Rubber-band / ortho / relative-distance origin.
    pub base: Option<Vec2>,
    /// Shown as `<default>`; the command decides what Enter means.
    pub default: Option<String>,
}

impl Prompt {
    fn new(kind: PromptKind, message: impl Into<String>) -> Prompt {
        Prompt { message: message.into(), kind, keywords: vec![], base: None, default: None }
    }
    pub fn point(message: impl Into<String>) -> Prompt {
        Prompt::new(PromptKind::Point, message)
    }
    pub fn distance(message: impl Into<String>, base: Vec2) -> Prompt {
        Prompt::new(PromptKind::Distance, message).base(base)
    }
    /// A number prompt with no base point (typed values only; clicks are ignored).
    pub fn new_distance_free(message: impl Into<String>) -> Prompt {
        Prompt::new(PromptKind::Distance, message)
    }
    pub fn angle(message: impl Into<String>, base: Vec2) -> Prompt {
        Prompt::new(PromptKind::Angle, message).base(base)
    }
    pub fn entity(message: impl Into<String>) -> Prompt {
        Prompt::new(PromptKind::Entity, message)
    }
    pub fn selection() -> Prompt {
        Prompt::new(PromptKind::Selection, "Select objects")
    }
    pub fn text(message: impl Into<String>) -> Prompt {
        Prompt::new(PromptKind::Text, message)
    }
    pub fn base(mut self, b: Vec2) -> Prompt {
        self.base = Some(b);
        self
    }
    pub fn keywords(mut self, k: &[&'static str]) -> Prompt {
        // Two options with the same shortcut would make one unreachable by its letter.
        debug_assert!(
            {
                let abbr =
                    |s: &str| s.chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).collect::<String>();
                let mut a: Vec<String> = k.iter().map(|s| abbr(s)).collect();
                a.sort();
                a.windows(2).all(|w| w[0] != w[1])
            },
            "ambiguous keyword shortcuts in {k:?}"
        );
        self.keywords = k.to_vec();
        self
    }
    pub fn default_value(mut self, d: impl Into<String>) -> Prompt {
        self.default = Some(d.into());
        self
    }

    /// e.g. `Specify next point or [Close/Undo]:` or `Specify radius of circle <5.0000>:`
    pub fn display(&self) -> String {
        let mut s = self.message.clone();
        if !self.keywords.is_empty() {
            s += &format!(" or [{}]", self.keywords.join("/"));
        }
        if let Some(d) = &self.default {
            s += &format!(" <{d}>");
        }
        s + ":"
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Point(Vec2),
    Distance(f64),
    /// Radians, CCW from +X.
    Angle(f64),
    Keyword(&'static str),
    Text(String),
    /// An object picked at an Entity prompt, with the pick point (sides matter for TRIM etc.).
    Entity {
        handle: crate::model::Handle,
        at: Vec2,
    },
    Enter,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Next(Prompt),
    Done,
}

/// Things only the application shell can do (it owns the view and the file system UI).
#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    ZoomExtents,
    ZoomWindow(Aabb),
    New,
    Open(PathBuf),
    /// QSAVE: save to the document's path (shell asks for one if there is none).
    Save,
    SaveAs(PathBuf),
    /// Write a DXF copy without changing the document's file.
    ExportDxf(PathBuf),
    /// Show exactly this window (VIEW Restore).
    RestoreView(Aabb),
    /// Show a plot before (optionally) writing it to `path`.
    PlotPreview {
        job: crate::plot::PlotJob,
        path: PathBuf,
    },
    /// Write a DWG copy (through LibreDWG) without changing the document's file.
    ExportDwg(PathBuf),
    ShowLayers,
    /// Open the drafting settings (object snap modes, polar increment, snap spacing).
    ShowDraftSettings,
    ShowProperties,
}

pub struct Ctx<'a> {
    pub doc: &'a mut Document,
    pub requests: &'a mut Vec<Request>,
    log: &'a mut Vec<String>,
}

impl Ctx<'_> {
    pub fn message(&mut self, m: impl Into<String>) {
        self.log.push(m.into());
    }
}

pub trait Command {
    fn start(&mut self, cx: &mut Ctx) -> Step;
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step;
    /// Transient geometry for the current cursor position (rubber band).
    fn preview(&self, _cursor: Vec2, _doc: &Document) -> Vec<Shape> {
        vec![]
    }
    /// Non-transactional commands (UNDO) manage history themselves.
    fn transactional(&self) -> bool {
        true
    }
}

/// Match typed text to a keyword: exact name, its capital-letter/digit abbreviation
/// (`Undo`→`U`, `2P`→`2P`), or an unambiguous prefix.
pub fn match_keyword(text: &str, keywords: &[&'static str]) -> Option<&'static str> {
    let u = text.trim().to_ascii_uppercase();
    if u.is_empty() {
        return None;
    }
    if let Some(k) = keywords.iter().find(|k| k.to_ascii_uppercase() == u) {
        return Some(k);
    }
    let abbr = |k: &str| k.chars().filter(|c| c.is_ascii_uppercase() || c.is_ascii_digit()).collect::<String>();
    if let Some(k) = keywords.iter().find(|k| abbr(k) == u) {
        return Some(k);
    }
    let mut it = keywords.iter().filter(|k| k.to_ascii_uppercase().starts_with(&u));
    match (it.next(), it.next()) {
        (Some(k), None) => Some(k),
        _ => None,
    }
}

#[derive(Default)]
pub struct Processor {
    active: Option<(String, Box<dyn Command>)>,
    prompt: Option<Prompt>,
    last_command: Option<String>,
    /// Command-line history shown in the UI.
    pub log: Vec<String>,
    /// Pending shell requests; the app drains this every frame.
    pub requests: Vec<Request>,
    /// One-shot object snap typed at a point prompt (e.g. `TAN`), cleared after the next pick.
    snap_override: Option<SnapKind>,
}

impl Processor {
    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }
    pub fn prompt(&self) -> Option<&Prompt> {
        self.prompt.as_ref()
    }
    pub fn snap_override(&self) -> Option<SnapKind> {
        self.snap_override
    }
    pub fn active_name(&self) -> Option<&str> {
        self.active.as_ref().map(|(n, _)| n.as_str())
    }

    /// Text shown before the input field.
    pub fn prompt_text(&self) -> String {
        self.prompt.as_ref().map_or_else(|| "Command:".into(), Prompt::display)
    }

    pub fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        self.active.as_ref().map_or_else(Vec::new, |(_, c)| c.preview(cursor, doc))
    }

    /// Start an already-built command (e.g. a grip edit the shell set up).
    pub fn run_with(&mut self, name: &str, cmd: Box<dyn Command>, doc: &mut Document) {
        if self.active.is_some() {
            self.cancel(doc);
        }
        if cmd.transactional() {
            doc.begin(name);
        }
        self.active = Some((name.to_string(), cmd));
        let step = self.with_ctx(doc, |cmd, cx| cmd.start(cx));
        self.advance(step, doc);
    }

    /// An object picked on the canvas while an Entity prompt is active.
    pub fn submit_entity(&mut self, handle: crate::model::Handle, at: Vec2, doc: &mut Document) {
        let Some(prompt) = self.prompt.clone() else { return };
        if prompt.kind != PromptKind::Entity {
            return;
        }
        self.log.push(prompt.display());
        self.feed(Input::Entity { handle, at }, doc);
    }

    /// Start a command by name or alias.
    pub fn run(&mut self, name: &str, doc: &mut Document) {
        let upper = name.trim().trim_start_matches(['_', '\'']).to_ascii_uppercase();
        if self.active.is_some() {
            self.cancel(doc);
        }
        self.log.push(format!("Command: {upper}"));
        let canonical = crate::commands::resolve_alias(&upper);
        // Immediate commands that don't need a prompt loop.
        match canonical {
            "U" => return self.undo_once(doc),
            "REDO" => {
                match doc.redo() {
                    Some(l) => self.log.push(format!("Redo: {l}")),
                    None => self.log.push("Nothing to redo".into()),
                }
                return;
            }
            "HELP" => {
                self.log.push(crate::commands::help_text());
                return;
            }
            _ => {}
        }
        let Some(cmd) = crate::commands::create(canonical) else {
            self.log.push(format!("Unknown command \"{upper}\". Type HELP for a list of commands."));
            return;
        };
        self.last_command = Some(canonical.to_string());
        if cmd.transactional() {
            doc.begin(canonical);
        }
        self.active = Some((canonical.to_string(), cmd));
        let step = self.with_ctx(doc, |cmd, cx| cmd.start(cx));
        self.advance(step, doc);
    }

    fn undo_once(&mut self, doc: &mut Document) {
        match doc.undo() {
            Some(l) => self.log.push(format!("Undo: {l}")),
            None => self.log.push("Everything has been undone".into()),
        }
    }

    pub fn cancel(&mut self, doc: &mut Document) {
        if self.active.take().is_some() {
            doc.rollback();
            self.prompt = None;
            self.snap_override = None;
            self.log.push("*Cancel*".into());
        }
    }

    /// The user pressed Enter/Space on the command line. `cursor` is the current *resolved*
    /// cursor point (after snaps/ortho/polar); direct distance entry goes toward it.
    pub fn submit_text(&mut self, text: &str, doc: &mut Document, cursor: Option<Vec2>) {
        let Some(prompt) = self.prompt.clone() else {
            // At "Command:" — start a command, or repeat the last one on empty input.
            let t = text.trim();
            if t.is_empty() {
                if let Some(last) = self.last_command.clone() {
                    self.run(&last, doc);
                }
            } else {
                self.run(t, doc);
            }
            return;
        };
        self.log.push(format!("{} {}", prompt.display(), text.trim()));
        match self.interpret(text, &prompt, doc, cursor) {
            Ok(Some(input)) => self.feed(input, doc),
            Ok(None) => {}
            Err(msg) => self.log.push(msg),
        }
    }

    /// A click on the canvas, already snapped/ortho'd by the shell.
    pub fn submit_point(&mut self, p: Vec2, doc: &mut Document) {
        let Some(prompt) = self.prompt.clone() else { return };
        let input = match prompt.kind {
            PromptKind::Point => Input::Point(p),
            PromptKind::Distance => match prompt.base {
                Some(b) => Input::Distance(p.dist(b)),
                None => return,
            },
            PromptKind::Angle => match prompt.base {
                Some(b) if p != b => Input::Angle((p - b).angle()),
                _ => return,
            },
            PromptKind::Selection | PromptKind::Text | PromptKind::Entity => return,
        };
        self.log.push(prompt.display());
        self.feed(input, doc);
    }

    fn interpret(
        &mut self,
        text: &str,
        prompt: &Prompt,
        doc: &mut Document,
        cursor: Option<Vec2>,
    ) -> Result<Option<Input>, String> {
        if prompt.kind == PromptKind::Text {
            // Raw text: TEXT content keeps its spaces; commands trim names themselves.
            return Ok(Some(if text.trim().is_empty() { Input::Enter } else { Input::Text(text.to_string()) }));
        }
        let t = text.trim();
        if t.is_empty() {
            return Ok(Some(Input::Enter));
        }
        if prompt.kind == PromptKind::Selection {
            if t.eq_ignore_ascii_case("ALL") {
                let all: Vec<_> = doc
                    .drawing()
                    .entities
                    .iter()
                    .filter(|(_, e)| e.space == doc.active_space && doc.drawing().is_selectable(e))
                    .map(|(h, _)| *h)
                    .collect();
                self.log.push(format!("{} found", all.len()));
                doc.selection.extend(all);
                return Ok(None);
            }
            if t.eq_ignore_ascii_case("L") || t.eq_ignore_ascii_case("LAST") {
                // The most recently created object (handles are monotonic).
                let d = doc.drawing();
                let last = d
                    .entities
                    .iter()
                    .rev()
                    .find(|(_, e)| e.space == doc.active_space && d.is_selectable(e))
                    .map(|(h, _)| *h);
                self.log.push(format!("{} found", last.is_some() as usize));
                doc.selection.extend(last);
                return Ok(None);
            }
            if t.eq_ignore_ascii_case("P") || t.eq_ignore_ascii_case("PREVIOUS") {
                let prev: Vec<_> =
                    doc.previous_selection.iter().copied().filter(|h| doc.drawing().entities.contains_key(h)).collect();
                self.log.push(format!("{} found", prev.len()));
                doc.selection.extend(prev);
                return Ok(None);
            }
            return match_keyword(t, &prompt.keywords)
                .map(|k| Some(Input::Keyword(k)))
                .ok_or("*Invalid selection*".into());
        }
        if prompt.kind == PromptKind::Entity {
            return match_keyword(t, &prompt.keywords)
                .map(|k| Some(Input::Keyword(k)))
                .ok_or_else(|| "Select an object on the canvas, or an option.".into());
        }
        // Keywords win over coordinates so options like "2P" aren't read as a bad number.
        if let Some(k) = match_keyword(t, &prompt.keywords) {
            return Ok(Some(Input::Keyword(k)));
        }
        // One-shot object snap override: END, MID, CEN, NOD, QUA, INT, INS, PER, TAN, NEA.
        if let Some(k) =
            SnapKind::ALL.into_iter().find(|k| t.eq_ignore_ascii_case(k.abbrev()) || t.eq_ignore_ascii_case(k.label()))
        {
            self.snap_override = Some(k);
            self.log.push(format!("  ({} snap for the next point)", k.label()));
            return Ok(None);
        }
        match parse_coord(t, doc.last_point).map_err(|e| e.to_string())? {
            Some(Coord::Point(p)) => match (prompt.kind, prompt.base) {
                (PromptKind::Point, _) => Ok(Some(Input::Point(p))),
                (PromptKind::Angle, Some(b)) if p != b => Ok(Some(Input::Angle((p - b).angle()))),
                (PromptKind::Distance, Some(b)) => Ok(Some(Input::Distance(p.dist(b)))),
                _ => Err("Invalid input".into()),
            },
            Some(Coord::Number(n)) => match prompt.kind {
                PromptKind::Distance => Ok(Some(Input::Distance(n))),
                PromptKind::Angle => Ok(Some(Input::Angle(n.to_radians()))),
                _ => {
                    // Direct distance entry: go `n` along the rubber band (ortho/polar already applied).
                    let (Some(base), Some(cur)) = (prompt.base, cursor) else {
                        return Err("Point or option keyword required.".into());
                    };
                    let dir = (cur - base).normalized().ok_or("Move the cursor to show a direction")?;
                    Ok(Some(Input::Point(base + dir * n)))
                }
            },
            None => Err("Point or option keyword required.".into()),
        }
    }

    fn feed(&mut self, input: Input, doc: &mut Document) {
        if let Input::Point(p) = input {
            doc.last_point = Some(p);
        }
        self.snap_override = None;
        let step = self.with_ctx(doc, |cmd, cx| cmd.input(input, cx));
        self.advance(step, doc);
    }

    fn with_ctx(&mut self, doc: &mut Document, f: impl FnOnce(&mut dyn Command, &mut Ctx) -> Step) -> Step {
        let Some((_, cmd)) = self.active.as_mut() else { return Step::Done };
        let mut cx = Ctx { doc, requests: &mut self.requests, log: &mut self.log };
        f(cmd.as_mut(), &mut cx)
    }

    fn advance(&mut self, step: Step, doc: &mut Document) {
        match step {
            Step::Next(p) => self.prompt = Some(p),
            Step::Done => {
                if self.active.take().is_some_and(|(_, c)| c.transactional()) {
                    doc.commit();
                }
                self.prompt = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::v2;

    #[test]
    fn keywords() {
        let k = ["Close", "Undo"];
        assert_eq!(match_keyword("c", &k), Some("Close"));
        assert_eq!(match_keyword("UNDO", &k), Some("Undo"));
        assert_eq!(match_keyword("x", &k), None);
        let k = ["3P", "2P", "Ttr"];
        assert_eq!(match_keyword("2p", &k), Some("2P"));
        assert_eq!(match_keyword("t", &k), Some("Ttr"));
    }

    fn lines(doc: &Document) -> Vec<(Vec2, Vec2)> {
        doc.drawing()
            .entities
            .values()
            .filter_map(|e| match e.shape {
                Shape::Line { a, b } => Some((a, b)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn line_command_full_session() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        p.submit_text("l", &mut doc, None);
        assert_eq!(p.active_name(), Some("LINE"));
        p.submit_text("0,0", &mut doc, None);
        p.submit_text("@10,0", &mut doc, None);
        p.submit_text("@10<90", &mut doc, None);
        p.submit_text("u", &mut doc, None); // undo the vertical segment
                                            // direct distance entry: cursor straight up from (10,0)
        p.submit_text("5", &mut doc, Some(v2(10., 37.)));
        p.submit_text("c", &mut doc, None);
        assert!(!p.is_active());
        let ls = lines(&doc);
        assert_eq!(ls.len(), 3);
        assert!(ls[1].1.dist(v2(10., 5.)) < 1e-9);
        assert_eq!(ls[2], (ls[1].1, v2(0., 0.)));
        // whole command is one undo step
        p.submit_text("u", &mut doc, None);
        assert!(doc.drawing().entities.is_empty());
        assert!(p.log.iter().any(|l| l == "Command: L"));
    }

    #[test]
    fn enter_repeats_and_escape_rolls_back() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        p.run("LINE", &mut doc);
        p.submit_text("0,0", &mut doc, None);
        p.submit_text("1,1", &mut doc, None);
        p.submit_text("", &mut doc, None); // Enter ends LINE
        p.submit_text("", &mut doc, None); // Enter repeats LINE
        assert_eq!(p.active_name(), Some("LINE"));
        p.submit_point(v2(5., 5.), &mut doc);
        p.submit_point(v2(6., 5.), &mut doc);
        p.cancel(&mut doc);
        assert_eq!(doc.drawing().entities.len(), 1, "cancelled LINE leaves nothing behind");
    }

    #[test]
    fn circle_variants() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let circles = |d: &Document| -> Vec<(Vec2, f64)> {
            d.drawing()
                .entities
                .values()
                .filter_map(|e| match e.shape {
                    Shape::Circle { center, radius } => Some((center, radius)),
                    _ => None,
                })
                .collect()
        };
        for t in ["circle", "5,5", "3"] {
            p.submit_text(t, &mut doc, None);
        }
        for t in ["c", "0,0", "d", "10"] {
            p.submit_text(t, &mut doc, None);
        }
        for t in ["c", "2p", "0,0", "@4,0"] {
            p.submit_text(t, &mut doc, None);
        }
        for t in ["c", "3p", "1,0", "0,1", "-1,0"] {
            p.submit_text(t, &mut doc, None);
        }
        for t in ["c", "9,9", ""] {
            p.submit_text(t, &mut doc, None); // Enter = CIRCLERAD (1, from the 3P circle)
        }
        let cs = circles(&doc);
        assert_eq!(cs.len(), 5);
        assert_eq!(cs[0], (v2(5., 5.), 3.0));
        assert_eq!(cs[1].1, 5.0);
        assert_eq!(cs[2], (v2(2., 0.), 2.0));
        assert!(cs[3].0.len() < 1e-9 && (cs[3].1 - 1.0).abs() < 1e-9);
        assert!((cs[4].1 - 1.0).abs() < 1e-9, "Enter reuses the last radius");
    }

    #[test]
    fn erase_with_pickfirst_and_prompt() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        let a = doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(1., 0.) });
        doc.add_shape(Shape::Line { a: v2(0., 1.), b: v2(1., 1.) });
        doc.selection.insert(a);
        p.run("E", &mut doc);
        assert!(!p.is_active());
        assert_eq!(doc.drawing().entities.len(), 1);
        p.run("ERASE", &mut doc);
        assert_eq!(p.prompt().unwrap().kind, PromptKind::Selection);
        p.submit_text("all", &mut doc, None);
        p.submit_text("", &mut doc, None);
        assert!(doc.drawing().entities.is_empty());
    }
}
