//! Hatching: pattern definitions, pattern-line clipping, and boundary detection from a
//! picked point.
//!
//! **Pattern lines.** A pattern is a set of line families. Family *k* consists of the lines
//! through `base + k·offset` in direction `angle`, each carrying the same dash pattern
//! (positive dash, negative gap, zero dot) starting at that line's base point. All values are
//! in world units, already scaled and rotated (this is also how DXF stores them).
//!
//! **Clipping.** Each line is intersected with every boundary edge; sorting the hits and
//! pairing them (even-odd rule) gives the inside spans, which are then dashed. Even-odd makes
//! nested islands alternate automatically.
//!
//! **Boundary detection.** All visible curves are flattened into segments, split at every
//! intersection, and turned into a planar graph (dangling overshoots pruned). Walking each
//! half-edge and always taking the sharpest right turn traces the faces; bounded faces are
//! counter-clockwise. The hatch boundary is the smallest face containing the pick point;
//! islands are the outer contours of the other connected pieces lying inside it.

use crate::geom::{segment_segment, v2, Aabb, Vec2};
use crate::model::PolyVertex;
use crate::shape::Shape;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatLine {
    /// Direction of the lines, radians.
    pub angle: f64,
    pub base: Vec2,
    /// From one line of the family to the next (world vector).
    pub offset: Vec2,
    #[serde(default)]
    pub dashes: Vec<f64>,
}

/// A pattern line in pattern units: angle (degrees), origin, (along, perpendicular) step, dashes.
type PatDef = (f64, (f64, f64), (f64, f64), &'static [f64]);

/// Built-in patterns (own definitions; generic names). Units at scale 1.
const BUILTIN: &[(&str, &str, &[PatDef])] = &[
    ("LINES", "45° lines", &[(45.0, (0.0, 0.0), (0.0, 3.0), &[])]),
    ("HLINES", "Horizontal lines", &[(0.0, (0.0, 0.0), (0.0, 3.0), &[])]),
    ("CROSS", "Square grid", &[(0.0, (0.0, 0.0), (0.0, 3.0), &[]), (90.0, (0.0, 0.0), (0.0, 3.0), &[])]),
    ("DIAGCROSS", "Diagonal grid", &[(45.0, (0.0, 0.0), (0.0, 3.0), &[]), (135.0, (0.0, 0.0), (0.0, 3.0), &[])]),
    ("DASH", "Dashed lines", &[(0.0, (0.0, 0.0), (1.5, 3.0), &[3.0, -2.0])]),
    ("DOTS", "Dot grid", &[(0.0, (0.0, 0.0), (1.5, 3.0), &[0.0, -3.0])]),
    (
        "BRICK",
        "Running bond brick",
        &[(0.0, (0.0, 0.0), (0.0, 4.0), &[]), (90.0, (0.0, 0.0), (4.0, 4.0), &[4.0, -4.0])],
    ),
    ("STEEL", "Pairs of 45° lines", &[(45.0, (0.0, 0.0), (0.0, 4.0), &[]), (45.0, (0.0, 1.0), (0.0, 4.0), &[])]),
];

pub fn builtin_names() -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<_> = BUILTIN.iter().map(|(n, d, _)| (*n, *d)).collect();
    v.insert(0, ("SOLID", "Solid fill"));
    v
}

/// World-space line families for a built-in pattern at `angle` (radians) and `scale`.
pub fn builtin_lines(name: &str, angle: f64, scale: f64) -> Option<Vec<PatLine>> {
    let (_, _, defs) = BUILTIN.iter().find(|(n, ..)| n.eq_ignore_ascii_case(name))?;
    Some(
        defs.iter()
            .map(|&(a, (ox, oy), (along, perp), dashes)| {
                let ang = a.to_radians() + angle;
                let d = Vec2::from_polar(1.0, ang);
                let rot = |p: Vec2| crate::curve::rotate(p, angle) * scale;
                PatLine {
                    angle: ang,
                    base: rot(v2(ox, oy)),
                    offset: (d * along + d.perp() * perp) * scale,
                    dashes: dashes.iter().map(|x| x * scale).collect(),
                }
            })
            .collect(),
    )
}

