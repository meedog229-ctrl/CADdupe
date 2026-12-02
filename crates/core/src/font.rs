//! Text fonts: single-stroke fonts in the style of SHX fonts, and TrueType/OpenType outlines.
//!
//! **Stroke fonts.** CAD programs' classic `.shx` fonts (`txt`, `simplex`, `romans`,
//! `romand`, …) are single-line fonts that descend from the public-domain Hershey fonts of
//! the 1960s. We build ours from the Hershey data itself (see `fonts/hershey/NOTICE`), so a
//! style that names `simplex.shx` gets the familiar Roman Simplex shapes and widths. A text
//! style that names any `.shx` file is mapped to the closest Hershey face; unknown ones use
//! Roman Simplex, as CAD programs substitute their alternate font.
//!
//! **TrueType fonts** are read from the operating system's font folders (like CAD programs
//! do) with `ttf-parser`. A style naming `arial.ttf` gets Arial where it is installed and
//! otherwise a metric-compatible substitute (Liberation Sans, Arimo), so text keeps its
//! width; then any sans-serif found; and finally the stroke font.
//!
//! **Units.** Glyphs are in *cap-height units*: the baseline is y = 0 and capital letters
//! reach y = 1, because a CAD text height is the height of the capitals. TrueType glyphs
//! are filled (outline contours plus a triangulation); stroke glyphs are polylines.
//!
//! **Registry.** Text shapes carry only a style *name*, so the fonts behind the current
//! drawing's styles live in a process-wide registry, refreshed by `Drawing::resolve_all`
//! and whenever a style changes. Unknown names fall back to STANDARD.

use crate::geom::{v2, Vec2};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

/// A text style (the STYLE table): which font and how to shape it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    pub name: String,
    /// Font file as stored in drawings: `arial.ttf`, `simplex.shx`, `txt` …
    pub font: String,
    /// Big font file for Asian scripts (kept for round-tripping).
    #[serde(default)]
    pub bigfont: String,
    /// Fixed text height; 0 means "ask for a height".
    #[serde(default)]
    pub height: f64,
    /// Default width factor for new text.
    pub width: f64,
    /// Oblique angle (radians, positive slants to the right).
    #[serde(default)]
    pub oblique: f64,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle::new("Standard", "arial.ttf")
    }
}

impl TextStyle {
    pub fn new(name: &str, font: &str) -> Self {
        TextStyle {
            name: name.into(),
            font: font.into(),
            bigfont: String::new(),
            height: 0.0,
            width: 1.0,
            oblique: 0.0,
        }
    }
}

/// One glyph in cap-height units.
#[derive(Debug, Default)]
pub struct Glyph {
    pub advance: f64,
    /// Single-stroke paths (stroke fonts).
    pub strokes: Vec<Vec<Vec2>>,
    /// Closed outline contours, even-odd (outline fonts).
    pub contours: Vec<Vec<Vec2>>,
    /// Triangulation of `contours`: vertex list and index triples.
    pub tri_vertices: Vec<Vec2>,
    pub tri_indices: Vec<u32>,
}

impl Glyph {
    fn filled(advance: f64, contours: Vec<Vec<Vec2>>) -> Glyph {
        let (tri_vertices, tri_indices) = triangulate(&contours);
        Glyph { advance, strokes: vec![], contours, tri_vertices, tri_indices }
    }
}

pub enum FontKind {
    Stroke(HashMap<char, Arc<Glyph>>),
    Outline(OutlineFont),
}

pub struct Font {
    /// What the font is, for messages ("Roman Simplex (stroke)", a file path …).
    pub label: String,
    kind: FontKind,
}

pub struct OutlineFont {
    data: Vec<u8>,
    index: u32,
    cap: f64,
    upm: f64,
    cache: Mutex<HashMap<char, Option<Arc<Glyph>>>>,
}

impl Font {
    pub fn is_stroke(&self) -> bool {
        matches!(self.kind, FontKind::Stroke(_))
    }

