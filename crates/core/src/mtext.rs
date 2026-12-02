//! Multi-line text: inline format codes, word wrap and layout into single-line text.
//!
//! MTEXT contents carry inline codes (documented in the public DXF reference). We keep the
//! raw contents for round-tripping and *display* a plain-text rendition:
//! - `\P` paragraph break, `\~` non-breaking space, `\\ \{ \}` literal characters;
//! - `{ }` grouping is dropped;
//! - codes with an argument ending in `;` (`\A \C \c \f \F \H \Q \T \W \p`) are dropped;
//! - `\S top^bottom;` (stacked fraction) becomes `top/bottom`;
//! - toggles `\L \l \O \o \K \k` (underline, overline, strike) are dropped;
//! - `%%d %%p %%c` become `° ± ⌀`.

use crate::draw_cmds::decode_percent_codes;
use crate::geom::Vec2;
use crate::model::{HAlign, Shape, VAlign};

/// Convert raw MTEXT contents to paragraphs of plain text.
pub fn plain_paragraphs(raw: &str) -> Vec<String> {
    let mut paras = vec![String::new()];
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' | '}' => {}
            '\\' => match it.next() {
                Some('P') => paras.push(String::new()),
                Some('~') => paras.last_mut().unwrap().push('\u{a0}'),
                Some(c @ ('\\' | '{' | '}')) => paras.last_mut().unwrap().push(c),
                Some('S') => {
                    let arg: String = it.by_ref().take_while(|&c| c != ';').collect();
                    let frac = arg.replace(['^', '#'], "/").trim().to_string();
                    let cur = paras.last_mut().unwrap();
                    match vulgar_fraction(&frac) {
                        Some(ch) => cur.push(ch),
                        None => {
                            // Keep "1 1/2" readable when a stack follows a digit.
                            if cur.ends_with(|c: char| c.is_ascii_digit()) {
                                cur.push(' ');
                            }
                            cur.push_str(&frac);
                        }
                    }
                }
                Some('A' | 'C' | 'c' | 'f' | 'F' | 'H' | 'Q' | 'T' | 'W' | 'p') => {
                    for c in it.by_ref() {
                        if c == ';' {
                            break;
                        }
                    }
                }
                Some('L' | 'l' | 'O' | 'o' | 'K' | 'k') => {}
                Some('U') if it.peek() == Some(&'+') => {
                    it.next();
                    let hex: String = it.by_ref().take(4).collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        paras.last_mut().unwrap().push(ch);
                    }
                }
                Some(other) => {
                    paras.last_mut().unwrap().push('\\');
                    paras.last_mut().unwrap().push(other);
                }
                None => {}
            },
            '\n' => paras.push(String::new()),
            '\r' => {}
            c => paras.last_mut().unwrap().push(c),
        }
    }
    paras.into_iter().map(|p| decode_percent_codes(&p)).collect()
}

/// Single-character forms of common stacked fractions.
fn vulgar_fraction(f: &str) -> Option<char> {
    Some(match f {
        "1/2" => '½',
        "1/4" => '¼',
        "3/4" => '¾',
        "1/3" => '⅓',
        "2/3" => '⅔',
        "1/8" => '⅛',
        "3/8" => '⅜',
        "5/8" => '⅝',
        "7/8" => '⅞',
        _ => return None,
    })
}

/// Greedy word wrap to at most `max_chars` per line (words longer than a line are split).
pub fn wrap(text: &str, max_chars: usize) -> Vec<String> {
    if max_chars == 0 {
        return vec![text.to_string()];
    }
    wrap_by(text, max_chars as f64, |s| s.chars().count() as f64)
}

