//! Blocks: definitions, references (INSERT) with attributes, expansion, and general
//! (non-uniform) affine transforms of shapes.
//!
//! An `Insert` keeps a cache of its block's entities already transformed into world space
//! (`Shape::Insert::cache`, never saved). Every geometric query — snaps, picking, crossing
//! selection, rendering — then works on block references without special cases. The cache is
//! rebuilt by [`Drawing::resolve`] whenever the document stores an Insert, and on load.

use crate::curve::{bulge_arc, normalize_angle, sweep_between, Prim};
use crate::geom::{v2, Vec2};
use crate::model::{Drawing, Entity, Shape};
use crate::xform::Affine2;
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, TAU};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockDef {
    pub name: String,
    pub base: Vec2,
    /// Geometry in block coordinates; may include `AttDef`s and nested `Insert`s.
    pub entities: Vec<Entity>,
}

impl BlockDef {
    pub fn attdefs(&self) -> impl Iterator<Item = &Shape> {
        self.entities.iter().map(|e| &e.shape).filter(|s| matches!(s, Shape::AttDef { .. }))
    }
}

/// An attribute value attached to a block reference. `text` is a `Shape::Text` in world space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attrib {
    pub tag: String,
    pub text: Shape,
    #[serde(default)]
    pub invisible: bool,
}

impl Attrib {
    pub fn value(&self) -> &str {
        match &self.text {
            Shape::Text { value, .. } => value,
            _ => "",
        }
    }
}

/// The transform of a block reference: base point → origin, scale, rotate, move to `pos`.
pub fn insert_matrix(base: Vec2, pos: Vec2, scale: Vec2, rotation: f64) -> Affine2 {
    let (s, c) = rotation.sin_cos();
    // M = R(rotation) · diag(sx, sy)
    let (a, b, cc, d) = (c * scale.x, -s * scale.y, s * scale.x, c * scale.y);
    let m = Affine2 { a, b, c: cc, d, t: Vec2::ZERO };
    Affine2 { t: pos - m.apply_vec(base), ..m }
}

fn is_similarity(m: &Affine2) -> bool {
    let c1 = v2(m.a, m.c);
    let c2 = v2(m.b, m.d);
    let tol = 1e-9 * (c1.len() + c2.len());
    (c1.len() - c2.len()).abs() <= tol && c1.dot(c2).abs() <= tol * (c1.len() + c2.len())
}

/// Ellipse (center, major, ratio, start, end) for the image of `c + u·cos t + v·sin t`,
/// t ∈ [t0, t1], given the transformed conjugate semi-diameters `u`, `v`.
fn conjugate_to_ellipse(c: Vec2, u: Vec2, v: Vec2, t0: f64, t1: f64, full: bool) -> Option<Shape> {
    // Principal axes: rotate the parameter by s0 so the two diameters become perpendicular.
    let s0 = 0.5 * (2.0 * u.dot(v)).atan2(u.len_sq() - v.len_sq());
    let a = u * s0.cos() + v * s0.sin();
    let b = -u * s0.sin() + v * s0.cos();
    // Point(t) = c + a·cos(t − s0) + b·sin(t − s0). Make `major` the longer axis.
    let (major, minor, shift) = if a.len() >= b.len() { (a, b, s0) } else { (b, -a, s0 + FRAC_PI_2) };
    if major.len() == 0.0 {
        return None;
    }
    let ratio = minor.len() / major.len();
    // Our ellipse runs CCW: minor = ratio·perp(major). A mirror flips the parameter.
    let ccw = major.cross(minor) >= 0.0;
    let (start, end) = if full {
        (0.0, TAU)
    } else if ccw {
        (normalize_angle(t0 - shift), normalize_angle(t1 - shift))
    } else {
        (normalize_angle(shift - t1), normalize_angle(shift - t0))
    };
    Some(Shape::Ellipse { center: c, major, ratio, start, end })
}

