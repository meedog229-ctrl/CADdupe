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
/// 1: Phase 0–2. 2: entity linetype/ltscale columns, `tables`, `header` meta.
/// 3: entity `space` column (model / layout id); layouts in `tables`.
const SCHEMA_VERSION: i32 = 3;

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
    linetype   TEXT,               -- NULL = ByLayer
    ltscale    REAL NOT NULL DEFAULT 1,
    space      INTEGER NOT NULL DEFAULT 0,  -- 0 = model, else layout id
    geom       TEXT NOT NULL);     -- JSON
-- Named drawing-level objects (linetypes, and later blocks, dimension styles, layouts) as
-- JSON, so new kinds need no schema migration.
CREATE TABLE tables(
    kind TEXT NOT NULL,
    name TEXT NOT NULL COLLATE NOCASE,
    data TEXT NOT NULL,
    PRIMARY KEY(kind, name));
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
            meta.execute(params!["header", json(&Header::of(d))?])?;
            let mut ts = tx.prepare("INSERT INTO tables VALUES (?1, ?2, ?3)")?;
            for lt in d.linetypes.values() {
                ts.execute(params!["linetype", lt.name, json(lt)?])?;
            }
            for b in d.blocks.values() {
                ts.execute(params!["block", b.name, json(b)?])?;
            }
            for st in d.text_styles.values() {
                ts.execute(params!["textstyle", st.name, json(st)?])?;
            }
            for (i, p) in &d.pens {
                ts.execute(params!["pen", i.to_string(), json(p)?])?;
            }
            for (block, path) in &d.xrefs {
                ts.execute(params!["xref", block, json(path)?])?;
            }
            for (name, members) in &d.groups {
                ts.execute(params!["group", name, json(members)?])?;
            }
            for v in d.views.values() {
                ts.execute(params!["view", v.name, json(v)?])?;
            }
            for ds in d.dimstyles.values() {
                ts.execute(params!["dimstyle", ds.name, json(ds)?])?;
            }
            for l in &d.layouts {
                ts.execute(params!["layout", l.name, json(l)?])?;
            }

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
            let mut es = tx.prepare("INSERT INTO entities VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)")?;
            for (h, e) in &d.entities {
                es.execute(params![
                    *h as i64,
                    e.shape.kind_name(),
                    e.layer as i64,
                    e.color.to_dxf(),
                    e.lineweight,
                    e.linetype,
                    e.ltscale,
                    e.space,
                    json(&e.shape)?
                ])?;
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

    let sql = if ver >= 2 {
        "SELECT handle,layer,color,lineweight,geom,linetype,ltscale,space FROM entities ORDER BY handle"
    } else {
        "SELECT handle,layer,color,lineweight,geom,NULL,1.0,0 FROM entities ORDER BY handle"
    };
    let mut st = db.prepare(sql)?;
    let rows = st.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)? as Handle,
            r.get::<_, i64>(1)? as Handle,
            r.get::<_, i16>(2)?,
            r.get(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
            r.get::<_, f64>(6)?,
            if ver >= 3 { r.get::<_, u32>(7)? } else { 0 },
        ))
    })?;
    for row in rows {
        let (h, layer, color, lineweight, geom, linetype, ltscale, space) = row?;
        let shape: Shape =
            serde_json::from_str(&geom).map_err(|e| StoreError::Corrupt(format!("entity {h:X}: {e}")))?;
        if !d.layers.contains_key(&layer) {
            return Err(StoreError::Corrupt(format!("entity {h:X} references a missing layer")));
        }
        d.entities
            .insert(h, Entity { layer, color: Color::from_dxf(color), lineweight, linetype, ltscale, space, shape });
    }
    let max_used = d.layers.keys().chain(d.entities.keys()).max().copied().unwrap_or(0);
    d.next_handle = meta("next_handle")?.max(max_used + 1);
    let cur = meta("current_layer")?;
    d.current_layer = if d.layers.contains_key(&cur) { cur } else { d.layer_zero() };
    let meta_json = |k: &str| db.query_row("SELECT value FROM meta WHERE key=?1", [k], |r| r.get::<_, String>(0)).ok();
    if let Some(h) = meta_json("header").and_then(|v| serde_json::from_str::<Header>(&v).ok()) {
        h.apply(&mut d);
    }
    if ver >= 2 {
        let mut layouts_read = false;
        for (kind, name, data) in read_tables(&db)? {
            if kind == "layout" {
                let l: crate::layout::Layout =
                    serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                if !layouts_read {
                    d.layouts.clear();
                    layouts_read = true;
                }
                d.layouts.push(l);
            }
            if kind == "xref" {
                let path: String = serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                d.xrefs.insert(name.clone(), path);
            }
            if kind == "group" {
                let m: Vec<crate::model::Handle> =
                    serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                d.groups.insert(name.clone(), m);
            }
            if kind == "view" {
                let v: crate::model::NamedView =
                    serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                d.views.insert(v.name.to_ascii_uppercase(), v);
            }
            if kind == "pen" {
                let p: crate::model::Pen =
                    serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                if let Ok(i) = name.parse::<u8>() {
                    d.pens.insert(i, p);
                }
            }
            if kind == "textstyle" {
                let st: crate::font::TextStyle =
                    serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                d.text_styles.insert(st.name.to_ascii_uppercase(), st);
            }
            if kind == "dimstyle" {
                let ds: crate::dim::DimStyle =
                    serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                d.dimstyles.insert(ds.name.to_ascii_uppercase(), ds);
            }
            if kind == "block" {
                let b: crate::block::BlockDef =
                    serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                d.blocks.insert(b.name.to_ascii_uppercase(), b);
            }
            if kind == "linetype" {
                let lt: crate::model::Linetype =
                    serde_json::from_str(&data).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                d.linetypes.insert(lt.name.to_ascii_uppercase(), lt);
            }
        }
    }
    d.layouts.sort_by_key(|l| l.id);
    let settings = meta_json("draft_settings").and_then(|v| serde_json::from_str(&v).ok());
    Ok((d, settings))
}

