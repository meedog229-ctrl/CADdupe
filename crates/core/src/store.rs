//! Native file format: a SQLite database (`.lwk`).
//!
//! Why SQLite: atomic, crash-safe writes; a schema we can migrate (`PRAGMA user_version`);
//! later we can save incrementally (only changed rows) and store thumbnails/xrefs in the same
//! file. Geometry is a JSON column so new entity types don't need schema migrations; the
//! columns that queries/tools care about (layer, color, kind) are real columns.
//!
//! Saving writes a fresh database next to the target and renames it over the old file, so a
//! crash mid-save never corrupts the previous version.

use crate::model::{Color, Drawing, Entity, Handle, Layer, Shape};
use crate::snap::DraftSettings;
use rusqlite::{params, Connection, OpenFlags};
use std::path::Path;

pub const EXTENSION: &str = "lwk";
/// `PRAGMA application_id` — 'LNWK'.
const APP_ID: i32 = 0x4C4E574B;
const SCHEMA_VERSION: i32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sql(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("not a LineWork drawing")]
    NotOurs,
    #[error("drawing was saved by a newer version (schema {0})")]
    TooNew(i32),
    #[error("corrupt drawing: {0}")]
    Corrupt(String),
}

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE layers(
    handle     INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE COLLATE NOCASE,
    color      INTEGER NOT NULL,
    linetype   TEXT NOT NULL,
    lineweight INTEGER NOT NULL,
    is_on      INTEGER NOT NULL,
    frozen     INTEGER NOT NULL,
    locked     INTEGER NOT NULL,
    plot       INTEGER NOT NULL);
CREATE TABLE entities(
    handle     INTEGER PRIMARY KEY,
    kind       TEXT NOT NULL,
    layer      INTEGER NOT NULL REFERENCES layers(handle),
    color      INTEGER NOT NULL,   -- DXF group 62 encoding: 0 ByBlock, 256 ByLayer
    lineweight INTEGER NOT NULL,
    geom       TEXT NOT NULL);     -- JSON
";

