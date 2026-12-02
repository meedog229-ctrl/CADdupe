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
    /// F11: object snap tracking (alignment paths through acquired snap points).
    pub otrack: bool,
    /// F12: dynamic input (prompt, typing and distance/angle at the cursor).
    pub dyn_input: bool,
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
            otrack: true,
            dyn_input: true,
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
    /// Object snap tracking: the alignment path(s) the point lies on.
    pub track: Option<TrackHit>,
}

/// A tracking alignment: the point and the one or two paths (origin, angle in degrees)
/// it lies on. Two paths mean the point is where they cross.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackHit {
    pub point: Vec2,
    pub first: (Vec2, f64),
    pub second: Option<(Vec2, f64)>,
}

/// Object snap tracking. Each acquired point casts paths at 0/90/180/270° (and at every
/// polar angle when polar tracking is on); so does the base point when ortho or polar is on.
/// The cursor locks onto the nearest path within the aperture of an acquired point, or onto
/// the crossing of two paths (from different points) near the cursor, which wins.
pub fn track_alignment(
    acquired: &[Vec2],
    base: Option<Vec2>,
    raw: Vec2,
    aperture: f64,
    s: &DraftSettings,
) -> Option<TrackHit> {
    if acquired.is_empty() {
        return None;
    }
    let mut angles: Vec<f64> = vec![0.0, 90.0, 180.0, 270.0];
    if s.polar && s.polar_increment > 0.0 {
        let n = (360.0 / s.polar_increment).round() as usize;
        angles = (0..n.min(72)).map(|k| k as f64 * s.polar_increment).collect();
    }
    // Paths near the cursor: (origin index, origin, angle, distance from the path).
    let mut near: Vec<(usize, Vec2, f64, f64)> = vec![];
    for (i, p) in acquired.iter().enumerate() {
        for a in &angles {
            let d = raw - *p;
            let dir = polar_deg(1.0, *a);
            if d.dot(dir) > 0.0 && d.cross(dir).abs() <= aperture {
                near.push((i, *p, *a, d.cross(dir).abs()));
            }
        }
    }
    // Paths from the base point only count where they cross an acquired point's path.
    let mut base_paths: Vec<(Vec2, f64)> = vec![];
    if let Some(b) = base {
        if s.ortho || s.polar {
            let base_angles: Vec<f64> = if s.polar { angles.clone() } else { vec![0.0, 90.0, 180.0, 270.0] };
            base_paths = base_angles.into_iter().map(|a| (b, a)).collect();
        }
    }
    let cross = |p: Vec2, a: f64, q: Vec2, b: f64| -> Option<Vec2> {
        let (u, v) = (polar_deg(1.0, a), polar_deg(1.0, b));
        let den = u.cross(v);
        if den.abs() < 1e-9 {
            return None;
        }
        let t = (q - p).cross(v) / den;
        (t > 0.0).then(|| p + u * t)
    };
    let mut best: Option<(f64, TrackHit)> = None;
    let mut consider = |x: Vec2, first: (Vec2, f64), second: (Vec2, f64)| {
        let dist = x.dist(raw);
        if dist <= aperture * 1.5 && best.as_ref().is_none_or(|(bd, _)| dist < *bd) {
            best = Some((dist, TrackHit { point: x, first, second: Some(second) }));
        }
    };
    for (k, &(i, p, a, _)) in near.iter().enumerate() {
        for &(j, q, b, _) in &near[k + 1..] {
            if i != j {
                if let Some(x) = cross(p, a, q, b) {
                    consider(x, (p, a), (q, b));
                }
            }
        }
        for &(q, b) in &base_paths {
            if let Some(x) = cross(p, a, q, b) {
                // The base path is a ray from the base point.
                if (x - q).dot(polar_deg(1.0, b)) > 0.0 {
                    consider(x, (p, a), (q, b));
                }
            }
        }
    }
    if let Some((_, hit)) = best {
        return Some(hit);
    }
    let &(_, p, a, _) = near.iter().min_by(|x, y| x.3.total_cmp(&y.3))?;
    let dir = polar_deg(1.0, a);
    Some(TrackHit { point: p + dir * (raw - p).dot(dir), first: (p, a), second: None })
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
    find_snaps(doc, cursor, aperture, modes, base).into_iter().next()
}

