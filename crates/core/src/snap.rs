//! Drafting aids: object snaps, ortho, polar tracking and grid snap, combined in the
//! point-resolution pipeline every point prompt uses.
//!
//! ```text
//! raw cursor ─▶ object snap in aperture? ──yes──▶ snap point (wins over everything)
//!                    │ no
//!                    ▼
//!               grid snap (F9) ─▶ ortho (F8) or polar tracking (F10) relative to the base point
//! ```

use crate::coords::polar_deg;
use crate::curve::{intersect, Prim};
use crate::document::Document;
use crate::geom::{v2, Aabb, Vec2};
use crate::model::SnapKind;
use serde::{Deserialize, Serialize};

/// A set of object-snap modes (bit per [`SnapKind`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapModes(pub u16);

impl SnapModes {
    pub const NONE: SnapModes = SnapModes(0);
    pub fn only(k: SnapKind) -> SnapModes {
        SnapModes(1 << k as u16)
    }
    pub fn has(self, k: SnapKind) -> bool {
        self.0 & (1 << k as u16) != 0
    }
    pub fn set(&mut self, k: SnapKind, on: bool) {
        if on {
            self.0 |= 1 << k as u16;
        } else {
            self.0 &= !(1 << k as u16);
        }
    }
}

impl Default for SnapModes {
    /// The point-like snaps. Perpendicular, tangent and nearest are "grabby", so they're opt-in.
    fn default() -> Self {
        let mut m = SnapModes::NONE;
        for k in [
            SnapKind::Endpoint,
            SnapKind::Midpoint,
            SnapKind::Center,
            SnapKind::Node,
            SnapKind::Quadrant,
            SnapKind::Intersection,
            SnapKind::Insertion,
        ] {
            m.set(k, true);
        }
        m
    }
}

/// Drafting settings; stored with the drawing.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DraftSettings {
    /// OSNAP master switch (F3).
    pub osnap: bool,
    pub modes: SnapModes,
    /// F8. Mutually exclusive with polar.
    pub ortho: bool,
    /// F10.
    pub polar: bool,
    /// Polar tracking increment in degrees.
    pub polar_increment: f64,
    /// F9: snap the cursor to a square grid.
    pub grid_snap: bool,
    pub snap_spacing: f64,
    /// F7: grid display.
    pub grid: bool,
    /// LWDISPLAY: draw lineweights at their real width.
    pub lwdisplay: bool,
}

impl Default for DraftSettings {
    fn default() -> Self {
        DraftSettings {
            osnap: true,
            modes: SnapModes::default(),
            ortho: false,
            polar: false,
            polar_increment: 45.0,
            grid_snap: false,
            snap_spacing: 10.0,
            grid: true,
            lwdisplay: false,
        }
    }
}

