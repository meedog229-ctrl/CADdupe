//! Entity model and drawing database (pure data — no index, no undo).

use crate::geom::Aabb;
pub use crate::linetype::Linetype;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Object handle. Unique within a drawing, never reused; written as hex in DXF.
pub type Handle = u64;

/// Entity/layer color. `Aci` is an AutoCAD-Color-Index-style palette index 1..=255
/// (palette values derived in [`aci_rgb`], not copied from any vendor table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    ByLayer,
    ByBlock,
    Aci(u8),
}

impl Color {
    /// DXF group-62 encoding.
    pub fn to_dxf(self) -> i16 {
        match self {
            Color::ByBlock => 0,
            Color::ByLayer => 256,
            Color::Aci(i) => i as i16,
        }
    }
    pub fn from_dxf(v: i16) -> Color {
        match v.unsigned_abs() {
            0 => Color::ByBlock,
            i @ 1..=255 => Color::Aci(i as u8),
            _ => Color::ByLayer,
        }
    }
}

/// Lineweight in hundredths of a millimetre; negative values are the DXF specials.
pub const LW_BYLAYER: i16 = -1;
pub const LW_BYBLOCK: i16 = -2;
pub const LW_DEFAULT: i16 = -3;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub name: String,
    /// Always a concrete index 1..=255.
    pub color: u8,
    pub linetype: String,
    pub lineweight: i16,
    pub on: bool,
    pub frozen: bool,
    pub locked: bool,
    pub plot: bool,
}

impl Layer {
    pub fn new(name: impl Into<String>) -> Layer {
        Layer {
            name: name.into(),
            color: 7,
            linetype: "Continuous".into(),
            lineweight: LW_DEFAULT,
            on: true,
            frozen: false,
            locked: false,
            plot: true,
        }
    }
    pub fn is_visible(&self) -> bool {
        self.on && !self.frozen
    }
}

pub use crate::shape::{HAlign, PolyVertex, Shape, SnapKind, TextFrame, VAlign};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entity {
    pub layer: Handle,
    pub color: Color,
    pub lineweight: i16,
    /// Linetype name; None = ByLayer.
    #[serde(default)]
    pub linetype: Option<String>,
    /// Per-object linetype scale (CELTSCALE), multiplied by the drawing's LTSCALE.
    #[serde(default = "one")]
    pub ltscale: f64,
    /// 0 = model space, otherwise the id of the layout (paper space) it belongs to.
    #[serde(default)]
    pub space: u32,
    pub shape: Shape,
}

fn one() -> f64 {
    1.0
}

impl Entity {
    /// A new entity with ByLayer properties.
    pub fn new(layer: Handle, shape: Shape) -> Entity {
        Entity { layer, color: Color::ByLayer, lineweight: LW_BYLAYER, linetype: None, ltscale: 1.0, space: 0, shape }
    }
}

/// A saved view: the window it shows, in model space (0) or a layout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedView {
    pub name: String,
    pub center: crate::geom::Vec2,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub space: u32,
}

/// How one palette color plots under a pen table.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pen {
    /// Output color (palette index; 0 = black); None = the object's own color.
    pub color: Option<u8>,
    /// Pen width in mm; None = the object's lineweight.
    pub lineweight: Option<f64>,
    /// Ink intensity in percent (100 = full; lower values print lighter).
    pub screening: u8,
}

/// Lineweight used for "Default" (LWDEFAULT), in hundredths of a millimetre.
pub const LW_DEFAULT_VALUE: i16 = 25;

/// Anything with a handle that undo can snapshot.
#[derive(Debug, Clone, PartialEq)]
pub enum Object {
    Entity(Entity),
    Layer(Layer),
}

