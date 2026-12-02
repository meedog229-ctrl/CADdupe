//! ASCII DXF import/export, written from the publicly documented DXF reference.
//!
//! A DXF file is a flat stream of (group code, value) line pairs. Code 0 starts a new
//! object, so we first split the stream into *records* (a code-0 type plus its pairs),
//! then walk the records with a small state machine that tracks SECTION/TABLE and the
//! classic POLYLINE … VERTEX … SEQEND sequence.
//!
//! **Reader** — ASCII DXF from R12 through current releases. Layers plus model-space LINE,
//! CIRCLE, ARC, LWPOLYLINE, 2D POLYLINE, ELLIPSE, SPLINE, POINT and TEXT. Entities whose
//! extrusion is −Z (mirrored in their object coordinate system) are converted to world
//! coordinates; tilted ones are skipped. Everything unsupported is counted in
//! [`DxfReport::skipped`]. Text is UTF-8 (R2007+) or Windows-1252 (older files).
//!
//! **Writer** — R2000 (AC1015): handles, owner pointers, subclass markers, the standard symbol
//! tables, model/paper-space block records and a root dictionary. R2000 is the oldest version
//! with ELLIPSE, SPLINE, LWPOLYLINE and lineweights, and nearly every DXF consumer reads it.

use crate::block::{Attrib, BlockDef};
use crate::curve::normalize_angle;
use crate::draw_cmds::decode_percent_codes;
use crate::geom::{line_line, v2, LineLine, Vec2};
use crate::model::{
    Color, Drawing, Entity, HAlign, Handle, Layer, Linetype, PolyVertex, Shape, VAlign, LW_BYLAYER, LW_DEFAULT,
};
use crate::nurbs::{self, Nurbs};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::f64::consts::{PI, TAU};
use std::fmt::Write as _;

#[derive(Debug, thiserror::Error)]
pub enum DxfError {
    #[error("binary DXF is not supported yet; save the file as ASCII DXF")]
    Binary,
    #[error("line {line}: expected a group code, found {found:?}")]
    BadCode { line: usize, found: String },
    #[error("line {line}: bad value {value:?} for group code {code}")]
    BadValue { line: usize, code: i32, value: String },
    #[error("unexpected end of file")]
    Truncated,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct DxfReport {
    pub version: Option<String>,
    pub entities_read: usize,
    /// Unsupported object types and how many of each were skipped.
    pub skipped: BTreeMap<String, usize>,
    pub warnings: Vec<String>,
}

impl DxfReport {
    pub fn summary(&self) -> String {
        let mut s = format!(
            "DXF {}: {} object(s) imported",
            self.version.as_deref().unwrap_or("(unknown version)"),
            self.entities_read
        );
        if !self.skipped.is_empty() {
            let list: Vec<_> = self.skipped.iter().map(|(k, n)| format!("{k} ×{n}")).collect();
            s += &format!("; skipped unsupported: {}", list.join(", "));
        }
        s
    }
    fn skip(&mut self, what: &str) {
        *self.skipped.entry(what.to_string()).or_default() += 1;
    }
}

struct Pair<'a> {
    code: i32,
    value: &'a str,
    line: usize,
}

struct Record<'a> {
    kind: &'a str,
    pairs: Vec<Pair<'a>>,
}

fn parse_f64(p: &Pair) -> Result<f64, DxfError> {
    p.value.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| DxfError::BadValue {
        line: p.line,
        code: p.code,
        value: p.value.into(),
    })
}

impl<'a> Record<'a> {
    fn str(&self, code: i32) -> Option<&'a str> {
        self.pairs.iter().find(|p| p.code == code).map(|p| p.value)
    }
    fn f64(&self, code: i32) -> Result<Option<f64>, DxfError> {
        self.pairs.iter().find(|p| p.code == code).map(parse_f64).transpose()
    }
    fn int(&self, code: i32) -> Result<Option<i64>, DxfError> {
        // Some writers emit integers as "1.0"; accept that.
        Ok(self.f64(code)?.map(|v| v as i64))
    }
    fn point(&self, xcode: i32) -> Result<Vec2, DxfError> {
        Ok(v2(self.f64(xcode)?.unwrap_or(0.0), self.f64(xcode + 10)?.unwrap_or(0.0)))
    }
    fn all_f64(&self, code: i32) -> Result<Vec<f64>, DxfError> {
        self.pairs.iter().filter(|p| p.code == code).map(parse_f64).collect()
    }
    /// Repeated points: each `xcode` starts a new point, `xcode + 10` sets its y.
    fn points(&self, xcode: i32) -> Result<Vec<Vec2>, DxfError> {
        let mut out: Vec<Vec2> = vec![];
        for p in &self.pairs {
            if p.code == xcode {
                out.push(v2(parse_f64(p)?, 0.0));
            } else if p.code == xcode + 10 {
                if let Some(last) = out.last_mut() {
                    last.y = parse_f64(p)?;
                }
            }
        }
        Ok(out)
    }
}

fn tokenize(text: &str) -> Result<Vec<Record<'_>>, DxfError> {
    let mut lines = text.lines().enumerate();
    let mut records: Vec<Record> = vec![];
    while let Some((i, code_line)) = lines.next() {
        let code_str = code_line.trim();
        if code_str.is_empty() && records.is_empty() {
            continue;
        }
        let code: i32 = code_str
            .parse()
            .map_err(|_| DxfError::BadCode { line: i + 1, found: code_str.chars().take(40).collect() })?;
        let (_, value) = lines.next().ok_or(DxfError::Truncated)?;
        let value = value.trim();
        if code == 0 {
            if value == "EOF" {
                break;
            }
            records.push(Record { kind: value, pairs: vec![] });
        } else if let Some(r) = records.last_mut() {
            r.pairs.push(Pair { code, value, line: i + 1 });
        }
    }
    Ok(records)
}

/// Windows-1252, the code page of nearly all pre-2007 DXF files written on Western systems.
fn decode_cp1252(bytes: &[u8]) -> String {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    bytes.iter().map(|&b| if (0x80..0xA0).contains(&b) { HIGH[(b - 0x80) as usize] } else { b as char }).collect()
}

/// Decode `\U+XXXX` escapes and `%%` control codes in TEXT values.
fn decode_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("\\U+") {
        out.push_str(&rest[..i]);
        let hex = rest.get(i + 3..i + 7).unwrap_or("");
        match u32::from_str_radix(hex, 16).ok().and_then(char::from_u32).filter(|_| hex.len() == 4) {
            Some(c) => {
                out.push(c);
                rest = &rest[i + 7..];
            }
            None => {
                out.push_str("\\U+");
                rest = &rest[i + 3..];
            }
        }
    }
    out.push_str(rest);
    decode_percent_codes(&out)
}

/// Encode text for an R2000 (code page 1252) file: special symbols as `%%` codes, other
/// non-ASCII characters as `\U+XXXX`.
fn encode_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' if s.contains("%%") => out.push_str("%%%"),
            '°' => out.push_str("%%d"),
            '±' => out.push_str("%%p"),
            '⌀' => out.push_str("%%c"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c if (c as u32) <= 0xFFFF => {
                let _ = write!(out, "\\U+{:04X}", c as u32);
            }
            _ => out.push('?'),
        }
    }
    out
}

/// A classic POLYLINE being assembled from its VERTEX records.
struct PendingPoly {
    entity: Entity,
    closed: bool,
    mirrored: bool,
    spline_fit: bool,
    discard: bool,
    verts: Vec<PolyVertex>,
}