impl Shape {
    /// The image of this shape under any affine map. Similarities keep the shape's kind;
    /// non-uniform scales turn circles/arcs into ellipses and split bulged polylines.
    pub fn transformed_affine(&self, m: &Affine2) -> Vec<Shape> {
        if is_similarity(m) {
            return vec![self.transformed(m)];
        }
        match self {
            Shape::Image { .. } => vec![self.transformed(m)],
            Shape::Line { a, b } => vec![Shape::Line { a: m.apply(*a), b: m.apply(*b) }],
            Shape::Point { p } => vec![Shape::Point { p: m.apply(*p) }],
            Shape::Circle { center, radius } => {
                let (u, v) = (m.apply_vec(v2(*radius, 0.0)), m.apply_vec(v2(0.0, *radius)));
                conjugate_to_ellipse(m.apply(*center), u, v, 0.0, TAU, true).into_iter().collect()
            }
            Shape::Arc { center, radius, start, end } => {
                let (u, v) = (m.apply_vec(v2(*radius, 0.0)), m.apply_vec(v2(0.0, *radius)));
                let t0 = normalize_angle(*start);
                let t1 = t0 + sweep_between(*start, *end);
                conjugate_to_ellipse(m.apply(*center), u, v, t0, t1, false).into_iter().collect()
            }
            Shape::Ellipse { center, major, ratio, start, end } => {
                let minor = major.perp() * *ratio;
                let full = sweep_between(*start, *end) >= TAU - 1e-12;
                let t0 = normalize_angle(*start);
                let t1 = t0 + sweep_between(*start, *end);
                conjugate_to_ellipse(m.apply(*center), m.apply_vec(*major), m.apply_vec(minor), t0, t1, full)
                    .into_iter()
                    .collect()
            }
            Shape::Polyline { vertices, closed, width } => {
                if vertices.iter().all(|v| v.bulge == 0.0) {
                    let mut v = vertices.clone();
                    v.iter_mut().for_each(|x| x.p = m.apply(x.p));
                    return vec![Shape::Polyline { vertices: v, closed: *closed, width: *width }];
                }
                // Bulge arcs become elliptical arcs: split into separate pieces.
                self.prims()
                    .into_iter()
                    .flat_map(|pr| match pr {
                        Prim::Seg(a, b) => vec![Shape::Line { a: m.apply(a), b: m.apply(b) }],
                        Prim::Arc { c, r, start, sweep } => {
                            Shape::Arc { center: c, radius: r, start, end: start + sweep }.transformed_affine(m)
                        }
                        _ => vec![],
                    })
                    .collect()
            }
            Shape::Spline { curve, fit } => {
                let mut c = curve.clone();
                c.ctrl.iter_mut().for_each(|p| *p = m.apply(*p));
                vec![Shape::Spline { curve: c, fit: fit.iter().map(|p| m.apply(*p)).collect() }]
            }
            Shape::Text { pos, height, rotation, value, style, width_factor, halign, valign } => {
                let dir = m.apply_vec(Vec2::from_polar(1.0, *rotation));
                let up = m.apply_vec(Vec2::from_polar(1.0, rotation + FRAC_PI_2));
                vec![Shape::Text {
                    pos: m.apply(*pos),
                    height: height * up.len(),
                    rotation: dir.angle(),
                    value: value.clone(),
                    style: style.clone(),
                    width_factor: width_factor * dir.len() / up.len().max(1e-300),
                    halign: *halign,
                    valign: *valign,
                }]
            }
            Shape::MText { .. } => {
                // MTEXT has no width factor; scale it by the vertical stretch.
                let k = m.apply_vec(v2(0.0, 1.0)).len();
                let mut t = self.transformed(&Affine2 { a: k, b: 0.0, c: 0.0, d: k, t: Vec2::ZERO });
                if let Shape::MText { pos, .. } = &mut t {
                    *pos = m.apply(self.grips()[0]);
                }
                vec![t]
            }
            Shape::Viewport { .. } => {
                vec![self.transformed(&crate::xform::Affine2 { a: m.scale(), b: 0.0, c: 0.0, d: m.scale(), t: m.t })]
            }
            Shape::Dimension { kind, text, text_pos, style, cache } => {
                let mut kind = kind.clone();
                if let crate::dim::DimKind::Linear { angle, .. } = &mut kind {
                    *angle = m.apply_vec(Vec2::from_polar(1.0, *angle)).angle();
                }
                for p in kind.points_mut() {
                    *p = m.apply(*p);
                }
                vec![Shape::Dimension {
                    kind,
                    text: text.clone(),
                    text_pos: text_pos.map(|p| m.apply(p)),
                    style: style.clone(),
                    cache: cache.iter().flat_map(|s| s.transformed_affine(m)).collect(),
                }]
            }
            Shape::Hatch { loops, solid, pattern, angle, scale, lines, .. } => {
                // Bulges can't survive a non-uniform scale: flatten the loops first.
                let polys = self.hatch_polygons();
                let loops: Vec<Vec<crate::model::PolyVertex>> = if loops.iter().flatten().any(|v| v.bulge != 0.0) {
                    polys
                        .iter()
                        .map(|p| p.iter().map(|&q| crate::model::PolyVertex { p: m.apply(q), bulge: 0.0 }).collect())
                        .collect()
                } else {
                    loops
                        .iter()
                        .map(|l| l.iter().map(|v| crate::model::PolyVertex { p: m.apply(v.p), bulge: 0.0 }).collect())
                        .collect()
                };
                vec![Shape::Hatch {
                    loops,
                    solid: *solid,
                    pattern: pattern.clone(),
                    angle: m.apply_vec(Vec2::from_polar(1.0, *angle)).angle(),
                    scale: scale * m.scale(),
                    lines: lines.iter().map(|l| crate::hatch::map_patline(l, m)).collect(),
                    assoc: vec![],
                }]
            }
            Shape::AttDef { tag, prompt, text, invisible } => text
                .transformed_affine(m)
                .into_iter()
                .map(|t| Shape::AttDef {
                    tag: tag.clone(),
                    prompt: prompt.clone(),
                    text: Box::new(t),
                    invisible: *invisible,
                })
                .collect(),
            Shape::Insert { .. } => {
                // A nested reference under a non-uniform parent: keep its parameters (scaled per
                // axis) and transform its already-expanded geometry exactly.
                let mut out = self.clone();
                if let Shape::Insert { pos, scale, cache, attribs, .. } = &mut out {
                    *pos = m.apply(*pos);
                    *scale = v2(scale.x * m.apply_vec(v2(1.0, 0.0)).len(), scale.y * m.apply_vec(v2(0.0, 1.0)).len());
                    *cache = cache
                        .iter()
                        .flat_map(|e| {
                            e.shape.transformed_affine(m).into_iter().map(move |s| Entity { shape: s, ..e.clone() })
                        })
                        .collect();
                    for a in attribs.iter_mut() {
                        a.text = a.text.transformed_affine(m).into_iter().next().unwrap_or(a.text.clone());
                    }
                }
                vec![out]
            }
        }
    }
}

