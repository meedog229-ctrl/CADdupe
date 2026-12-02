//! A live document: drawing + spatial index + selection + transactional undo/redo.
//!
//! Every mutation goes through [`Document::record`], which applies a before/after snapshot
//! to the drawing and keeps the R-tree in sync. A command runs inside one transaction;
//! committing coalesces changes per handle so "add then erase" inside LINE's Undo nets out.

use crate::geom::{Aabb, Vec2};
use crate::model::{Color, Drawing, Entity, Handle, Layer, Object, Shape};
use crate::snap::DraftSettings;
use crate::spatial::SpatialIndex;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Change {
    pub handle: Handle,
    pub before: Option<Object>,
    pub after: Option<Object>,
    /// Bounding boxes of entity states, kept so undo/redo need not recompute them.
    pub before_box: Option<Aabb>,
    pub after_box: Option<Aabb>,
}

#[derive(Debug, Clone)]
pub struct Transaction {
    pub label: String,
    pub changes: Vec<Change>,
}

pub struct Document {
    drawing: Drawing,
    index: SpatialIndex,
    pub selection: BTreeSet<Handle>,
    /// LASTPOINT: base for `@` relative input.
    pub last_point: Option<Vec2>,
    /// CIRCLERAD: default radius offered by CIRCLE (0 = none yet).
    pub circle_radius: f64,
    /// The space being edited: 0 = model, otherwise a layout id (not saved; not undoable).
    pub active_space: u32,
    /// What the last editing command operated on (`P` at a Select objects prompt).
    pub previous_selection: Vec<Handle>,
    /// The crossing window that made the current selection (STRETCH uses it).
    pub last_crossing: Option<Aabb>,
    /// PLINEWID: width of new polylines.
    pub pline_width: f64,
    /// What the screen shows (set by the app each frame), for VIEW Save.
    pub view_area: Option<Aabb>,
    /// The viewport model space is being edited through (MSPACE), if any.
    pub active_viewport: Option<Handle>,
    /// HPNAME / HPSCALE / HPANG: hatch pattern defaults.
    pub hatch_pattern: String,
    pub hatch_scale: f64,
    pub hatch_angle: f64,
    /// INSNAME: the last block inserted.
    pub last_block: Option<String>,
    /// OFFSETDIST, FILLETRAD, CHAMFERA/B.
    pub offset_dist: f64,
    pub fillet_radius: f64,
    pub chamfer: (f64, f64),
    /// TEXTSIZE / last text rotation used by TEXT.
    pub text_height: f64,
    pub text_rotation: f64,
    /// Drafting aids (snap modes, ortho, polar, grid); saved with the drawing.
    pub settings: DraftSettings,
    /// File this document was opened from / saved to.
    pub path: Option<PathBuf>,
    open_tx: Option<Transaction>,
    undo: Vec<Transaction>,
    redo: Vec<Transaction>,
    /// Per-object edit stamps (from `edit_counter`) so views can cache derived data.
    versions: HashMap<Handle, u64>,
    edit_counter: u64,
    /// Bumped on every committed change, undo or redo; compare with `saved_revision`.
    revision: u64,
    saved_revision: u64,
}

impl Default for Document {
    fn default() -> Self {
        Document::new(Drawing::new())
    }
}

impl Document {
    pub fn new(mut drawing: Drawing) -> Document {
        drawing.resolve_all();
        let mut index = SpatialIndex::default();
        index.rebuild(&drawing);
        Document {
            drawing,
            index,
            selection: BTreeSet::new(),
            last_point: None,
            circle_radius: 0.0,
            active_space: 0,
            previous_selection: vec![],
            last_crossing: None,
            pline_width: 0.0,
            active_viewport: None,
            view_area: None,
            last_block: None,
            hatch_pattern: "LINES".into(),
            hatch_scale: 1.0,
            hatch_angle: 0.0,
            offset_dist: 1.0,
            fillet_radius: 0.0,
            chamfer: (0.0, 0.0),
            text_height: 2.5,
            text_rotation: 0.0,
            settings: DraftSettings::default(),
            path: None,
            open_tx: None,
            versions: HashMap::new(),
            edit_counter: 0,
            undo: vec![],
            redo: vec![],
            revision: 0,
            saved_revision: 0,
        }
    }

    pub fn drawing(&self) -> &Drawing {
        &self.drawing
    }
    #[cfg(test)]
    pub(crate) fn drawing_mut_for_tests(&mut self) -> &mut Drawing {
        &mut self.drawing
    }