/// Greedy word wrap so that `width(line) <= max` (a word wider than a line is split
/// between characters; every line holds at least one character).
pub fn wrap_by(text: &str, max: f64, width: impl Fn(&str) -> f64) -> Vec<String> {
    if max <= 0.0 || width(text) <= max {
        return vec![text.to_string()];
    }
    let mut lines = vec![];
    let mut cur = String::new();
    for word in text.split(' ') {
        if !cur.is_empty() {
            let joined = format!("{cur} {word}");
            if width(&joined) <= max {
                cur = joined;
                continue;
            }
            lines.push(std::mem::take(&mut cur));
        }
        let mut rest: Vec<char> = word.chars().collect();
        while width(&rest.iter().collect::<String>()) > max && rest.len() > 1 {
            // The longest prefix that fits (at least one character).
            let mut n = 1;
            while n < rest.len() && width(&rest[..n + 1].iter().collect::<String>()) <= max {
                n += 1;
            }
            lines.push(rest.drain(..n).collect());
        }
        cur = rest.into_iter().collect();
    }
    lines.push(cur);
    lines
}

/// Attachment point 1..=9: rows top/middle/bottom × columns left/center/right.
pub fn attach_parts(attach: u8) -> (usize, usize) {
    let a = attach.clamp(1, 9) as usize - 1;
    (a / 3, a % 3)
}

/// Lay out an MText shape as single-line text shapes (one per displayed line).
pub fn layout(s: &Shape) -> Vec<Shape> {
    let Shape::MText { pos, height, width, rotation, attach, contents, style, line_spacing } = s else {
        return vec![];
    };
    let measure = |s: &str| crate::font::text_width(s, style, *height, 1.0);
    let lines: Vec<String> = plain_paragraphs(contents).iter().flat_map(|p| wrap_by(p, *width, measure)).collect();
    let pitch = height * 5.0 / 3.0 * line_spacing.max(0.25);
    let block_h = (lines.len() as f64 - 1.0) * pitch + height;
    let (row, col) = attach_parts(*attach);
    let dir = Vec2::from_polar(1.0, *rotation);
    let up = dir.perp();
    // First baseline relative to the attachment point.
    let top_to_first = -height;
    let first = match row {
        0 => top_to_first,
        1 => block_h / 2.0 + top_to_first,
        _ => block_h + top_to_first,
    };
    let halign = [HAlign::Left, HAlign::Center, HAlign::Right][col];
    lines
        .into_iter()
        .enumerate()
        .map(|(i, value)| Shape::Text {
            pos: *pos + up * (first - i as f64 * pitch),
            height: *height,
            rotation: *rotation,
            value,
            style: style.clone(),
            width_factor: 1.0,
            halign,
            valign: VAlign::Baseline,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::v2;

    #[test]
    fn format_codes() {
        let p = plain_paragraphs(r"{\fArial|b1;Bold} and \H2.5x;big\Pline 2\~x \S1^2; 90%%d \\ \{x\}\U+00E9");
        assert_eq!(p, vec!["Bold and big".to_string(), "line 2\u{a0}x ½ 90° \\ {x}é".to_string()]);
    }

    #[test]
    fn stacked_fractions() {
        assert_eq!(plain_paragraphs(r"1\S1^2; in"), vec!["1½ in"]);
        assert_eq!(plain_paragraphs(r"2\S5/16;"), vec!["2 5/16"]);
    }

    #[test]
    fn wrapping() {
        assert_eq!(wrap("the quick brown fox", 9), vec!["the quick", "brown fox"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("short", 0), vec!["short"]);
    }

    #[test]
    fn layout_attachment() {
        let m = Shape::MText {
            pos: v2(0., 0.),
            height: 3.0,
            width: 0.0,
            rotation: 0.0,
            attach: 1,
            contents: r"one\Ptwo".into(),
            style: "Standard".into(),
            line_spacing: 1.0,
        };
        let lines = layout(&m);
        assert_eq!(lines.len(), 2);
        let Shape::Text { pos, .. } = &lines[1] else { panic!() };
        assert!(pos.dist(v2(0., -3.0 - 5.0)) < 1e-12, "second baseline one pitch (5/3·h) lower");
        // Bottom-right attachment: the last line's baseline sits on the point.
        let mut br = m.clone();
        if let Shape::MText { attach, .. } = &mut br {
            *attach = 9;
        }
        let Shape::Text { pos, halign, .. } = &layout(&br)[1] else { panic!() };
        assert!(pos.dist(v2(0., 0.)) < 1e-12 && *halign == HAlign::Right);
    }
}