fn read_tables(db: &Connection) -> Result<Vec<(String, String, String)>, StoreError> {
    let mut st = db.prepare("SELECT kind, name, data FROM tables ORDER BY kind, name")?;
    let rows = st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn json<T: serde::Serialize>(v: &T) -> Result<String, StoreError> {
    serde_json::to_string(v).map_err(|e| StoreError::Corrupt(e.to_string()))
}

/// Drawing-wide variables stored as one JSON object (missing keys keep their defaults).
#[derive(serde::Serialize, serde::Deserialize, Default)]
#[serde(default)]
struct Header {
    ltscale: Option<f64>,
    cecolor: Option<Color>,
    celtype: Option<String>,
    celweight: Option<i16>,
    dimstyle: Option<String>,
    textstyle: Option<String>,
}

impl Header {
    fn of(d: &Drawing) -> Header {
        Header {
            ltscale: Some(d.ltscale),
            cecolor: Some(d.cecolor),
            celtype: d.celtype.clone(),
            celweight: Some(d.celweight),
            dimstyle: Some(d.current_dimstyle.clone()),
            textstyle: Some(d.current_text_style.clone()),
        }
    }
    fn apply(self, d: &mut Drawing) {
        d.ltscale = self.ltscale.unwrap_or(1.0);
        d.cecolor = self.cecolor.unwrap_or(Color::ByLayer);
        d.celtype = self.celtype;
        d.celweight = self.celweight.unwrap_or(crate::model::LW_BYLAYER);
        if let Some(s) = self.dimstyle {
            d.current_dimstyle = s;
        }
        if let Some(s) = self.textstyle {
            d.current_text_style = s;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;
    use crate::geom::v2;

    #[test]
    fn opens_schema_v1_files() {
        let path = std::env::temp_dir().join(format!("lwk-v1-{}.lwk", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = Connection::open(&path).unwrap();
        db.pragma_update(None, "application_id", APP_ID).unwrap();
        db.pragma_update(None, "user_version", 1).unwrap();
        db.execute_batch(
            "CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE layers(handle INTEGER PRIMARY KEY, name TEXT, color INTEGER, linetype TEXT,
                 lineweight INTEGER, is_on INTEGER, frozen INTEGER, locked INTEGER, plot INTEGER);
             CREATE TABLE entities(handle INTEGER PRIMARY KEY, kind TEXT, layer INTEGER, color INTEGER,
                 lineweight INTEGER, geom TEXT);
             INSERT INTO meta VALUES ('next_handle','33'), ('current_layer','16');
             INSERT INTO layers VALUES (16,'0',7,'Continuous',-3,1,0,0,1);
             INSERT INTO entities VALUES (32,'LINE',16,256,-1,'{\"type\":\"Line\",\"a\":{\"x\":0.0,\"y\":0.0},\"b\":{\"x\":1.0,\"y\":2.0}}');",
        )
        .unwrap();
        drop(db);
        let (d, settings) = load(&path).unwrap();
        assert!(settings.is_none());
        let e = &d.entities[&32];
        assert_eq!((e.linetype.clone(), e.ltscale), (None, 1.0));
        assert!(d.linetypes.contains_key("DASHED"), "built-in linetypes present");
        std::fs::remove_file(&path).unwrap();
    }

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
        let (mut back, _) = load(&path).unwrap();
        back.resolve_all();
        assert_eq!(back.blocks, all.blocks);
        assert_eq!(back.dimstyles, all.dimstyles);
        assert_eq!(back.text_styles, all.text_styles);
        assert_eq!((&back.groups, &back.views), (&all.groups, &all.views));
        let mut ls = back.layouts.clone();
        ls.sort_by_key(|l| l.id);
        assert_eq!(ls, all.layouts);
        assert_eq!(back.entities, all.entities);
        assert_eq!(back.layers, all.layers);
        assert_eq!(back.linetypes, all.linetypes);
        assert_eq!(back.ltscale, 2.5);

        std::fs::write(dir.join("junk.lwk"), b"not a database at all, definitely not").unwrap();
        assert!(load(&dir.join("junk.lwk")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