    /// The glyph for `c`, from this font or the fallback fonts; a `?` if nobody has it.
    pub fn glyph(&self, c: char) -> Arc<Glyph> {
        if let Some(g) = self.own_glyph(c) {
            return g;
        }
        if c.is_whitespace() || c.is_control() {
            return self.own_glyph(' ').unwrap_or_else(|| Arc::new(Glyph { advance: 0.6, ..Default::default() }));
        }
        // The diameter sign (%%c) is missing from most text fonts; CAD programs show the
        // font's Ø there.
        if matches!(c, '⌀' | '∅') {
            if let Some(g) = self.own_glyph('Ø') {
                return g;
            }
        }
        if let Some(fb) = fallback_outline() {
            if !std::ptr::eq(fb.as_ref(), self) {
                if let Some(g) = fb.own_glyph(c) {
                    return g;
                }
            }
        }
        self.own_glyph('?').unwrap_or_else(|| Arc::new(Glyph { advance: 0.6, ..Default::default() }))
    }

    fn own_glyph(&self, c: char) -> Option<Arc<Glyph>> {
        match &self.kind {
            FontKind::Stroke(map) => map.get(&c).cloned(),
            FontKind::Outline(f) => f.glyph(c),
        }
    }
}

impl OutlineFont {
    fn load(data: Vec<u8>, index: u32) -> Option<OutlineFont> {
        let face = ttf_parser::Face::parse(&data, index).ok()?;
        let upm = face.units_per_em() as f64;
        // Cap height: OS/2 value, else the height of "H", else 70 % of the em.
        let cap = face
            .capital_height()
            .filter(|&h| h > 0)
            .map(f64::from)
            .or_else(|| {
                let g = face.glyph_index('H')?;
                face.glyph_bounding_box(g).map(|b| b.y_max as f64)
            })
            .filter(|&h| h > 0.0)
            .unwrap_or(0.7 * upm);
        Some(OutlineFont { data, index, cap, upm, cache: Mutex::new(HashMap::new()) })
    }

    fn glyph(&self, c: char) -> Option<Arc<Glyph>> {
        if let Some(g) = self.cache.lock().unwrap().get(&c) {
            return g.clone();
        }
        let built = self.build(c).map(Arc::new);
        self.cache.lock().unwrap().insert(c, built.clone());
        built
    }

    fn build(&self, c: char) -> Option<Glyph> {
        let face = ttf_parser::Face::parse(&self.data, self.index).ok()?;
        let id = face.glyph_index(c)?;
        if id.0 == 0 {
            return None; // .notdef
        }
        let k = 1.0 / self.cap;
        let advance = face.glyph_hor_advance(id).unwrap_or(0) as f64 * k;
        // Flatten curves to 1/1000 em: invisible at any sensible zoom.
        let mut b = Outliner { k, tol: self.upm / 1000.0, contours: vec![], cur: vec![], last: v2(0., 0.) };
        face.outline_glyph(id, &mut b);
        ttf_parser::OutlineBuilder::close(&mut b);
        Some(Glyph::filled(advance, b.contours))
    }
}

struct Outliner {
    k: f64,
    tol: f64,
    contours: Vec<Vec<Vec2>>,
    cur: Vec<Vec2>,
    last: Vec2, // font units
}

impl Outliner {
    fn push(&mut self, p: Vec2) {
        self.last = p;
        self.cur.push(p * self.k);
    }
    fn steps(&self, len: f64) -> usize {
        // Chord error of a curve with control polygon length `len`, roughly len²/(8 n²).
        ((len / (8.0 * self.tol)).sqrt().ceil() as usize).clamp(1, 64)
    }
}

