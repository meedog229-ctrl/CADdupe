//! LineWork core: everything except the GUI. GPL-3.0-or-later.
//!
//! Layering (each module only depends on the ones above it):
//! `geom` → `nurbs` → `curve` → `shape` → `model` → `spatial` → `document` → `snap`/`coords` → `command`/`commands`,
//! with `dxf` and `store` as I/O on top of `model`.

pub mod block;
pub mod block_cmds;
pub mod command;
pub mod commands;
pub mod coords;
pub mod curve;
pub mod dim;
pub mod dim_cmds;
pub mod document;
pub mod draw_cmds;
pub mod dwg;
pub mod dxf;
pub mod edit;
pub mod font;
pub mod geom;
pub mod hatch;
pub mod hatch_cmd;
pub mod layout;
pub mod layout_cmds;
pub mod linetype;
pub mod model;
pub mod modify_cmds;
pub mod mtext;
pub mod nurbs;
pub mod plot;
pub mod quick_cmds;
pub mod raster;
pub mod shape;
pub mod snap;
pub mod spatial;
pub mod store;
pub mod xform;
pub mod xref;

pub use document::Document;
pub use geom::{v2, Aabb, Vec2};

#[cfg(test)]
pub mod testutil;