/// A pattern line family under any affine map (dash lengths stretch with the direction).
pub fn map_patline(l: &PatLine, m: &crate::xform::Affine2) -> PatLine {
    let d = m.apply_vec(Vec2::from_polar(1.0, l.angle));
    let k = d.len();
    PatLine {
        angle: d.angle(),
        base: m.apply(l.base),
        offset: m.apply_vec(l.offset),
        dashes: l.dashes.iter().map(|x| x * k).collect(),
    }
}

/// Flatten hatch loops to closed polygons.
pub fn loop_polygons(loops: &[Vec<PolyVertex>], tol: f64) -> Vec<Vec<Vec2>> {
    loops
        .iter()
        .filter(|l| l.len() >= 2)
        .map(|l| {
            let s = Shape::Polyline { vertices: l.clone(), closed: true, width: 0.0 };
            s.flatten(tol).into_iter().next().unwrap_or_default()
        })
        .collect()
}

/// Even-odd point-in-polygon test over several loops.
pub fn inside(polys: &[Vec<Vec2>], p: Vec2) -> bool {
    let mut c = false;
    for poly in polys {
        let n = poly.len();
        for i in 0..n {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (p.y - a.y) / (b.y - a.y) * (b.x - a.x) {
                c = !c;
            }
        }
    }
    c
}

/// Pattern pieces clipped to the polygons: 2-point segments, and 1-point dots.
/// Returns None when the pattern would be absurdly dense (more than `max_lines` lines).
pub fn pattern_segments(polys: &[Vec<Vec2>], lines: &[PatLine], max_lines: usize) -> Option<Vec<Vec<Vec2>>> {
    let bb = polys
        .iter()
        .flatten()
        .fold(None::<Aabb>, |b, p| Some(b.map_or(Aabb::from_points(*p, *p), |b| b.union(Aabb::from_points(*p, *p)))))?;
    let corners = [bb.min, bb.max, v2(bb.min.x, bb.max.y), v2(bb.max.x, bb.min.y)];
    let mut out = vec![];
    let mut budget = max_lines;
    for pl in lines {
        let d = Vec2::from_polar(1.0, pl.angle);
        let n = d.perp();
        let spacing = pl.offset.dot(n);
        if spacing.abs() < 1e-12 {
            continue;
        }
        let ks: Vec<f64> = corners.iter().map(|c| (*c - pl.base).dot(n) / spacing).collect();
        let (k0, k1) = (
            ks.iter().cloned().fold(f64::MAX, f64::min).floor() as i64,
            ks.iter().cloned().fold(f64::MIN, f64::max).ceil() as i64,
        );
        let count = (k1 - k0 + 1).max(0) as usize;
        if count > budget {
            return None;
        }
        budget -= count;
        let period: f64 = pl.dashes.iter().map(|x| x.abs()).sum();
        for k in k0..=k1 {
            let o = pl.base + pl.offset * k as f64;
            // Hits along the line, as parameters t in o + d·t.
            let mut ts: Vec<f64> = vec![];
            for poly in polys {
                let m = poly.len();
                for i in 0..m {
                    let (a, b) = (poly[i], poly[(i + 1) % m]);
                    let (da, db) = ((a - o).dot(n), (b - o).dot(n));
                    if (da > 0.0) != (db > 0.0) {
                        let f = da / (da - db);
                        ts.push((a.lerp(b, f) - o).dot(d));
                    }
                }
            }
            ts.sort_by(f64::total_cmp);
            for span in ts.as_chunks::<2>().0 {
                let (t0, t1) = (span[0], span[1]);
                if period <= 0.0 || pl.dashes.iter().all(|&x| x >= 0.0) {
                    out.push(vec![o + d * t0, o + d * t1]);
                    continue;
                }
                // Walk the dash pattern from the line's base point.
                let mut t = (t0 / period).floor() * period;
                'outer: loop {
                    for &el in &pl.dashes {
                        let len = el.abs();
                        let (a, b) = (t, t + len);
                        if a > t1 {
                            break 'outer;
                        }
                        if el == 0.0 {
                            if a >= t0 && a <= t1 {
                                out.push(vec![o + d * a]);
                            }
                        } else if el > 0.0 && b > t0 {
                            out.push(vec![o + d * a.max(t0), o + d * b.min(t1)]);
                        }
                        t = b;
                    }
                }
            }
        }
    }
    Some(out)
}