    pub fn index(&self) -> &SpatialIndex {
        &self.index
    }
    /// Bumped by every committed change, undo or redo.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn is_dirty(&self) -> bool {
        self.revision != self.saved_revision
    }
    /// Flag the drawing as having unsaved changes (e.g. after recovering an autosave).
    pub fn mark_modified(&mut self) {
        self.revision += 1;
    }
    pub fn mark_saved(&mut self) {
        self.saved_revision = self.revision;
    }

    // ------------------------------------------------------------ transactions

    pub fn begin(&mut self, label: &str) {
        if self.open_tx.is_none() {
            self.open_tx = Some(Transaction { label: label.into(), changes: vec![] });
        }
    }

    pub fn in_transaction(&self) -> bool {
        self.open_tx.is_some()
    }

    pub fn commit(&mut self) {
        self.update_associative_hatches();
        let Some(tx) = self.open_tx.take() else { return };
        let tx = coalesce(tx);
        if !tx.changes.is_empty() {
            self.undo.push(tx);
            self.redo.clear();
            self.revision += 1;
        }
    }

    /// Associative hatches, before a transaction is committed (so their updates are part of
    /// the same undo step):
    /// - a hatch whose boundary objects changed is rebuilt from them (`hatch::rebuild_loops`);
    ///   if that fails, or all of them were erased, it keeps its shape and stops following;
    /// - a hatch changed on its own (moved, stretched, copied, just created) stays associative
    ///   only while it still matches its boundary.
    fn update_associative_hatches(&mut self) {
        let Some(tx) = &self.open_tx else { return };
        let is_hatch =
            |o: &Option<Object>| matches!(o, Some(Object::Entity(Entity { shape: Shape::Hatch { .. }, .. })));
        let mut boundary_changed: HashMap<Handle, Option<Aabb>> = HashMap::new(); // handle → box before
        let mut hatch_changed = BTreeSet::new();
        for c in &tx.changes {
            if is_hatch(&c.after) || is_hatch(&c.before) {
                hatch_changed.insert(c.handle);
            } else {
                boundary_changed.entry(c.handle).or_insert(c.before_box);
            }
        }
        if boundary_changed.is_empty() && hatch_changed.is_empty() {
            return;
        }
        let todo: Vec<(Handle, Entity)> = self
            .drawing
            .entities
            .iter()
            .filter(|(h, e)| match &e.shape {
                Shape::Hatch { assoc, .. } if !assoc.is_empty() => {
                    hatch_changed.contains(h) || assoc.iter().any(|a| boundary_changed.contains_key(a))
                }
                _ => false,
            })
            .map(|(h, e)| (*h, e.clone()))
            .collect();
        for (h, mut e) in todo {
            let Shape::Hatch { loops, assoc, .. } = &mut e.shape else { continue };
            let live: Vec<Handle> = assoc.iter().copied().filter(|a| self.drawing.entities.contains_key(a)).collect();
            let shapes: Vec<Shape> = live.iter().map(|a| self.drawing.entities[a].shape.clone()).collect();
            let moved = assoc.iter().any(|a| boundary_changed.contains_key(a));
            // How far the boundary moved, for re-seeding detection after a plain move.
            let before = assoc.iter().filter_map(|a| boundary_changed.get(a).copied().flatten()).reduce(Aabb::union);
            let after = live.iter().filter_map(|a| self.index.box_of(*a)).reduce(Aabb::union);
            let shift = match (before, after) {
                (Some(b), Some(a)) => a.center() - b.center(),
                _ => Vec2::ZERO,
            };
            let rebuilt = crate::hatch::rebuild_loops(&shapes, loops, shift);
            match rebuilt {
                Some(l) if moved => {
                    if crate::hatch::same_region(&l, loops, 1e-9) && live.len() == assoc.len() {
                        continue; // unchanged (e.g. hatch and boundary moved together)
                    }
                    *loops = l;
                    *assoc = live;
                }
                Some(l) if crate::hatch::same_region(&l, loops, 1e-6) => continue,
                _ => assoc.clear(),
            }
            self.record(h, Some(Object::Entity(e)));
        }
    }

    /// Discard everything the open transaction did (Esc during a command).
    pub fn rollback(&mut self) {
        if let Some(tx) = self.open_tx.take() {
            let n = tx.changes.len();
            self.apply_all(tx.changes.into_iter().rev().map(|c| (c.handle, c.before, c.before_box)), n);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Undo the last committed transaction; returns its label.
    pub fn undo(&mut self) -> Option<String> {
        debug_assert!(self.open_tx.is_none(), "undo while a command is running");
        let tx = self.undo.pop()?;
        self.apply_all(tx.changes.iter().rev().map(|c| (c.handle, c.before.clone(), c.before_box)), tx.changes.len());
        let label = tx.label.clone();
        self.redo.push(tx);
        self.revision += 1;
        Some(label)
    }

    pub fn redo(&mut self) -> Option<String> {
        let tx = self.redo.pop()?;
        self.apply_all(tx.changes.iter().map(|c| (c.handle, c.after.clone(), c.after_box)), tx.changes.len());
        let label = tx.label.clone();
        self.undo.push(tx);
        self.revision += 1;
        Some(label)
    }

    /// Changes whenever the object is edited (0 = untouched since the document was opened).
    pub fn version_of(&self, h: Handle) -> u64 {
        self.versions.get(&h).copied().unwrap_or(0)
    }

    /// Apply many changes; big batches update the spatial index with one bulk load.
    fn apply_all(&mut self, changes: impl Iterator<Item = (Handle, Option<Object>, Option<Aabb>)>, n: usize) {
        if n < BULK_INDEX_THRESHOLD {
            changes.for_each(|(h, o, b)| self.apply(h, o, b));
            return;
        }
        for (h, obj, b) in changes {
            self.edit_counter += 1;
            self.versions.insert(h, self.edit_counter);
            self.index.set_box_deferred(h, b);
            if obj.is_none() {
                self.selection.remove(&h);
            }
            self.drawing.put(h, obj);
        }
        self.index.rebuild_tree();
    }

    /// `b` is the entity's bounding box (None for non-entities and deletions).
    fn apply(&mut self, h: Handle, obj: Option<Object>, b: Option<Aabb>) {
        self.edit_counter += 1;
        self.versions.insert(h, self.edit_counter);
        match b {
            Some(b) => self.index.insert(h, b),
            None => self.index.remove(h),
        }
        if obj.is_none() {
            self.selection.remove(&h);
        }
        self.drawing.put(h, obj);
    }

    /// The single choke point for edits. Outside a transaction it becomes its own undo step.
    fn record(&mut self, handle: Handle, after: Option<Object>) {
        // Block references carry their expanded geometry; rebuild it from the current blocks.
        let after = match after {
            Some(Object::Entity(mut e)) => {
                self.drawing.resolve(&mut e.shape);
                Some(Object::Entity(e))
            }
            o => o,
        };
        let before = self.drawing.object(handle);
        let before_box = self.index.box_of(handle);
        let after_box = match &after {
            Some(Object::Entity(e)) => Some(e.shape.bbox()),
            _ => None,
        };
        self.apply(handle, after.clone(), after_box);
        let auto = self.open_tx.is_none();
        if auto {
            self.begin("edit");
        }
        self.open_tx.as_mut().unwrap().changes.push(Change { handle, before, after, before_box, after_box });
        if auto {
            self.commit();
        }
    }

    // ------------------------------------------------------------ edit API

    /// Add an entity on the current layer with ByLayer color/lineweight.
    pub fn add_shape(&mut self, shape: Shape) -> Handle {
        let d = &self.drawing;
        let e = Entity {
            color: d.cecolor,
            lineweight: d.celweight,
            linetype: d.celtype.clone(),
            space: self.active_space,
            ..Entity::new(d.current_layer, shape)
        };
        self.add_entity(e)
    }

    pub fn add_entity(&mut self, e: Entity) -> Handle {
        let h = self.drawing.alloc_handle();
        self.record(h, Some(Object::Entity(e)));
        h
    }

    pub fn replace_entity(&mut self, h: Handle, e: Entity) {
        if self.drawing.entities.contains_key(&h) {
            self.record(h, Some(Object::Entity(e)));
        }
    }

    /// Set or remove an entity under a specific handle (used to undo steps inside a command).
    pub fn set_entity(&mut self, h: Handle, e: Option<Entity>) {
        if self.drawing.object(h).map(|o| matches!(o, Object::Entity(_))) != Some(false) {
            self.record(h, e.map(Object::Entity));
        }
    }

    /// Take the current selection for a command (and remember it as the previous selection).
    pub fn take_selection(&mut self) -> Vec<Handle> {
        let sel: Vec<Handle> = std::mem::take(&mut self.selection).into_iter().collect();
        if !sel.is_empty() {
            self.previous_selection = sel.clone();
        }
        sel
    }

    pub fn erase(&mut self, h: Handle) {
        if self.drawing.entities.contains_key(&h) {
            self.record(h, None);
        }
    }

    pub fn add_layer(&mut self, layer: Layer) -> Handle {
        let h = self.drawing.alloc_handle();
        self.record(h, Some(Object::Layer(layer)));
        h
    }

    pub fn set_layer(&mut self, h: Handle, layer: Layer) {
        if self.drawing.layers.get(&h).is_some_and(|old| *old != layer) {
            self.record(h, Some(Object::Layer(layer)));
        }
    }

    /// Drawing-wide properties for new objects and LTSCALE (not undoable, but they mark the
    /// drawing modified).
    pub fn set_current_properties(&mut self, color: Color, linetype: Option<String>, lineweight: i16) {
        let d = &mut self.drawing;
        (d.cecolor, d.celtype, d.celweight) = (color, linetype, lineweight);
        self.revision += 1;
    }

    pub fn set_ltscale(&mut self, s: f64) {
        if s > 0.0 && s.is_finite() {
            self.drawing.ltscale = s;
            self.revision += 1;
        }
    }

    /// Add or replace a block definition. References to it are rebuilt (as undoable edits).
    pub fn define_block(&mut self, def: crate::block::BlockDef) {
        let key = def.name.to_ascii_uppercase();
        self.drawing.blocks.insert(key.clone(), def);
        self.revision += 1;
        let users: Vec<(Handle, Entity)> = self
            .drawing
            .entities
            .iter()
            .filter(|(_, e)| matches!(&e.shape, Shape::Insert { block, .. } if block.to_ascii_uppercase() == key))
            .map(|(h, e)| (*h, e.clone()))
            .collect();
        for (h, e) in users {
            self.record(h, Some(Object::Entity(e)));
        }
    }

    /// Add or change a dimension style; dimensions using it are regenerated (undoable edits).
    pub fn set_dimstyle(&mut self, ds: crate::dim::DimStyle) {
        let key = ds.name.to_ascii_uppercase();
        self.drawing.dimstyles.insert(key.clone(), ds);
        self.revision += 1;
        let users: Vec<(Handle, Entity)> = self
            .drawing
            .entities
            .iter()
            .filter(|(_, e)| matches!(&e.shape, Shape::Dimension { style, .. } if style.to_ascii_uppercase() == key))
            .map(|(h, e)| (*h, e.clone()))
            .collect();
        for (h, e) in users {
            self.record(h, Some(Object::Entity(e)));
        }
    }

    /// Add or change a text style. Everything that shows text is refreshed (boxes, block
    /// and dimension graphics), since glyph widths may have changed.
    pub fn set_text_style(&mut self, ts: crate::font::TextStyle) {
        let key = ts.name.to_ascii_uppercase();
        self.drawing.text_styles.insert(key, ts);
        crate::font::register_styles(self.drawing.text_styles.values());
        self.revision += 1;
        let users: Vec<(Handle, Entity)> = self
            .drawing
            .entities
            .iter()
            .filter(|(_, e)| {
                matches!(
                    e.shape,
                    Shape::Text { .. }
                        | Shape::MText { .. }
                        | Shape::AttDef { .. }
                        | Shape::Insert { .. }
                        | Shape::Dimension { .. }
                )
            })
            .map(|(h, e)| (*h, e.clone()))
            .collect();
        // Unchanged entities: `record` refreshes their index boxes and versions, and the
        // commit drops them from undo (before == after).
        self.begin("STYLE");
        for (h, e) in users {
            self.record(h, Some(Object::Entity(e)));
        }
        self.commit();
    }

    /// Record (Some) or forget (None) the file behind an xref block.
    pub fn set_xref(&mut self, block: &str, path: Option<String>) {
        match path {
            Some(p) => self.drawing.xrefs.insert(block.to_ascii_uppercase(), p),
            None => self.drawing.xrefs.remove(&block.to_ascii_uppercase()),
        };
        self.revision += 1;
    }

    /// Create (Some) or remove (None) a group.
    pub fn set_group(&mut self, name: &str, members: Option<Vec<Handle>>) {
        match members {
            Some(m) => self.drawing.groups.insert(name.to_string(), m),
            None => self.drawing.groups.remove(name),
        };
        self.revision += 1;
    }

    /// The members of every group `h` belongs to (or just `h`), still existing.
    pub fn with_group(&self, h: Handle) -> Vec<Handle> {
        let mut out = vec![h];
        for members in self.drawing.groups.values().filter(|m| m.contains(&h)) {
            for m in members {
                if !out.contains(m) && self.drawing.entities.contains_key(m) {
                    out.push(*m);
                }
            }
        }
        out
    }

    /// Save (Some) or delete (None) a named view.
    pub fn set_view(&mut self, name: &str, view: Option<crate::model::NamedView>) {
        match view {
            Some(v) => self.drawing.views.insert(name.to_ascii_uppercase(), v),
            None => self.drawing.views.remove(&name.to_ascii_uppercase()),
        };
        self.revision += 1;
    }

    /// Set (Some) or clear (None) the pen for a palette color in the plot pen table.
    pub fn set_pen(&mut self, color: u8, pen: Option<crate::model::Pen>) {
        match pen {
            Some(p) => self.drawing.pens.insert(color, p),
            None => self.drawing.pens.remove(&color),
        };
        self.revision += 1;
    }

    pub fn set_current_text_style(&mut self, name: &str) {
        self.drawing.current_text_style = name.to_string();
        self.revision += 1;
    }

    pub fn set_current_dimstyle(&mut self, name: &str) {
        self.drawing.current_dimstyle = name.to_string();
        self.revision += 1;
    }

    /// Switch between model space (0) and a layout. Clears the selection (it belongs to a space).
    pub fn set_active_space(&mut self, space: u32) -> bool {
        if space == 0 || self.drawing.layouts.iter().any(|l| l.id == space) {
            self.active_space = space;
            self.selection.clear();
            true
        } else {
            false
        }
    }

    pub fn add_layout(&mut self, name: &str) -> u32 {
        let id = self.drawing.layouts.iter().map(|l| l.id).max().unwrap_or(0) + 1;
        self.drawing.layouts.push(crate::layout::Layout { id, name: name.into(), width: 420.0, height: 297.0 });
        self.revision += 1;
        id
    }

    pub fn layout_by_name(&self, name: &str) -> Option<u32> {
        self.drawing.layouts.iter().find(|l| l.name.eq_ignore_ascii_case(name)).map(|l| l.id)
    }

    pub fn update_layout(&mut self, id: u32, f: impl FnOnce(&mut crate::layout::Layout)) {
        if let Some(l) = self.drawing.layouts.iter_mut().find(|l| l.id == id) {
            f(l);
            self.revision += 1;
        }
    }

    /// Delete a layout and its paper-space objects (the erasures are undoable; the layout
    /// itself is not). The last layout can't be deleted.
    pub fn delete_layout(&mut self, id: u32) -> Result<(), &'static str> {
        if self.drawing.layouts.len() <= 1 {
            return Err("A drawing keeps at least one layout.");
        }
        let doomed: Vec<Handle> =
            self.drawing.entities.iter().filter(|(_, e)| e.space == id).map(|(h, _)| *h).collect();
        for h in doomed {
            self.erase(h);
        }
        self.drawing.layouts.retain(|l| l.id != id);
        if self.active_space == id {
            self.active_space = 0;
        }
        self.revision += 1;
        Ok(())
    }

    /// Delete a layer. Refuses layer 0, the current layer, and layers that still hold objects.
    pub fn delete_layer(&mut self, h: Handle) -> Result<(), &'static str> {
        let d = &self.drawing;
        match d.layers.get(&h) {
            None => Err("No such layer"),
            Some(l) if l.name == "0" => Err("Layer 0 cannot be deleted"),
            Some(_) if d.current_layer == h => Err("The current layer cannot be deleted"),
            Some(_) if d.entities.values().any(|e| e.layer == h) => Err("Layer still contains objects"),
            Some(_) => {
                self.record(h, None);
                Ok(())
            }
        }
    }

    /// CLAYER. Refuses frozen layers (you can't draw on something you can't see).
    pub fn set_current_layer(&mut self, h: Handle) -> bool {
        self.drawing.set_current_if_unfrozen(h)
    }

    // ------------------------------------------------------------ queries

    /// Hit-test: nearest selectable entity whose curve is within `tol` world units of `p`.
    pub fn pick(&self, p: Vec2, tol: f64) -> Option<Handle> {
        self.index
            .query(Aabb::around(p, tol))
            .filter_map(|h| self.drawing.entities.get(&h).map(|e| (h, e)))
            .filter(|(_, e)| e.space == self.active_space && self.drawing.is_selectable(e))
            .map(|(h, e)| (h, e.shape.distance_to(p)))
            .filter(|&(_, d)| d <= tol)
            // Ties (e.g. shared endpoints) go to the most recently drawn entity, which is on top.
            .min_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
            .map(|(h, _)| h)
    }

    /// Window selection (`crossing == false`): entity fully inside.
    /// Crossing selection: entity inside or touching the rectangle.
    pub fn select_rect(&self, r: Aabb, crossing: bool) -> Vec<Handle> {
        self.index
            .query(r)
            .filter(|h| {
                self.drawing.entities.get(h).is_some_and(|e| {
                    e.space == self.active_space && self.drawing.is_selectable(e) && {
                        // The index already holds each object's exact box: use it for the
                        // window test and the "wholly inside" shortcut of crossing.
                        let b = self.index.box_of(*h).unwrap_or_else(|| e.shape.bbox());
                        if crossing {
                            r.contains(&b) || e.shape.touches_rect(&r)
                        } else {
                            r.contains(&b)
                        }
                    }
                })
            })
            .collect()
    }
}