impl ttf_parser::OutlineBuilder for Outliner {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        self.push(v2(x as f64, y as f64));
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.push(v2(x as f64, y as f64));
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (p0, p1, p2) = (self.last, v2(x1 as f64, y1 as f64), v2(x as f64, y as f64));
        let n = self.steps(p0.dist(p1) + p1.dist(p2));
        for i in 1..=n {
            let t = i as f64 / n as f64;
            let u = 1.0 - t;
            self.push(p0 * (u * u) + p1 * (2.0 * u * t) + p2 * (t * t));
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (p0, p1, p2, p3) = (self.last, v2(x1 as f64, y1 as f64), v2(x2 as f64, y2 as f64), v2(x as f64, y as f64));
        let n = self.steps(p0.dist(p1) + p1.dist(p2) + p2.dist(p3));
        for i in 1..=n {
            let t = i as f64 / n as f64;
            let u = 1.0 - t;
            self.push(p0 * (u * u * u) + p1 * (3.0 * u * u * t) + p2 * (3.0 * u * t * t) + p3 * (t * t * t));
        }
    }
    fn close(&mut self) {
        let mut c = std::mem::take(&mut self.cur);
        if c.len() > 1 && c.first() == c.last() {
            c.pop();
        }
        if c.len() >= 3 {
            self.contours.push(c);
        }
    }
}

// ------------------------------------------------------------------ stroke fonts

/// Built-in stroke faces: (key, label, Hershey data).
const HERSHEY: &[(&str, &str, &str)] = &[
    ("rowmans", "Roman Simplex", include_str!("../fonts/hershey/rowmans.jhf")),
    ("rowmand", "Roman Duplex", include_str!("../fonts/hershey/rowmand.jhf")),
    ("rowmant", "Roman Triplex", include_str!("../fonts/hershey/rowmant.jhf")),
    ("timesi", "Italic", include_str!("../fonts/hershey/timesi.jhf")),
    ("greek", "Greek Simplex", include_str!("../fonts/hershey/greek.jhf")),
    ("scripts", "Script Simplex", include_str!("../fonts/hershey/scripts.jhf")),
];

/// The Hershey face used for an `.shx` font name (file stem, lower case).
fn hershey_for(stem: &str) -> &'static str {
    match stem {
        "romand" | "isocp2" | "isoct2" => "rowmand",
        "romant" | "romanc" | "isocp3" | "isoct3" => "rowmant",
        "italic" | "italicc" | "italict" => "timesi",
        "greeks" | "greekc" => "greek",
        "scripts" | "scriptc" => "scripts",
        _ => "rowmans", // txt, simplex, romans, monotxt, isocp, isoct, gdt, unknown
    }
}

/// Parse Hershey `.jhf` data: one glyph per line for ASCII 32…126. Each line holds a
/// 5-digit id, a 3-digit vertex count, then coordinate pairs as letters offset from 'R';
/// the first pair is the left and right side bearing, " R" lifts the pen. y grows downward;
/// capitals span y = −12 … 9, so the baseline is 9 and the cap height 21 units.
fn parse_jhf(data: &str) -> HashMap<char, Arc<Glyph>> {
    const BASE: f64 = 9.0;
    const CAP: f64 = 21.0;
    let mut out = HashMap::new();
    for (i, line) in data.lines().filter(|l| l.len() >= 10).enumerate() {
        let Some(ch) = char::from_u32(32 + i as u32) else { continue };
        let b = line.as_bytes();
        let coord = |c: u8| c as f64 - b'R' as f64;
        let (left, right) = (coord(b[8]), coord(b[9]));
        let mut strokes: Vec<Vec<Vec2>> = vec![vec![]];
        for pair in b[10..].as_chunks::<2>().0 {
            if pair == b" R" {
                strokes.push(vec![]);
            } else {
                let p = v2((coord(pair[0]) - left) / CAP, (BASE - coord(pair[1])) / CAP);
                strokes.last_mut().unwrap().push(p);
            }
        }
        strokes.retain(|s| !s.is_empty());
        out.insert(ch, Arc::new(Glyph { advance: (right - left) / CAP, strokes, ..Default::default() }));
    }
    add_cad_symbols(&mut out);
    out
}