// -------------------------------------------------------- boundary detection

/// Closed loops from objects that are closed by themselves (Select objects mode).
pub fn loops_from_shapes(shapes: &[Shape], tol: f64) -> Vec<Vec<PolyVertex>> {
    shapes
        .iter()
        .filter_map(|s| match s {
            Shape::Circle { center, radius } => Some(vec![
                PolyVertex { p: *center + v2(*radius, 0.0), bulge: 1.0 },
                PolyVertex { p: *center - v2(*radius, 0.0), bulge: 1.0 },
            ]),
            Shape::Polyline { vertices, closed: true, .. } => Some(vertices.clone()),
            _ => {
                let pr = s.prims();
                if pr.len() == 1 && pr[0].is_closed() {
                    let pts = pr[0].flatten(tol);
                    Some(pts[..pts.len() - 1].iter().map(|&p| PolyVertex { p, bulge: 0.0 }).collect())
                } else {
                    None
                }
            }
        })
        .collect()
}

fn area(poly: &[Vec2]) -> f64 {
    let n = poly.len();
    (0..n).map(|i| poly[i].cross(poly[(i + 1) % n])).sum::<f64>() / 2.0
}

/// Find the region around `pick` bounded by `shapes`. Returns the outer loop followed by
/// island loops, or None if the point isn't enclosed.
pub fn detect_boundary(shapes: &[Shape], pick: Vec2) -> Option<Vec<Vec<PolyVertex>>> {
    // 1. Segment soup (each curve flattened finely relative to its own size).
    let mut segs: Vec<(Vec2, Vec2)> = vec![];
    for s in shapes {
        for pr in s.prims() {
            let tol = (pr.bbox().size().len() * 2e-4).max(1e-9);
            let pts = pr.flatten(tol);
            segs.extend(pts.windows(2).filter(|w| w[0] != w[1]).map(|w| (w[0], w[1])));
        }
    }
    if segs.is_empty() {
        return None;
    }
    let ext = segs.iter().fold(Aabb::from_points(segs[0].0, segs[0].0), |b, s| b.union(Aabb::from_points(s.0, s.1)));
    let eps = ext.size().len().max(1.0) * 1e-9;

    // 2. Split at intersections (grid-bucketed to avoid O(n²) on large drawings).
    let mut cuts: Vec<Vec<f64>> = vec![vec![0.0, 1.0]; segs.len()];
    let cell = (ext.size().len() / (segs.len() as f64).sqrt().max(1.0)).max(eps * 10.0);
    let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
    // Cell range of each segment; a pair sharing several cells is tested only in the first
    // cell they share (the max of their minimum corners), so no "already seen" set is needed.
    let first_cells: Vec<(i64, i64)> = segs
        .iter()
        .map(|s| ((s.0.x.min(s.1.x) / cell).floor() as i64, (s.0.y.min(s.1.y) / cell).floor() as i64))
        .collect();
    for (i, s) in segs.iter().enumerate() {
        let b = Aabb::from_points(s.0, s.1);
        for gx in first_cells[i].0..=(b.max.x / cell).floor() as i64 {
            for gy in first_cells[i].1..=(b.max.y / cell).floor() as i64 {
                grid.entry((gx, gy)).or_default().push(i);
            }
        }
    }
    for (&(cx, cy), bucket) in &grid {
        for (x, &i) in bucket.iter().enumerate() {
            for &j in &bucket[x + 1..] {
                let (fi, fj) = (first_cells[i], first_cells[j]);
                if (fi.0.max(fj.0), fi.1.max(fj.1)) != (cx, cy) {
                    continue;
                }
                let (a, b) = (segs[i], segs[j]);
                if let Some(p) = segment_segment(a.0, a.1, b.0, b.1) {
                    let t = |s: (Vec2, Vec2)| crate::geom::segment_closest_param(s.0, s.1, p);
                    cuts[i].push(t(a));
                    cuts[j].push(t(b));
                }
            }
        }
    }

    // 3. Planar graph with merged nodes.
    let key = |p: Vec2| ((p.x / (eps * 100.0)).round() as i64, (p.y / (eps * 100.0)).round() as i64);
    let mut node_of: HashMap<(i64, i64), usize> = HashMap::with_capacity(segs.len() * 2);
    let mut nodes: Vec<Vec2> = vec![];
    let mut node = |p: Vec2| -> usize {
        *node_of.entry(key(p)).or_insert_with(|| {
            nodes.push(p);
            nodes.len() - 1
        })
    };
    let mut edges: Vec<(usize, usize)> = Vec::with_capacity(segs.len() * 2);
    for (s, ts) in segs.iter().zip(cuts.iter_mut()) {
        ts.sort_by(f64::total_cmp);
        for w in ts.windows(2) {
            let (a, b) = (node(s.0.lerp(s.1, w[0])), node(s.0.lerp(s.1, w[1])));
            if a != b {
                edges.push((a.min(b), a.max(b)));
            }
        }
    }
    edges.sort_unstable();
    edges.dedup();
    let mut adj: Vec<Vec<usize>> = vec![vec![]; nodes.len()];
    for &(a, b) in &edges {
        adj[a].push(b);
        adj[b].push(a);
    }
    // 4. Prune dangling edges (overshoots, open ends).
    let mut stack: Vec<usize> = (0..nodes.len()).filter(|&i| adj[i].len() == 1).collect();
    while let Some(i) = stack.pop() {
        if adj[i].len() != 1 {
            continue;
        }
        let j = adj[i].pop().unwrap();
        adj[j].retain(|&k| k != i);
        if adj[j].len() == 1 {
            stack.push(j);
        }
    }
    // Sort neighbours by angle for face walking.
    for (i, nb) in adj.iter_mut().enumerate() {
        let p = nodes[i];
        nb.sort_by(|&a, &b| (nodes[a] - p).angle().total_cmp(&(nodes[b] - p).angle()));
    }
    // 5. Trace faces: from half-edge u→v, continue with the edge just clockwise of v→u.
    // used[a][i]: half-edge a → adj[a][i] already belongs to a face.
    let mut used: Vec<Vec<bool>> = adj.iter().map(|nb| vec![false; nb.len()]).collect();
    let mut faces: Vec<(Vec<usize>, f64)> = vec![];
    for u in 0..nodes.len() {
        for i in 0..adj[u].len() {
            if used[u][i] {
                continue;
            }
            let mut face = vec![];
            let (mut a, mut ai) = (u, i);
            for _ in 0..=2 * edges.len() {
                if used[a][ai] {
                    break;
                }
                used[a][ai] = true;
                face.push(a);
                let b = adj[a][ai];
                let nb = &adj[b];
                let k = nb.iter().position(|&x| x == a).unwrap();
                (a, ai) = (b, (k + nb.len() - 1) % nb.len());
            }
            if face.len() >= 3 {
                let poly: Vec<Vec2> = face.iter().map(|&i| nodes[i]).collect();
                faces.push((face, area(&poly)));
            }
        }
    }
    // 6. Smallest bounded (CCW) face containing the pick.
    let poly_of = |f: &[usize]| -> Vec<Vec2> { f.iter().map(|&i| nodes[i]).collect() };
    let (outer, _) =
        faces.iter().filter(|(f, a)| *a > eps && inside(&[poly_of(f)], pick)).min_by(|x, y| x.1.total_cmp(&y.1))?;
    let outer_poly = poly_of(outer);
    let outer_nodes: std::collections::HashSet<usize> = outer.iter().copied().collect();
    // 7. Islands: clockwise (outer-contour) faces of other components, inside the boundary.
    let mut comp = vec![usize::MAX; nodes.len()];
    let mut c = 0;
    for s in 0..nodes.len() {
        if comp[s] != usize::MAX || adj[s].is_empty() {
            continue;
        }
        let mut st = vec![s];
        comp[s] = c;
        while let Some(x) = st.pop() {
            for &y in &adj[x] {
                if comp[y] == usize::MAX {
                    comp[y] = c;
                    st.push(y);
                }
            }
        }
        c += 1;
    }
    let outer_comp = comp[outer[0]];
    let mut loops = vec![outer_poly.clone()];
    for (f, a) in &faces {
        if *a < -eps && comp[f[0]] != outer_comp && !f.iter().any(|i| outer_nodes.contains(i)) {
            let p = poly_of(f);
            if inside(std::slice::from_ref(&outer_poly), p[0]) {
                loops.push(p);
            }
        }
    }
    Some(loops.into_iter().map(|l| l.into_iter().map(|p| PolyVertex { p, bulge: 0.0 }).collect()).collect())
}