impl DraftSettings {
    pub fn set_ortho(&mut self, on: bool) {
        self.ortho = on;
        if on {
            self.polar = false;
        }
    }
    pub fn set_polar(&mut self, on: bool) {
        self.polar = on;
        if on {
            self.ortho = false;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapHit {
    pub kind: SnapKind,
    pub point: Vec2,
}

/// The cursor is on a polar tracking ray.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PolarTrack {
    pub base: Vec2,
    pub angle_deg: f64,
    pub distance: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resolved {
    pub point: Vec2,
    pub snap: Option<SnapHit>,
    pub polar: Option<PolarTrack>,
}

/// Max curve primitives considered for intersection snaps (pairs grow quadratically).
const MAX_INT_PRIMS: usize = 48;

/// Find the best object snap near `cursor`.
///
/// `aperture` is the snap radius in world units (pixels ÷ zoom), so snapping feels the same at
/// every zoom level. `base` is the prompt's base point, needed by Perpendicular and Tangent.
///
/// Ranking: precise points (END/MID/INT/QUA/NOD/INS/PER/TAN) beat Center (triggered by hovering
/// the curve, since the center itself is often far away), which beats Nearest. Within a rank
/// the candidate closest to the cursor wins.
pub fn find_snap(doc: &Document, cursor: Vec2, aperture: f64, modes: SnapModes, base: Option<Vec2>) -> Option<SnapHit> {
    if modes == SnapModes::NONE {
        return None;
    }
    let d = doc.drawing();
    let mut best: Option<(u8, f64, SnapHit)> = None;
    let mut consider = |rank: u8, p: Vec2, kind: SnapKind, dist: f64| {
        if modes.has(kind) && best.as_ref().is_none_or(|(r, bd, _)| (rank, dist) < (*r, *bd)) {
            best = Some((rank, dist, SnapHit { kind, point: p }));
        }
    };
    let mut fixed = Vec::new();
    let mut near: Vec<Prim> = Vec::new();
    for h in doc.index().query(Aabb::around(cursor, aperture)) {
        let Some(e) = d.entities.get(&h) else { continue };
        if !d.is_visible(e) || e.space != doc.active_space {
            continue; // snapping onto locked layers is allowed; hidden ones are not
        }
        fixed.clear();
        e.shape.snap_points(&mut fixed);
        for &(kind, p) in &fixed {
            let dist = p.dist(cursor);
            if dist <= aperture {
                consider(0, p, kind, dist);
            }
        }
        for prim in e.shape.prims() {
            let (_, closest) = prim.closest(cursor);
            let dd = closest.dist(cursor);
            if dd > aperture {
                continue;
            }
            match prim {
                Prim::Arc { c, .. } | Prim::Ell { c, .. } => consider(1, c, SnapKind::Center, dd),
                _ => {}
            }
            if let Some(b) = base {
                if modes.has(SnapKind::Perpendicular) {
                    for f in prim.perpendicular_feet(b) {
                        if f.dist(cursor) <= aperture {
                            consider(0, f, SnapKind::Perpendicular, f.dist(cursor));
                        }
                    }
                }
                if modes.has(SnapKind::Tangent) {
                    for f in prim.tangent_points(b) {
                        if f.dist(cursor) <= aperture {
                            consider(0, f, SnapKind::Tangent, f.dist(cursor));
                        }
                    }
                }
            }
            consider(2, closest, SnapKind::Nearest, dd);
            if near.len() < MAX_INT_PRIMS {
                near.push(prim);
            }
        }
    }
    if modes.has(SnapKind::Intersection) {
        for i in 0..near.len() {
            for j in i + 1..near.len() {
                for p in intersect(&near[i], &near[j]) {
                    let dist = p.dist(cursor);
                    if dist <= aperture {
                        consider(0, p, SnapKind::Intersection, dist);
                    }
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

fn grid_round(p: Vec2, spacing: f64) -> Vec2 {
    if spacing > 0.0 {
        v2((p.x / spacing).round() * spacing, (p.y / spacing).round() * spacing)
    } else {
        p
    }
}

/// The full point pipeline for one cursor position.
///
/// `override_modes` is a one-shot object snap typed at the prompt (e.g. `TAN`): it applies
/// even when OSNAP is off and replaces the running modes for that pick.
pub fn resolve_cursor(
    doc: &Document,
    raw: Vec2,
    base: Option<Vec2>,
    aperture: f64,
    s: &DraftSettings,
    override_modes: Option<SnapModes>,
) -> Resolved {
    let modes = override_modes.unwrap_or(if s.osnap { s.modes } else { SnapModes::NONE });
    if let Some(hit) = find_snap(doc, raw, aperture, modes, base) {
        return Resolved { point: hit.point, snap: Some(hit), polar: None };
    }
    let snapped = if s.grid_snap { grid_round(raw, s.snap_spacing) } else { raw };
    let Some(b) = base else { return Resolved { point: snapped, snap: None, polar: None } };
    if s.ortho {
        return Resolved { point: ortho(b, snapped), snap: None, polar: None };
    }
    if s.polar && s.polar_increment > 0.0 {
        let d = raw - b;
        let k = (d.angle().to_degrees() / s.polar_increment).round();
        let angle_deg = (k * s.polar_increment).rem_euclid(360.0);
        let ray = polar_deg(1.0, angle_deg);
        let along = d.dot(ray);
        if along > 0.0 && d.cross(ray).abs() <= aperture {
            // With grid snap on, step the distance along the ray in snap increments.
            let along = if s.grid_snap && s.snap_spacing > 0.0 {
                (along / s.snap_spacing).round() * s.snap_spacing
            } else {
                along
            };
            return Resolved {
                point: b + ray * along,
                snap: None,
                polar: Some(PolarTrack { base: b, angle_deg, distance: along }),
            };
        }
    }
    Resolved { point: snapped, snap: None, polar: None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{PolyVertex, Shape};

    fn all() -> SnapModes {
        SnapModes(u16::MAX)
    }

    #[test]
    fn point_snaps() {
        let mut doc = Document::default();
        doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        doc.add_shape(Shape::Circle { center: v2(50., 50.), radius: 10. });
        let s = SnapModes::default();
        assert_eq!(
            find_snap(&doc, v2(0.3, 0.2), 1.0, s, None).unwrap(),
            SnapHit { kind: SnapKind::Endpoint, point: v2(0., 0.) }
        );
        assert_eq!(find_snap(&doc, v2(5.2, -0.4), 1.0, s, None).unwrap().kind, SnapKind::Midpoint);
        assert_eq!(
            find_snap(&doc, v2(57.3, 57.), 1.0, s, None).unwrap(),
            SnapHit { kind: SnapKind::Center, point: v2(50., 50.) }
        );
        assert_eq!(find_snap(&doc, v2(60.3, 50.), 1.0, s, None).unwrap().kind, SnapKind::Quadrant);
        assert!(find_snap(&doc, v2(3., 0.), 1.0, s, None).is_none());
        assert_eq!(find_snap(&doc, v2(3., 0.2), 1.0, all(), None).unwrap().kind, SnapKind::Nearest);
        assert!(find_snap(&doc, v2(0., 0.), 1.0, SnapModes::NONE, None).is_none());
    }

    #[test]
    fn intersection_perpendicular_tangent() {
        let mut doc = Document::default();
        doc.add_shape(Shape::Line { a: v2(-20., 0.), b: v2(20., 0.) });
        doc.add_shape(Shape::Circle { center: v2(0., 0.), radius: 10. });
        doc.add_shape(Shape::Polyline {
            vertices: vec![PolyVertex { p: v2(5., -5.), bulge: 0.0 }, PolyVertex { p: v2(5., 30.), bulge: 0.0 }],
            closed: false,
            width: 0.0,
        });
        let int = SnapModes::only(SnapKind::Intersection);
        let hit = find_snap(&doc, v2(10.3, 0.4), 1.0, int, None).unwrap();
        assert!(hit.point.dist(v2(10., 0.)) < 1e-9);
        let hit = find_snap(&doc, v2(5.2, 0.3), 1.0, int, None).unwrap();
        assert!(hit.point.dist(v2(5., 0.)) < 1e-9, "line × polyline");
        let hit = find_snap(&doc, v2(5.1, 8.7), 1.0, int, None).unwrap();
        assert!(hit.point.dist(v2(5., 75f64.sqrt())) < 1e-9, "circle × polyline");

        let per = SnapModes::only(SnapKind::Perpendicular);
        let hit = find_snap(&doc, v2(12., 0.5), 1.0, per, Some(v2(12., 40.))).unwrap();
        assert_eq!(hit.point, v2(12., 0.));

        let tan = SnapModes::only(SnapKind::Tangent);
        let from = v2(0., 20.);
        let expected = v2(75f64.sqrt(), 5.); // tangent from (0,20) to r=10 circle
        let hit = find_snap(&doc, expected + v2(0.3, 0.3), 1.0, tan, Some(from)).unwrap();
        assert!(hit.point.dist(expected) < 1e-9, "{:?}", hit.point);
    }

    #[test]
    fn ortho_polar_grid() {
        let doc = Document::default();
        let mut s = DraftSettings { osnap: false, ..Default::default() };
        let r = resolve_cursor(&doc, v2(10.3, 4.), Some(v2(0., 0.)), 1.0, &s, None);
        assert_eq!(r.point, v2(10.3, 4.));
        s.set_ortho(true);
        assert_eq!(resolve_cursor(&doc, v2(10., 3.), Some(v2(0., 0.)), 1.0, &s, None).point, v2(10., 0.));
        s.set_polar(true);
        assert!(!s.ortho);
        let r = resolve_cursor(&doc, v2(10., 10.6), Some(v2(0., 0.)), 1.0, &s, None);
        let track = r.polar.unwrap();
        assert_eq!(track.angle_deg, 45.0);
        assert!((r.point.x - r.point.y).abs() < 1e-12);
        let r = resolve_cursor(&doc, v2(0.3, -9.), Some(v2(0., 0.)), 1.0, &s, None);
        assert_eq!(r.point, v2(0., -9.), "exact 270°");
        assert!(resolve_cursor(&doc, v2(10., 5.), Some(v2(0., 0.)), 1.0, &s, None).polar.is_none());
        s.polar = false;
        s.grid_snap = true;
        assert_eq!(resolve_cursor(&doc, v2(13., 26.), None, 1.0, &s, None).point, v2(10., 30.));
    }

    #[test]
    fn snap_beats_ortho_and_override_applies_when_off() {
        let mut doc = Document::default();
        doc.add_shape(Shape::Line { a: v2(10., 4.), b: v2(20., 4.) });
        let mut s = DraftSettings::default();
        s.set_ortho(true);
        let r = resolve_cursor(&doc, v2(10.2, 4.1), Some(v2(0., 0.)), 1.0, &s, None);
        assert_eq!(r.point, v2(10., 4.));
        s.osnap = false;
        let r = resolve_cursor(&doc, v2(15.2, 4.1), None, 1.0, &s, Some(SnapModes::only(SnapKind::Midpoint)));
        assert_eq!(r.point, v2(15., 4.));
    }
}