/// Every object snap near `cursor`, best first (the ranking of `find_snap`), without
/// duplicates. Tab cycles through these when several overlap.
pub fn find_snaps(doc: &Document, cursor: Vec2, aperture: f64, modes: SnapModes, base: Option<Vec2>) -> Vec<SnapHit> {
    if modes == SnapModes::NONE {
        return vec![];
    }
    let d = doc.drawing();
    let mut all: Vec<(u8, f64, SnapHit)> = vec![];
    let mut consider = |rank: u8, p: Vec2, kind: SnapKind, dist: f64| {
        if modes.has(kind) {
            all.push((rank, dist, SnapHit { kind, point: p }));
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
    all.sort_by(|a, b| (a.0, a.1).partial_cmp(&(b.0, b.1)).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<SnapHit> = vec![];
    for (_, _, h) in all {
        // The same spot found twice (two objects' shared corner) counts once.
        if !out
            .iter()
            .any(|o| o.point.dist(h.point) <= aperture * 1e-6 && (o.kind == h.kind || h.kind == SnapKind::Nearest))
        {
            out.push(h);
        }
    }
    out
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
#[allow(clippy::too_many_arguments)]
pub fn resolve_cursor(
    doc: &Document,
    raw: Vec2,
    base: Option<Vec2>,
    aperture: f64,
    s: &DraftSettings,
    override_modes: Option<SnapModes>,
    acquired: &[Vec2],
    cycle: usize,
) -> Resolved {
    let modes = override_modes.unwrap_or(if s.osnap { s.modes } else { SnapModes::NONE });
    let hits = find_snaps(doc, raw, aperture, modes, base);
    if let Some(&hit) = hits.get(cycle % hits.len().max(1)) {
        return Resolved { point: hit.point, snap: Some(hit), polar: None, track: None };
    }
    if s.otrack {
        if let Some(t) = track_alignment(acquired, base, raw, aperture, s) {
            return Resolved { point: t.point, snap: None, polar: None, track: Some(t) };
        }
    }
    let snapped = if s.grid_snap { grid_round(raw, s.snap_spacing) } else { raw };
    let Some(b) = base else { return Resolved { point: snapped, snap: None, polar: None, track: None } };
    if s.ortho {
        return Resolved { point: ortho(b, snapped), snap: None, polar: None, track: None };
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
                track: None,
            };
        }
    }
    Resolved { point: snapped, snap: None, polar: None, track: None }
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
        let r = resolve_cursor(&doc, v2(10.3, 4.), Some(v2(0., 0.)), 1.0, &s, None, &[], 0);
        assert_eq!(r.point, v2(10.3, 4.));
        s.set_ortho(true);
        assert_eq!(resolve_cursor(&doc, v2(10., 3.), Some(v2(0., 0.)), 1.0, &s, None, &[], 0).point, v2(10., 0.));
        s.set_polar(true);
        assert!(!s.ortho);
        let r = resolve_cursor(&doc, v2(10., 10.6), Some(v2(0., 0.)), 1.0, &s, None, &[], 0);
        let track = r.polar.unwrap();
        assert_eq!(track.angle_deg, 45.0);
        assert!((r.point.x - r.point.y).abs() < 1e-12);
        let r = resolve_cursor(&doc, v2(0.3, -9.), Some(v2(0., 0.)), 1.0, &s, None, &[], 0);
        assert_eq!(r.point, v2(0., -9.), "exact 270°");
        assert!(resolve_cursor(&doc, v2(10., 5.), Some(v2(0., 0.)), 1.0, &s, None, &[], 0).polar.is_none());
        s.polar = false;
        s.grid_snap = true;
        assert_eq!(resolve_cursor(&doc, v2(13., 26.), None, 1.0, &s, None, &[], 0).point, v2(10., 30.));
    }

    #[test]
    fn snap_beats_ortho_and_override_applies_when_off() {
        let mut doc = Document::default();
        doc.add_shape(Shape::Line { a: v2(10., 4.), b: v2(20., 4.) });
        let mut s = DraftSettings::default();
        s.set_ortho(true);
        let r = resolve_cursor(&doc, v2(10.2, 4.1), Some(v2(0., 0.)), 1.0, &s, None, &[], 0);
        assert_eq!(r.point, v2(10., 4.));
        s.osnap = false;
        let r = resolve_cursor(&doc, v2(15.2, 4.1), None, 1.0, &s, Some(SnapModes::only(SnapKind::Midpoint)), &[], 0);
        assert_eq!(r.point, v2(15., 4.));
    }
}

#[cfg(test)]
mod track_tests {
    use super::*;

    #[test]
    fn tracking_paths_and_crossings() {
        let s = DraftSettings::default();
        let acq = [v2(10., 0.), v2(0., 20.)];
        // Near the vertical path above (10,0): locks onto x = 10.
        let t = track_alignment(&acq, None, v2(10.4, 7.), 1.0, &s).unwrap();
        assert_eq!(t.point, v2(10., 7.));
        assert_eq!(t.first, (v2(10., 0.), 90.0));
        // Near where x = 10 meets y = 20: the crossing wins.
        let t = track_alignment(&acq, None, v2(10.5, 19.6), 1.0, &s).unwrap();
        assert_eq!(t.point, v2(10., 20.));
        assert!(t.second.is_some());
        // Far from every path: nothing.
        assert!(track_alignment(&acq, None, v2(5., 5.), 1.0, &s).is_none());
        // With ortho on, the base point's horizontal ray crosses x = 10 at (10, 3).
        let mut o = s;
        o.ortho = true;
        let t = track_alignment(&[v2(10., 30.)], Some(v2(0., 3.)), v2(10.3, 3.2), 1.0, &o).unwrap();
        assert_eq!(t.point, v2(10., 3.));
        // resolve_cursor: object snaps still win; tracking can be switched off.
        let doc = Document::default();
        assert_eq!(resolve_cursor(&doc, v2(10.4, 7.), None, 1.0, &s, None, &acq, 0).point, v2(10., 7.));
        let off = DraftSettings { otrack: false, ..s };
        assert_eq!(resolve_cursor(&doc, v2(10.4, 7.), None, 1.0, &off, None, &acq, 0).point, v2(10.4, 7.));
    }

    #[test]
    fn tab_cycles_overlapping_snaps() {
        let mut doc = Document::default();
        // A line's endpoint right next to a circle's quadrant.
        doc.add_shape(crate::model::Shape::Line { a: v2(0., 0.), b: v2(10., 0.) });
        doc.add_shape(crate::model::Shape::Circle { center: v2(-5.2, 0.), radius: 5.0 });
        let s = DraftSettings::default();
        let hits = find_snaps(&doc, v2(-0.1, 0.05), 1.0, s.modes, None);
        assert!(hits.len() >= 2, "{hits:?}");
        let first = resolve_cursor(&doc, v2(-0.1, 0.05), None, 1.0, &s, None, &[], 0).point;
        let second = resolve_cursor(&doc, v2(-0.1, 0.05), None, 1.0, &s, None, &[], 1).point;
        assert_ne!(first, second, "Tab reaches the other snap");
        let wrapped = resolve_cursor(&doc, v2(-0.1, 0.05), None, 1.0, &s, None, &[], hits.len()).point;
        assert_eq!(wrapped, first, "and wraps around");
    }
}