/// Flattened polygons of loops at a tolerance relative to their size.
fn loops_flat(loops: &[Vec<PolyVertex>]) -> Vec<Vec<Vec2>> {
    let pts: Vec<Vec2> = loops.iter().flatten().map(|v| v.p).collect();
    let size = pts.iter().map(|p| Aabb::around(*p, 0.0)).reduce(Aabb::union).map_or(1.0, |b| b.size().len());
    loop_polygons(loops, (size * 1e-4).max(1e-9))
}

/// A point well inside the filled region of `loops` (even-odd): scan a few horizontal
/// lines and take the middle of the widest filled span.
pub fn interior_point(loops: &[Vec<PolyVertex>]) -> Option<Vec2> {
    let polys = loops_flat(loops);
    let pts: Vec<Vec2> = polys.iter().flatten().copied().collect();
    let bb = pts.iter().map(|p| Aabb::around(*p, 0.0)).reduce(Aabb::union)?;
    let mut best: Option<(f64, Vec2)> = None;
    for k in [0.5, 0.31, 0.69, 0.17, 0.83] {
        // Slightly off the round fractions so the scan line rarely passes through a vertex.
        let y = bb.min.y + bb.size().y * (k + 1.234e-4);
        let mut xs: Vec<f64> = vec![];
        for poly in &polys {
            for (i, a) in poly.iter().enumerate() {
                let b = poly[(i + 1) % poly.len()];
                if (a.y > y) != (b.y > y) {
                    xs.push(a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x));
                }
            }
        }
        xs.sort_by(f64::total_cmp);
        for pair in xs.chunks_exact(2) {
            let w = pair[1] - pair[0];
            if best.is_none_or(|(bw, _)| w > bw) {
                best = Some((w, v2((pair[0] + pair[1]) / 2.0, y)));
            }
        }
    }
    best.filter(|(w, _)| *w > 0.0).map(|(_, p)| p)
}

