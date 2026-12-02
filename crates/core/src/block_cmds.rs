//! BLOCK, INSERT, ATTDEF and EXPLODE.

use crate::block::{explode_polyline, insert_matrix, Attrib, BlockDef};
use crate::command::{Command, Ctx, Input, Prompt, Step};
use crate::commands::fmt_len;
use crate::document::Document;
use crate::geom::{v2, Vec2};
use crate::model::{Entity, HAlign, Handle, Shape, VAlign};

fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 255 && !n.contains(['<', '>', '/', '\\', '"', ':', ';', '?', '*', '|', '=', '`'])
}

// ------------------------------------------------------------------ BLOCK

#[derive(Clone)]
enum BlkState {
    Name,
    Redefine,
    Base,
    Select(Vec2),
}

pub struct BlockCmd {
    state: BlkState,
    name: String,
}

impl Default for BlockCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockCmd {
    pub fn new() -> BlockCmd {
        BlockCmd { state: BlkState::Name, name: String::new() }
    }

    fn prompt(&self) -> Step {
        Step::Next(match self.state {
            BlkState::Name => Prompt::text("Enter block name"),
            BlkState::Redefine => Prompt::point(format!("Block \"{}\" already exists. Redefine it?", self.name))
                .keywords(&["Yes", "No"])
                .default_value("No"),
            BlkState::Base => Prompt::point("Specify insertion base point"),
            BlkState::Select(_) => Prompt::selection(),
        })
    }

    fn define(&self, cx: &mut Ctx, base: Vec2) -> Step {
        let sel = cx.doc.take_selection();
        if sel.is_empty() {
            cx.message("No objects selected; block not defined.");
            return Step::Done;
        }
        let ents: Vec<(Handle, Entity)> =
            sel.iter().filter_map(|h| cx.doc.drawing().entities.get(h).map(|e| (*h, e.clone()))).collect();
        // Attribute definitions become attributes of the converted reference (default values).
        let attribs: Vec<Attrib> = ents
            .iter()
            .filter_map(|(_, e)| match &e.shape {
                Shape::AttDef { tag, text, invisible, .. } => {
                    Some(Attrib { tag: tag.clone(), text: (**text).clone(), invisible: *invisible })
                }
                _ => None,
            })
            .collect();
        let layer = cx.doc.drawing().current_layer;
        cx.doc.define_block(BlockDef {
            name: self.name.clone(),
            base,
            entities: ents.iter().map(|(_, e)| e.clone()).collect(),
        });
        for (h, _) in &ents {
            cx.doc.erase(*h);
        }
        let shape = Shape::Insert {
            block: self.name.clone(),
            pos: base,
            scale: v2(1., 1.),
            rotation: 0.0,
            attribs,
            cache: vec![],
        };
        cx.doc.add_entity(Entity::new(layer, shape));
        cx.message(format!("Block \"{}\" defined from {} object(s).", self.name, ents.len()));
        Step::Done
    }
}

impl Command for BlockCmd {
    fn start(&mut self, _: &mut Ctx) -> Step {
        self.prompt()
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        self.state = match (self.state.clone(), input) {
            (BlkState::Name, Input::Text(t)) => {
                let n = t.trim().to_string();
                if !valid_name(&n) {
                    cx.message("Invalid block name.");
                    return self.prompt();
                }
                let exists = cx.doc.drawing().blocks.contains_key(&n.to_ascii_uppercase());
                self.name = n;
                if exists {
                    BlkState::Redefine
                } else {
                    BlkState::Base
                }
            }
            (BlkState::Redefine, Input::Keyword("Yes")) => BlkState::Base,
            (BlkState::Redefine, _) => return Step::Done,
            (BlkState::Base, Input::Point(p)) => {
                if !cx.doc.selection.is_empty() {
                    return self.define(cx, p); // pickfirst
                }
                BlkState::Select(p)
            }
            (BlkState::Select(p), Input::Enter) => return self.define(cx, p),
            (BlkState::Name, Input::Enter) => return Step::Done,
            (st, _) => st,
        };
        self.prompt()
    }
}

// ----------------------------------------------------------------- INSERT

#[derive(Clone, Copy)]
enum InsState {
    Name,
    Point,
    Scale(Vec2),
    Rotation(Vec2, f64),
    Attr(Vec2, f64, f64, usize),
}

