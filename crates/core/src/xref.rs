//! External references: another drawing shown as a block that is reloaded from its file.
//!
//! The referenced drawing's model-space objects become the block `NAME`. Its layers come
//! in as `NAME|layer` (with their colors and settings) and its blocks as `NAME|block`, as CAD
//! programs do, so nothing clashes with the host drawing. The host stores the path
//! (`Drawing::xrefs`) and a copy of the contents. Opening the host, or XRELOAD, reads the
//! file again; if it is missing, the stored copy stays.

use crate::block::BlockDef;
use crate::document::Document;
use crate::model::{Drawing, Entity, Handle, Layer, Shape};
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error)]
pub enum XrefError {
    #[error("cannot read {0}: {1}")]
    Read(String, String),
    #[error("{0} has nothing in model space")]
    Empty(String),
}

/// Read a drawing file (.lwk native, .dxf).
pub fn read_drawing(path: &Path) -> Result<Drawing, XrefError> {
    let shown = path.display().to_string();
    let is_dxf = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dxf"));
    if is_dxf {
        let bytes = std::fs::read(path).map_err(|e| XrefError::Read(shown.clone(), e.to_string()))?;
        crate::dxf::read_dxf(&bytes).map(|(d, _)| d).map_err(|e| XrefError::Read(shown, e.to_string()))
    } else {
        crate::store::load(path).map(|(d, _)| d).map_err(|e| XrefError::Read(shown, e.to_string()))
    }
}

/// The block name for an xref file: its file stem (letters, digits, `-_` kept).
pub fn name_for(path: &Path) -> String {
    let stem = path.file_stem().map_or_else(|| "XREF".into(), |s| s.to_string_lossy().into_owned());
    stem.chars().map(|c| if c.is_alphanumeric() || "-_".contains(c) { c } else { '_' }).collect()
}

/// Bring `src`'s model space into `doc` as the block `name` (plus `name|…` layers and
/// blocks). Returns the block definition (already defined in `doc`).
pub fn import(doc: &mut Document, name: &str, src: &Drawing) -> Result<BlockDef, XrefError> {
    let model: Vec<&Entity> = src.entities.values().filter(|e| e.space == 0).collect();
    if model.is_empty() {
        return Err(XrefError::Empty(name.to_string()));
    }
    // Layers: `name|layer`, created (or updated) in the host.
    let mut layer_map: std::collections::HashMap<Handle, Handle> = Default::default();
    for (h, l) in &src.layers {
        let host_name = format!("{name}|{}", l.name);
        let lh = match doc.drawing().layer_by_name(&host_name) {
            Some(existing) => {
                doc.set_layer(existing, Layer { name: host_name, ..l.clone() });
                existing
            }
            None => doc.add_layer(Layer { name: host_name, ..l.clone() }),
        };
        layer_map.insert(*h, lh);
    }
    let zero = doc.drawing().layer_zero();
    let prefix_block = |b: &str| format!("{name}|{b}");
    let adopt = |e: &Entity| -> Entity {
        let mut e = e.clone();
        e.layer = layer_map.get(&e.layer).copied().unwrap_or(zero);
        e.space = 0;
        rename_inserts(&mut e.shape, &prefix_block);
        e
    };
    // Nested blocks first, so the references inside resolve.
    for b in src.blocks.values() {
        let def =
            BlockDef { name: prefix_block(&b.name), base: b.base, entities: b.entities.iter().map(&adopt).collect() };
        doc.define_block(def);
    }
    let def = BlockDef {
        name: name.to_string(),
        base: crate::geom::Vec2::ZERO,
        entities: model.into_iter().map(adopt).collect(),
    };
    doc.define_block(def.clone());
    Ok(def)
}

fn rename_inserts(s: &mut Shape, rename: &dyn Fn(&str) -> String) {
    if let Shape::Insert { block, cache, .. } = s {
        *block = rename(block);
        cache.clear();
    }
}

/// Where an xref path points, relative paths being taken from the host drawing's folder.
pub fn resolve_path(stored: &str, host: Option<&Path>) -> PathBuf {
    let p = PathBuf::from(stored);
    if p.is_absolute() {
        return p;
    }
    host.and_then(|h| h.parent()).map_or(p.clone(), |dir| dir.join(&p))
}

/// Re-read every xref of the document from its file. Returns messages for the log.
pub fn reload_all(doc: &mut Document) -> Vec<String> {
    let host = doc.path.clone();
    let xrefs: Vec<(String, String)> = doc.drawing().xrefs.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    let mut log = vec![];
    for (block_key, stored) in xrefs {
        let name = doc.drawing().blocks.get(&block_key).map_or(block_key.clone(), |b| b.name.clone());
        let path = resolve_path(&stored, host.as_deref());
        match read_drawing(&path).and_then(|src| import(doc, &name, &src)) {
            Ok(_) => log.push(format!("Xref {name} reloaded from {}", path.display())),
            Err(e) => log.push(format!("Xref {name}: {e} (keeping the last loaded copy)")),
        }
    }
    log
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::v2;

    #[test]
    fn attach_and_reload() {
        let dir = std::env::temp_dir().join(format!("lwk-xref-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("site plan.lwk");
        // The referenced drawing: a line on layer "Walls" and a block reference.
        let mut other = Document::default();
        let walls = other.add_layer(Layer::new("Walls"));
        other.set_current_layer(walls);
        other.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        other.define_block(BlockDef {
            name: "Dot".into(),
            base: v2(0., 0.),
            entities: vec![Entity::new(
                other.drawing().layer_zero(),
                Shape::Circle { center: v2(0., 0.), radius: 1.0 },
            )],
        });
        other.add_shape(Shape::Insert {
            block: "Dot".into(),
            pos: v2(5., 5.),
            scale: v2(1., 1.),
            rotation: 0.0,
            attribs: vec![],
            cache: vec![],
        });
        crate::store::save(other.drawing(), &other.settings, &file).unwrap();

        let mut host = Document::default();
        let mut p = crate::command::Processor::default();
        for t in ["xattach", &file.display().to_string(), "100,0", "", ""] {
            p.submit_text(t, &mut host, None);
        }
        let d = host.drawing();
        assert!(
            d.layer_by_name("site_plan|Walls").is_some(),
            "{:?}",
            d.layers.values().map(|l| &l.name).collect::<Vec<_>>()
        );
        assert!(d.blocks.contains_key("SITE_PLAN|DOT"));
        let ins = d.entities.values().find(|e| matches!(e.shape, Shape::Insert { .. })).unwrap();
        let b = ins.shape.bbox();
        assert!((b.min.x - 100.0).abs() < 1e-9 && (b.max.x - 110.0).abs() < 1e-9, "{b:?}");
        assert_eq!(d.xrefs.len(), 1);

        // Edit the referenced file: the line gets longer; reload picks it up.
        let line = *other.drawing().entities.keys().next().unwrap();
        let mut e = other.drawing().entities[&line].clone();
        e.shape = Shape::Line { a: v2(0., 0.), b: v2(30., 0.) };
        other.replace_entity(line, e);
        crate::store::save(other.drawing(), &other.settings, &file).unwrap();
        let msgs = reload_all(&mut host);
        assert!(msgs[0].contains("reloaded"), "{msgs:?}");
        let ins = host.drawing().entities.values().find(|e| matches!(e.shape, Shape::Insert { .. })).unwrap();
        assert!((ins.shape.bbox().max.x - 130.0).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