const MAX_NESTING: usize = 16;

impl Drawing {
    /// World-space entities of a block placed by `m` (attribute definitions excluded).
    fn expand_block(&self, name: &str, m: &Affine2, depth: usize, stack: &mut Vec<String>) -> Vec<Entity> {
        let key = name.to_ascii_uppercase();
        if depth > MAX_NESTING || stack.contains(&key) {
            return vec![]; // circular or absurdly deep reference
        }
        let Some(def) = self.blocks.get(&key) else { return vec![] };
        stack.push(key);
        let mut out = vec![];
        for e in &def.entities {
            match &e.shape {
                Shape::AttDef { .. } => {}
                Shape::Insert { block, pos, scale, rotation, attribs, .. } => {
                    let child_base = self.blocks.get(&block.to_ascii_uppercase()).map_or(Vec2::ZERO, |b| b.base);
                    let local = insert_matrix(child_base, *pos, *scale, *rotation);
                    let combined = compose(m, &local);
                    out.extend(self.expand_block(block, &combined, depth + 1, stack));
                    for a in attribs.iter().filter(|a| !a.invisible) {
                        for s in a.text.transformed_affine(m) {
                            out.push(Entity { shape: s, ..e.clone() });
                        }
                    }
                }
                s => {
                    for t in s.transformed_affine(m) {
                        out.push(Entity { shape: t, ..e.clone() });
                    }
                }
            }
        }
        stack.pop();
        out
    }

    pub fn dimstyle(&self, name: &str) -> crate::dim::DimStyle {
        self.dimstyles.get(&name.to_ascii_uppercase()).cloned().unwrap_or_default()
    }