#[derive(Debug, Clone)]
pub struct Drawing {
    pub layers: BTreeMap<Handle, Layer>,
    /// Model space entities in draw order (handles are monotonic, so handle order = creation order).
    pub entities: BTreeMap<Handle, Entity>,
    pub next_handle: Handle,
    pub current_layer: Handle,
    /// Loaded linetypes by upper-case name.
    pub linetypes: BTreeMap<String, Linetype>,
    /// Paper-space layouts, in tab order.
    pub layouts: Vec<crate::layout::Layout>,
    /// Block definitions by upper-case name.
    pub blocks: BTreeMap<String, crate::block::BlockDef>,
    /// Dimension styles by upper-case name (always contains "STANDARD").
    pub dimstyles: BTreeMap<String, crate::dim::DimStyle>,
    /// DIMSTYLE: the style new dimensions use.
    pub current_dimstyle: String,
    /// Text styles by upper-case name (always contains "STANDARD").
    pub text_styles: BTreeMap<String, crate::font::TextStyle>,
    /// TEXTSTYLE: the style new text uses.
    pub current_text_style: String,
    /// Pen table for plotting with `PlotStyles::Pens`, by palette color.
    pub pens: BTreeMap<u8, Pen>,
    /// Named views (VIEW) by upper-case name.
    pub views: BTreeMap<String, NamedView>,
    /// Groups (GROUP): name → member handles. Picking a member selects the group.
    pub groups: BTreeMap<String, Vec<Handle>>,
    /// External references: upper-case block name → path of the referenced drawing.
    pub xrefs: BTreeMap<String, String>,
    /// LTSCALE: global linetype scale.
    pub ltscale: f64,
    /// Properties given to new objects (CECOLOR, CELTYPE, CELWEIGHT).
    pub cecolor: Color,
    pub celtype: Option<String>,
    pub celweight: i16,
}

impl Default for Drawing {
    fn default() -> Self {
        Drawing::new()
    }
}

impl Drawing {
    pub fn new() -> Drawing {
        let mut layers = BTreeMap::new();
        // Handle 0x10 for layer "0"; lower handles are reserved for future table/dictionary objects.
        layers.insert(0x10, Layer::new("0"));
        Drawing {
            layers,
            entities: BTreeMap::new(),
            next_handle: 0x20,
            current_layer: 0x10,
            linetypes: crate::linetype::builtin().into_iter().map(|l| (l.name.to_ascii_uppercase(), l)).collect(),
            layouts: vec![crate::layout::Layout { id: 1, name: "Layout1".into(), width: 420.0, height: 297.0 }],
            blocks: BTreeMap::new(),
            dimstyles: BTreeMap::from([("STANDARD".to_string(), crate::dim::DimStyle::default())]),
            current_dimstyle: "Standard".into(),
            text_styles: BTreeMap::from([("STANDARD".to_string(), crate::font::TextStyle::default())]),
            current_text_style: "Standard".into(),
            pens: BTreeMap::new(),
            views: BTreeMap::new(),
            groups: BTreeMap::new(),
            xrefs: BTreeMap::new(),
            ltscale: 1.0,
            cecolor: Color::ByLayer,
            celtype: None,
            celweight: LW_BYLAYER,
        }
    }

    /// The current text style (TEXTSTYLE), or STANDARD.
    pub fn current_style(&self) -> &crate::font::TextStyle {
        self.text_styles
            .get(&self.current_text_style.to_uppercase())
            .or_else(|| self.text_styles.get("STANDARD"))
            .or_else(|| self.text_styles.values().next())
            .expect("STANDARD text style always exists")
    }

    pub fn alloc_handle(&mut self) -> Handle {
        let h = self.next_handle;
        self.next_handle += 1;
        h
    }

    /// CLAYER. Refuses frozen layers (you can't draw on something you can't see).
    pub fn set_current_if_unfrozen(&mut self, h: Handle) -> bool {
        match self.layers.get(&h) {
            Some(l) if !l.frozen => {
                self.current_layer = h;
                true
            }
            _ => false,
        }
    }

    pub fn layer_by_name(&self, name: &str) -> Option<Handle> {
        self.layers.iter().find(|(_, l)| l.name.eq_ignore_ascii_case(name)).map(|(h, _)| *h)
    }

    pub fn layer_zero(&self) -> Handle {
        self.layer_by_name("0").expect("layer 0 always exists")
    }

    pub fn entity_layer(&self, e: &Entity) -> Option<&Layer> {
        self.layers.get(&e.layer)
    }

    pub fn is_visible(&self, e: &Entity) -> bool {
        self.entity_layer(e).is_none_or(Layer::is_visible)
    }

    /// Visible and not on a locked layer.
    pub fn is_selectable(&self, e: &Entity) -> bool {
        self.entity_layer(e).is_none_or(|l| l.is_visible() && !l.locked)
    }

    /// Resolve ByLayer/ByBlock to a concrete palette index (ByBlock in model space → 7).
    pub fn effective_color(&self, e: &Entity) -> u8 {
        match e.color {
            Color::Aci(i) => i,
            Color::ByBlock => 7,
            Color::ByLayer => self.entity_layer(e).map_or(7, |l| l.color),
        }
    }

