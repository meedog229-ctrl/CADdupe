//! ASCII DXF import/export, written from the publicly documented DXF reference.
//!
//! A DXF file is a flat stream of (group code, value) line pairs. Code 0 starts a new
//! object, so we first split the stream into *records* (a code-0 type plus its pairs),
//! then walk the records with a tiny state machine that tracks SECTION and TABLE.
//!
//! Reader: accepts ASCII DXF from R12 through current releases. Imports layers (name,
//! color, on/off, freeze, lock, linetype name, lineweight, plot) and model-space LINE and
//! CIRCLE. Everything else is counted in [`DxfReport::skipped`] so the UI can say so.
//!
//! Writer: emits R12 (AC1009) — the simplest structure every DXF consumer accepts. R12 has
//! no lineweights; they are kept in the native format. An R2000+ writer (handles,
//! BLOCK_RECORD, OBJECTS) comes with blocks in a later phase.

use crate::geom::{v2, Vec2};
use crate::model::{Color, Drawing, Entity, Layer, Shape, LW_BYLAYER, LW_DEFAULT};
use std::collections::{BTreeMap, BTreeSet};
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

impl<'a> Record<'a> {
    fn str(&self, code: i32) -> Option<&'a str> {
        self.pairs.iter().find(|p| p.code == code).map(|p| p.value)
    }
    fn f64(&self, code: i32) -> Result<Option<f64>, DxfError> {
        self.pairs
            .iter()
            .find(|p| p.code == code)
            .map(|p| {
                p.value.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| DxfError::BadValue {
                    line: p.line,
                    code,
                    value: p.value.into(),
                })
            })
            .transpose()
    }
    fn int(&self, code: i32) -> Result<Option<i64>, DxfError> {
        // Some writers emit integers as "1.0"; accept that.
        Ok(self.f64(code)?.map(|v| v as i64))
    }
    fn point(&self, xcode: i32) -> Result<Vec2, DxfError> {
        Ok(v2(self.f64(xcode)?.unwrap_or(0.0), self.f64(xcode + 10)?.unwrap_or(0.0)))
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

/// Parse DXF bytes (lossy UTF-8: pre-2007 files may use a legacy code page).
pub fn read_dxf(bytes: &[u8]) -> Result<(Drawing, DxfReport), DxfError> {
    // Binary DXF starts with a 22-byte sentinel ending in "\r\n\x1a\0".
    if bytes.len() >= 22 && &bytes[18..22] == b"\r\n\x1a\0" {
        return Err(DxfError::Binary);
    }
    let text = String::from_utf8_lossy(bytes);
    let records = tokenize(&text)?;

    let mut d = Drawing::new();
    let mut rep = DxfReport::default();
    let mut section = "";
    let mut current_layer_name: Option<String> = None;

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
            "TABLES" if r.kind == "LAYER" => read_layer(r, &mut d)?,
            "ENTITIES" => {
                if let Some(e) = read_entity(r, &mut d, &mut rep)? {
                    let h = d.alloc_handle();
                    d.entities.insert(h, e);
                    rep.entities_read += 1;
                }
            }
            "BLOCKS" if r.kind == "BLOCK" => {
                let name = r.str(2).unwrap_or("");
                if !name.starts_with('*') {
                    *rep.skipped.entry("block definition".into()).or_default() += 1;
                }
            }
            _ => {}
        }
    }
    if let Some(h) = current_layer_name.and_then(|n| d.layer_by_name(&n)) {
        d.set_current_if_unfrozen(h);
    }
    Ok((d, rep))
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