/// The three symbols every CAD font has (%%d, %%p, %%c), drawn in the stroke style.
fn add_cad_symbols(map: &mut HashMap<char, Arc<Glyph>>) {
    let circle = |c: Vec2, r: f64| -> Vec<Vec2> {
        (0..=24).map(|i| c + Vec2::from_polar(r, i as f64 / 24.0 * std::f64::consts::TAU)).collect()
    };
    let g = |advance: f64, strokes: Vec<Vec<Vec2>>| Arc::new(Glyph { advance, strokes, ..Default::default() });
    map.entry('°').or_insert_with(|| g(0.5, vec![circle(v2(0.25, 0.85), 0.15)]));
    map.entry('±').or_insert_with(|| {
        g(
            1.0,
            vec![
                vec![v2(0.5, 0.25), v2(0.5, 0.95)],
                vec![v2(0.15, 0.6), v2(0.85, 0.6)],
                vec![v2(0.15, 0.0), v2(0.85, 0.0)],
            ],
        )
    });
    let dia = g(1.0, vec![circle(v2(0.5, 0.5), 0.38), vec![v2(0.12, -0.05), v2(0.88, 1.05)]]);
    map.entry('⌀').or_insert_with(|| dia.clone());
    map.entry('Ø').or_insert_with(|| dia);
}

fn stroke_font(key: &str) -> Arc<Font> {
    static CACHE: OnceLock<Mutex<HashMap<String, Arc<Font>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    cache
        .entry(key.to_string())
        .or_insert_with(|| {
            let (_, label, data) = HERSHEY.iter().find(|(k, ..)| *k == key).unwrap_or(&HERSHEY[0]);
            Arc::new(Font { label: format!("{label} (stroke)"), kind: FontKind::Stroke(parse_jhf(data)) })
        })
        .clone()
}

// ------------------------------------------------------------------ system fonts

/// Font folders to search, most specific first.
fn font_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![];
    if let Some(d) = std::env::var_os("LINEWORK_FONTS") {
        dirs.extend(std::env::split_paths(&d));
    }
    if let Some(w) = std::env::var_os("WINDIR") {
        dirs.push(Path::new(&w).join("Fonts"));
    }
    if let Some(h) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(Path::new(&h).join("Microsoft/Windows/Fonts"));
    }
    if let Some(h) = std::env::var_os("HOME") {
        let h = PathBuf::from(h);
        dirs.extend([h.join(".local/share/fonts"), h.join(".fonts"), h.join("Library/Fonts")]);
    }
    dirs.extend(
        [
            "/Library/Fonts",
            "/System/Library/Fonts",
            "/System/Library/Fonts/Supplemental",
            "/usr/share/fonts",
            "/usr/local/share/fonts",
        ]
        .map(PathBuf::from),
    );
    dirs
}

/// Every font file found, by lower-case file name (first one wins). Scanned once.
fn font_files() -> &'static HashMap<String, PathBuf> {
    static FILES: OnceLock<HashMap<String, PathBuf>> = OnceLock::new();
    FILES.get_or_init(|| {
        let mut map = HashMap::new();
        fn walk(dir: &Path, depth: usize, map: &mut HashMap<String, PathBuf>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if depth < 4 {
                        walk(&p, depth + 1, map);
                    }
                } else if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
                    let n = n.to_ascii_lowercase();
                    if n.ends_with(".ttf") || n.ends_with(".otf") || n.ends_with(".ttc") {
                        map.entry(n).or_insert(p);
                    }
                }
            }
        }
        for d in font_dirs() {
            walk(&d, 0, &mut map);
        }
        map
    })
}

/// Metric-compatible (or at least similar) open substitutes for common fonts.
fn substitutes(file: &str) -> &'static [&'static str] {
    match file.trim_end_matches(".ttf") {
        "arial" => &["liberationsans-regular.ttf", "arimo-regular.ttf"],
        "arialbd" => &["liberationsans-bold.ttf", "arimo-bold.ttf"],
        "ariali" => &["liberationsans-italic.ttf", "arimo-italic.ttf"],
        "arialbi" => &["liberationsans-bolditalic.ttf", "arimo-bolditalic.ttf"],
        "arialn" => &["liberationsansnarrow-regular.ttf"],
        "times" => &["liberationserif-regular.ttf", "tinos-regular.ttf"],
        "timesbd" => &["liberationserif-bold.ttf", "tinos-bold.ttf"],
        "timesi" => &["liberationserif-italic.ttf", "tinos-italic.ttf"],
        "timesbi" => &["liberationserif-bolditalic.ttf", "tinos-bolditalic.ttf"],
        "cour" => &["liberationmono-regular.ttf", "cousine-regular.ttf"],
        "courbd" => &["liberationmono-bold.ttf", "cousine-bold.ttf"],
        "couri" => &["liberationmono-italic.ttf", "cousine-italic.ttf"],
        "calibrib" => &["carlito-bold.ttf"],
        "calibrii" => &["carlito-italic.ttf"],
        "calibri" => &["carlito-regular.ttf"],
        "cambria" => &["caladea-regular.ttf"],
        _ => &[],
    }
}