/// Associative hatch update: new loops from the boundary objects. If they are all closed,
/// their outlines are the loops (exact). Otherwise the region is detected again among them
/// from a point inside the old loops, shifted by `shift` (how far the boundary moved) if
/// the point itself is no longer enclosed. None when no region can be found.
pub fn rebuild_loops(shapes: &[Shape], old: &[Vec<PolyVertex>], shift: Vec2) -> Option<Vec<Vec<PolyVertex>>> {
    if shapes.is_empty() {
        return None;
    }
    let size = shapes.iter().map(|s| s.bbox().size().len()).fold(0.0, f64::max).max(1e-9);
    let closed = loops_from_shapes(shapes, size * 1e-4);
    if closed.len() == shapes.len() {
        return Some(closed);
    }
    let seed = interior_point(old)?;
    detect_boundary(shapes, seed).or_else(|| detect_boundary(shapes, seed + shift))
}

/// Do two sets of loops describe the same region (to within `tol` × size)? Compares the
/// overall box and the total enclosed area, which is enough to tell a hatch that still
/// matches its boundary from one that was moved or edited on its own.
pub fn same_region(a: &[Vec<PolyVertex>], b: &[Vec<PolyVertex>], tol: f64) -> bool {
    let measure = |l: &[Vec<PolyVertex>]| {
        let polys = loops_flat(l);
        let pts: Vec<Vec2> = polys.iter().flatten().copied().collect();
        let bb = pts.iter().map(|p| Aabb::around(*p, 0.0)).reduce(Aabb::union);
        let area: f64 = polys.iter().map(|p| area(p).abs()).sum();
        (bb, area)
    };
    let ((ba, aa), (bb, ab)) = (measure(a), measure(b));
    let (Some(ba), Some(bb)) = (ba, bb) else { return false };
    let size = ba.size().len().max(bb.size().len()).max(1e-12);
    ba.min.dist(bb.min) <= tol * size && ba.max.dist(bb.max) <= tol * size && (aa - ab).abs() <= tol * size * size
}