/// Save the drawing and its drafting settings.
pub fn save(d: &Drawing, settings: &DraftSettings, path: &Path) -> Result<(), StoreError> {
    let tmp = path.with_extension(format!("{EXTENSION}-saving"));
    let _ = std::fs::remove_file(&tmp);
    {
        let mut db = Connection::open(&tmp)?;
        db.pragma_update(None, "application_id", APP_ID)?;
        db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        db.pragma_update(None, "journal_mode", "OFF")?; // whole file is new; rename gives atomicity
        let tx = db.transaction()?;
        tx.execute_batch(SCHEMA)?;
        {
            let mut meta = tx.prepare("INSERT INTO meta VALUES (?1, ?2)")?;
            meta.execute(params!["next_handle", d.next_handle.to_string()])?;
            meta.execute(params!["current_layer", d.current_layer.to_string()])?;
            let settings = serde_json::to_string(settings).map_err(|x| StoreError::Corrupt(x.to_string()))?;
            meta.execute(params!["draft_settings", settings])?;
            meta.execute(params!["writer", concat!("LineWork ", env!("CARGO_PKG_VERSION"))])?;

            let mut ls = tx.prepare("INSERT INTO layers VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)")?;
            for (h, l) in &d.layers {
                ls.execute(params![
                    *h as i64,
                    l.name,
                    l.color,
                    l.linetype,
                    l.lineweight,
                    l.on,
                    l.frozen,
                    l.locked,
                    l.plot
                ])?;
            }
            let mut es = tx.prepare("INSERT INTO entities VALUES (?1,?2,?3,?4,?5,?6)")?;
            for (h, e) in &d.entities {
                let kind = e.shape.kind_name();
                let geom = serde_json::to_string(&e.shape).map_err(|x| StoreError::Corrupt(x.to_string()))?;
                es.execute(params![*h as i64, kind, e.layer as i64, e.color.to_dxf(), e.lineweight, geom])?;
            }
        }
        tx.commit()?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Load a drawing; settings are `None` for files written before they were stored.
pub fn load(path: &Path) -> Result<(Drawing, Option<DraftSettings>), StoreError> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let app: i32 = db.pragma_query_value(None, "application_id", |r| r.get(0)).map_err(|_| StoreError::NotOurs)?;
    if app != APP_ID {
        return Err(StoreError::NotOurs);
    }
    let ver: i32 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if ver > SCHEMA_VERSION {
        return Err(StoreError::TooNew(ver));
    }
    let meta = |k: &str| -> Result<u64, StoreError> {
        let v: String = db.query_row("SELECT value FROM meta WHERE key=?1", [k], |r| r.get(0))?;
        v.parse().map_err(|_| StoreError::Corrupt(format!("meta {k}")))
    };

    let mut d = Drawing::new();
    d.layers.clear();
    let mut st = db.prepare("SELECT handle,name,color,linetype,lineweight,is_on,frozen,locked,plot FROM layers")?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)? as Handle,
            Layer {
                name: r.get(1)?,
                color: r.get(2)?,
                linetype: r.get(3)?,
                lineweight: r.get(4)?,
                on: r.get(5)?,
                frozen: r.get(6)?,
                locked: r.get(7)?,
                plot: r.get(8)?,
            },
        ))
    })?;
    for row in rows {
        let (h, l) = row?;
        d.layers.insert(h, l);
    }
    if d.layer_by_name("0").is_none() {
        return Err(StoreError::Corrupt("layer 0 missing".into()));
    }

    let mut st = db.prepare("SELECT handle,layer,color,lineweight,geom FROM entities ORDER BY handle")?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)? as Handle,
            r.get::<_, i64>(1)? as Handle,
            r.get::<_, i16>(2)?,
            r.get(3)?,
            r.get::<_, String>(4)?,
        ))
    })?;
    for row in rows {
        let (h, layer, color, lineweight, geom) = row?;
        let shape: Shape =
            serde_json::from_str(&geom).map_err(|e| StoreError::Corrupt(format!("entity {h:X}: {e}")))?;
        if !d.layers.contains_key(&layer) {
            return Err(StoreError::Corrupt(format!("entity {h:X} references a missing layer")));
        }
        d.entities.insert(h, Entity { layer, color: Color::from_dxf(color), lineweight, shape });
    }
    let max_used = d.layers.keys().chain(d.entities.keys()).max().copied().unwrap_or(0);
    d.next_handle = meta("next_handle")?.max(max_used + 1);
    let cur = meta("current_layer")?;
    d.current_layer = if d.layers.contains_key(&cur) { cur } else { d.layer_zero() };
    let settings = db
        .query_row("SELECT value FROM meta WHERE key='draft_settings'", [], |r| r.get::<_, String>(0))
        .ok()
        .and_then(|v| serde_json::from_str(&v).ok());
    Ok((d, settings))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::geom::v2;

    #[test]
    fn save_load_round_trip() {
        let dir = std::env::temp_dir().join(format!("lwk-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.lwk");

        let mut doc = Document::default();
        let mut l = Layer::new("Doors");
        l.color = 42;
        l.frozen = true;
        l.lineweight = 35;
        let lh = doc.add_layer(l);
        doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(0.1 + 0.2, 1e-12) });
        let mut e = doc.drawing().entities.values().next().unwrap().clone();
        e.layer = lh;
        e.color = Color::Aci(200);
        e.shape = Shape::Circle { center: v2(-3., 4.), radius: 0.5 };
        doc.add_entity(e);

        save(doc.drawing(), &doc.settings, &path).unwrap();
        save(doc.drawing(), &doc.settings, &path).unwrap(); // overwrite works
        let (back, settings) = load(&path).unwrap();
        assert_eq!(settings, Some(doc.settings));
        assert_eq!(back.entities, doc.drawing().entities);
        assert_eq!(back.layers, doc.drawing().layers);
        assert_eq!(back.next_handle, doc.drawing().next_handle);

        // Every shape type survives the native format bit-for-bit.
        let all = crate::testutil::sample_drawing();
        save(&all, &DraftSettings::default(), &path).unwrap();
        let (back, _) = load(&path).unwrap();
        assert_eq!(back.entities, all.entities);
        assert_eq!(back.layers, all.layers);

        std::fs::write(dir.join("junk.lwk"), b"not a database at all, definitely not").unwrap();
        assert!(load(&dir.join("junk.lwk")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