const SANS_FALLBACKS: &[&str] = &[
    "arial.ttf",
    "liberationsans-regular.ttf",
    "arimo-regular.ttf",
    "dejavusans.ttf",
    "freesans.ttf",
    "helvetica.ttc",
    "notosans-regular.ttf",
];

fn load_outline(path: &Path) -> Option<Arc<Font>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Option<Arc<Font>>>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    cache
        .entry(path.to_path_buf())
        .or_insert_with(|| {
            let data = std::fs::read(path).ok()?;
            let f = OutlineFont::load(data, 0)?;
            Some(Arc::new(Font { label: path.display().to_string(), kind: FontKind::Outline(f) }))
        })
        .clone()
}

/// Font choices for a style: the stroke fonts by their CAD names, then every installed
/// TrueType/OpenType file (lower-case file names, sorted).
pub fn available_fonts() -> Vec<String> {
    let mut v: Vec<String> =
        ["txt.shx", "simplex.shx", "romans.shx", "romand.shx", "romant.shx", "italic.shx", "greeks.shx", "scripts.shx"]
            .map(String::from)
            .to_vec();
    let mut ttf: Vec<String> = font_files().keys().cloned().collect();
    ttf.sort();
    // Arial and friends are offered even when only a substitute is installed.
    for common in ["arial.ttf", "arialbd.ttf", "times.ttf", "cour.ttf", "calibri.ttf"] {
        if !ttf.iter().any(|f| f == common) {
            ttf.insert(0, common.to_string());
        }
    }
    v.extend(ttf);
    v
}

/// A sans-serif outline font for characters the stroke fonts lack (accents, ½, CJK …).
fn fallback_outline() -> Option<Arc<Font>> {
    static FB: OnceLock<Option<Arc<Font>>> = OnceLock::new();
    FB.get_or_init(|| SANS_FALLBACKS.iter().find_map(|n| font_files().get(*n)).and_then(|p| load_outline(p))).clone()
}

/// The font for a style's font field ("arial.ttf", "simplex.shx", "txt", a path …).
pub fn resolve_font(spec: &str) -> Arc<Font> {
    let spec = spec.trim();
    let lower = spec.to_ascii_lowercase();
    let file = Path::new(&lower).file_name().and_then(|f| f.to_str()).unwrap_or("").to_string();
    let is_outline = [".ttf", ".otf", ".ttc"].iter().any(|e| file.ends_with(e));
    if is_outline {
        // An absolute path that exists, the file name in the font folders, a substitute,
        // then any sans-serif.
        let direct = Path::new(spec);
        let found = direct
            .is_file()
            .then(|| direct.to_path_buf())
            .or_else(|| font_files().get(&file).cloned())
            .or_else(|| substitutes(&file).iter().find_map(|s| font_files().get(*s).cloned()));
        if let Some(f) = found.as_deref().and_then(load_outline) {
            return f;
        }
        if let Some(f) = fallback_outline() {
            return f;
        }
        return stroke_font("rowmans");
    }
    let stem = file.trim_end_matches(".shx");
    stroke_font(hershey_for(stem))
}