    /// The dash pattern an entity is drawn with (empty = continuous), already scaled.
    pub fn effective_pattern(&self, e: &Entity) -> (Vec<f64>, f64) {
        let name = match e.linetype.as_deref() {
            None => self.entity_layer(e).map_or("Continuous", |l| l.linetype.as_str()),
            Some(n) if n.eq_ignore_ascii_case("ByLayer") => {
                self.entity_layer(e).map_or("Continuous", |l| l.linetype.as_str())
            }
            Some(n) if n.eq_ignore_ascii_case("ByBlock") => "Continuous",
            Some(n) => n,
        };
        match self.linetypes.get(&name.to_ascii_uppercase()) {
            Some(lt) if !lt.is_continuous() => (lt.pattern.clone(), self.ltscale * e.ltscale),
            _ => (vec![], 1.0),
        }
    }

    /// Lineweight in hundredths of a millimetre after resolving ByLayer/ByBlock/Default.
    pub fn effective_lineweight(&self, e: &Entity) -> i16 {
        let lw = match e.lineweight {
            LW_BYLAYER => self.entity_layer(e).map_or(LW_DEFAULT, |l| l.lineweight),
            LW_BYBLOCK => LW_DEFAULT,
            w => w,
        };
        if lw < 0 {
            LW_DEFAULT_VALUE
        } else {
            lw
        }
    }

    /// Add a linetype if one with that name isn't loaded yet.
    pub fn ensure_linetype(&mut self, lt: Linetype) {
        self.linetypes.entry(lt.name.to_ascii_uppercase()).or_insert(lt);
    }

    pub fn object(&self, h: Handle) -> Option<Object> {
        self.entities
            .get(&h)
            .map(|e| Object::Entity(e.clone()))
            .or_else(|| self.layers.get(&h).map(|l| Object::Layer(l.clone())))
    }

    /// Raw write used by the undo machinery. `None` removes.
    pub(crate) fn put(&mut self, h: Handle, obj: Option<Object>) {
        self.entities.remove(&h);
        self.layers.remove(&h);
        match obj {
            Some(Object::Entity(e)) => {
                self.entities.insert(h, e);
            }
            Some(Object::Layer(l)) => {
                self.layers.insert(h, l);
            }
            None => {}
        }
        self.next_handle = self.next_handle.max(h + 1);
    }

    pub fn extents(&self) -> Option<Aabb> {
        self.extents_in(crate::layout::MODEL)
    }

    /// Extents of the visible entities of one space (model = 0, or a layout id).
    pub fn extents_in(&self, space: u32) -> Option<Aabb> {
        self.entities
            .values()
            .filter(|e| e.space == space && self.is_visible(e))
            .map(|e| e.shape.bbox())
            .reduce(Aabb::union)
    }
}

/// Palette index → sRGB. Indices 1–9 are the familiar primaries/greys; 10–249 sweep hue in
/// 15° steps with five brightness levels, alternating full and half saturation; 250–255 are
/// a grey ramp. Index 7 is "white" (renderers flip it to black on light backgrounds).
pub fn aci_rgb(index: u8) -> [u8; 3] {
    match index {
        1 => [255, 0, 0],
        2 => [255, 255, 0],
        3 => [0, 255, 0],
        4 => [0, 255, 255],
        5 => [0, 0, 255],
        6 => [255, 0, 255],
        0 | 7 => [255, 255, 255],
        8 => [128, 128, 128],
        9 => [192, 192, 192],
        10..=249 => {
            let hue = ((index / 10) as f64 - 1.0) * 15.0;
            let sub = index % 10;
            let value = [1.0, 0.65, 0.5, 0.3, 0.15][(sub / 2) as usize];
            let sat = if sub.is_multiple_of(2) { 1.0 } else { 0.5 };
            hsv_to_rgb(hue, sat, value)
        }
        250..=255 => {
            let g = (51.0 + (index - 250) as f64 * 40.8).round() as u8;
            [g, g, g]
        }
    }
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> [u8; 3] {
    let c = v * s;
    let hp = (h / 60.0) % 6.0;
    let x = c * (1.0 - (hp % 2.0 - 1.0).abs());
    let (r, g, b) = match hp as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    [((r + m) * 255.0).round() as u8, ((g + m) * 255.0).round() as u8, ((b + m) * 255.0).round() as u8]
}