pub struct InsertCmd {
    state: InsState,
    name: String,
    values: Vec<String>,
}

impl Default for InsertCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl InsertCmd {
    pub fn new() -> InsertCmd {
        InsertCmd { state: InsState::Name, name: String::new(), values: vec![] }
    }

    fn attdefs(doc: &Document, name: &str) -> Vec<(String, String, Shape, bool)> {
        doc.drawing()
            .blocks
            .get(&name.to_ascii_uppercase())
            .map(|b| {
                b.attdefs()
                    .filter_map(|s| match s {
                        Shape::AttDef { tag, prompt, text, invisible } => {
                            Some((tag.clone(), prompt.clone(), (**text).clone(), *invisible))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn shape(&self, doc: &Document, pos: Vec2, k: f64, rot: f64, with_values: bool) -> Shape {
        let base = doc.drawing().blocks.get(&self.name.to_ascii_uppercase()).map_or(Vec2::ZERO, |b| b.base);
        let m = insert_matrix(base, pos, v2(k, k), rot);
        let attribs = Self::attdefs(doc, &self.name)
            .into_iter()
            .enumerate()
            .map(|(i, (tag, _, mut text, invisible))| {
                if let (true, Some(v), Shape::Text { value, .. }) = (with_values, self.values.get(i), &mut text) {
                    *value = v.clone();
                }
                Attrib { tag, text: text.transformed(&m), invisible }
            })
            .collect();
        let mut s =
            Shape::Insert { block: self.name.clone(), pos, scale: v2(k, k), rotation: rot, attribs, cache: vec![] };
        doc.drawing().resolve(&mut s);
        s
    }

    fn prompt(&self, doc: &Document) -> Step {
        Step::Next(match self.state {
            InsState::Name => {
                let p = Prompt::text("Enter block name (? to list)");
                match &doc.last_block {
                    Some(n) => p.default_value(n.clone()),
                    None => p,
                }
            }
            InsState::Point => Prompt::point("Specify insertion point"),
            InsState::Scale(_) => Prompt::new_distance_free("Enter scale factor").default_value("1"),
            InsState::Rotation(p, _) => Prompt::angle("Specify rotation angle", p).default_value("0"),
            InsState::Attr(.., i) => {
                let defs = Self::attdefs(doc, &self.name);
                let (tag, prompt, text, _) = &defs[i];
                let default = match text {
                    Shape::Text { value, .. } => value.clone(),
                    _ => String::new(),
                };
                let label = if prompt.is_empty() { tag.clone() } else { prompt.clone() };
                Prompt::text(label).default_value(default)
            }
        })
    }

    fn finish(&mut self, cx: &mut Ctx, pos: Vec2, k: f64, rot: f64) -> Step {
        let s = self.shape(cx.doc, pos, k, rot, true);
        cx.doc.add_shape(s);
        cx.doc.last_block = Some(self.name.clone());
        Step::Done
    }

    fn after_rotation(&mut self, cx: &mut Ctx, pos: Vec2, k: f64, rot: f64) -> Step {
        if Self::attdefs(cx.doc, &self.name).is_empty() {
            return self.finish(cx, pos, k, rot);
        }
        self.state = InsState::Attr(pos, k, rot, 0);
        self.prompt(cx.doc)
    }
}

impl Command for InsertCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        use InsState::*;
        match (self.state, input) {
            (Name, input) => {
                let name = match input {
                    Input::Text(t) if t.trim() == "?" => {
                        let names: Vec<String> = cx.doc.drawing().blocks.values().map(|b| b.name.clone()).collect();
                        cx.message(if names.is_empty() { "No blocks defined.".into() } else { names.join(", ") });
                        return self.prompt(cx.doc);
                    }
                    Input::Text(t) => t.trim().to_string(),
                    Input::Enter => match cx.doc.last_block.clone() {
                        Some(n) => n,
                        None => return Step::Done,
                    },
                    _ => return self.prompt(cx.doc),
                };
                match cx.doc.drawing().blocks.get(&name.to_ascii_uppercase()) {
                    Some(b) => {
                        self.name = b.name.clone();
                        self.state = Point;
                    }
                    None => cx.message(format!("Block \"{name}\" not found.")),
                }
            }
            (Point, Input::Point(p)) => self.state = Scale(p),
            (Scale(p), Input::Distance(k)) if k != 0.0 => self.state = Rotation(p, k),
            (Scale(p), Input::Enter) => self.state = Rotation(p, 1.0),
            (Rotation(p, k), Input::Angle(r)) => return self.after_rotation(cx, p, k, r),
            (Rotation(p, k), Input::Enter) => return self.after_rotation(cx, p, k, 0.0),
            (Attr(p, k, r, i), input) => {
                let defs = Self::attdefs(cx.doc, &self.name);
                let v = match (input, &defs[i].2) {
                    (Input::Text(t), _) => t,
                    (_, Shape::Text { value, .. }) => value.clone(),
                    _ => String::new(),
                };
                self.values.push(v);
                if i + 1 < defs.len() {
                    self.state = Attr(p, k, r, i + 1);
                } else {
                    return self.finish(cx, p, k, r);
                }
            }
            (_, Input::Enter) => return Step::Done,
            _ => cx.message("Invalid input."),
        }
        self.prompt(cx.doc)
    }

    fn preview(&self, cursor: Vec2, doc: &Document) -> Vec<Shape> {
        match self.state {
            InsState::Point => vec![self.shape(doc, cursor, 1.0, 0.0, false)],
            InsState::Rotation(p, k) if cursor != p => vec![self.shape(doc, p, k, (cursor - p).angle(), false)],
            _ => vec![],
        }
    }
}

// ----------------------------------------------------------------- ATTDEF

#[derive(Clone)]
enum AdState {
    Tag,
    Prompt,
    Default,
    Point,
    Height(Vec2),
}

pub struct AttDefCmd {
    state: AdState,
    tag: String,
    prompt_text: String,
    default: String,
}

impl Default for AttDefCmd {
    fn default() -> Self {
        Self::new()
    }
}

impl AttDefCmd {
    pub fn new() -> AttDefCmd {
        AttDefCmd { state: AdState::Tag, tag: String::new(), prompt_text: String::new(), default: String::new() }
    }

    fn prompt(&self, doc: &Document) -> Step {
        Step::Next(match self.state {
            AdState::Tag => Prompt::text("Enter attribute tag name"),
            AdState::Prompt => Prompt::text("Enter attribute prompt").default_value(self.tag.clone()),
            AdState::Default => Prompt::text("Enter default attribute value"),
            AdState::Point => Prompt::point("Specify start point of text"),
            AdState::Height(p) => Prompt::distance("Specify text height", p).default_value(fmt_len(doc.text_height)),
        })
    }
}

impl Command for AttDefCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        self.prompt(cx.doc)
    }

    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        self.state = match (self.state.clone(), input) {
            (AdState::Tag, Input::Text(t)) => {
                let t = t.trim().to_uppercase();
                if t.contains(' ') || t.is_empty() {
                    cx.message("Tags can't contain spaces.");
                    AdState::Tag
                } else {
                    self.tag = t;
                    AdState::Prompt
                }
            }
            (AdState::Prompt, input) => {
                self.prompt_text = match input {
                    Input::Text(t) => t,
                    _ => self.tag.clone(),
                };
                AdState::Default
            }
            (AdState::Default, input) => {
                if let Input::Text(t) = input {
                    self.default = t;
                }
                AdState::Point
            }
            (AdState::Point, Input::Point(p)) => AdState::Height(p),
            (AdState::Height(p), input) => {
                let h = match input {
                    Input::Distance(h) if h > 0.0 => h,
                    _ => cx.doc.text_height,
                };
                cx.doc.text_height = h;
                let text = Shape::Text {
                    pos: p,
                    height: h,
                    rotation: 0.0,
                    value: self.default.clone(),
                    style: "Standard".into(),
                    width_factor: 1.0,
                    halign: HAlign::Left,
                    valign: VAlign::Baseline,
                };
                cx.doc.add_shape(Shape::AttDef {
                    tag: self.tag.clone(),
                    prompt: self.prompt_text.clone(),
                    text: Box::new(text),
                    invisible: false,
                });
                return Step::Done;
            }
            (AdState::Tag, Input::Enter) => return Step::Done,
            (st, _) => st,
        };
        self.prompt(cx.doc)
    }
}

// ---------------------------------------------------------------- EXPLODE

pub struct ExplodeCmd;

impl ExplodeCmd {
    fn run(cx: &mut Ctx) -> Step {
        let sel = cx.doc.take_selection();
        let (mut done, mut skipped) = (0, 0);
        for h in sel {
            let Some(e) = cx.doc.drawing().entities.get(&h).cloned() else { continue };
            let parts: Option<Vec<Entity>> = cx.doc.drawing().explode(&e).or_else(|| {
                explode_polyline(&e.shape).map(|v| v.into_iter().map(|s| Entity { shape: s, ..e.clone() }).collect())
            });
            match parts {
                Some(parts) => {
                    cx.doc.erase(h);
                    for p in parts {
                        cx.doc.add_entity(p);
                    }
                    done += 1;
                }
                None => skipped += 1,
            }
        }
        cx.message(format!("{done} object(s) exploded"));
        if skipped > 0 {
            cx.message(format!("{skipped} object(s) can't be exploded (only blocks and polylines can)."));
        }
        Step::Done
    }
}

impl Command for ExplodeCmd {
    fn start(&mut self, cx: &mut Ctx) -> Step {
        if cx.doc.selection.is_empty() {
            Step::Next(Prompt::selection())
        } else {
            Self::run(cx)
        }
    }
    fn input(&mut self, input: Input, cx: &mut Ctx) -> Step {
        match input {
            Input::Enter => Self::run(cx),
            _ => Step::Next(Prompt::selection()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::v2;
    use crate::model::Shape;

    fn run(doc: &mut Document, p: &mut Processor, cmds: &[&str]) {
        for c in cmds {
            p.submit_text(c, doc, None);
        }
    }

    #[test]
    fn block_insert_attributes_explode() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        run(&mut doc, &mut p, &["c", "0,0", "2", "attdef", "id", "Part number", "P-0", "0,-3", "1"]);
        run(&mut doc, &mut p, &["block", "Bolt", "0,0", "all", ""]);
        assert_eq!(doc.drawing().entities.len(), 1, "selection converted to one reference");
        assert!(doc.drawing().blocks.contains_key("BOLT"));

        run(&mut doc, &mut p, &["insert", "bolt", "10,0", "2", "90", "P-42"]);
        assert!(!p.is_active());
        let ins = doc.drawing().entities.values().last().unwrap().clone();
        let Shape::Insert { attribs, .. } = &ins.shape else { panic!() };
        assert_eq!(attribs[0].value(), "P-42");
        // The reference snaps and picks like real geometry: circle of radius 4 at (10,0).
        assert!((ins.shape.distance_to(v2(14., 0.))).abs() < 1e-9);
        // Attribute text was rotated with the block: (0,-3)·2 rotated 90° → (6, 0) + (10,0).
        let Shape::Text { pos, .. } = attribs[0].text else { panic!() };
        assert!(pos.dist(v2(16., 0.)) < 1e-9, "{pos:?}");

        // TEXTEDIT on the reference edits its attribute values.
        let h = *doc.drawing().entities.keys().last().unwrap();
        p.run_with("TEXTEDIT", Box::new(crate::draw_cmds::TextEditCmd::new(Some(h))), &mut doc);
        p.submit_text("P-43", &mut doc, None);
        assert!(!p.is_active());
        let Shape::Insert { attribs, .. } = &doc.drawing().entities[&h].shape else { panic!() };
        assert_eq!(attribs[0].value(), "P-43");

        // EXPLODE gives back a circle and the attribute value as text.
        run(&mut doc, &mut p, &["explode", "l", ""]);
        let kinds: Vec<_> = doc.drawing().entities.values().map(|e| e.shape.kind_name()).collect();
        assert_eq!(kinds, vec!["INSERT", "CIRCLE", "TEXT"]);
        p.submit_text("u", &mut doc, None);
        assert_eq!(doc.drawing().entities.len(), 2, "explode undone");
        let _ = ins;
    }

    #[test]
    fn redefining_a_block_updates_references() {
        let mut doc = Document::default();
        let mut p = Processor::default();
        run(&mut doc, &mut p, &["l", "0,0", "1,0", "", "block", "B", "0,0", "all", ""]);
        run(&mut doc, &mut p, &["c", "0,0", "5", "block", "B", "y", "0,0", "l", ""]);
        // The first reference now shows a circle (radius 5) instead of the line.
        let first = doc.drawing().entities.values().next().unwrap();
        assert!(first.shape.distance_to(v2(5., 0.)) < 1e-9);
    }
}