/// A font file for a family name with bold/italic, as MTEXT's `\fArial|b1|i0;` names
/// fonts: the usual Windows file names for common families, else any installed file named
/// after the family (`dejavusans-bold.ttf`, `DejaVuSans-Bold.ttf` …), else `family.ttf`
/// (which `resolve_font` substitutes as usual).
pub fn family_font_spec(family: &str, bold: bool, italic: bool) -> String {
    let fam = family.trim().to_ascii_lowercase();
    let pick =
        |r: &str, b: &str, i: &str, bi: &str| format!("{}.ttf", [r, b, i, bi][bold as usize + 2 * italic as usize]);
    match fam.as_str() {
        "arial" => return pick("arial", "arialbd", "ariali", "arialbi"),
        "times new roman" | "times" => return pick("times", "timesbd", "timesi", "timesbi"),
        "courier new" | "courier" => return pick("cour", "courbd", "couri", "courbi"),
        "calibri" => return pick("calibri", "calibrib", "calibrii", "calibriz"),
        _ => {}
    }
    let stem: String = fam.chars().filter(|c| !c.is_whitespace()).collect();
    let style = ["regular", "bold", "italic", "bolditalic"][bold as usize + 2 * italic as usize];
    let alt = ["book", "bold", "oblique", "boldoblique"][bold as usize + 2 * italic as usize];
    let mut cands = vec![format!("{stem}-{style}"), format!("{stem}-{alt}")];
    if !bold && !italic {
        cands.insert(0, stem.clone());
    }
    for c in &cands {
        for ext in ["ttf", "otf"] {
            let f = format!("{c}.{ext}");
            if font_files().contains_key(&f) {
                return f;
            }
        }
    }
    format!("{stem}.ttf")
}

/// An internal style for a font + oblique combination (used for formatted MTEXT runs);
/// registered on first use. Returns its name.
pub fn ensure_style(font: &str, oblique: f64) -> String {
    let name = format!("@{font}|{:.6}", oblique);
    if !registry().read().unwrap().contains_key(&name.to_uppercase()) {
        let s = TextStyle { oblique, ..TextStyle::new(&name, font) };
        register_styles([&s]);
    }
    name
}

/// The font file behind a style name (used when MTEXT changes only bold/italic or slant).
pub fn style_font_spec(style: &str) -> Option<String> {
    SPECS.read().unwrap().get(&style.to_uppercase()).cloned()
}

static SPECS: std::sync::LazyLock<RwLock<HashMap<String, String>>> = std::sync::LazyLock::new(Default::default);

// ------------------------------------------------------------------ registry

struct StyleFont {
    font: Arc<Font>,
    oblique: f64,
}

fn registry() -> &'static RwLock<HashMap<String, Arc<StyleFont>>> {
    static R: OnceLock<RwLock<HashMap<String, Arc<StyleFont>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// Make the registry match a drawing's text styles (keys are upper-case names).
pub fn register_styles<'a>(styles: impl IntoIterator<Item = &'a TextStyle>) {
    let mut map = registry().write().unwrap();
    GENERATION.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    for s in styles {
        let key = s.name.to_uppercase();
        SPECS.write().unwrap().insert(key.clone(), s.font.clone());
        let same =
            map.get(&key).is_some_and(|f| f.oblique == s.oblique && Arc::ptr_eq(&f.font, &resolve_font(&s.font)));
        if !same {
            map.insert(key, Arc::new(StyleFont { font: resolve_font(&s.font), oblique: s.oblique }));
        }
    }
}

/// Bumped whenever the registry changes, so per-thread lookup caches know to refresh.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn style_font(style: &str) -> Arc<StyleFont> {
    // Text measuring asks for the same few styles millions of times: remember the answers
    // per thread (keyed by the exact name) until the registry changes.
    thread_local! {
        static CACHE: std::cell::RefCell<(u64, HashMap<String, Arc<StyleFont>>)> = Default::default();
    }
    let generation = GENERATION.load(std::sync::atomic::Ordering::Acquire);
    if let Some(f) = CACHE.with(|c| {
        let c = c.borrow();
        (c.0 == generation).then(|| c.1.get(style).cloned()).flatten()
    }) {
        return f;
    }
    let f = style_font_uncached(style);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.0 != generation {
            *c = (generation, HashMap::new());
        }
        c.1.insert(style.to_string(), f.clone());
    });
    f
}

fn style_font_uncached(style: &str) -> Arc<StyleFont> {
    let map = registry().read().unwrap();
    if let Some(f) = map.get(&style.to_uppercase()).or_else(|| map.get("STANDARD")) {
        return f.clone();
    }
    drop(map);
    Arc::new(StyleFont { font: resolve_font(&TextStyle::default().font), oblique: 0.0 })
}