    /// Rebuild cached geometry of block references and dimensions (no-op for other shapes).
    pub fn resolve(&self, shape: &mut Shape) {
        if let Shape::Dimension { kind, text, text_pos, style, cache } = shape {
            kind.canonicalize();
            *cache = crate::dim::geometry(kind, &self.dimstyle(style), text.as_deref(), *text_pos);
            return;
        }
        if let Shape::Insert { block, pos, scale, rotation, cache, .. } = shape {
            let base = self.blocks.get(&block.to_ascii_uppercase()).map_or(Vec2::ZERO, |b| b.base);
            let m = insert_matrix(base, *pos, *scale, *rotation);
            *cache = self.expand_block(block, &m, 0, &mut vec![]);
        }
    }

    /// Resolve every Insert (after loading, or after a block was redefined).
    pub fn resolve_all(&mut self) {
        self.text_styles.entry("STANDARD".into()).or_default();
        crate::font::register_styles(self.text_styles.values());
        let mut ents = std::mem::take(&mut self.entities);
        for e in ents.values_mut() {
            self.resolve(&mut e.shape);
        }
        self.entities = ents;
    }

    /// The entities EXPLODE produces for an Insert, one level deep: the block's own
    /// entities placed in the drawing (nested references stay references) plus attribute
    /// values as plain text. `None` if the shape isn't a block reference.
    pub fn explode(&self, e: &Entity) -> Option<Vec<Entity>> {
        if let Shape::Dimension { cache, .. } = &e.shape {
            return Some(cache.iter().map(|s| Entity { shape: s.clone(), ..e.clone() }).collect());
        }
        let Shape::Insert { block, pos, scale, rotation, attribs, .. } = &e.shape else { return None };
        let def = self.blocks.get(&block.to_ascii_uppercase())?;
        let m = insert_matrix(def.base, *pos, *scale, *rotation);
        let mut out = vec![];
        for c in def.entities.iter().filter(|c| !matches!(c.shape, Shape::AttDef { .. })) {
            // Objects on layer 0 and ByBlock colors take the reference's properties, as when drawn.
            let mut base = c.clone();
            if self.layers.get(&base.layer).is_some_and(|l| l.name == "0") {
                base.layer = e.layer;
            }
            if base.color == crate::model::Color::ByBlock {
                base.color = e.color;
            }
            for s in c.shape.transformed_affine(&m) {
                out.push(Entity { shape: s, ..base.clone() });
            }
        }
        out.extend(attribs.iter().filter(|a| !a.invisible).map(|a| Entity { shape: a.text.clone(), ..e.clone() }));
        Some(out)
    }
}

/// `a ∘ b` (apply b first).
pub fn compose(a: &Affine2, b: &Affine2) -> Affine2 {
    Affine2 {
        a: a.a * b.a + a.b * b.c,
        b: a.a * b.b + a.b * b.d,
        c: a.c * b.a + a.d * b.c,
        d: a.c * b.b + a.d * b.d,
        t: a.apply(b.t),
    }
}