/// Signed area (positive = counter-clockwise).
pub fn polygon_area(p: &[Vec2]) -> f64 {
    area(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> Shape {
        Shape::Polyline {
            vertices: [v2(x0, y0), v2(x1, y0), v2(x1, y1), v2(x0, y1)]
                .iter()
                .map(|&p| PolyVertex { p, bulge: 0.0 })
                .collect(),
            closed: true,
            width: 0.0,
        }
    }

    #[test]
    fn detects_region_formed_by_crossing_lines_with_island() {
        // A # shape made of 4 overshooting lines encloses the middle square (10..20)²,
        // which contains a circle island.
        let l = |a: (f64, f64), b: (f64, f64)| Shape::Line { a: v2(a.0, a.1), b: v2(b.0, b.1) };
        let shapes = vec![
            l((0., 10.), (30., 10.)),
            l((0., 20.), (30., 20.)),
            l((10., 0.), (10., 30.)),
            l((20., 0.), (20., 30.)),
            Shape::Circle { center: v2(15., 15.), radius: 2. },
            rect(40., 40., 50., 50.), // unrelated
        ];
        let loops = detect_boundary(&shapes, v2(11., 11.)).unwrap();
        assert_eq!(loops.len(), 2, "outer square + circle island");
        let outer: Vec<Vec2> = loops[0].iter().map(|v| v.p).collect();
        assert!((area(&outer) - 100.0).abs() < 1e-6);
        let polys: Vec<Vec<Vec2>> = loops.iter().map(|l| l.iter().map(|v| v.p).collect()).collect();
        assert!(inside(&polys, v2(11., 11.)) && !inside(&polys, v2(15., 15.)));
        // Outside everything → nothing.
        assert!(detect_boundary(&shapes, v2(35., 35.)).is_none());
        // Inside the circle → the circle itself.
        let c = detect_boundary(&shapes, v2(15., 15.5)).unwrap();
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn pattern_clipping_respects_holes_and_dashes() {
        let polys = vec![
            vec![v2(0., 0.), v2(10., 0.), v2(10., 10.), v2(0., 10.)],
            vec![v2(4., 4.), v2(6., 4.), v2(6., 6.), v2(4., 6.)],
        ];
        let lines = builtin_lines("HLINES", 0.0, 1.0).unwrap();
        let segs = pattern_segments(&polys, &lines, 10_000).unwrap();
        // Lines at y = 0? (on the edge, excluded), 3, 6 (edge of hole), 9 → the y=3 and y=9 lines
        // are whole; nothing lies inside the hole.
        for s in &segs {
            let mid = s[0].mid(*s.last().unwrap());
            assert!(inside(&polys, mid), "{s:?}");
        }
        let dots = pattern_segments(&polys, &builtin_lines("DOTS", 0.0, 1.0).unwrap(), 10_000).unwrap();
        assert!(dots.iter().all(|d| d.len() == 1) && !dots.is_empty());
        assert!(pattern_segments(&polys, &builtin_lines("LINES", 0.0, 1e-6).unwrap(), 1000).is_none(), "too dense");
        // Scaled and rotated patterns keep their spacing.
        let l = &builtin_lines("LINES", PI / 2.0, 2.0).unwrap()[0];
        assert!((l.offset.dot(Vec2::from_polar(1.0, l.angle).perp()) - 6.0).abs() < 1e-12);
    }

    #[test]
    fn loops_from_closed_objects() {
        let loops = loops_from_shapes(
            &[
                Shape::Circle { center: v2(0., 0.), radius: 1. },
                rect(0., 0., 1., 1.),
                Shape::Line { a: v2(0., 0.), b: v2(1., 1.) },
            ],
            1e-3,
        );
        assert_eq!(loops.len(), 2);
        let polys = loop_polygons(&loops[..1], 1e-4);
        assert!((area(&polys[0]).abs() - PI).abs() < 1e-3);
    }
}