/// The oblique angle of a registered style (0 if unknown).
pub fn style_oblique(style: &str) -> f64 {
    style_font(style).oblique
}

/// The font behind a style name (for display in the UI).
pub fn font_of_style(style: &str) -> Arc<Font> {
    style_font(style).font.clone()
}

// ------------------------------------------------------------------ layout

/// A line of text laid out in cap-height units.
pub struct Line {
    pub glyphs: Vec<(Arc<Glyph>, f64)>,
    /// Total advance (cap-height units, before the width factor).
    pub advance: f64,
    pub oblique: f64,
}

pub fn layout_line(text: &str, style: &str) -> Line {
    let sf = style_font(style);
    let mut x = 0.0;
    let glyphs = text
        .chars()
        .map(|c| {
            let g = sf.font.glyph(c);
            let at = x;
            x += g.advance;
            (g, at)
        })
        .collect();
    Line { glyphs, advance: x, oblique: sf.oblique }
}

/// Width of a line of text at `height` with a width factor.
pub fn text_width(text: &str, style: &str, height: f64, width_factor: f64) -> f64 {
    let sf = style_font(style);
    text.chars().map(|c| sf.font.glyph(c).advance).sum::<f64>() * height * width_factor
}

/// Text geometry in world coordinates.
#[derive(Debug, Default, Clone)]
pub struct TextGeometry {
    pub strokes: Vec<Vec<Vec2>>,
    /// Closed contours (even-odd) of filled glyphs.
    pub contours: Vec<Vec<Vec2>>,
    /// Triangles of filled glyphs.
    pub tri_vertices: Vec<Vec2>,
    pub tri_indices: Vec<u32>,
}

impl Line {
    /// Place the line: `origin` is the baseline-left point, `dir`/`up` unit axes.
    pub fn geometry(&self, origin: Vec2, dir: Vec2, up: Vec2, height: f64, width_factor: f64) -> TextGeometry {
        let shear = self.oblique.tan();
        let map =
            |x0: f64, p: Vec2| origin + dir * ((x0 + p.x + p.y * shear) * height * width_factor) + up * (p.y * height);
        let mut out = TextGeometry::default();
        for (g, x0) in &self.glyphs {
            let x0 = *x0;
            out.strokes.extend(g.strokes.iter().map(|s| s.iter().map(|p| map(x0, *p)).collect()));
            out.contours.extend(g.contours.iter().map(|c| c.iter().map(|p| map(x0, *p)).collect()));
            let base = out.tri_vertices.len() as u32;
            out.tri_vertices.extend(g.tri_vertices.iter().map(|p| map(x0, *p)));
            out.tri_indices.extend(g.tri_indices.iter().map(|i| i + base));
        }
        out
    }
}

// ------------------------------------------------------------------ triangulation