/// Split a polyline into lines and arcs (EXPLODE on a polyline).
pub fn explode_polyline(s: &Shape) -> Option<Vec<Shape>> {
    let Shape::Polyline { vertices, closed, .. } = s else { return None };
    let n = vertices.len();
    let segs = if *closed { n } else { n - 1 };
    Some(
        (0..segs)
            .filter_map(|i| {
                let (v, w) = (vertices[i], vertices[(i + 1) % n]);
                if v.p == w.p {
                    return None;
                }
                Some(match bulge_arc(v.p, w.p, v.bulge) {
                    Some((center, radius, start, sweep)) => {
                        Shape::Arc { center, radius, start, end: normalize_angle(start + sweep) }
                    }
                    None => Shape::Line { a: v.p, b: w.p },
                })
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PolyVertex;

    fn close(a: Vec2, b: Vec2) -> bool {
        a.dist(b) < 1e-9
    }

    #[test]
    fn non_uniform_scale_turns_circles_into_ellipses() {
        let m = insert_matrix(Vec2::ZERO, v2(10., 0.), v2(2.0, 1.0), 0.3);
        let c = Shape::Circle { center: v2(1., 1.), radius: 3.0 };
        let out = c.transformed_affine(&m);
        let [e @ Shape::Ellipse { .. }] = out.as_slice() else { panic!("{out:?}") };
        // Every mapped circle point lies on the ellipse.
        for k in 0..24 {
            let p = v2(1., 1.) + Vec2::from_polar(3.0, k as f64 * TAU / 24.0);
            assert!(e.distance_to(m.apply(p)) < 1e-9);
        }
        // Arcs keep their extent, including under a mirror (negative x scale).
        for sx in [2.0, -2.0] {
            let m = insert_matrix(Vec2::ZERO, v2(0., 0.), v2(sx, 0.5), 0.7);
            let arc = Shape::Arc { center: v2(0., 0.), radius: 2.0, start: 0.2, end: 1.9 };
            let out = arc.transformed_affine(&m);
            let pr = out[0].prims()[0];
            let ends = [pr.start_point(), pr.end_point()];
            for t in [0.2f64, 1.9] {
                let q = m.apply(Vec2::from_polar(2.0, t));
                assert!(ends.iter().any(|e| close(*e, q)), "sx={sx}: {q:?} not an end of {ends:?}");
            }
            let mid = m.apply(Vec2::from_polar(2.0, 1.05));
            assert!(out[0].distance_to(mid) < 1e-9, "sx={sx}: arc covers the right side");
        }
        // Bulged polylines split into lines and elliptical arcs.
        let pl = Shape::Polyline {
            vertices: vec![
                PolyVertex { p: v2(0., 0.), bulge: 1.0 },
                PolyVertex { p: v2(2., 0.), bulge: 0.0 },
                PolyVertex { p: v2(2., 3.), bulge: 0.0 },
            ],
            closed: false,
            width: 0.0,
        };
        let out = pl.transformed_affine(&insert_matrix(Vec2::ZERO, Vec2::ZERO, v2(1.0, 3.0), 0.0));
        assert_eq!(out.iter().map(Shape::kind_name).collect::<Vec<_>>(), vec!["ELLIPSE", "LINE"]);
    }

    #[test]
    fn nested_blocks_expand_and_cycles_stop() {
        let mut d = Drawing::new();
        let l0 = d.layer_zero();
        let leg = Entity::new(l0, Shape::Line { a: v2(0., 0.), b: v2(1., 0.) });
        d.blocks.insert("LEG".into(), BlockDef { name: "Leg".into(), base: Vec2::ZERO, entities: vec![leg] });
        let inner = Shape::Insert {
            block: "Leg".into(),
            pos: v2(0., 5.),
            scale: v2(2., 2.),
            rotation: 0.0,
            attribs: vec![],
            cache: vec![],
        };
        let selfref = Shape::Insert {
            block: "Table".into(),
            pos: Vec2::ZERO,
            scale: v2(1., 1.),
            rotation: 0.0,
            attribs: vec![],
            cache: vec![],
        };
        d.blocks.insert(
            "TABLE".into(),
            BlockDef {
                name: "Table".into(),
                base: v2(0., 5.),
                entities: vec![Entity::new(l0, inner), Entity::new(l0, selfref)],
            },
        );
        let mut ins = Shape::Insert {
            block: "TABLE".into(),
            pos: v2(100., 0.),
            scale: v2(1., 1.),
            rotation: TAU / 4.0,
            attribs: vec![],
            cache: vec![],
        };
        d.resolve(&mut ins);
        let Shape::Insert { cache, .. } = &ins else { panic!() };
        assert_eq!(cache.len(), 1, "self reference contributes nothing");
        // Leg (0,0)-(1,0) scaled 2, at (0,5) in Table; Table base (0,5) → (100,0), rotated 90°.
        let Shape::Line { a, b } = cache[0].shape else { panic!() };
        assert!(close(a, v2(100., 0.)) && close(b, v2(100., 2.)), "{a:?} {b:?}");
        assert!(ins.distance_to(v2(100., 1.)) < 1e-9, "picking reaches into the block");
    }

    #[test]
    fn explode_polyline_pieces() {
        let pl = Shape::Polyline {
            vertices: vec![
                PolyVertex { p: v2(0., 0.), bulge: 0.0 },
                PolyVertex { p: v2(4., 0.), bulge: 1.0 },
                PolyVertex { p: v2(4., 4.), bulge: 0.0 },
            ],
            closed: true,
            width: 0.0,
        };
        let parts = explode_polyline(&pl).unwrap();
        assert_eq!(parts.iter().map(Shape::kind_name).collect::<Vec<_>>(), vec!["LINE", "ARC", "LINE"]);
    }
}
