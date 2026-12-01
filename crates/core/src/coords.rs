//! Parsing typed coordinates.
//!
//! | Input      | Meaning                                              |
//! |------------|------------------------------------------------------|
//! | `x,y`      | absolute Cartesian                                    |
//! | `@dx,dy`   | relative to the last point                            |
//! | `d<a`      | absolute polar (distance, degrees CCW from +X)        |
//! | `@d<a`     | relative polar                                        |
//! | `@`        | the last point itself                                 |
//! | `12.5`     | bare number: a distance (direct distance entry etc.)  |
//!
//! A third component (`x,y,z`) is accepted and ignored — this is a strictly 2D system.

use crate::geom::{v2, Vec2};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Coord {
    Point(Vec2),
    Number(f64),
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum CoordError {
    #[error("Relative input needs a previous point")]
    NoLastPoint,
    #[error("Invalid point or number")]
    Invalid,
}

fn num(s: &str) -> Result<f64, CoordError> {
    let v: f64 = s.trim().parse().map_err(|_| CoordError::Invalid)?;
    v.is_finite().then_some(v).ok_or(CoordError::Invalid)
}

/// Polar offset with the angle in degrees. Multiples of 90° are exact, so `@10<90` gives
/// (0, 10) rather than (6.1e-16, 10) — floating-point noise that would break later
/// ortho/coincidence tests.
pub fn polar_deg(dist: f64, deg: f64) -> Vec2 {
    let q = deg.rem_euclid(360.0);
    match q {
        0.0 => v2(dist, 0.0),
        90.0 => v2(0.0, dist),
        180.0 => v2(-dist, 0.0),
        270.0 => v2(0.0, -dist),
        _ => Vec2::from_polar(dist, deg.to_radians()),
    }
}

/// Returns `Ok(None)` when the text doesn't look like a coordinate at all (so the caller can
/// try keywords), and `Err` when it does but is malformed.
pub fn parse_coord(text: &str, last: Option<Vec2>) -> Result<Option<Coord>, CoordError> {
    let t = text.trim();
    let (relative, body) = match t.strip_prefix('@') {
        Some(rest) => (true, rest.trim()),
        None => (false, t),
    };
    let looks_numeric = |s: &str| s.starts_with(|c: char| c.is_ascii_digit() || "+-.".contains(c));
    if !relative && !looks_numeric(body) {
        return Ok(None);
    }
    let origin = if relative { last.ok_or(CoordError::NoLastPoint)? } else { Vec2::ZERO };

    let offset = if body.is_empty() {
        if !relative {
            return Err(CoordError::Invalid);
        }
        Vec2::ZERO
    } else if let Some((d, a)) = body.split_once('<') {
        polar_deg(num(d)?, num(a)?)
    } else if body.contains(',') {
        let parts: Vec<&str> = body.split(',').collect();
        if !(2..=3).contains(&parts.len()) {
            return Err(CoordError::Invalid);
        }
        if parts.len() == 3 {
            num(parts[2])?; // validate, then ignore Z
        }
        v2(num(parts[0])?, num(parts[1])?)
    } else if relative {
        return Err(CoordError::Invalid); // "@5" is meaningless
    } else {
        return Ok(Some(Coord::Number(num(body)?)));
    };
    Ok(Some(Coord::Point(origin + offset)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(s: &str, last: Option<Vec2>) -> Vec2 {
        match parse_coord(s, last).unwrap().unwrap() {
            Coord::Point(p) => p,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn forms() {
        let last = Some(v2(10., 10.));
        assert_eq!(pt("3,4", last), v2(3., 4.));
        assert_eq!(pt(" -3.5 , 4e1 ", None), v2(-3.5, 40.));
        assert_eq!(pt("@5,-2", last), v2(15., 8.));
        assert_eq!(pt("@", last), v2(10., 10.));
        assert_eq!(pt("1,2,3", None), v2(1., 2.));
        assert_eq!(pt("@10<90", last), v2(10., 20.));
        assert_eq!(pt("2<180", None), v2(-2., 0.));
        assert_eq!(pt("2<-90", None), v2(0., -2.));
        assert!(pt("@2<45", Some(Vec2::ZERO)).dist(v2(2f64.sqrt(), 2f64.sqrt())) < 1e-12);
        assert_eq!(parse_coord("12.5", None), Ok(Some(Coord::Number(12.5))));
        assert_eq!(parse_coord("Close", None), Ok(None));
        assert_eq!(parse_coord("@1,1", None), Err(CoordError::NoLastPoint));
        assert_eq!(parse_coord("1,", None), Err(CoordError::Invalid));
        assert_eq!(parse_coord("@5", last), Err(CoordError::Invalid));
    }
}
