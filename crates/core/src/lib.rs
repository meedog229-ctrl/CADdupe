//! LineWork core: everything except the GUI. GPL-3.0-or-later.
//!
//! Layering (each module only depends on the ones above it):
//! `geom` → `model` → `spatial` → `document` → `snap`/`coords` → `command`/`commands`,
//! with `dxf` and `store` as I/O on top of `model`.

pub mod command;
pub mod commands;
pub mod coords;
pub mod document;
pub mod dxf;
pub mod geom;
pub mod model;
pub mod snap;
pub mod spatial;
pub mod store;

pub use document::Document;
pub use geom::{v2, Aabb, Vec2};
