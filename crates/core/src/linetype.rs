//! Linetypes: dash patterns applied along flattened curves.
//!
//! A pattern is a list of lengths in drawing units at scale 1, using the DXF convention:
//! positive = dash (pen down), negative = gap (pen up), zero = dot. The built-in set below
//! is defined here from scratch with generic names; DXF imports bring their own patterns.

use crate::geom::Vec2;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Linetype {
    pub name: String,
    pub description: String,
    /// Empty = continuous.
    pub pattern: Vec<f64>,
}

impl Linetype {
    pub fn new(name: &str, description: &str, pattern: &[f64]) -> Linetype {
        Linetype { name: name.into(), description: description.into(), pattern: pattern.to_vec() }
    }

    pub fn is_continuous(&self) -> bool {
        self.pattern.iter().all(|&x| x >= 0.0) // no gaps → nothing to break
    }

    /// One repeat of the pattern, in drawing units at scale 1.
    pub fn period(&self) -> f64 {
        self.pattern.iter().map(|x| x.abs()).sum()
    }
}

/// The linetypes every new drawing starts with.
pub fn builtin() -> Vec<Linetype> {
    vec![
        Linetype::new("Continuous", "Solid line", &[]),
        Linetype::new("DASHED", "Dashed  __ __ __", &[6.0, -3.0]),
        Linetype::new("HIDDEN", "Hidden  _ _ _ _", &[3.0, -1.5]),
        Linetype::new("CENTER", "Center  ____ _ ____", &[16.0, -3.0, 3.0, -3.0]),
        Linetype::new("PHANTOM", "Phantom  ____ _ _ ____", &[16.0, -3.0, 3.0, -3.0, 3.0, -3.0]),
        Linetype::new("DOT", "Dotted  . . . .", &[0.0, -2.0]),
        Linetype::new("DASHDOT", "Dash dot  __ . __ .", &[8.0, -3.0, 0.0, -3.0]),
        Linetype::new("BORDER", "Border  __ __ . __ __", &[8.0, -3.0, 8.0, -3.0, 0.0, -3.0]),
        Linetype::new("DIVIDE", "Divide  __ . . __", &[8.0, -3.0, 0.0, -3.0, 0.0, -3.0]),
    ]
}

/// Break a polyline into dash pieces. Dots come back as single-point pieces.
/// The pattern restarts at the beginning of every path (each entity starts with a dash).
pub fn apply_pattern(path: &[Vec2], pattern: &[f64], scale: f64) -> Vec<Vec<Vec2>> {
    let period: f64 = pattern.iter().map(|x| x.abs()).sum::<f64>() * scale;
    if path.len() < 2 || period <= 0.0 || pattern.iter().all(|&x| x >= 0.0) {
        return vec![path.to_vec()];
    }
    let mut out: Vec<Vec<Vec2>> = vec![];
    let mut idx = 0;
    let mut left = pattern[0].abs() * scale; // remaining length of the current element
    let mut cur: Vec<Vec2> = vec![];
    let pen_down = |i: usize| pattern[i] >= 0.0;
    if pen_down(0) {
        cur.push(path[0]);
    }
    for w in path.windows(2) {
        let (mut a, b) = (w[0], w[1]);
        let mut seg = a.dist(b);
        while seg > 0.0 {
            if pattern[idx] == 0.0 {
                // Dot: emit and move on.
                out.push(vec![a]);
                idx = (idx + 1) % pattern.len();
                left = pattern[idx].abs() * scale;
                if pen_down(idx) {
                    cur = vec![a];
                }
                continue;
            }
            if left >= seg {
                left -= seg;
                if pen_down(idx) {
                    cur.push(b);
                }
                break;
            }
            let p = a.lerp(b, left / seg);
            seg -= left;
            a = p;
            if pen_down(idx) {
                cur.push(p);
                out.push(std::mem::take(&mut cur));
            }
            idx = (idx + 1) % pattern.len();
            left = pattern[idx].abs() * scale;
            if pen_down(idx) && pattern[idx] != 0.0 {
                cur = vec![p];
            }
        }
    }
    if cur.len() >= 2 {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::v2;

    #[test]
    fn dashes_and_dots() {
        let path = [v2(0., 0.), v2(10., 0.)];
        let d = apply_pattern(&path, &[2.0, -1.0], 1.0);
        assert_eq!(d.len(), 4); // 0-2, 3-5, 6-8, 9-10
        assert_eq!(d[1], vec![v2(3., 0.), v2(5., 0.)]);
        assert_eq!(d[3], vec![v2(9., 0.), v2(10., 0.)]);
        // Dashes continue around corners.
        let l = apply_pattern(&[v2(0., 0.), v2(1., 0.), v2(1., 3.)], &[2.0, -1.0], 1.0);
        assert_eq!(l[0], vec![v2(0., 0.), v2(1., 0.), v2(1., 1.)]);
        let dots = apply_pattern(&path, &[0.0, -2.5], 1.0);
        assert_eq!(dots.len(), 4);
        assert!(dots.iter().all(|p| p.len() == 1));
        assert_eq!(apply_pattern(&path, &[], 1.0), vec![path.to_vec()]);
        // Scale stretches the pattern.
        assert_eq!(apply_pattern(&path, &[2.0, -1.0], 2.0).len(), 2);
    }
}
