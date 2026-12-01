//! Object snaps, ortho, and the point-resolution pipeline shared by all point prompts.

use crate::document::Document;
use crate::geom::{v2, Aabb, Vec2};
use crate::model::SnapKind;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapSettings {
    /// OSNAP master switch (F3).
    pub enabled: bool,
    pub endpoint: bool,
    pub midpoint: bool,
    pub center: bool,
}

impl Default for SnapSettings {
    fn default() -> Self {
        SnapSettings { enabled: true, endpoint: true, midpoint: true, center: true }
    }
}

impl SnapSettings {
    fn wants(&self, k: SnapKind) -> bool {
        match k {
            SnapKind::Endpoint => self.endpoint,
            SnapKind::Midpoint => self.midpoint,
            SnapKind::Center => self.center,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapHit {
    pub kind: SnapKind,
    pub point: Vec2,
}

/// Find the best object snap near `cursor`.
///
/// `aperture` is the snap radius in world units (aperture pixels × world-units-per-pixel),
/// so the snap "feels" the same at every zoom level.
///
/// 1. Broad phase: R-tree query with a box of ±aperture around the cursor.
/// 2. Each enabled mode contributes candidates: END/MID points within the aperture;
///    CEN when the cursor is over the circle's *curve* (the usual CAD behavior — the
///    center itself is often far away from the cursor).
/// 3. Point snaps beat center snaps; among equals the closest wins.
pub fn find_snap(doc: &Document, cursor: Vec2, aperture: f64, s: &SnapSettings) -> Option<SnapHit> {
    if !s.enabled {
        return None;
    }
    let d = doc.drawing();
    let mut pts = Vec::new();
    let mut best: Option<(bool, f64, SnapHit)> = None;
    let mut consider = |is_center: bool, dist: f64, hit: SnapHit| {
        if best.as_ref().is_none_or(|(c, bd, _)| (is_center, dist) < (*c, *bd)) {
            best = Some((is_center, dist, hit));
        }
    };
    for h in doc.index().query(Aabb::around(cursor, aperture)) {
        let Some(e) = d.entities.get(&h) else { continue };
        if !d.is_visible(e) {
            continue; // snapping onto locked layers is allowed; hidden ones are not
        }
        pts.clear();
        e.shape.snap_points(&mut pts);
        for &(kind, p) in &pts {
            let dist = p.dist(cursor);
            if s.wants(kind) && dist <= aperture {
                consider(false, dist, SnapHit { kind, point: p });
            }
        }
        if s.center {
            if let Some(c) = e.shape.center() {
                let dist = e.shape.distance_to(cursor);
                if dist <= aperture {
                    consider(true, dist, SnapHit { kind: SnapKind::Center, point: c });
                }
            }
        }
    }
    best.map(|(_, _, h)| h)
}

/// Ortho: constrain `p` to the horizontal or vertical through `base`, whichever is closer.
pub fn ortho(base: Vec2, p: Vec2) -> Vec2 {
    let d = p - base;
    if d.x.abs() >= d.y.abs() {
        v2(p.x, base.y)
    } else {
        v2(base.x, p.y)
    }
}

/// Final point for a cursor position: an object snap wins over ortho (as users expect —
/// you snap to the endpoint you're hovering even if it's off-axis); otherwise ortho applies
/// relative to the prompt's base point.
pub fn resolve_cursor(
    doc: &Document,
    raw: Vec2,
    base: Option<Vec2>,
    aperture: f64,
    snaps: &SnapSettings,
    ortho_on: bool,
) -> (Vec2, Option<SnapHit>) {
    if let Some(hit) = find_snap(doc, raw, aperture, snaps) {
        return (hit.point, Some(hit));
    }
    match base {
        Some(b) if ortho_on => (ortho(b, raw), None),
        _ => (raw, None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Shape;

    #[test]
    fn snaps() {
        let mut doc = Document::default();
        doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        doc.add_shape(Shape::Circle { center: v2(50., 50.), radius: 10. });
        let s = SnapSettings::default();
        assert_eq!(
            find_snap(&doc, v2(0.3, 0.2), 1.0, &s).unwrap(),
            SnapHit { kind: SnapKind::Endpoint, point: v2(0., 0.) }
        );
        assert_eq!(find_snap(&doc, v2(5.2, -0.4), 1.0, &s).unwrap().kind, SnapKind::Midpoint);
        assert_eq!(find_snap(&doc, v2(60.3, 50.), 1.0, &s).unwrap().point, v2(50., 50.));
        assert!(find_snap(&doc, v2(3., 0.), 1.0, &s).is_none());
        let only_end = SnapSettings { midpoint: false, ..s };
        assert!(find_snap(&doc, v2(5.0, 0.), 1.0, &only_end).is_none());
        assert!(find_snap(&doc, v2(0., 0.), 1.0, &SnapSettings { enabled: false, ..s }).is_none());
    }

    #[test]
    fn ortho_and_priority() {
        assert_eq!(ortho(v2(0., 0.), v2(10., 3.)), v2(10., 0.));
        assert_eq!(ortho(v2(0., 0.), v2(2., -7.)), v2(0., -7.));
        let mut doc = Document::default();
        doc.add_shape(Shape::Line { a: v2(10., 4.), b: v2(20., 4.) });
        let (p, hit) = resolve_cursor(&doc, v2(10.2, 4.1), Some(v2(0., 0.)), 1.0, &SnapSettings::default(), true);
        assert!(hit.is_some());
        assert_eq!(p, v2(10., 4.), "osnap overrides ortho");
    }
}
