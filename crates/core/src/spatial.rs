//! R*-tree over entity bounding boxes for picking, snapping and view culling.

use crate::geom::Aabb;
use crate::model::{Drawing, Handle};
use rstar::primitives::{GeomWithData, Rectangle};
use rstar::{RTree, AABB};
use std::collections::HashMap;

type Item = GeomWithData<Rectangle<[f64; 2]>, Handle>;

#[derive(Default)]
pub struct SpatialIndex {
    tree: RTree<Item>,
    /// rstar removes by exact value, so remember each handle's envelope.
    boxes: HashMap<Handle, Aabb>,
}

fn item(h: Handle, b: Aabb) -> Item {
    GeomWithData::new(Rectangle::from_corners([b.min.x, b.min.y], [b.max.x, b.max.y]), h)
}

impl SpatialIndex {
    /// Bulk load (STR packing) — much better tree quality than repeated inserts.
    pub fn rebuild(&mut self, d: &Drawing) {
        self.boxes = d.entities.iter().map(|(h, e)| (*h, e.shape.bbox())).collect();
        self.tree = RTree::bulk_load(self.boxes.iter().map(|(h, b)| item(*h, *b)).collect());
    }

    pub fn insert(&mut self, h: Handle, b: Aabb) {
        self.remove(h);
        self.boxes.insert(h, b);
        self.tree.insert(item(h, b));
    }

    pub fn remove(&mut self, h: Handle) {
        if let Some(b) = self.boxes.remove(&h) {
            self.tree.remove(&item(h, b));
        }
    }

    /// Change a box without touching the tree; call `rebuild_tree` before the next query.
    /// For large batches, one bulk load is far cheaper than thousands of remove/inserts.
    pub(crate) fn set_box_deferred(&mut self, h: Handle, b: Option<Aabb>) {
        match b {
            Some(b) => self.boxes.insert(h, b),
            None => self.boxes.remove(&h),
        };
    }

    pub(crate) fn rebuild_tree(&mut self) {
        self.tree = RTree::bulk_load(self.boxes.iter().map(|(h, b)| item(*h, *b)).collect());
    }

    /// The stored box of an indexed entity.
    pub fn box_of(&self, h: Handle) -> Option<Aabb> {
        self.boxes.get(&h).copied()
    }

    pub fn len(&self) -> usize {
        self.boxes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    /// Box around every indexed entity (all spaces, all layers): the tree's root envelope.
    pub fn bounds(&self) -> Option<Aabb> {
        if self.boxes.is_empty() {
            return None;
        }
        let e = self.tree.root().envelope();
        let (lo, hi) = (e.lower(), e.upper());
        Some(Aabb::from_points(crate::geom::v2(lo[0], lo[1]), crate::geom::v2(hi[0], hi[1])))
    }

    /// Handles whose bounding boxes intersect `r`.
    pub fn query(&self, r: Aabb) -> impl Iterator<Item = Handle> + '_ {
        let env = AABB::from_corners([r.min.x, r.min.y], [r.max.x, r.max.y]);
        self.tree.locate_in_envelope_intersecting(env).map(|i| i.data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::v2;

    #[test]
    fn insert_query_remove() {
        let mut s = SpatialIndex::default();
        s.insert(1, Aabb::from_points(v2(0., 0.), v2(1., 1.)));
        s.insert(2, Aabb::from_points(v2(10., 10.), v2(11., 11.)));
        assert_eq!(s.query(Aabb::around(v2(0.5, 0.5), 0.1)).collect::<Vec<_>>(), vec![1]);
        s.insert(1, Aabb::from_points(v2(20., 20.), v2(21., 21.))); // move
        assert_eq!(s.query(Aabb::around(v2(0.5, 0.5), 0.1)).count(), 0);
        s.remove(2);
        assert_eq!(s.len(), 1);
    }
}