fn read_entity(r: &Record, d: &mut Drawing, rep: &mut DxfReport) -> Result<Option<Entity>, DxfError> {
    if r.int(67)? == Some(1) {
        *rep.skipped.entry("paper-space object".into()).or_default() += 1;
        return Ok(None);
    }
    // Extrusion (OCS normal). We are strictly 2D: accept +Z, mirror -Z, skip tilted.
    let nz = r.f64(230)?.unwrap_or(1.0);
    let nxy = v2(r.f64(210)?.unwrap_or(0.0), r.f64(220)?.unwrap_or(0.0));
    let tilted = nxy.len() > 1e-9 || nz.abs() < 1e-9;

    let shape = match r.kind {
        "LINE" => Shape::Line { a: r.point(10)?, b: r.point(11)? },
        "CIRCLE" => {
            if tilted {
                rep.warnings.push("Skipped a CIRCLE that is not parallel to the XY plane".into());
                return Ok(None);
            }
            let mut center = r.point(10)?;
            if nz < 0.0 {
                // Arbitrary-axis algorithm with N = (0,0,-1) gives OCS X = -WCS X.
                center.x = -center.x;
            }
            Shape::Circle { center, radius: r.f64(40)?.unwrap_or(0.0) }
        }
        other => {
            *rep.skipped.entry(other.to_string()).or_default() += 1;
            return Ok(None);
        }
    };
    if !shape.is_valid() {
        rep.warnings.push(format!("Skipped a degenerate {}", r.kind));
        return Ok(None);
    }
    let layer_name = r.str(8).filter(|n| !n.is_empty()).unwrap_or("0");
    let layer = match d.layer_by_name(layer_name) {
        Some(h) => h,
        None => {
            // DXF allows entities on layers missing from the table; create them.
            let h = d.alloc_handle();
            d.layers.insert(h, Layer::new(layer_name));
            h
        }
    };
    let color = r.int(62)?.map_or(Color::ByLayer, |c| Color::from_dxf(c as i16));
    let lineweight = r.int(370)?.map_or(LW_BYLAYER, |v| v as i16);
    Ok(Some(Entity { layer, color, lineweight, shape }))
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

struct W(String);

impl W {
    fn pair(&mut self, code: i32, value: impl std::fmt::Display) {
        let _ = write!(self.0, "{code:>3}\n{value}\n");
    }
    fn real(&mut self, code: i32, v: f64) {
        self.pair(code, real(v));
    }
    fn point(&mut self, code: i32, p: Vec2) {
        self.real(code, p.x);
        self.real(code + 10, p.y);
        self.real(code + 20, 0.0);
    }
}

pub fn write_dxf(d: &Drawing) -> String {
    let mut w = W(String::new());
    let layer_name = |h| d.layers.get(&h).map_or("0", |l: &Layer| l.name.as_str());

    w.pair(0, "SECTION");
    w.pair(2, "HEADER");
    w.pair(9, "$ACADVER");
    w.pair(1, "AC1009");
    w.pair(9, "$CLAYER");
    w.pair(8, layer_name(d.current_layer));
    if let Some(ext) = d.extents() {
        w.pair(9, "$EXTMIN");
        w.point(10, ext.min);
        w.pair(9, "$EXTMAX");
        w.point(10, ext.max);
    }
    w.pair(0, "ENDSEC");

    w.pair(0, "SECTION");
    w.pair(2, "TABLES");
    // Every linetype a layer references must exist in the LTYPE table. Patterns aren't
    // modelled yet, so non-continuous types are written as named placeholders.
    let mut ltypes: BTreeSet<String> = BTreeSet::from(["CONTINUOUS".to_string()]);
    ltypes.extend(d.layers.values().map(|l| l.linetype.to_ascii_uppercase()));
    w.pair(0, "TABLE");
    w.pair(2, "LTYPE");
    w.pair(70, ltypes.len());
    for lt in &ltypes {
        w.pair(0, "LTYPE");
        w.pair(2, lt);
        w.pair(70, 0);
        w.pair(3, if lt == "CONTINUOUS" { "Solid line" } else { "" });
        w.pair(72, 65);
        w.pair(73, 0);
        w.real(40, 0.0);
    }
    w.pair(0, "ENDTAB");
    w.pair(0, "TABLE");
    w.pair(2, "LAYER");
    w.pair(70, d.layers.len());
    for l in d.layers.values() {
        w.pair(0, "LAYER");
        w.pair(2, &l.name);
        w.pair(70, (l.frozen as i32) | ((l.locked as i32) << 2));
        w.pair(62, if l.on { l.color as i32 } else { -(l.color as i32) });
        w.pair(6, l.linetype.to_ascii_uppercase());
    }
    w.pair(0, "ENDTAB");
    w.pair(0, "ENDSEC");

    w.pair(0, "SECTION");
    w.pair(2, "ENTITIES");
    for e in d.entities.values() {
        let kind = match e.shape {
            Shape::Line { .. } => "LINE",
            Shape::Circle { .. } => "CIRCLE",
        };
        w.pair(0, kind);
        w.pair(8, layer_name(e.layer));
        if e.color != Color::ByLayer {
            w.pair(62, e.color.to_dxf());
        }
        match e.shape {
            Shape::Line { a, b } => {
                w.point(10, a);
                w.point(11, b);
            }
            Shape::Circle { center, radius } => {
                w.point(10, center);
                w.real(40, radius);
            }
        }
    }
    w.pair(0, "ENDSEC");
    w.pair(0, "EOF");
    w.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    fn sample() -> Drawing {
        let mut doc = Document::default();
        let mut walls = Layer::new("Walls");
        walls.color = 1;
        walls.locked = true;
        let w = doc.add_layer(walls);
        let mut hidden = Layer::new("Hidden stuff");
        hidden.on = false;
        hidden.linetype = "Dashed".into();
        doc.add_layer(hidden);
        doc.add_shape(Shape::Line { a: v2(0.1, 0.2), b: v2(1e6 + 0.123456789, -3.0) });
        doc.set_current_layer(w);
        doc.add_shape(Shape::Circle { center: v2(5., 5.), radius: 2.5 });
        let mut e = doc.drawing().entities.values().next().unwrap().clone();
        e.color = Color::Aci(3);
        e.shape = Shape::Line { a: v2(-1., -1.), b: v2(1. / 3., 2. / 3.) };
        doc.add_entity(e);
        doc.drawing().clone()
    }

    #[test]
    fn round_trip_is_exact() {
        let d = sample();
        let text = write_dxf(&d);
        let (back, rep) = read_dxf(text.as_bytes()).unwrap();
        assert_eq!(rep.entities_read, 3);
        assert!(rep.skipped.is_empty());
        assert_eq!(rep.version.as_deref(), Some("AC1009"));
        let shapes = |d: &Drawing| d.entities.values().map(|e| (e.shape.clone(), e.color)).collect::<Vec<_>>();
        assert_eq!(shapes(&d), shapes(&back), "coordinates must survive bit-for-bit");
        let walls = &back.layers[&back.layer_by_name("walls").unwrap()];
        assert!(walls.locked && walls.color == 1);
        let hidden = &back.layers[&back.layer_by_name("Hidden stuff").unwrap()];
        assert!(!hidden.on);
        assert_eq!(back.layers[&back.current_layer].name, "Walls");
        let circle = back.entities.values().find(|e| matches!(e.shape, Shape::Circle { .. })).unwrap();
        assert_eq!(back.layers[&circle.layer].name, "Walls");
    }

    #[test]
    fn reads_foreign_dxf_features() {
        // CRLF, extra whitespace, R2000-style handles/subclass markers, unknown entities,
        // a missing layer, an OCS-mirrored circle and a paper-space object.
        let text = "  0\r\nSECTION\r\n  2\r\nENTITIES\r\n  0\r\nLINE\r\n  5\r\n2A\r\n100\r\nAcDbEntity\r\n  8\r\nNEWLAYER\r\n100\r\nAcDbLine\r\n 10\r\n1\r\n 20\r\n2\r\n 30\r\n0\r\n 11\r\n3\r\n 21\r\n4\r\n 31\r\n0\r\n  0\r\nARC\r\n 10\r\n0\r\n 20\r\n0\r\n 40\r\n1\r\n  0\r\nCIRCLE\r\n  8\r\n0\r\n 10\r\n5\r\n 20\r\n6\r\n 40\r\n2\r\n230\r\n-1\r\n  0\r\nLINE\r\n 67\r\n1\r\n 10\r\n0\r\n 20\r\n0\r\n 11\r\n1\r\n 21\r\n1\r\n  0\r\nENDSEC\r\n  0\r\nEOF\r\n";
        let (d, rep) = read_dxf(text.as_bytes()).unwrap();
        assert_eq!(rep.entities_read, 2);
        assert_eq!(rep.skipped.get("ARC"), Some(&1));
        assert_eq!(rep.skipped.get("paper-space object"), Some(&1));
        assert!(d.layer_by_name("NEWLAYER").is_some());
        let c = d.entities.values().find_map(|e| e.shape.center()).unwrap();
        assert_eq!(c, v2(-5., 6.));
        assert!(rep.summary().contains("ARC ×1"));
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
    }
}