/// Parse DXF bytes.
pub fn read_dxf(bytes: &[u8]) -> Result<(Drawing, DxfReport), DxfError> {
    // Binary DXF starts with a 22-byte sentinel ending in "\r\n\x1a\0".
    if bytes.len() >= 22 && &bytes[18..22] == b"\r\n\x1a\0" {
        return Err(DxfError::Binary);
    }
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => std::borrow::Cow::Borrowed(s),
        Err(_) => std::borrow::Cow::Owned(decode_cp1252(bytes)),
    };
    let records = tokenize(&text)?;

    let mut d = Drawing::new();
    let mut rep = DxfReport::default();
    let mut section = "";
    let mut current_layer_name: Option<String> = None;
    let mut poly: Option<PendingPoly> = None;
    let mut block: Option<BlockDef> = None;
    let mut block_skip = false;
    let mut pending_insert: Option<Entity> = None;
    // Leaders and their annotation MTEXT are separate entities linked by handle (340);
    // they are joined after reading. Source handle → our handle, for model-space MTEXT.
    let mut mtext_by_src: HashMap<String, Handle> = HashMap::new();
    let mut leader_notes: Vec<(Handle, String)> = vec![];
    let mut best_layout_tab = i64::MAX;
    // Layouts: LAYOUT objects (tab, name, paper mm, block record handle), block record
    // names by handle, and the objects of non-active paper spaces by block name.
    let mut layout_objs: Vec<(i64, String, (f64, f64), String)> = vec![];
    let mut record_names: HashMap<String, String> = HashMap::new();
    let mut paper_blocks: HashMap<String, Vec<Entity>> = HashMap::new();
    // Layer handles in the file → ours (viewports name their frozen layers by handle).
    let mut layer_by_src: HashMap<Handle, Handle> = HashMap::new();
    // Groups: model-space entities by source handle, dictionary names by object handle, and
    // GROUP objects (handle, member handles).
    let mut ent_by_src: HashMap<String, Handle> = HashMap::new();
    let mut dict_names: HashMap<String, String> = HashMap::new();
    let mut group_objs: Vec<(String, Vec<String>)> = vec![];
    // Image file names by IMAGEDEF handle.
    let mut image_files: HashMap<String, String> = HashMap::new();

    for r in &records {
        match r.kind {
            "SECTION" => {
                section = r.str(2).unwrap_or("");
                if section == "HEADER" {
                    // Header variables have no code-0 records: they are "9 $VAR" pairs
                    // followed by value pairs, all inside the SECTION record.
                    let mut var = "";
                    for p in &r.pairs {
                        match (p.code, var) {
                            (9, _) => var = p.value,
                            (1, "$ACADVER") => rep.version = Some(p.value.to_string()),
                            (8, "$CLAYER") => current_layer_name = Some(p.value.to_string()),
                            (2, "$DIMSTYLE") => d.current_dimstyle = p.value.to_string(),
                            (7, "$TEXTSTYLE") => d.current_text_style = p.value.to_string(),
                            (40, "$LTSCALE") => d.ltscale = parse_f64(p)?,
                            (62, "$CECOLOR") => d.cecolor = Color::from_dxf(parse_f64(p)? as i16),
                            (6, "$CELTYPE") => {
                                d.celtype = (!p.value.eq_ignore_ascii_case("ByLayer")).then(|| p.value.to_string())
                            }
                            (370, "$CELWEIGHT") => d.celweight = parse_f64(p)? as i16,
                            _ => {}
                        }
                    }
                }
                continue;
            }
            "ENDSEC" => {
                section = "";
                continue;
            }
            _ => {}
        }
        match section {
            "TABLES" if r.kind == "LAYER" => {
                read_layer(r, &mut d)?;
                if let (Some(src), Some(name)) = (r.str(5), r.str(2)) {
                    if let (Ok(src), Some(ours)) = (Handle::from_str_radix(src.trim(), 16), d.layer_by_name(name)) {
                        layer_by_src.insert(src, ours);
                    }
                }
            }
            "TABLES" if r.kind == "VIEW" => {
                if let Some(name) = r.str(2).filter(|n| !n.is_empty()) {
                    let (w, h) = (r.f64(41)?.unwrap_or(0.0), r.f64(40)?.unwrap_or(0.0));
                    if w > 0.0 && h > 0.0 {
                        let space = if r.int(70)?.unwrap_or(0) & 1 != 0 { 1 } else { 0 };
                        let center = v2(r.f64(10)?.unwrap_or(0.0), r.f64(20)?.unwrap_or(0.0));
                        // Model views: the center is in view coordinates relative to the target
                        // (12); with the plan view we write, that is world XY.
                        let target = v2(r.f64(12)?.unwrap_or(0.0), r.f64(22)?.unwrap_or(0.0));
                        d.views.insert(
                            name.to_ascii_uppercase(),
                            crate::model::NamedView {
                                name: name.to_string(),
                                center: center + target,
                                width: w,
                                height: h,
                                space,
                            },
                        );
                    }
                }
            }
            "TABLES" if r.kind == "BLOCK_RECORD" => {
                if let (Some(h), Some(n)) = (r.str(5), r.str(2)) {
                    record_names.insert(h.to_ascii_uppercase(), n.to_ascii_uppercase());
                }
            }
            "OBJECTS" if r.kind == "DICTIONARY" => {
                // Entries are (3 name, 350 handle) pairs.
                let mut name: Option<&str> = None;
                for p in &r.pairs {
                    match p.code {
                        3 => name = Some(p.value),
                        350 | 360 => {
                            if let Some(n) = name.take() {
                                dict_names.insert(p.value.to_ascii_uppercase(), n.to_string());
                            }
                        }
                        _ => {}
                    }
                }
            }
            "OBJECTS" if r.kind == "IMAGEDEF" => {
                if let (Some(h), Some(f)) = (r.str(5), r.str(1)) {
                    image_files.insert(h.to_ascii_uppercase(), f.to_string());
                }
            }
            "OBJECTS" if r.kind == "GROUP" => {
                if let Some(h) = r.str(5) {
                    let members =
                        r.pairs.iter().filter(|p| p.code == 340).map(|p| p.value.to_ascii_uppercase()).collect();
                    group_objs.push((h.to_ascii_uppercase(), members));
                }
            }
            "OBJECTS" if r.kind == "LAYOUT" => {
                // The first paper layout (by tab order) names layout 1 and gives its sheet.
                let name = r.pairs.iter().rfind(|p| p.code == 1).map(|p| p.value).unwrap_or("");
                let tab = r.int(71)?.unwrap_or(0);
                let (mut w, mut h) = (r.f64(44)?.unwrap_or(0.0), r.f64(45)?.unwrap_or(0.0));
                if r.int(72)? == Some(0) {
                    (w, h) = (w * 25.4, h * 25.4); // inches
                }
                if matches!(r.int(73)?, Some(1 | 3)) {
                    (w, h) = (h, w); // plotted rotated
                }
                if !name.eq_ignore_ascii_case("Model") && !name.is_empty() {
                    let rec = r.pairs.iter().rfind(|p| p.code == 330).map(|p| p.value.to_ascii_uppercase());
                    layout_objs.push((tab, name.to_string(), (w, h), rec.unwrap_or_default()));
                }
                if !name.eq_ignore_ascii_case("Model") && !name.is_empty() && tab < best_layout_tab {
                    best_layout_tab = tab;
                    let l = &mut d.layouts[0];
                    l.name = name.to_string();
                    if w > 1.0 && h > 1.0 {
                        (l.width, l.height) = (w.max(h), w.min(h));
                    }
                }
            }
            // Text styles; entries flagged as shape files (70 bit 1) define no style.
            "TABLES" if r.kind == "STYLE" && r.int(70)?.unwrap_or(0) & 1 == 0 => {
                if let Some(name) = r.str(2).filter(|n| !n.is_empty()) {
                    // TrueType styles may name only the family (extended data, code 1000).
                    let font = match r.str(3).filter(|f| !f.trim().is_empty()) {
                        Some(f) => f.to_string(),
                        None => match r.str(1000).filter(|f| !f.trim().is_empty()) {
                            Some(family) => format!("{}.ttf", family.to_ascii_lowercase().replace(' ', "")),
                            None => "txt".into(),
                        },
                    };
                    let ts = crate::font::TextStyle {
                        name: name.to_string(),
                        font,
                        bigfont: r.str(4).unwrap_or("").to_string(),
                        height: r.f64(40)?.filter(|v| *v > 0.0).unwrap_or(0.0),
                        width: r.f64(41)?.filter(|v| *v > 0.0).unwrap_or(1.0),
                        oblique: r.f64(50)?.unwrap_or(0.0).to_radians(),
                    };
                    d.text_styles.insert(name.to_ascii_uppercase(), ts);
                }
            }
            "TABLES" if r.kind == "DIMSTYLE" => {
                if let Some(name) = r.str(2).filter(|n| !n.is_empty()) {
                    let def = crate::dim::DimStyle::default();
                    let ds = crate::dim::DimStyle {
                        name: name.to_string(),
                        scale: r.f64(40)?.filter(|v| *v > 0.0).unwrap_or(def.scale),
                        arrow: r.f64(41)?.unwrap_or(def.arrow),
                        ext_offset: r.f64(42)?.unwrap_or(def.ext_offset),
                        ext_extend: r.f64(44)?.unwrap_or(def.ext_extend),
                        text_height: r.f64(140)?.unwrap_or(def.text_height),
                        center_mark: r.f64(141)?.unwrap_or(def.center_mark),
                        gap: r.f64(147)?.unwrap_or(def.gap),
                        decimals: r.int(271)?.map_or(def.decimals, |v| v.clamp(0, 8) as u8),
                        baseline: r.f64(43)?.filter(|v| *v > 0.0).unwrap_or(def.baseline),
                    };
                    d.dimstyles.insert(name.to_ascii_uppercase(), ds);
                }
            }
            "TABLES" if r.kind == "LTYPE" => {
                let name = r.str(2).unwrap_or("");
                if !name.is_empty() && !["BYLAYER", "BYBLOCK"].contains(&name.to_ascii_uppercase().as_str()) {
                    let lt = Linetype::new(name, &decode_text(r.str(3).unwrap_or("")), &r.all_f64(49)?);
                    d.linetypes.insert(name.to_ascii_uppercase(), lt);
                }
            }
            "ENTITIES" | "BLOCKS" => {
                if section == "BLOCKS" {
                    match r.kind {
                        "BLOCK" => {
                            let name = r.str(2).unwrap_or("").to_string();
                            let up = name.to_ascii_uppercase();
                            // Layout blocks hold paper space; *D blocks are dimension graphics we
                            // regenerate from the DIMENSION entities.
                            // *Paper_SpaceN blocks (other layouts) are kept for the layouts pass.
                            block_skip = up.starts_with("*MODEL_SPACE") || up == "*PAPER_SPACE" || up.starts_with("*D");
                            if r.int(70)?.unwrap_or(0) & 4 != 0 {
                                if let Some(path) = r.str(1).filter(|p| !p.trim().is_empty()) {
                                    d.xrefs.insert(name.to_ascii_uppercase(), path.to_string());
                                }
                            }
                            block = Some(BlockDef { name, base: r.point(10)?, entities: vec![] });
                            continue;
                        }
                        "ENDBLK" => {
                            if let Some(b) = block.take() {
                                let up = b.name.to_ascii_uppercase();
                                if !block_skip && up.starts_with("*PAPER_SPACE") {
                                    paper_blocks.insert(up, b.entities);
                                } else if !block_skip && !b.name.is_empty() {
                                    d.blocks.insert(up, b);
                                }
                            }
                            continue;
                        }
                        _ => {}
                    }
                }
                let sink = if section == "ENTITIES" {
                    Sink::Model
                } else if block.is_some() && !block_skip {
                    Sink::Block
                } else {
                    Sink::Drop
                };
                // Attributes following an INSERT (66 = 1), ended by SEQEND.
                if let Some(ins) = pending_insert.as_mut() {
                    match r.kind {
                        "ATTRIB" => {
                            let mirrored = r.f64(230)?.unwrap_or(1.0) < 0.0;
                            let text = read_text(r, mirrored, &mut rep, 74)?;
                            if let Shape::Insert { attribs, .. } = &mut ins.shape {
                                attribs.push(Attrib {
                                    tag: r.str(2).unwrap_or("").to_string(),
                                    text,
                                    invisible: r.int(70)?.unwrap_or(0) & 1 != 0,
                                });
                            }
                            continue;
                        }
                        "SEQEND" => {
                            let e = pending_insert.take().unwrap();
                            emit(&mut d, &mut rep, &mut block, sink, e);
                            continue;
                        }
                        _ => {
                            let e = pending_insert.take().unwrap();
                            emit(&mut d, &mut rep, &mut block, sink, e);
                        }
                    }
                }
                // Classic polyline sequence.
                if let Some(pp) = poly.as_mut() {
                    match r.kind {
                        "VERTEX" => {
                            let flags = r.int(70)?.unwrap_or(0);
                            // 16 = spline frame control point; with spline fitting only the fitted
                            // vertices (8) are the curve.
                            if flags & 16 == 0 && (!pp.spline_fit || flags & 8 != 0) {
                                let mut p = r.point(10)?;
                                let mut bulge = r.f64(42)?.unwrap_or(0.0);
                                if pp.mirrored {
                                    p.x = -p.x;
                                    bulge = -bulge;
                                }
                                pp.verts.push(PolyVertex { p, bulge });
                            }
                            continue;
                        }
                        "SEQEND" => {
                            let pp = poly.take().unwrap();
                            if pp.discard {
                                continue;
                            }
                            let mut e = pp.entity;
                            e.shape = Shape::Polyline { vertices: pp.verts, closed: pp.closed, width: 0.0 };
                            emit(&mut d, &mut rep, &mut block, sink, e);
                            continue;
                        }
                        _ => {
                            rep.warnings.push("POLYLINE without SEQEND".into());
                            poly = None;
                        }
                    }
                }
                if r.kind == "POLYLINE" {
                    let flags = r.int(70)?.unwrap_or(0);
                    if flags & (8 | 16 | 64) != 0 {
                        // 3D polylines and meshes: consume their vertices, emit nothing.
                        rep.skip("3D polyline or mesh");
                        poly = Some(PendingPoly {
                            entity: common(r, &mut d, Shape::Point { p: Vec2::ZERO })?,
                            closed: false,
                            mirrored: false,
                            spline_fit: false,
                            discard: true,
                            verts: vec![],
                        });
                        continue;
                    }

                    poly = Some(PendingPoly {
                        entity: common(r, &mut d, Shape::Point { p: Vec2::ZERO })?,
                        closed: flags & 1 != 0,
                        mirrored: r.f64(230)?.unwrap_or(1.0) < 0.0,
                        spline_fit: flags & 4 != 0,
                        discard: false,
                        verts: vec![],
                    });
                    continue;
                }
                if let Some(e) = read_entity(r, &mut d, &mut rep)? {
                    if r.kind == "INSERT" && r.int(66)? == Some(1) {
                        pending_insert = Some(e);
                    } else {
                        let before = d.next_handle;
                        emit(&mut d, &mut rep, &mut block, sink, e);
                        if d.next_handle != before {
                            if let Some(src) = r.str(5) {
                                ent_by_src.insert(src.to_ascii_uppercase(), before);
                            }
                            match (r.kind, r.str(5), r.str(340)) {
                                ("MTEXT", Some(src), _) => {
                                    mtext_by_src.insert(src.to_ascii_uppercase(), before);
                                }
                                ("LEADER", _, Some(note)) => leader_notes.push((before, note.to_ascii_uppercase())),
                                _ => {}
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    rep.entities_read += read_layouts(&mut d, layout_objs, &record_names, paper_blocks);
    // Images were read with their IMAGEDEF handle as a placeholder path.
    for e in d.entities.values_mut() {
        if let Shape::Image { path, .. } = &mut e.shape {
            if let Some(def) = path.strip_prefix("#imagedef:") {
                match image_files.get(def) {
                    Some(file) => *path = file.clone(),
                    None => rep.warnings.push(format!("An IMAGE refers to a missing image definition ({def})")),
                }
            }
        }
    }
    for (h, members) in group_objs {
        let ours: Vec<Handle> = members.iter().filter_map(|m| ent_by_src.get(m).copied()).collect();
        if ours.len() >= 2 {
            let name = dict_names.get(&h).cloned().unwrap_or_else(|| format!("*A{}", d.groups.len() + 1));
            d.groups.insert(name, ours);
        }
    }
    for e in d.entities.values_mut() {
        if let Shape::Viewport { frozen, .. } = &mut e.shape {
            *frozen = frozen.iter().filter_map(|h| layer_by_src.get(h).copied()).collect();
        }
    }
    for (lh, note) in leader_notes {
        let Some(mh) = mtext_by_src.get(&note) else { continue };
        let Some(Shape::MText { contents, .. }) = d.entities.get(mh).map(|e| e.shape.clone()) else { continue };
        if let Some(Shape::Dimension { text, .. }) = d.entities.get_mut(&lh).map(|e| &mut e.shape) {
            *text = Some(contents);
            d.entities.remove(mh);
            rep.entities_read -= 1;
        }
    }
    if let Some(h) = current_layer_name.and_then(|n| d.layer_by_name(&n)) {
        d.set_current_if_unfrozen(h);
    }
    Ok((d, rep))
}

/// Rebuild the layouts from LAYOUT objects (in tab order): the one whose block record is
/// *Paper_Space owns the paper-space objects read from ENTITIES; the others get the objects
/// of their *Paper_SpaceN blocks. Without LAYOUT objects the single default layout stays.
fn read_layouts(
    d: &mut Drawing,
    mut objs: Vec<(i64, String, (f64, f64), String)>,
    records: &HashMap<String, String>,
    mut blocks: HashMap<String, Vec<Entity>>,
) -> usize {
    if objs.is_empty() {
        return 0;
    }
    objs.sort_by_key(|o| o.0);
    let first = d.layouts[0].clone();
    d.layouts.clear();
    let mut active = None;
    let mut pending: Vec<(u32, Vec<Entity>)> = vec![];
    for (i, (_, name, (w, h), rec)) in objs.into_iter().enumerate() {
        let id = i as u32 + 1;
        let (width, height) = if w > 1.0 && h > 1.0 { (w, h) } else { (first.width, first.height) };
        d.layouts.push(crate::layout::Layout { id, name, width, height });
        match records.get(&rec).map(String::as_str) {
            Some("*PAPER_SPACE") => active = Some(id),
            Some(bn) => pending.extend(blocks.remove(bn).map(|ents| (id, ents))),
            None => {}
        }
    }
    // Paper-space objects from ENTITIES were read into layout 1.
    let active = active.unwrap_or(1);
    if active != 1 {
        for e in d.entities.values_mut().filter(|e| e.space == 1) {
            e.space = active;
        }
    }
    let mut n = 0;
    for (id, ents) in pending {
        for mut e in ents {
            e.space = id;
            let h = d.alloc_handle();
            d.entities.insert(h, e);
            n += 1;
        }
    }
    n
}

/// Where entities being read go: model space, the block being defined, or nowhere.
#[derive(Clone, Copy, PartialEq)]
enum Sink {
    Model,
    Block,
    Drop,
}

fn emit(d: &mut Drawing, rep: &mut DxfReport, block: &mut Option<BlockDef>, sink: Sink, e: Entity) {
    if !e.shape.is_valid() {
        rep.warnings.push(format!("Skipped a degenerate {}", e.shape.kind_name()));
        return;
    }
    match sink {
        Sink::Model => {
            let h = d.alloc_handle();
            d.entities.insert(h, e);
            rep.entities_read += 1;
        }
        Sink::Block => {
            if let Some(b) = block.as_mut() {
                b.entities.push(e);
            }
        }
        Sink::Drop => {}
    }
}

fn read_layer(r: &Record, d: &mut Drawing) -> Result<(), DxfError> {
    let Some(name) = r.str(2).filter(|n| !n.is_empty()) else { return Ok(()) };
    let mut l = Layer::new(name);
    let color = r.int(62)?.unwrap_or(7);
    l.on = color >= 0;
    l.color = match color.unsigned_abs() {
        c @ 1..=255 => c as u8,
        _ => 7,
    };
    let flags = r.int(70)?.unwrap_or(0);
    l.frozen = flags & 1 != 0;
    l.locked = flags & 4 != 0;
    if let Some(lt) = r.str(6) {
        l.linetype = lt.to_string();
    }
    l.lineweight = r.int(370)?.map_or(LW_DEFAULT, |v| v as i16);
    l.plot = r.int(290)?.is_none_or(|v| v != 0);
    match d.layer_by_name(name) {
        Some(h) => {
            if name == "0" {
                l.name = "0".into();
            }
            d.layers.insert(h, l);
        }
        None => {
            let h = d.alloc_handle();
            d.layers.insert(h, l);
        }
    }
    Ok(())
}

/// Layer (created on demand — DXF allows undeclared layers), color and lineweight.
fn common(r: &Record, d: &mut Drawing, shape: Shape) -> Result<Entity, DxfError> {
    let layer_name = r.str(8).filter(|n| !n.is_empty()).unwrap_or("0");
    let layer = match d.layer_by_name(layer_name) {
        Some(h) => h,
        None => {
            let h = d.alloc_handle();
            d.layers.insert(h, Layer::new(layer_name));
            h
        }
    };
    let color = r.int(62)?.map_or(Color::ByLayer, |c| Color::from_dxf(c as i16));
    let lineweight = r.int(370)?.map_or(LW_BYLAYER, |v| v as i16);
    let linetype = r.str(6).filter(|n| !n.eq_ignore_ascii_case("ByLayer")).map(str::to_string);
    let ltscale = r.f64(48)?.unwrap_or(1.0);
    // Paper-space objects (67 = 1) belong to the active layout, which we import as layout 1.
    let space = if r.int(67)? == Some(1) { 1 } else { 0 };
    Ok(Entity { layer, color, lineweight, linetype, ltscale, space, shape })
}

fn read_entity(r: &Record, d: &mut Drawing, rep: &mut DxfReport) -> Result<Option<Entity>, DxfError> {
    // Extrusion (OCS normal). Strictly 2D: accept +Z, convert −Z (a mirror in X), skip tilted.
    let nz = r.f64(230)?.unwrap_or(1.0);
    let nxy = v2(r.f64(210)?.unwrap_or(0.0), r.f64(220)?.unwrap_or(0.0));
    let tilted = nxy.len() > 1e-9 || nz.abs() < 1e-9;
    let mirrored = nz < 0.0;
    let ocs_types = ["CIRCLE", "ARC", "LWPOLYLINE", "TEXT", "MTEXT", "INSERT", "ATTDEF", "SOLID", "TRACE"];
    if tilted && ocs_types.contains(&r.kind) {
        rep.warnings.push(format!("Skipped a {} that is not parallel to the XY plane", r.kind));
        return Ok(None);
    }
    // For OCS entities with N = (0,0,−1), the arbitrary-axis algorithm gives OCS X = −WCS X.
    let m = |mut p: Vec2| {
        if mirrored {
            p.x = -p.x;
        }
        p
    };

    let shape = match r.kind {
        "LINE" => Shape::Line { a: r.point(10)?, b: r.point(11)? },
        "POINT" => Shape::Point { p: r.point(10)? },
        "CIRCLE" => Shape::Circle { center: m(r.point(10)?), radius: r.f64(40)?.unwrap_or(0.0) },
        "ARC" => {
            let (a0, a1) = (r.f64(50)?.unwrap_or(0.0).to_radians(), r.f64(51)?.unwrap_or(0.0).to_radians());
            // Mirroring maps angle θ → π − θ and reverses direction.
            let (start, end) = if mirrored { (PI - a1, PI - a0) } else { (a0, a1) };
            Shape::Arc {
                center: m(r.point(10)?),
                radius: r.f64(40)?.unwrap_or(0.0),
                start: normalize_angle(start),
                end: normalize_angle(end),
            }
        }
        "LWPOLYLINE" => {
            let mut verts: Vec<PolyVertex> = vec![];
            for p in &r.pairs {
                match p.code {
                    10 => verts.push(PolyVertex { p: v2(parse_f64(p)?, 0.0), bulge: 0.0 }),
                    20 => {
                        if let Some(v) = verts.last_mut() {
                            v.p.y = parse_f64(p)?;
                        }
                    }
                    42 => {
                        if let Some(v) = verts.last_mut() {
                            v.bulge = parse_f64(p)?;
                        }
                    }
                    _ => {}
                }
            }
            if mirrored {
                for v in &mut verts {
                    v.p.x = -v.p.x;
                    v.bulge = -v.bulge;
                }
            }
            Shape::Polyline {
                vertices: verts,
                closed: r.int(70)?.unwrap_or(0) & 1 != 0,
                width: r.f64(43)?.unwrap_or(0.0),
            }
        }
        "ELLIPSE" => {
            // Center and major axis are in WCS; only the parameter direction follows the normal.
            let (t0, t1) = (r.f64(41)?.unwrap_or(0.0), r.f64(42)?.unwrap_or(TAU));
            let full = (t1 - t0 - TAU).abs() < 1e-9 || (t1 - t0).abs() < 1e-12;
            let (start, end) = match (full, mirrored) {
                (true, _) => (0.0, TAU),
                (false, false) => (normalize_angle(t0), normalize_angle(t1)),
                (false, true) => (normalize_angle(-t1), normalize_angle(-t0)),
            };
            if tilted {
                rep.warnings.push("Skipped an ELLIPSE that is not parallel to the XY plane".into());
                return Ok(None);
            }
            Shape::Ellipse { center: r.point(10)?, major: r.point(11)?, ratio: r.f64(40)?.unwrap_or(1.0), start, end }
        }
        "DIMENSION" => {
            use crate::dim::DimKind;
            let flags = r.int(70)?.unwrap_or(0);
            let kind = match flags & 7 {
                0 => DimKind::Linear {
                    a: r.point(13)?,
                    b: r.point(14)?,
                    line: r.point(10)?,
                    angle: r.f64(50)?.unwrap_or(0.0).to_radians(),
                },
                1 => DimKind::Aligned { a: r.point(13)?, b: r.point(14)?, line: r.point(10)? },
                5 => DimKind::Angular { center: r.point(15)?, a: r.point(13)?, b: r.point(14)?, arc: r.point(10)? },
                2 => {
                    // Two-line angular: vertex where the lines meet; rays to their far points.
                    let (p1, p2, p3, p4) = (r.point(13)?, r.point(14)?, r.point(15)?, r.point(10)?);
                    let LineLine::Point { t, .. } = line_line(p1, p2, p3, p4) else {
                        rep.warnings.push("Skipped an angular dimension with parallel lines".into());
                        return Ok(None);
                    };
                    let x = p1.lerp(p2, t);
                    let far = |a: Vec2, b: Vec2| if a.dist(x) > b.dist(x) { a } else { b };
                    let (a, b) = (far(p1, p2), far(p3, p4));
                    // The angle measured is the one between the lines' directions (< 180°); the
                    // arc location only sets the radius. Keep it inside that wedge.
                    let loc = r.point(16)?;
                    let (aa, ab) = ((a - x).angle(), (b - x).angle());
                    let sw = crate::curve::sweep_between(aa, ab);
                    let (start, sweep) = if sw <= PI { (aa, sw) } else { (ab, TAU - sw) };
                    let arc = x + Vec2::from_polar(loc.dist(x).max(1e-9), start + sweep / 2.0);
                    DimKind::Angular { center: x, a, b, arc }
                }
                4 => DimKind::Radius { center: r.point(10)?, point: r.point(15)? },
                3 => {
                    let (p, q) = (r.point(15)?, r.point(10)?);
                    DimKind::Diameter { center: p.mid(q), point: p }
                }
                6 => DimKind::Ordinate {
                    origin: r.point(10)?,
                    feature: r.point(13)?,
                    leader: r.point(14)?,
                    x_datum: flags & 64 != 0,
                },
                _ => {
                    rep.skip("dimension of unknown type");
                    return Ok(None);
                }
            };
            let text = r.str(1).map(decode_text).filter(|t| !t.is_empty() && t != "<>");
            Shape::Dimension {
                kind,
                text,
                text_pos: if flags & 128 != 0 { Some(r.point(11)?) } else { None },
                style: r.str(3).unwrap_or("Standard").to_string(),
                cache: vec![],
            }
        }
        "LEADER" => {
            let points = r.points(10)?;
            if points.len() < 2 {
                rep.warnings.push("Skipped a LEADER with fewer than two vertices".into());
                return Ok(None);
            }
            Shape::Dimension {
                kind: crate::dim::DimKind::Leader { points },
                text: None,
                text_pos: None,
                style: r.str(3).unwrap_or("Standard").to_string(),
                cache: vec![],
            }
        }
        "IMAGE" => {
            let (pw, ph) = (r.f64(13)?.unwrap_or(1.0), r.f64(23)?.unwrap_or(1.0));
            let def = r.str(340).unwrap_or("").to_ascii_uppercase();
            Shape::Image {
                path: format!("#imagedef:{def}"),
                pos: r.point(10)?,
                u: r.point(11)? * pw,
                v: r.point(12)? * ph,
            }
        }
        "VIEWPORT" => {
            // Id 1 is the sheet's own overall viewport, not a window onto the model.
            if r.int(69)? == Some(1) {
                return Ok(None);
            }
            let (width, height) = (r.f64(40)?.unwrap_or(0.0), r.f64(41)?.unwrap_or(0.0));
            let view_h = r.f64(45)?.unwrap_or(height);
            Shape::Viewport {
                center: r.point(10)?,
                width,
                height,
                view_center: r.point(12)?,
                scale: if view_h > 0.0 { height / view_h } else { 1.0 },
                // Frozen layers by their handles in the file (mapped to ours after reading).
                frozen: r
                    .pairs
                    .iter()
                    .filter(|p| p.code == 341)
                    .filter_map(|p| Handle::from_str_radix(p.value.trim(), 16).ok())
                    .collect(),
            }
        }
        "SOLID" | "TRACE" => {
            // Corners are stored in "bow-tie" order 1, 2, 4, 3; a triangle repeats the last.
            let (p1, p2, p3, p4) = (m(r.point(10)?), m(r.point(11)?), m(r.point(12)?), m(r.point(13)?));
            let mut ring = vec![p1, p2, p4, p3];
            ring.dedup();
            if ring.len() > 1 && ring[0] == *ring.last().unwrap() {
                ring.pop();
            }
            Shape::Hatch {
                loops: vec![ring.into_iter().map(|p| PolyVertex { p, bulge: 0.0 }).collect()],
                solid: true,
                pattern: "SOLID".into(),
                angle: 0.0,
                scale: 1.0,
                lines: vec![],
                assoc: vec![],
            }
        }
        "HATCH" => match read_hatch(r)? {
            Some(h) => h,
            None => {
                rep.warnings.push("Skipped a HATCH with unreadable boundaries".into());
                return Ok(None);
            }
        },
        "SPLINE" => match read_spline(r)? {
            Some(s) => s,
            None => {
                rep.warnings.push("Skipped a SPLINE with inconsistent knots/control points".into());
                return Ok(None);
            }
        },
        "MTEXT" => {
            let mut contents: String = r.pairs.iter().filter(|p| p.code == 3).map(|p| p.value).collect();
            contents.push_str(r.str(1).unwrap_or(""));
            let rotation = match (r.f64(11)?, r.f64(21)?) {
                (Some(x), Some(y)) if x != 0.0 || y != 0.0 => y.atan2(x),
                _ => r.f64(50)?.unwrap_or(0.0).to_radians(),
            };
            // MTEXT points and direction are in world coordinates (no OCS conversion).
            Shape::MText {
                pos: r.point(10)?,
                height: r.f64(40)?.unwrap_or(1.0),
                width: r.f64(41)?.unwrap_or(0.0).max(0.0),
                rotation: normalize_angle(rotation),
                attach: r.int(71)?.unwrap_or(1).clamp(1, 9) as u8,
                contents: decode_text(&contents),
                style: r.str(7).unwrap_or("Standard").to_string(),
                line_spacing: r.f64(44)?.unwrap_or(1.0),
            }
        }
        "TEXT" => read_text(r, mirrored, rep, 73)?,
        "ATTDEF" => Shape::AttDef {
            tag: r.str(2).unwrap_or("").to_string(),
            prompt: decode_text(r.str(3).unwrap_or("")),
            text: Box::new(read_text(r, mirrored, rep, 74)?),
            invisible: r.int(70)?.unwrap_or(0) & 1 != 0,
        },
        "INSERT" => {
            if r.int(70)?.unwrap_or(1) > 1 || r.int(71)?.unwrap_or(1) > 1 {
                rep.warnings.push("MINSERT arrays imported as a single reference".into());
            }
            let mut pos = r.point(10)?;
            let mut scale = v2(r.f64(41)?.unwrap_or(1.0), r.f64(42)?.unwrap_or(1.0));
            let mut rotation = r.f64(50)?.unwrap_or(0.0).to_radians();
            if mirrored {
                // OCS→WCS for N = −Z is x ↦ −x: Mx·R(θ)·S = R(−θ)·S(−sx, sy).
                pos.x = -pos.x;
                scale.x = -scale.x;
                rotation = -rotation;
            }
            Shape::Insert {
                block: r.str(2).unwrap_or("").to_string(),
                pos,
                scale,
                rotation: normalize_angle(rotation),
                attribs: vec![],
                cache: vec![],
            }
        }
        other => {
            rep.skip(other);
            return Ok(None);
        }
    };
    Ok(Some(common(r, d, shape)?))
}

/// TEXT-like fields shared by TEXT, ATTRIB and ATTDEF (`vcode`: 73 for TEXT, 74 for attributes).
fn read_text(r: &Record, mirrored: bool, rep: &mut DxfReport, vcode: i32) -> Result<Shape, DxfError> {
    let h72 = r.int(72)?.unwrap_or(0);
    let v = r.int(vcode)?.unwrap_or(0);
    let (halign, valign) = match (h72, v) {
        (4, _) => (HAlign::Center, VAlign::Middle),
        (3 | 5, _) => {
            rep.warnings.push("Aligned/Fit text imported as left-aligned".into());
            (HAlign::Left, VAlign::Baseline)
        }
        (h, v) => (
            match h {
                1 => HAlign::Center,
                2 => HAlign::Right,
                _ => HAlign::Left,
            },
            match v {
                1 => VAlign::Bottom,
                2 => VAlign::Middle,
                3 => VAlign::Top,
                _ => VAlign::Baseline,
            },
        ),
    };
    let justified = (halign, valign) != (HAlign::Left, VAlign::Baseline);
    let mut pos = if justified && r.str(11).is_some() { r.point(11)? } else { r.point(10)? };
    let mut rotation = r.f64(50)?.unwrap_or(0.0).to_radians();
    if mirrored {
        pos.x = -pos.x;
        rotation = PI - rotation;
    }
    Ok(Shape::Text {
        pos,
        height: r.f64(40)?.unwrap_or(1.0),
        rotation: normalize_angle(rotation),
        value: decode_text(r.str(1).unwrap_or("")),
        style: r.str(7).unwrap_or("Standard").to_string(),
        width_factor: r.f64(41)?.unwrap_or(1.0),
        halign,
        valign,
    })
}

/// Forward-only reader over a record's pairs, for structures where codes repeat in order.
struct Cursor<'a, 'b> {
    pairs: &'b [Pair<'a>],
    i: usize,
}

impl Cursor<'_, '_> {
    /// Advance to the next pair with `code` and return its numeric value.
    fn num(&mut self, code: i32) -> Result<f64, DxfError> {
        while self.i < self.pairs.len() {
            let p = &self.pairs[self.i];
            self.i += 1;
            if p.code == code {
                return parse_f64(p);
            }
        }
        Err(DxfError::Truncated)
    }
    fn peek(&self) -> Option<i32> {
        self.pairs.get(self.i).map(|p| p.code)
    }
    fn point(&mut self, xcode: i32) -> Result<Vec2, DxfError> {
        Ok(v2(self.num(xcode)?, self.num(xcode + 10)?))
    }
}

/// Points of one boundary edge, in order, with the bulge for arc edges.
fn hatch_edge(c: &mut Cursor) -> Result<Vec<PolyVertex>, DxfError> {
    let kind = c.num(72)? as i32;
    Ok(match kind {
        1 => {
            let (a, b) = (c.point(10)?, c.point(11)?);
            vec![PolyVertex { p: a, bulge: 0.0 }, PolyVertex { p: b, bulge: 0.0 }]
        }
        2 => {
            let (center, r) = (c.point(10)?, c.num(40)?);
            let (mut a0, mut a1) = (c.num(50)?.to_radians(), c.num(51)?.to_radians());
            let ccw = c.num(73)? != 0.0;
            if !ccw {
                // Clockwise edges store mirrored angles.
                (a0, a1) = (-a0, -a1);
            }
            let sweep = if ccw { crate::curve::sweep_between(a0, a1) } else { crate::curve::sweep_between(a1, a0) };
            let signed = if ccw { sweep } else { -sweep };
            let p0 = center + Vec2::from_polar(r, a0);
            let p1 = center + Vec2::from_polar(r, a0 + signed);
            vec![PolyVertex { p: p0, bulge: (signed / 4.0).tan() }, PolyVertex { p: p1, bulge: 0.0 }]
        }
        3 => {
            let (center, major) = (c.point(10)?, c.point(11)?);
            let ratio = c.num(40)?;
            let (mut t0, mut t1) = (c.num(50)?.to_radians(), c.num(51)?.to_radians());
            let ccw = c.num(73)? != 0.0;
            if !ccw {
                (t0, t1) = (-t1, -t0);
            }
            let e = Shape::Ellipse { center, major, ratio, start: normalize_angle(t0), end: normalize_angle(t1) };
            let mut pts: Vec<PolyVertex> =
                e.flatten(major.len() * 1e-4)[0].iter().map(|&p| PolyVertex { p, bulge: 0.0 }).collect();
            if !ccw {
                pts.reverse();
            }
            pts
        }
        4 => {
            let degree = c.num(94)? as usize;
            let rational = c.num(73)? != 0.0;
            let _periodic = c.num(74)?;
            let (nk, nc) = (c.num(95)? as usize, c.num(96)? as usize);
            let knots = (0..nk).map(|_| c.num(40)).collect::<Result<Vec<_>, _>>()?;
            let mut ctrl = vec![];
            let mut weights = vec![];
            for _ in 0..nc {
                ctrl.push(c.point(10)?);
                if rational {
                    weights.push(c.num(42)?);
                }
            }
            let mut fit = vec![];
            if c.peek() == Some(97) {
                let nf = c.num(97)? as usize;
                for _ in 0..nf {
                    fit.push(c.point(11)?);
                }
                if nf > 0 && c.peek() == Some(12) {
                    c.point(12)?;
                    c.point(13)?;
                }
            }
            let mut curve = Nurbs { degree, knots, ctrl, weights };
            if !curve.is_valid() {
                // Some writers store only fit points: interpolate them ourselves.
                match nurbs::interpolate(&fit) {
                    Some(c) => curve = c,
                    None => return Ok(vec![]),
                }
            }
            let size = crate::curve::Prim::Spline(&curve).bbox().size().len();
            crate::curve::Prim::Spline(&curve)
                .flatten(size * 1e-4)
                .into_iter()
                .map(|p| PolyVertex { p, bulge: 0.0 })
                .collect()
        }
        _ => vec![],
    })
}

fn read_hatch(r: &Record) -> Result<Option<Shape>, DxfError> {
    let mut c = Cursor { pairs: &r.pairs, i: 0 };
    let n_loops = c.num(91)? as usize;
    let mut loops = vec![];
    for _ in 0..n_loops {
        let flags = c.num(92)? as i64;
        let mut verts: Vec<PolyVertex> = vec![];
        if flags & 2 != 0 {
            let has_bulge = c.num(72)? != 0.0;
            let _closed = c.num(73)?;
            let n = c.num(93)? as usize;
            for _ in 0..n {
                let p = c.point(10)?;
                let bulge = if has_bulge && c.peek() == Some(42) { c.num(42)? } else { 0.0 };
                verts.push(PolyVertex { p, bulge });
            }
        } else {
            let n = c.num(93)? as usize;
            for _ in 0..n {
                let mut e = hatch_edge(&mut c)?;
                if e.is_empty() {
                    continue;
                }
                // Chain edges: drop the duplicate joint; flip an edge stored backwards.
                if let Some(last) = verts.last() {
                    let (s, t) = (e[0].p, e.last().unwrap().p);
                    if last.p.dist(t) < last.p.dist(s) {
                        e.reverse();
                        let n = e.len();
                        let bulges: Vec<f64> = e.iter().map(|v| v.bulge).collect();
                        for k in 0..n {
                            e[k].bulge = if k + 1 < n { -bulges[k + 1] } else { 0.0 };
                        }
                    }
                    if verts.last().unwrap().p.dist(e[0].p) < 1e-9 * (1.0 + e[0].p.len()) {
                        verts.pop();
                    }
                }
                verts.extend(e);
            }
            if verts.len() > 1 && verts[0].p.dist(verts.last().unwrap().p) < 1e-9 * (1.0 + verts[0].p.len()) {
                verts.pop();
            }
        }
        // Source-object references follow each loop.
        if c.peek() == Some(97) {
            let n = c.num(97)? as usize;
            for _ in 0..n {
                c.num(330).ok();
            }
        }
        if verts.len() >= 2 {
            loops.push(verts);
        }
    }
    if loops.is_empty() {
        return Ok(None);
    }
    let solid = r.int(70)?.unwrap_or(0) & 1 != 0;
    let pattern = r.str(2).unwrap_or("SOLID").to_string();
    let angle = r.f64(52)?.unwrap_or(0.0).to_radians();
    let scale = r.f64(41)?.unwrap_or(1.0);
    let mut lines = vec![];
    if !solid {
        let n = c.num(78).map(|v| v as usize).unwrap_or(0);
        for _ in 0..n {
            let a = c.num(53)?.to_radians();
            let base = v2(c.num(43)?, c.num(44)?);
            let offset = v2(c.num(45)?, c.num(46)?);
            let nd = c.num(79)? as usize;
            let dashes = (0..nd).map(|_| c.num(49)).collect::<Result<Vec<_>, _>>()?;
            lines.push(crate::hatch::PatLine { angle: a, base, offset, dashes });
        }
        if lines.is_empty() {
            lines = crate::hatch::builtin_lines(&pattern, angle, scale).unwrap_or_default();
        }
    }
    Ok(Some(Shape::Hatch { loops, solid, pattern, angle, scale, lines, assoc: vec![] }))
}

fn read_spline(r: &Record) -> Result<Option<Shape>, DxfError> {
    let degree = r.int(71)?.unwrap_or(3).max(1) as usize;
    let knots = r.all_f64(40)?;
    let weights = r.all_f64(41)?;
    let ctrl = r.points(10)?;
    let fit = r.points(11)?;
    let closed = r.int(70)?.unwrap_or(0) & 1 != 0;
    if !ctrl.is_empty() {
        let weights = if weights.len() == ctrl.len() && weights.iter().any(|w| *w != 1.0) { weights } else { vec![] };
        let curve = Nurbs { degree, knots, ctrl: ctrl.clone(), weights };
        if curve.is_valid() {
            return Ok(Some(Shape::Spline { curve, fit }));
        }
        // Some writers store closed periodic splines without wrapping the control points.
        if closed {
            if let Some(curve) = nurbs::periodic(&ctrl, degree) {
                return Ok(Some(Shape::Spline { curve, fit }));
            }
        }
        return Ok(None);
    }
    // Fit points only: interpolate them ourselves.
    let curve = if closed { nurbs::interpolate_closed(&fit) } else { nurbs::interpolate(&fit) };
    Ok(curve.map(|curve| Shape::Spline { curve, fit }))
}

// ------------------------------------------------------------------- writer

/// Shortest round-trip decimal; always has a '.' so strict readers see a real.
fn real(v: f64) -> String {
    let s = format!("{v}");
    if s.contains(['.', 'e', 'E']) || !v.is_finite() {
        s
    } else {
        s + ".0"
    }
}

struct W {
    out: String,
    next: Handle,
    /// Anonymous block holding each dimension's graphics, by entity handle.
    dim_blocks: HashMap<Handle, String>,
    /// Id of the viewport being written (2, 3, …; 1 is the sheet's overall viewport).
    vp_id: i32,
    /// IMAGEDEF object for each image file.
    image_defs: HashMap<String, Handle>,
    /// Groups each entity belongs to (written as its persistent reactors).
    reactors: HashMap<Handle, Vec<Handle>>,
    /// Dimension styles (leaders need theirs to place the annotation MTEXT).
    dimstyles: BTreeMap<String, crate::dim::DimStyle>,
}

impl W {
    fn pair(&mut self, code: i32, value: impl std::fmt::Display) {
        let _ = write!(self.out, "{code:>3}\n{value}\n");
    }
    fn real(&mut self, code: i32, v: f64) {
        self.pair(code, real(v));
    }
    fn point(&mut self, code: i32, p: Vec2) {
        self.real(code, p.x);
        self.real(code + 10, p.y);
        self.real(code + 20, 0.0);
    }
    fn handle(&mut self) -> Handle {
        let h = self.next;
        self.next += 1;
        h
    }
    fn hex(&mut self, code: i32, h: Handle) {
        self.pair(code, format!("{h:X}"));
    }
    /// `0 TABLE` header; returns the table's handle.
    fn table(&mut self, name: &str, count: usize) -> Handle {
        let h = self.handle();
        self.pair(0, "TABLE");
        self.pair(2, name);
        self.hex(5, h);
        self.pair(330, 0);
        self.pair(100, "AcDbSymbolTable");
        self.pair(70, count);
        h
    }
    /// Common prefix of a symbol table record.
    fn record(&mut self, kind: &str, h: Handle, owner: Handle, subclass: &str) {
        self.pair(0, kind);
        self.hex(if kind == "DIMSTYLE" { 105 } else { 5 }, h);
        self.hex(330, owner);
        self.pair(100, "AcDbSymbolTableRecord");
        self.pair(100, subclass);
    }
}

pub fn write_dxf(d: &Drawing) -> String {
    // Fixed objects get handles above every drawing handle, so nothing can collide.
    let mut w = W {
        out: String::new(),
        next: d.next_handle.max(0x100),
        dim_blocks: HashMap::new(),
        vp_id: 1,
        dimstyles: d.dimstyles.clone(),
        reactors: HashMap::new(),
        image_defs: HashMap::new(),
    };
    // Each dimension's graphics go in an anonymous block "*Dn", as DXF consumers expect.
    let l0 = d.layer_zero();
    let dim_defs: Vec<BlockDef> = d
        .entities
        .iter()
        .filter_map(|(h, e)| match &e.shape {
            // Leaders are LEADER entities, which have no graphics block.
            Shape::Dimension {
                kind: crate::dim::DimKind::Leader { .. } | crate::dim::DimKind::MLeader { .. }, ..
            } => None,
            Shape::Dimension { cache, .. } => Some((h, cache)),
            _ => None,
        })
        .enumerate()
        .map(|(i, (h, cache))| {
            let name = format!("*D{}", i + 1);
            w.dim_blocks.insert(*h, name.clone());
            let entities =
                cache.iter().map(|s| Entity { color: Color::ByBlock, ..Entity::new(l0, s.clone()) }).collect();
            BlockDef { name, base: Vec2::ZERO, entities }
        })
        .collect();
    let layer_name = |h| d.layers.get(&h).map_or("0", |l: &Layer| l.name.as_str());
    let ext = d.extents();

    // Reserve the handles other sections point at.
    let ms_record = w.handle();
    let ps_record = w.handle();
    let root_dict = w.handle();
    let group_dict = w.handle();
    // Groups: their handles are needed by the member entities (reactors) and the dictionary.
    let group_handles: Vec<(String, Handle, Vec<Handle>)> = d
        .groups
        .iter()
        .map(|(n, m)| (n.clone(), w.handle(), m.iter().copied().filter(|h| d.entities.contains_key(h)).collect()))
        .collect();
    for (_, g, members) in &group_handles {
        for m in members {
            w.reactors.entry(*m).or_default().push(*g);
        }
    }
    // Raster images: one IMAGEDEF per file, in the ACAD_IMAGE_DICT dictionary.
    let image_dict = w.handle();
    let mut image_paths: Vec<String> = d
        .entities
        .values()
        .filter_map(|e| match &e.shape {
            Shape::Image { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect();
    image_paths.sort();
    image_paths.dedup();
    for p in &image_paths {
        let h = w.handle();
        w.image_defs.insert(p.clone(), h);
    }
    // Layouts: the first is the active paper space (*Paper_Space, in ENTITIES); each further
    // one is a *Paper_SpaceN block. Every tab (Model included) gets a LAYOUT object.
    let layout_dict = w.handle();
    let model_layout = w.handle();
    let paper_layouts: Vec<(u32, Handle, Handle, String)> = d
        .layouts
        .iter()
        .enumerate()
        .map(|(k, l)| {
            let rec = if k == 0 { ps_record } else { w.handle() };
            let name = if k == 0 { "*Paper_Space".to_string() } else { format!("*Paper_Space{}", k - 1) };
            (l.id, rec, w.handle(), name)
        })
        .collect();

    // Every loaded linetype, plus placeholders for any name referenced but not loaded.
    let mut ltypes: BTreeMap<String, Linetype> =
        d.linetypes.iter().filter(|(k, _)| k.as_str() != "CONTINUOUS").map(|(k, v)| (k.clone(), v.clone())).collect();
    let referenced = d.layers.values().map(|l| l.linetype.clone()).chain(
        d.entities.values().chain(d.blocks.values().flat_map(|b| b.entities.iter())).filter_map(|e| e.linetype.clone()),
    );
    for name in referenced {
        let key = name.to_ascii_uppercase();
        if !["BYLAYER", "BYBLOCK", "CONTINUOUS"].contains(&key.as_str()) && !ltypes.contains_key(&key) {
            ltypes.insert(key, Linetype::new(&name, "", &[]));
        }
    }
    let mut styles: BTreeSet<String> = d.text_styles.values().map(|s| s.name.clone()).collect();
    styles.insert(d.current_style().name.clone());
    // Every shape that can carry a text style: model space, block contents, attributes.
    let mut all: Vec<&Shape> =
        d.entities.values().chain(d.blocks.values().flat_map(|b| b.entities.iter())).map(|e| &e.shape).collect();
    let nested: Vec<&Shape> = all
        .iter()
        .flat_map(|s| match s {
            Shape::Insert { attribs, .. } => attribs.iter().map(|a| &a.text).collect::<Vec<_>>(),
            Shape::AttDef { text, .. } => vec![&**text],
            _ => vec![],
        })
        .collect();
    all.extend(nested);
    for shape in all {
        if let Shape::Text { style, .. } | Shape::MText { style, .. } = shape {
            if !styles.iter().any(|s| s.eq_ignore_ascii_case(style)) {
                styles.insert(style.clone());
            }
        }
    }

    // ---- HEADER
    w.pair(0, "SECTION");
    w.pair(2, "HEADER");
    w.pair(9, "$ACADVER");
    w.pair(1, "AC1015");
    w.pair(9, "$DWGCODEPAGE");
    w.pair(3, "ANSI_1252");
    w.pair(9, "$INSBASE");
    w.point(10, Vec2::ZERO);
    if let Some(ext) = ext {
        w.pair(9, "$EXTMIN");
        w.point(10, ext.min);
        w.pair(9, "$EXTMAX");
        w.point(10, ext.max);
    }
    w.pair(9, "$DIMSTYLE");
    w.pair(2, &d.current_dimstyle);
    w.pair(9, "$TEXTSTYLE");
    w.pair(7, &d.current_style().name);
    w.pair(9, "$CLAYER");
    w.pair(8, layer_name(d.current_layer));
    w.pair(9, "$LTSCALE");
    w.real(40, d.ltscale);
    w.pair(9, "$CECOLOR");
    w.pair(62, d.cecolor.to_dxf());
    w.pair(9, "$CELTYPE");
    w.pair(6, d.celtype.as_deref().unwrap_or("ByLayer"));
    w.pair(9, "$CELWEIGHT");
    w.pair(370, d.celweight);
    w.pair(9, "$HANDSEED");
    let seed_pos = w.out.len();
    w.pair(5, "FFFFFFFF"); // patched at the end, once every handle is allocated
    w.pair(0, "ENDSEC");

    w.pair(0, "SECTION");
    w.pair(2, "CLASSES");
    w.pair(0, "ENDSEC");

    // ---- TABLES
    w.pair(0, "SECTION");
    w.pair(2, "TABLES");

    let t = w.table("VPORT", 1);
    let h = w.handle();
    w.record("VPORT", h, t, "AcDbViewportTableRecord");
    w.pair(2, "*Active");
    w.pair(70, 0);
    let (center, height) = ext.map_or((Vec2::ZERO, 100.0), |e| (e.center(), (e.size().y * 1.1).max(e.size().x * 0.7)));
    w.real(10, 0.0);
    w.real(20, 0.0);
    w.real(11, 1.0);
    w.real(21, 1.0);
    w.real(12, center.x);
    w.real(22, center.y);
    w.real(40, height.max(1e-6));
    w.real(41, 1.6);
    w.pair(0, "ENDTAB");

    let t = w.table("LTYPE", 3 + ltypes.len());
    let fixed = [
        Linetype::new("ByBlock", "", &[]),
        Linetype::new("ByLayer", "", &[]),
        Linetype::new("Continuous", "Solid line", &[]),
    ];
    for lt in fixed.iter().chain(ltypes.values()) {
        let h = w.handle();
        w.record("LTYPE", h, t, "AcDbLinetypeTableRecord");
        w.pair(2, &lt.name);
        w.pair(70, 0);
        w.pair(3, encode_text(&lt.description));
        w.pair(72, 65);
        w.pair(73, lt.pattern.len());
        w.real(40, lt.period());
        for el in &lt.pattern {
            w.real(49, *el);
            w.pair(74, 0);
        }
    }
    w.pair(0, "ENDTAB");

    let t = w.table("LAYER", d.layers.len());
    for (&h, l) in &d.layers {
        w.record("LAYER", h, t, "AcDbLayerTableRecord");
        w.pair(2, &l.name);
        w.pair(70, (l.frozen as i32) | ((l.locked as i32) << 2));
        w.pair(62, if l.on { l.color as i32 } else { -(l.color as i32) });
        w.pair(6, &l.linetype);
        w.pair(290, l.plot as i32);
        w.pair(370, l.lineweight);
    }
    w.pair(0, "ENDTAB");

    let t = w.table("STYLE", styles.len());
    for s in &styles {
        let h = w.handle();
        w.record("STYLE", h, t, "AcDbTextStyleTableRecord");
        // Styles only referenced by text get the STANDARD style's font.
        let ts = d
            .text_styles
            .get(&s.to_ascii_uppercase())
            .cloned()
            .unwrap_or_else(|| crate::font::TextStyle { name: s.clone(), ..d.current_style().clone() });
        w.pair(2, s);
        w.pair(70, 0);
        w.real(40, ts.height);
        w.real(41, ts.width);
        w.real(50, (ts.oblique.to_degrees() * 1e9).round() / 1e9);
        w.pair(71, 0);
        w.real(42, 2.5);
        w.pair(3, &ts.font);
        w.pair(4, &ts.bigfont);
    }
    w.pair(0, "ENDTAB");

    let t = w.table("VIEW", d.views.len());
    for v in d.views.values() {
        let h = w.handle();
        w.record("VIEW", h, t, "AcDbViewTableRecord");
        w.pair(2, &v.name);
        w.pair(70, if v.space != 0 { 1 } else { 0 }); // 1 = paper space view
        w.real(40, v.height);
        w.real(10, v.center.x);
        w.real(20, v.center.y);
        w.real(41, v.width);
        w.point(11, v2(0.0, 0.0));
        w.real(31, 1.0); // view direction (0,0,1)
        w.point(12, v2(0.0, 0.0));
        w.real(42, 50.0);
        w.real(43, 0.0);
        w.real(44, 0.0);
        w.real(50, 0.0);
        w.pair(71, 0);
        w.pair(281, 0);
        w.pair(72, 0);
    }
    w.pair(0, "ENDTAB");
    w.table("UCS", 0);
    w.pair(0, "ENDTAB");

    let t = w.table("APPID", 1);
    let h = w.handle();
    w.record("APPID", h, t, "AcDbRegAppTableRecord");
    w.pair(2, "ACAD");
    w.pair(70, 0);
    w.pair(0, "ENDTAB");

    let t = w.table("DIMSTYLE", d.dimstyles.len());
    w.pair(100, "AcDbDimStyleTable");
    for ds in d.dimstyles.values() {
        let h = w.handle();
        w.record("DIMSTYLE", h, t, "AcDbDimStyleTableRecord");
        w.pair(2, &ds.name);
        w.pair(70, 0);
        w.real(40, ds.scale);
        w.real(41, ds.arrow);
        w.real(42, ds.ext_offset);
        w.real(44, ds.ext_extend);
        w.real(140, ds.text_height);
        w.real(141, ds.center_mark);
        w.real(147, ds.gap);
        w.real(43, ds.baseline);
        w.pair(271, ds.decimals);
    }
    w.pair(0, "ENDTAB");

    let extra_paper = paper_layouts.len().saturating_sub(1);
    let t = w.table("BLOCK_RECORD", 2 + extra_paper + d.blocks.len() + dim_defs.len());
    w.record("BLOCK_RECORD", ms_record, t, "AcDbBlockTableRecord");
    w.pair(2, "*Model_Space");
    w.hex(340, model_layout);
    if paper_layouts.is_empty() {
        w.record("BLOCK_RECORD", ps_record, t, "AcDbBlockTableRecord");
        w.pair(2, "*Paper_Space");
    }
    for (_, rec, lay, name) in &paper_layouts {
        w.record("BLOCK_RECORD", *rec, t, "AcDbBlockTableRecord");
        w.pair(2, name);
        w.hex(340, *lay);
    }
    let mut block_records = vec![];
    for b in d.blocks.values().chain(dim_defs.iter()) {
        let h = w.handle();
        w.record("BLOCK_RECORD", h, t, "AcDbBlockTableRecord");
        w.pair(2, &b.name);
        block_records.push((h, b));
    }
    w.pair(0, "ENDTAB");
    w.pair(0, "ENDSEC");

    // ---- BLOCKS
    w.pair(0, "SECTION");
    w.pair(2, "BLOCKS");
    for (rec, name, paper) in [(ms_record, "*Model_Space", false), (ps_record, "*Paper_Space", true)] {
        let h = w.handle();
        w.pair(0, "BLOCK");
        w.hex(5, h);
        w.hex(330, rec);
        w.pair(100, "AcDbEntity");
        if paper {
            w.pair(67, 1);
        }
        w.pair(8, "0");
        w.pair(100, "AcDbBlockBegin");
        w.pair(2, name);
        w.pair(70, 0);
        w.point(10, Vec2::ZERO);
        w.pair(3, name);
        w.pair(1, "");
        let h = w.handle();
        w.pair(0, "ENDBLK");
        w.hex(5, h);
        w.hex(330, rec);
        w.pair(100, "AcDbEntity");
        if paper {
            w.pair(67, 1);
        }
        w.pair(8, "0");
        w.pair(100, "AcDbBlockEnd");
    }
    // Further layouts' paper space blocks hold their objects.
    for (id, rec, _, name) in paper_layouts.iter().skip(1) {
        let h = w.handle();
        w.pair(0, "BLOCK");
        w.hex(5, h);
        w.hex(330, *rec);
        w.pair(100, "AcDbEntity");
        w.pair(67, 1);
        w.pair(8, "0");
        w.pair(100, "AcDbBlockBegin");
        w.pair(2, name);
        w.pair(70, 0);
        w.point(10, Vec2::ZERO);
        w.pair(3, name);
        w.pair(1, "");
        let mut vp_id = 1;
        for (&eh, e) in d.entities.iter().filter(|(_, e)| e.space == *id) {
            if matches!(e.shape, Shape::Viewport { .. }) {
                vp_id += 1;
                w.vp_id = vp_id;
            }
            write_entity(&mut w, eh, *rec, layer_name(e.layer), e);
        }
        let h = w.handle();
        w.pair(0, "ENDBLK");
        w.hex(5, h);
        w.hex(330, *rec);
        w.pair(100, "AcDbEntity");
        w.pair(67, 1);
        w.pair(8, "0");
        w.pair(100, "AcDbBlockEnd");
    }
    for (rec, b) in &block_records {
        let h = w.handle();
        w.pair(0, "BLOCK");
        w.hex(5, h);
        w.hex(330, *rec);
        w.pair(100, "AcDbEntity");
        w.pair(8, "0");
        w.pair(100, "AcDbBlockBegin");
        w.pair(2, &b.name);
        // 1 = anonymous (dimension graphics), 2 = has attribute definitions, 4 = xref
        // (the path follows in group 1; the stored copy of the contents is still written).
        let xref = d.xrefs.get(&b.name.to_ascii_uppercase());
        w.pair(
            70,
            if b.name.starts_with('*') {
                1
            } else if xref.is_some() {
                4
            } else if b.attdefs().next().is_some() {
                2
            } else {
                0
            },
        );
        w.point(10, b.base);
        w.pair(3, &b.name);
        w.pair(1, xref.map_or("", String::as_str));
        for e in &b.entities {
            let eh = w.handle();
            write_entity(&mut w, eh, *rec, layer_name(e.layer), e);
        }
        let h = w.handle();
        w.pair(0, "ENDBLK");
        w.hex(5, h);
        w.hex(330, *rec);
        w.pair(100, "AcDbEntity");
        w.pair(8, "0");
        w.pair(100, "AcDbBlockEnd");
    }
    w.pair(0, "ENDSEC");

    // ---- ENTITIES
    w.pair(0, "SECTION");
    w.pair(2, "ENTITIES");
    // R2000 has one active paper space in the ENTITIES section: our first layout goes there;
    // the others are in their *Paper_SpaceN blocks above.
    let paper = d.layouts.first().map(|l| l.id);
    let mut vp_id = 1;
    for (&h, e) in &d.entities {
        if e.space == 0 {
            write_entity(&mut w, h, ms_record, layer_name(e.layer), e);
        } else if Some(e.space) == paper {
            if matches!(e.shape, Shape::Viewport { .. }) {
                vp_id += 1;
                w.vp_id = vp_id;
            }
            write_entity(&mut w, h, ps_record, layer_name(e.layer), e);
        }
    }
    w.pair(0, "ENDSEC");

    // ---- OBJECTS
    w.pair(0, "SECTION");
    w.pair(2, "OBJECTS");
    w.pair(0, "DICTIONARY");
    w.hex(5, root_dict);
    w.pair(330, 0);
    w.pair(100, "AcDbDictionary");
    w.pair(281, 1);
    w.pair(3, "ACAD_GROUP");
    w.hex(350, group_dict);
    if !image_paths.is_empty() {
        w.pair(3, "ACAD_IMAGE_DICT");
        w.hex(350, image_dict);
    }
    w.pair(3, "ACAD_LAYOUT");
    w.hex(350, layout_dict);
    w.pair(0, "DICTIONARY");
    w.hex(5, group_dict);
    w.hex(330, root_dict);
    w.pair(100, "AcDbDictionary");
    w.pair(281, 1);
    for (n, h, _) in &group_handles {
        w.pair(3, n);
        w.hex(350, *h);
    }
    if !image_paths.is_empty() {
        w.pair(0, "DICTIONARY");
        w.hex(5, image_dict);
        w.hex(330, root_dict);
        w.pair(100, "AcDbDictionary");
        w.pair(281, 1);
        for (i, p) in image_paths.iter().enumerate() {
            let stem = std::path::Path::new(p)
                .file_stem()
                .map_or_else(|| format!("IMAGE{i}"), |s| s.to_string_lossy().into_owned());
            w.pair(3, format!("{stem}_{i}"));
            w.hex(350, w.image_defs[p]);
        }
        for p in &image_paths {
            let (pw, ph) = crate::raster::pixel_size(p).unwrap_or((1, 1));
            let h = w.image_defs[p];
            w.pair(0, "IMAGEDEF");
            w.hex(5, h);
            w.pair(102, "{ACAD_REACTORS");
            w.hex(330, image_dict);
            w.pair(102, "}");
            w.hex(330, image_dict);
            w.pair(100, "AcDbRasterImageDef");
            w.pair(90, 0);
            w.pair(1, p);
            w.real(10, pw as f64);
            w.real(20, ph as f64);
            w.real(11, 1.0);
            w.real(21, 1.0);
            w.pair(280, 1);
            w.pair(281, 0);
        }
    }
    for (_, h, members) in &group_handles {
        w.pair(0, "GROUP");
        w.hex(5, *h);
        w.pair(102, "{ACAD_REACTORS");
        w.hex(330, group_dict);
        w.pair(102, "}");
        w.hex(330, group_dict);
        w.pair(100, "AcDbGroup");
        w.pair(300, "");
        w.pair(70, 0); // named
        w.pair(71, 1); // selectable
        for m in members {
            w.hex(340, *m);
        }
    }
    w.pair(0, "DICTIONARY");
    w.hex(5, layout_dict);
    w.hex(330, root_dict);
    w.pair(100, "AcDbDictionary");
    w.pair(281, 1);
    w.pair(3, "Model");
    w.hex(350, model_layout);
    for ((_, _, lay, _), l) in paper_layouts.iter().zip(&d.layouts) {
        w.pair(3, &l.name);
        w.hex(350, *lay);
    }
    write_layout(&mut w, model_layout, layout_dict, "Model", 0, (420.0, 297.0), ms_record);
    for (k, ((_, rec, lay, _), l)) in paper_layouts.iter().zip(&d.layouts).enumerate() {
        write_layout(&mut w, *lay, layout_dict, &l.name, k + 1, (l.width, l.height), *rec);
    }
    w.pair(0, "ENDSEC");
    w.pair(0, "EOF");

    let seed = format!("  5\n{:X}\n", w.next);
    w.out.replace_range(seed_pos..seed_pos + "  5\nFFFFFFFF\n".len(), &seed);
    w.out
}

/// LEADER entity fields (after the common entity header), and its annotation MTEXT.
fn write_leader_body(
    w: &mut W,
    points: &[Vec2],
    text: Option<&str>,
    style: &str,
    owner: Handle,
    layer: &str,
    e: &Entity,
) {
    let ds = w.dimstyles.get(&style.to_ascii_uppercase()).cloned().unwrap_or_default();
    let note = text.filter(|t| !t.is_empty());
    let mh = note.map(|_| w.handle());
    w.pair(100, "AcDbLeader");
    w.pair(3, style);
    w.pair(71, 1); // arrowhead
    w.pair(72, 0); // straight segments
    w.pair(73, if note.is_some() { 0 } else { 3 }); // with text / no annotation
    w.pair(74, 0);
    w.pair(75, 0);
    w.real(40, ds.text_height * ds.scale);
    w.real(41, 0.0);
    w.pair(76, points.len());
    for p in points {
        w.point(10, *p);
    }
    if let (Some(mh), Some(t)) = (mh, note) {
        w.hex(340, mh);
        if let Some((_, _, mtext)) = crate::dim::leader_note(points, t, &ds) {
            write_entity(w, mh, owner, layer, &Entity { shape: mtext, ..e.clone() });
        }
    }
}

/// A LAYOUT object: plot settings (paper in millimetres, 1:1, layout plot type) and the
/// layout's name, tab order and block record.
fn write_layout(w: &mut W, h: Handle, owner: Handle, name: &str, tab: usize, paper: (f64, f64), record: Handle) {
    w.pair(0, "LAYOUT");
    w.hex(5, h);
    w.pair(102, "{ACAD_REACTORS");
    w.hex(330, owner);
    w.pair(102, "}");
    w.hex(330, owner);
    w.pair(100, "AcDbPlotSettings");
    w.pair(1, "");
    w.pair(2, "none_device");
    w.pair(4, "");
    w.pair(6, "");
    for code in [40, 41, 42, 43] {
        w.real(code, 0.0);
    }
    w.real(44, paper.0);
    w.real(45, paper.1);
    for code in [46, 47, 48, 49, 140, 141] {
        w.real(code, 0.0);
    }
    w.real(142, 1.0);
    w.real(143, 1.0);
    w.pair(70, 0);
    w.pair(72, 1); // millimetres
    w.pair(73, 0); // not rotated
    w.pair(74, 5); // plot the layout
    w.pair(7, "");
    w.pair(75, 16); // 1:1
    w.real(147, 1.0);
    w.real(148, 0.0);
    w.real(149, 0.0);
    w.pair(100, "AcDbLayout");
    w.pair(1, name);
    w.pair(70, 1);
    w.pair(71, tab);
    w.point(10, Vec2::ZERO);
    w.point(11, v2(paper.0, paper.1));
    w.point(12, Vec2::ZERO);
    w.point(14, Vec2::ZERO);
    w.point(15, Vec2::ZERO);
    w.real(146, 0.0);
    w.point(13, Vec2::ZERO);
    w.point(16, v2(1.0, 0.0));
    w.point(17, v2(0.0, 1.0));
    w.pair(76, 0);
    w.hex(330, record);
}

/// The AcDbText part of TEXT/ATTRIB/ATTDEF; returns the vertical alignment code, which each
/// caller writes in its own place (73 for TEXT, 74 for attributes).
fn write_text_core(w: &mut W, s: &Shape) -> i32 {
    let Shape::Text { pos, height, rotation, value, style, width_factor, halign, valign } = s else { return 0 };
    let frame = s.text_frame().unwrap();
    w.pair(100, "AcDbText");
    w.point(10, frame.origin);
    w.real(40, *height);
    w.pair(1, encode_text(value));
    if *rotation != 0.0 {
        w.real(50, rotation.to_degrees());
    }
    if *width_factor != 1.0 {
        w.real(41, *width_factor);
    }
    w.pair(7, style);
    let h72 = match halign {
        HAlign::Left => 0,
        HAlign::Center => 1,
        HAlign::Right => 2,
    };
    let v = match valign {
        VAlign::Baseline => 0,
        VAlign::Bottom => 1,
        VAlign::Middle => 2,
        VAlign::Top => 3,
    };
    if h72 != 0 {
        w.pair(72, h72);
    }
    if (h72, v) != (0, 0) {
        w.point(11, *pos);
    }
    v
}

fn write_entity(w: &mut W, h: Handle, owner: Handle, layer: &str, e: &Entity) {
    let s = &e.shape;
    w.pair(0, s.kind_name());
    w.hex(5, h);
    if let Some(groups) = w.reactors.get(&h).cloned() {
        w.pair(102, "{ACAD_REACTORS");
        for g in groups {
            w.hex(330, g);
        }
        w.pair(102, "}");
    }
    w.hex(330, owner);
    w.pair(100, "AcDbEntity");
    if e.space != 0 {
        w.pair(67, 1);
    }
    w.pair(8, layer);
    if e.color != Color::ByLayer {
        w.pair(62, e.color.to_dxf());
    }
    if e.lineweight != LW_BYLAYER {
        w.pair(370, e.lineweight);
    }
    if let Some(lt) = &e.linetype {
        w.pair(6, lt);
    }
    if e.ltscale != 1.0 {
        w.real(48, e.ltscale);
    }
    match s {
        Shape::Line { a, b } => {
            w.pair(100, "AcDbLine");
            w.point(10, *a);
            w.point(11, *b);
        }
        Shape::Circle { center, radius } => {
            w.pair(100, "AcDbCircle");
            w.point(10, *center);
            w.real(40, *radius);
        }
        Shape::Arc { center, radius, start, end } => {
            w.pair(100, "AcDbCircle");
            w.point(10, *center);
            w.real(40, *radius);
            w.pair(100, "AcDbArc");
            w.real(50, start.to_degrees());
            w.real(51, end.to_degrees());
        }
        Shape::Polyline { vertices, closed, width } => {
            w.pair(100, "AcDbPolyline");
            w.pair(90, vertices.len());
            w.pair(70, *closed as i32);
            w.real(43, *width);
            for v in vertices {
                w.real(10, v.p.x);
                w.real(20, v.p.y);
                if v.bulge != 0.0 {
                    w.real(42, v.bulge);
                }
            }
        }
        Shape::Ellipse { center, major, ratio, start, end } => {
            w.pair(100, "AcDbEllipse");
            w.point(10, *center);
            w.point(11, *major);
            w.real(210, 0.0);
            w.real(220, 0.0);
            w.real(230, 1.0);
            w.real(40, *ratio);
            let full = (end - start - TAU).abs() < 1e-12;
            w.real(41, if full { 0.0 } else { *start });
            w.real(42, if full { TAU } else { *end });
        }
        Shape::Spline { curve, fit } => {
            w.pair(100, "AcDbSpline");
            w.real(210, 0.0);
            w.real(220, 0.0);
            w.real(230, 1.0);
            // 8 = planar, 4 = rational. Closed curves are written as plain NURBS with
            // coincident ends, which every reader evaluates identically.
            w.pair(70, 8 | if curve.weights.is_empty() { 0 } else { 4 });
            w.pair(71, curve.degree);
            w.pair(72, curve.knots.len());
            w.pair(73, curve.ctrl.len());
            w.pair(74, fit.len());
            w.real(42, 1e-10);
            w.real(43, 1e-10);
            if !fit.is_empty() {
                w.real(44, 1e-10);
            }
            for k in &curve.knots {
                w.real(40, *k);
            }
            for wt in &curve.weights {
                w.real(41, *wt);
            }
            for p in &curve.ctrl {
                w.point(10, *p);
            }
            for p in fit {
                w.point(11, *p);
            }
        }
        Shape::Point { p } => {
            w.pair(100, "AcDbPoint");
            w.point(10, *p);
        }
        Shape::MText { pos, height, width, rotation, attach, contents, style, line_spacing } => {
            w.pair(100, "AcDbMText");
            w.point(10, *pos);
            w.real(40, *height);
            w.real(41, *width);
            w.pair(71, *attach);
            w.pair(72, 1); // left to right
                           // Long contents go in 250-character chunks: group 3 for all but the last, 1 for the last.
            let enc: Vec<char> = encode_text(contents).chars().collect();
            let chunks: Vec<String> = enc.chunks(250).map(|c| c.iter().collect()).collect();
            for c in &chunks[..chunks.len().saturating_sub(1)] {
                w.pair(3, c);
            }
            w.pair(1, chunks.last().map_or("", String::as_str));
            w.pair(7, style);
            w.point(11, Vec2::from_polar(1.0, *rotation));
            w.pair(73, 1);
            w.real(44, *line_spacing);
        }
        // A leader is a LEADER entity followed by its annotation MTEXT (linked by 340).
        Shape::Dimension { kind: crate::dim::DimKind::Leader { points }, text, style, .. } => {
            write_leader_body(w, points, text.as_deref(), style, owner, layer, e);
        }
        // A multileader: one LEADER per line, all ending at the landing; the first carries
        // the note.
        Shape::Dimension { kind: crate::dim::DimKind::MLeader { lines, landing }, text, style, .. } => {
            let path = |l: &Vec<Vec2>| -> Vec<Vec2> { l.iter().copied().chain(std::iter::once(*landing)).collect() };
            if let Some(first) = lines.first() {
                write_leader_body(w, &path(first), text.as_deref(), style, owner, layer, e);
            }
            for l in lines.iter().skip(1) {
                let hx = w.handle();
                let shape = Shape::Dimension {
                    kind: crate::dim::DimKind::Leader { points: path(l) },
                    text: None,
                    text_pos: None,
                    style: style.clone(),
                    cache: vec![],
                };
                write_entity(w, hx, owner, layer, &Entity { shape, ..e.clone() });
            }
        }
        Shape::Dimension { kind, text, text_pos, style, cache } => {
            use crate::dim::DimKind;
            let mid = cache
                .iter()
                .rev()
                .find_map(|s| match s {
                    Shape::Text { pos, .. } => Some(*pos),
                    _ => None,
                })
                .unwrap_or(Vec2::ZERO);
            let (ty, def) = match kind {
                DimKind::Linear { b, line, angle, .. } => {
                    let d = Vec2::from_polar(1.0, *angle);
                    (0, *line + d * (*b - *line).dot(d))
                }
                DimKind::Aligned { a, b, line } => {
                    let n = (*b - *a).normalized().unwrap_or(v2(1.0, 0.0)).perp();
                    (1, *b + n * (*line - *a).dot(n))
                }
                DimKind::Angular { arc, .. } => (5, *arc),
                DimKind::Radius { center, .. } => (4, *center),
                DimKind::Diameter { center, point } => (3, *center * 2.0 - *point),
                DimKind::Ordinate { origin, x_datum, .. } => (6 | if *x_datum { 64 } else { 0 }, *origin),
                DimKind::Leader { .. } | DimKind::MLeader { .. } => unreachable!("leaders are written as LEADER above"),
            };
            w.pair(100, "AcDbDimension");
            w.pair(2, w.dim_blocks.get(&h).cloned().unwrap_or_default());
            w.point(10, def);
            w.point(11, text_pos.unwrap_or(mid));
            w.pair(70, ty | 32 | if text_pos.is_some() { 128 } else { 0 });
            if let Some(t) = text {
                w.pair(1, encode_text(t));
            }
            w.pair(3, style);
            w.real(42, kind.measure());
            match kind {
                DimKind::Linear { a, b, angle, .. } => {
                    w.pair(100, "AcDbAlignedDimension");
                    w.point(13, *a);
                    w.point(14, *b);
                    w.real(50, angle.to_degrees());
                    w.pair(100, "AcDbRotatedDimension");
                }
                DimKind::Aligned { a, b, .. } => {
                    w.pair(100, "AcDbAlignedDimension");
                    w.point(13, *a);
                    w.point(14, *b);
                }
                DimKind::Angular { center, a, b, .. } => {
                    w.pair(100, "AcDb3PointAngularDimension");
                    w.point(13, *a);
                    w.point(14, *b);
                    w.point(15, *center);
                }
                DimKind::Radius { point, .. } => {
                    w.pair(100, "AcDbRadialDimension");
                    w.point(15, *point);
                    w.real(40, 0.0);
                }
                DimKind::Diameter { point, .. } => {
                    w.pair(100, "AcDbDiametricDimension");
                    w.point(15, *point);
                    w.real(40, 0.0);
                }
                DimKind::Ordinate { feature, leader, .. } => {
                    w.pair(100, "AcDbOrdinateDimension");
                    w.point(13, *feature);
                    w.point(14, *leader);
                }
                DimKind::Leader { .. } | DimKind::MLeader { .. } => {}
            }
        }
        Shape::Image { path, pos, u, v } => {
            let (pw, ph) = crate::raster::pixel_size(path).unwrap_or((1, 1));
            w.pair(100, "AcDbRasterImage");
            w.pair(90, 0);
            w.point(10, *pos);
            w.point(11, *u / pw as f64); // one pixel along the bottom edge
            w.point(12, *v / ph as f64); // one pixel up the left edge
            w.real(13, pw as f64);
            w.real(23, ph as f64);
            w.hex(340, w.image_defs.get(path).copied().unwrap_or(0));
            w.pair(70, 7); // show; show when not aligned; use the clip boundary
            w.pair(280, 0);
            w.pair(281, 50);
            w.pair(282, 50);
            w.pair(283, 0);
            w.pair(71, 1); // rectangular clip
            w.pair(91, 2);
            w.point(14, v2(-0.5, -0.5));
            w.point(14, v2(pw as f64 - 0.5, ph as f64 - 0.5));
        }
        Shape::Viewport { center, width, height, view_center, scale, frozen } => {
            w.pair(100, "AcDbViewport");
            w.point(10, *center);
            w.real(40, *width);
            w.real(41, *height);
            w.pair(68, 1);
            w.pair(69, w.vp_id);
            w.real(12, view_center.x);
            w.real(22, view_center.y);
            w.real(13, 0.0);
            w.real(23, 0.0);
            w.real(14, 10.0);
            w.real(24, 10.0);
            w.real(15, 10.0);
            w.real(25, 10.0);
            w.point(16, Vec2::ZERO);
            w.real(36, 1.0);
            w.point(17, Vec2::ZERO);
            w.real(42, 50.0);
            w.real(43, 0.0);
            w.real(44, 0.0);
            w.real(45, height / scale);
            w.real(50, 0.0);
            w.real(51, 0.0);
            w.pair(72, 1000);
            w.pair(90, 32864);
            w.pair(281, 0);
            w.pair(71, 1);
            w.pair(74, 0);
            for l in frozen {
                w.hex(341, *l); // layers frozen in this viewport
            }
        }
        Shape::Hatch { loops, solid, pattern, angle, scale, lines, .. } => {
            w.pair(100, "AcDbHatch");
            w.point(10, Vec2::ZERO);
            w.real(210, 0.0);
            w.real(220, 0.0);
            w.real(230, 1.0);
            w.pair(2, if *solid { "SOLID" } else { pattern.as_str() });
            w.pair(70, *solid as i32);
            w.pair(71, 0);
            w.pair(91, loops.len());
            for (i, l) in loops.iter().enumerate() {
                let has_bulge = l.iter().any(|v| v.bulge != 0.0);
                w.pair(92, if i == 0 { 3 } else { 2 }); // polyline path (+ external for the first)
                w.pair(72, has_bulge as i32);
                w.pair(73, 1);
                w.pair(93, l.len());
                for v in l {
                    w.real(10, v.p.x);
                    w.real(20, v.p.y);
                    if has_bulge {
                        w.real(42, v.bulge);
                    }
                }
                w.pair(97, 0);
            }
            w.pair(75, 0); // odd parity
            w.pair(76, 1);
            if !*solid {
                w.real(52, angle.to_degrees());
                w.real(41, *scale);
                w.pair(77, 0);
                w.pair(78, lines.len());
                for pl in lines {
                    w.real(53, pl.angle.to_degrees());
                    w.real(43, pl.base.x);
                    w.real(44, pl.base.y);
                    w.real(45, pl.offset.x);
                    w.real(46, pl.offset.y);
                    w.pair(79, pl.dashes.len());
                    for d in &pl.dashes {
                        w.real(49, *d);
                    }
                }
            }
            w.pair(98, 0);
        }
        Shape::Text { .. } => {
            let v = write_text_core(w, s);
            w.pair(100, "AcDbText");
            if v != 0 {
                w.pair(73, v);
            }
        }
        Shape::AttDef { tag, prompt, text, invisible } => {
            let v = write_text_core(w, text);
            w.pair(100, "AcDbAttributeDefinition");
            w.pair(3, encode_text(prompt));
            w.pair(2, tag);
            w.pair(70, *invisible as i32);
            if v != 0 {
                w.pair(74, v);
            }
        }
        Shape::Insert { block, pos, scale, rotation, attribs, .. } => {
            w.pair(100, "AcDbBlockReference");
            if !attribs.is_empty() {
                w.pair(66, 1);
            }
            w.pair(2, block);
            w.point(10, *pos);
            w.real(41, scale.x);
            w.real(42, scale.y);
            w.real(43, 1.0);
            w.real(50, rotation.to_degrees());
            for a in attribs {
                let ah = w.handle();
                w.pair(0, "ATTRIB");
                w.hex(5, ah);
                w.hex(330, h);
                w.pair(100, "AcDbEntity");
                w.pair(8, layer);
                let v = write_text_core(w, &a.text);
                w.pair(100, "AcDbAttribute");
                w.pair(2, &a.tag);
                w.pair(70, a.invisible as i32);
                if v != 0 {
                    w.pair(74, v);
                }
            }
            if !attribs.is_empty() {
                let sh = w.handle();
                w.pair(0, "SEQEND");
                w.hex(5, sh);
                w.hex(330, h);
                w.pair(100, "AcDbEntity");
                w.pair(8, layer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::testutil::sample_drawing;

    #[test]
    fn round_trip_every_shape_exactly() {
        let d = sample_drawing();
        let text = write_dxf(&d);
        let (mut back, rep) = read_dxf(text.as_bytes()).unwrap();
        back.resolve_all();
        assert!(rep.skipped.is_empty() && rep.warnings.is_empty(), "{rep:?}");
        assert_eq!(rep.version.as_deref(), Some("AC1015"));
        assert_eq!(rep.entities_read, d.entities.len());
        let ents = |d: &Drawing| {
            d.entities
                .values()
                .map(|e| (e.shape.clone(), e.color, e.lineweight, d.layers[&e.layer].name.clone(), e.space))
                .collect::<Vec<_>>()
        };
        let (a, b) = (ents(&d), ents(&back));
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x, y);
        }
        for (h, l) in &d.layers {
            let bh = back.layer_by_name(&l.name).unwrap();
            assert_eq!(&back.layers[&bh], l, "layer {h:X}");
        }
        assert_eq!(back.layers[&back.current_layer].name, d.layers[&d.current_layer].name);
        assert_eq!(back.linetypes, d.linetypes);
        assert_eq!(back.blocks, d.blocks);
        assert_eq!(back.dimstyles, d.dimstyles);
        assert_eq!(back.layouts, d.layouts, "every layout, in tab order, with its sheet");
        assert_eq!(back.views, d.views);
        // Groups keep their names and members (handles are renumbered on reading).
        let members = |dr: &Drawing| -> Vec<(String, Vec<Shape>)> {
            dr.groups
                .iter()
                .map(|(n, m)| (n.clone(), m.iter().map(|h| dr.entities[h].shape.clone()).collect()))
                .collect()
        };
        let mut b_shapes = members(&back);
        for g in &mut b_shapes {
            for s in &mut g.1 {
                if let Shape::Dimension { cache, .. } = s {
                    cache.clear();
                }
            }
        }
        let mut a_shapes = members(&d);
        for g in &mut a_shapes {
            for s in &mut g.1 {
                if let Shape::Dimension { cache, .. } = s {
                    cache.clear();
                }
            }
        }
        assert_eq!(b_shapes, a_shapes);
        assert_eq!(back.text_styles.len(), d.text_styles.len());
        for (k, s) in &d.text_styles {
            let b = &back.text_styles[k];
            assert_eq!((&b.name, &b.font, b.width), (&s.name, &s.font, s.width));
            assert!((b.oblique - s.oblique).abs() < 1e-12);
        }
        assert_eq!(back.ltscale, d.ltscale);
        // $HANDSEED is above every handle in the file.
        let seed = text.split("$HANDSEED\n  5\n").nth(1).unwrap().lines().next().unwrap();
        assert!(u64::from_str_radix(seed, 16).unwrap() > d.next_handle);
    }

    /// `LWK_DUMP=path cargo test -p linework-core dump_sample -- --ignored` writes the fixture
    /// as DXF for checking in external tools.
    #[test]
    #[ignore]
    fn dump_sample() {
        let path = std::env::var("LWK_DUMP").expect("set LWK_DUMP");
        std::fs::write(path, write_dxf(&sample_drawing())).unwrap();
    }

    /// `LWK_READ=path cargo test -p linework-core read_external -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn read_external() {
        let path = std::env::var("LWK_READ").expect("set LWK_READ");
        let (mut d, rep) = read_dxf(&std::fs::read(path).unwrap()).unwrap();
        d.resolve_all();
        println!("{}\nwarnings: {:?}", rep.summary(), rep.warnings);
        for e in d.entities.values() {
            println!("{} on {} bbox {:?}", e.shape.kind_name(), d.layers[&e.layer].name, e.shape.bbox());
            if let Shape::Hatch { .. } = &e.shape {
                let a: f64 = e.shape.hatch_polygons().iter().map(|p| crate::hatch::polygon_area(p).abs()).sum();
                println!("  hatch area {a:.3}");
            }
            if let Shape::Dimension { kind, .. } = &e.shape {
                let v = kind.measure();
                let v = if matches!(kind, crate::dim::DimKind::Angular { .. }) { v.to_degrees() } else { v };
                println!("  measure {v:.4}");
            }
        }
    }

    #[test]
    fn handles_are_unique() {
        let text = write_dxf(&sample_drawing());
        let lines: Vec<&str> = text.lines().collect();
        let mut seen = BTreeSet::new();
        for w in lines.chunks(2) {
            if w[0].trim() == "5" || w[0].trim() == "105" {
                assert!(seen.insert(w[1]), "duplicate handle {}", w[1]);
            }
        }
    }

    #[test]
    fn reads_foreign_dxf_features() {
        // CRLF, extra whitespace, R2000-style handles/subclass markers, unknown entities,
        // a missing layer, an OCS-mirrored circle and a paper-space object.
        let text = "  0\r\nSECTION\r\n  2\r\nENTITIES\r\n  0\r\nLINE\r\n  5\r\n2A\r\n100\r\nAcDbEntity\r\n  8\r\nNEWLAYER\r\n100\r\nAcDbLine\r\n 10\r\n1\r\n 20\r\n2\r\n 30\r\n0\r\n 11\r\n3\r\n 21\r\n4\r\n 31\r\n0\r\n  0\r\nOLE2FRAME\r\n 10\r\n0\r\n 20\r\n0\r\n  0\r\nCIRCLE\r\n  8\r\n0\r\n 10\r\n5\r\n 20\r\n6\r\n 40\r\n2\r\n230\r\n-1\r\n  0\r\nLINE\r\n 67\r\n1\r\n 10\r\n0\r\n 20\r\n0\r\n 11\r\n1\r\n 21\r\n1\r\n  0\r\nENDSEC\r\n  0\r\nEOF\r\n";
        let (d, rep) = read_dxf(text.as_bytes()).unwrap();
        assert_eq!(rep.entities_read, 3);
        assert_eq!(rep.skipped.get("OLE2FRAME"), Some(&1));
        // The paper-space line went to layout 1.
        assert_eq!(d.entities.values().filter(|e| e.space == 1).count(), 1);
        assert!(d.layer_by_name("NEWLAYER").is_some());
        assert!(d.entities.values().any(|e| matches!(e.shape, Shape::Circle { center, .. } if center == v2(-5., 6.))));
        assert!(rep.summary().contains("OLE2FRAME ×1"));
    }

    #[test]
    fn mirrored_arc_and_classic_polyline() {
        let text = "0\nSECTION\n2\nENTITIES\n\
            0\nARC\n10\n0\n20\n0\n40\n1\n50\n0\n51\n90\n230\n-1\n\
            0\nPOLYLINE\n66\n1\n70\n1\n\
            0\nVERTEX\n10\n0\n20\n0\n42\n1\n0\nVERTEX\n10\n2\n20\n0\n0\nVERTEX\n10\n2\n20\n2\n0\nSEQEND\n\
            0\nENDSEC\n0\nEOF\n";
        let (d, rep) = read_dxf(text.as_bytes()).unwrap();
        assert_eq!(rep.entities_read, 2, "{rep:?}");
        let shapes: Vec<_> = d.entities.values().map(|e| e.shape.clone()).collect();
        // OCS arc 0°→90° with N = −Z is the WCS arc from 90° to 180° (upper-left quadrant).
        let pr = shapes[0].prims()[0];
        assert!(pr.start_point().dist(v2(0., 1.)) < 1e-12 && pr.end_point().dist(v2(-1., 0.)) < 1e-12);
        let Shape::Polyline { vertices, closed, .. } = &shapes[1] else { panic!() };
        assert!(*closed && vertices.len() == 3 && vertices[0].bulge == 1.0);
    }

    #[test]
    fn spline_from_fit_points_only_and_text_codes() {
        let text = "0\nSECTION\n2\nENTITIES\n\
            0\nSPLINE\n70\n8\n71\n3\n72\n0\n73\n0\n74\n3\n11\n0\n21\n0\n11\n5\n21\n5\n11\n10\n21\n0\n\
            0\nTEXT\n10\n1\n20\n2\n40\n2.5\n1\n45%%d \\U+00E9t\\U+00E9\n72\n4\n11\n3\n21\n4\n\
            0\nENDSEC\n0\nEOF\n";
        let (d, rep) = read_dxf(text.as_bytes()).unwrap();
        assert_eq!(rep.entities_read, 2, "{rep:?}");
        let mut it = d.entities.values();
        let Shape::Spline { curve, .. } = &it.next().unwrap().shape else { panic!() };
        assert!(curve.point(curve.domain().1).dist(v2(10., 0.)) < 1e-9);
        let Shape::Text { value, pos, halign, valign, .. } = &it.next().unwrap().shape else { panic!() };
        assert_eq!(value, "45° été");
        assert_eq!(*pos, v2(3., 4.));
        assert_eq!((*halign, *valign), (HAlign::Center, VAlign::Middle));
        assert_eq!(encode_text("45° été"), "45%%d \\U+00E9t\\U+00E9");
    }

    #[test]
    fn solid_becomes_filled_hatch() {
        let text = "0\nSECTION\n2\nENTITIES\n0\nSOLID\n10\n0\n20\n0\n11\n4\n21\n0\n12\n0\n22\n3\n13\n4\n23\n3\n0\nENDSEC\n0\nEOF\n";
        let (d, _) = read_dxf(text.as_bytes()).unwrap();
        let Shape::Hatch { loops, solid, .. } = &d.entities.values().next().unwrap().shape else { panic!() };
        assert!(*solid);
        let pts: Vec<Vec2> = loops[0].iter().map(|v| v.p).collect();
        assert_eq!(pts, vec![v2(0., 0.), v2(4., 0.), v2(4., 3.), v2(0., 3.)], "bow-tie order untangled");
    }

    #[test]
    fn legacy_code_page() {
        let mut bytes = b"0\nSECTION\n2\nENTITIES\n0\nTEXT\n10\n0\n20\n0\n40\n1\n1\nCaf".to_vec();
        bytes.push(0xE9); // é in Windows-1252
        bytes.extend_from_slice(b" \x80\n0\nENDSEC\n0\nEOF\n");
        let (d, _) = read_dxf(&bytes).unwrap();
        let Shape::Text { value, .. } = &d.entities.values().next().unwrap().shape else { panic!() };
        assert_eq!(value, "Café €");
    }

    #[test]
    fn errors() {
        assert!(matches!(read_dxf(b"  0\nSECTION\nxx\nfoo\n"), Err(DxfError::BadCode { line: 3, .. })));
        assert!(matches!(read_dxf(b"  0\nSECTION\n  2\n"), Err(DxfError::Truncated)));
        let bad = "0\nSECTION\n2\nENTITIES\n0\nCIRCLE\n10\nabc\n0\nENDSEC\n0\nEOF\n";
        assert!(matches!(read_dxf(bad.as_bytes()), Err(DxfError::BadValue { code: 10, .. })));
        let mut bin = b"AutoCAD Binary DXF".to_vec();
        bin.extend_from_slice(b"\r\n\x1a\0rest");
        assert!(matches!(read_dxf(&bin), Err(DxfError::Binary)));
        let _ = Document::default();
    }
}