/// Triangulate even-odd filled polygons: a loop nested inside an odd number of others is a
/// hole of the loop one level up that contains it. Returns vertices and index triples.
pub fn triangulate(polys: &[Vec<Vec2>]) -> (Vec<Vec2>, Vec<u32>) {
    let inside = |p: Vec2, poly: &Vec<Vec2>| crate::hatch::inside(std::slice::from_ref(poly), p);
    let depth: Vec<usize> = polys
        .iter()
        .enumerate()
        .map(|(i, p)| polys.iter().enumerate().filter(|(j, q)| *j != i && !p.is_empty() && inside(p[0], q)).count())
        .collect();
    let (mut verts, mut idx) = (vec![], vec![]);
    for (i, outer) in polys.iter().enumerate().filter(|(i, _)| depth[*i].is_multiple_of(2)) {
        let holes: Vec<&Vec<Vec2>> = polys
            .iter()
            .enumerate()
            .filter(|(j, h)| depth[*j] == depth[i] + 1 && !h.is_empty() && inside(h[0], outer))
            .map(|(_, h)| h)
            .collect();
        let mut data: Vec<f64> = outer.iter().flat_map(|p| [p.x, p.y]).collect();
        let mut hole_idx = vec![];
        for h in &holes {
            hole_idx.push(data.len() / 2);
            data.extend(h.iter().flat_map(|p| [p.x, p.y]));
        }
        if let Ok(tris) = earcutr::earcut(&data, &hole_idx, 2) {
            let base = verts.len() as u32;
            verts.extend(data.as_chunks::<2>().0.iter().map(|c| v2(c[0], c[1])));
            idx.extend(tris.into_iter().map(|t| base + t as u32));
        }
    }
    (verts, idx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hershey_simplex_metrics() {
        let f = resolve_font("simplex.shx");
        assert!(f.is_stroke());
        let h = f.glyph('H');
        let ys: Vec<f64> = h.strokes.iter().flatten().map(|p| p.y).collect();
        let (lo, hi) = ys.iter().fold((f64::MAX, f64::MIN), |(a, b), y| (a.min(*y), b.max(*y)));
        assert!(lo.abs() < 1e-12 && (hi - 1.0).abs() < 1e-12, "H spans baseline to cap height: {lo}..{hi}");
        assert!((h.advance - 22.0 / 21.0).abs() < 1e-12);
        assert!(f.glyph(' ').strokes.is_empty() && f.glyph(' ').advance > 0.0);
        // CAD symbols exist in the stroke font itself.
        for c in ['°', '±', '⌀'] {
            assert!(!f.glyph(c).strokes.is_empty(), "{c}");
        }
        // txt and romans map to Roman Simplex; romand is the duplex face.
        assert!(Arc::ptr_eq(&resolve_font("txt"), &f));
        assert!(Arc::ptr_eq(&resolve_font("ROMANS.SHX"), &f));
        assert!(!Arc::ptr_eq(&resolve_font("romand.shx"), &f));
    }

    #[test]
    fn layout_and_geometry() {
        register_styles([&TextStyle::new("TEST-SIMPLEX", "simplex.shx")]);
        let l = layout_line("HI", "test-simplex");
        assert_eq!(l.glyphs.len(), 2);
        assert!((text_width("HI", "Test-Simplex", 2.0, 0.5) - l.advance).abs() < 1e-12);
        let g = l.geometry(v2(10., 0.), v2(0., 1.), v2(-1., 0.), 2.0, 1.0); // rotated 90°
        let xs: Vec<f64> = g.strokes.iter().flatten().map(|p| p.x).collect();
        assert!(xs.iter().all(|x| (8.0 - 1e-9..=10.0 + 1e-9).contains(x)), "caps rise to the left");
    }

    #[test]
    fn outline_fonts_when_installed() {
        let f = resolve_font("arial.ttf");
        if f.is_stroke() {
            return; // no TrueType fonts on this machine: the stroke font stands in
        }
        let h = f.glyph('H');
        assert!(!h.contours.is_empty() && !h.tri_indices.is_empty());
        let top = h.contours.iter().flatten().map(|p| p.y).fold(f64::MIN, f64::max);
        assert!((top - 1.0).abs() < 0.03, "cap height normalised: {top}");
        // "O" has a hole: its triangles cover the ring only.
        let o = f.glyph('O');
        assert_eq!(o.contours.len(), 2);
        let area: f64 = o
            .tri_indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                let (a, b, c) =
                    (o.tri_vertices[t[0] as usize], o.tri_vertices[t[1] as usize], o.tri_vertices[t[2] as usize]);
                ((b - a).cross(c - a) / 2.0).abs()
            })
            .sum();
        let ring = crate::hatch::polygon_area(&o.contours[0]).abs() - crate::hatch::polygon_area(&o.contours[1]).abs();
        assert!((area - ring.abs()).abs() < 1e-6 * area.max(1.0), "{area} vs {ring}");
        // The diameter sign falls back to the font's Ø rather than "?".
        assert!(Arc::ptr_eq(&f.glyph('⌀'), &f.glyph('Ø')));
        // Arial's "W" is wider than its "i".
        assert!(f.glyph('W').advance > 2.0 * f.glyph('i').advance);
    }
}