/// Collapse multiple changes to the same handle into one (first `before`, last `after`),
/// dropping no-ops like "created then erased".
/// From this many changes on, undo/redo rebuild the R-tree instead of updating it.
const BULK_INDEX_THRESHOLD: usize = 2000;

fn coalesce(tx: Transaction) -> Transaction {
    let mut order: Vec<Handle> = vec![];
    let mut merged: HashMap<Handle, Change> = HashMap::new();
    for c in tx.changes {
        match merged.get_mut(&c.handle) {
            Some(m) => {
                m.after = c.after;
                m.after_box = c.after_box;
            }
            None => {
                order.push(c.handle);
                merged.insert(c.handle, c);
            }
        }
    }
    let changes = order.into_iter().filter_map(|h| merged.remove(&h)).filter(|c| c.before != c.after).collect();
    Transaction { label: tx.label, changes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::v2;

    fn line(x0: f64, y0: f64, x1: f64, y1: f64) -> Shape {
        Shape::Line { a: v2(x0, y0), b: v2(x1, y1) }
    }

    #[test]
    fn undo_redo_and_coalesce() {
        let mut d = Document::default();
        d.begin("LINE");
        let a = d.add_shape(line(0., 0., 10., 0.));
        let b = d.add_shape(line(10., 0., 10., 10.));
        d.erase(b); // LINE's "Undo" keyword
        d.commit();
        assert_eq!(d.drawing().entities.len(), 1);
        assert!(d.is_dirty());
        assert_eq!(d.undo.last().unwrap().changes.len(), 1, "created+erased must coalesce away");

        assert_eq!(d.undo().as_deref(), Some("LINE"));
        assert!(d.drawing().entities.is_empty());
        assert_eq!(d.index().len(), 0);
        d.redo();
        assert!(d.drawing().entities.contains_key(&a));
        assert_eq!(d.pick(v2(5., 0.1), 0.5), Some(a));
    }

    #[test]
    fn rollback_restores_state() {
        let mut d = Document::default();
        let keep = d.add_shape(line(0., 0., 1., 0.));
        d.begin("ERASE");
        d.erase(keep);
        d.add_shape(line(5., 5., 6., 6.));
        d.rollback();
        assert_eq!(d.drawing().entities.keys().copied().collect::<Vec<_>>(), vec![keep]);
        assert_eq!(d.index().len(), 1);
    }

    #[test]
    fn pick_and_rect_selection_respect_layers() {
        let mut d = Document::default();
        let h = d.add_shape(line(0., 0., 10., 0.));
        let c = d.add_shape(Shape::Circle { center: v2(20., 0.), radius: 5. });
        assert_eq!(d.pick(v2(5., 0.4), 0.5), Some(h));
        assert_eq!(d.pick(v2(5., 0.6), 0.5), None);
        assert_eq!(d.pick(v2(20., 0.), 0.5), None, "circle interior is not the curve");
        assert_eq!(d.pick(v2(25.2, 0.), 0.5), Some(c));

        let win = Aabb::from_points(v2(-1., -6.), v2(22., 6.));
        assert_eq!(d.select_rect(win, false), vec![h]);
        let mut cross = d.select_rect(win, true);
        cross.sort();
        assert_eq!(cross, vec![h, c]);

        let l0 = d.drawing().layer_zero();
        let mut layer = d.drawing().layers[&l0].clone();
        layer.locked = true;
        d.set_layer(l0, layer);
        assert_eq!(d.pick(v2(5., 0.), 0.5), None);
    }
}
