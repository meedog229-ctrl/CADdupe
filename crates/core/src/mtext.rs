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

/// Character formatting in effect for a run of MTEXT.
#[derive(Debug, Clone, PartialEq)]
pub struct Fmt {
    /// Font file (`arial.ttf`, `simplex.shx` …).
    pub font: String,
    pub height: f64,
    pub width: f64,
    pub oblique: f64,
    pub underline: bool,
    pub overline: bool,
    pub strike: bool,
}

/// A piece of text with one format.
#[derive(Debug, Clone, PartialEq)]
pub struct Run {
    pub text: String,
    pub fmt: Fmt,
}

/// Parse MTEXT contents into paragraphs of formatted runs. Understood codes: `\P` paragraph,
/// `\f` font family with `|b1|i1` bold/italic, `\F` font file, `\H` height (absolute or
/// `x` relative), `\W` width factor, `\Q` oblique angle, `\L \l \O \o \K \k` underline,
/// overline and strike, `\S` stacked fractions, `\~` non-breaking space, `\U+XXXX`, and `{ }`
/// groups (formatting inside reverts at the closing brace). `\A \C \c \T \p` are accepted
/// and ignored (alignment, color, tracking, paragraph settings).
pub fn parse_runs(raw: &str, base: &Fmt) -> Vec<Vec<Run>> {
    let mut paras: Vec<Vec<Run>> = vec![vec![]];
    let mut stack: Vec<Fmt> = vec![];
    let mut cur = base.clone();
    let push = |paras: &mut Vec<Vec<Run>>, fmt: &Fmt, c: &str| {
        let p = paras.last_mut().unwrap();
        match p.last_mut() {
            Some(r) if r.fmt == *fmt => r.text.push_str(c),
            _ => p.push(Run { text: c.to_string(), fmt: fmt.clone() }),
        }
    };
    let mut it = raw.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' => stack.push(cur.clone()),
            '}' => cur = stack.pop().unwrap_or_else(|| base.clone()),
            '\\' => match it.next() {
                Some('P') => paras.push(vec![]),
                Some('~') => push(&mut paras, &cur, "\u{a0}"),
                Some(c @ ('\\' | '{' | '}')) => push(&mut paras, &cur, &c.to_string()),
                Some('S') => {
                    let arg: String = it.by_ref().take_while(|&c| c != ';').collect();
                    let frac = arg.replace(['^', '#'], "/").trim().to_string();
                    let text = match vulgar_fraction(&frac) {
                        Some(ch) => ch.to_string(),
                        None => {
                            let after_digit = paras
                                .last()
                                .and_then(|p| p.last())
                                .is_some_and(|r| r.text.ends_with(|c: char| c.is_ascii_digit()));
                            if after_digit {
                                format!(" {frac}")
                            } else {
                                frac
                            }
                        }
                    };
                    push(&mut paras, &cur, &text);
                }
                Some(code @ ('f' | 'F' | 'H' | 'W' | 'Q' | 'A' | 'C' | 'c' | 'T' | 'p')) => {
                    let arg: String = it.by_ref().take_while(|&c| c != ';').collect();
                    apply_code(&mut cur, base, code, &arg);
                }
                Some('L') => cur.underline = true,
                Some('l') => cur.underline = false,
                Some('O') => cur.overline = true,
                Some('o') => cur.overline = false,
                Some('K') => cur.strike = true,
                Some('k') => cur.strike = false,
                Some('U') if it.peek() == Some(&'+') => {
                    it.next();
                    let hex: String = it.by_ref().take(4).collect();
                    if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                        push(&mut paras, &cur, &ch.to_string());
                    }
                }
                Some(other) => push(&mut paras, &cur, &format!("\\{other}")),
                None => {}
            },
            '\n' => paras.push(vec![]),
            '\r' => {}
            c => push(&mut paras, &cur, &c.to_string()),
        }
    }
    for p in &mut paras {
        for r in p.iter_mut() {
            r.text = decode_percent_codes(&r.text);
        }
    }
    paras
}

fn apply_code(cur: &mut Fmt, base: &Fmt, code: char, arg: &str) {
    match code {
        'f' => {
            let mut parts = arg.split('|');
            let family = parts.next().unwrap_or("").trim();
            let (mut bold, mut italic) = (false, false);
            for p in parts {
                match p.trim() {
                    "b1" => bold = true,
                    "i1" => italic = true,
                    _ => {}
                }
            }
            if family.to_ascii_lowercase().ends_with(".shx") {
                cur.font = family.to_string();
            } else if !family.is_empty() {
                cur.font = crate::font::family_font_spec(family, bold, italic);
            }
        }
        'F' => {
            let file = arg.split('|').next().unwrap_or("").trim();
            if !file.is_empty() {
                cur.font = if file.contains('.') { file.to_string() } else { format!("{file}.shx") };
            }
        }
        'H' => {
            let a = arg.trim();
            if let Some(rel) = a.strip_suffix(['x', 'X']) {
                if let Ok(k) = rel.trim().parse::<f64>() {
                    if k > 0.0 {
                        cur.height *= k;
                    }
                }
            } else if let Ok(h) = a.parse::<f64>() {
                if h > 0.0 {
                    cur.height = h;
                }
            }
        }
        'W' => {
            if let Ok(w) = arg.trim().trim_end_matches(['x', 'X']).parse::<f64>() {
                if w > 0.0 {
                    cur.width = w;
                }
            }
        }
        'Q' => {
            if let Ok(q) = arg.trim().parse::<f64>() {
                cur.oblique = q.clamp(-85.0, 85.0).to_radians();
            }
        }
        _ => {}
    }
    let _ = base;
}

/// The style name (registered internally) that draws a run's font and slant.
fn run_style(f: &Fmt, base_style: &str, base: &Fmt) -> String {
    if f.font == base.font && f.oblique == base.oblique {
        base_style.to_string()
    } else {
        crate::font::ensure_style(&f.font, f.oblique)
    }
}

/// Lay out an MText shape as single-line text shapes: one per run of uniform formatting,
/// plus lines for underline/overline/strike-through. Wrapping uses measured widths.
pub fn layout(s: &Shape) -> Vec<Shape> {
    let Shape::MText { pos, height, width, rotation, attach, contents, style, line_spacing } = s else {
        return vec![];
    };
    let st = crate::font::style_font_spec(style).unwrap_or_else(|| crate::font::TextStyle::default().font);
    let oblique = crate::font::style_oblique(style);
    let base = Fmt { font: st, height: *height, width: 1.0, oblique, underline: false, overline: false, strike: false };
    let measure = |r: &Run| -> f64 {
        crate::font::text_width(&r.text, &run_style(&r.fmt, style, &base), r.fmt.height, r.fmt.width)
    };
    // Wrap: split runs into words (keeping the spaces) and fill lines greedily.
    let mut lines: Vec<Vec<Run>> = vec![];
    for para in parse_runs(contents, &base) {
        let mut tokens: Vec<Run> = vec![];
        for r in para {
            let mut word = String::new();
            for c in r.text.chars() {
                if c == ' ' {
                    if !word.is_empty() {
                        tokens.push(Run { text: std::mem::take(&mut word), fmt: r.fmt.clone() });
                    }
                    tokens.push(Run { text: " ".into(), fmt: r.fmt.clone() });
                } else {
                    word.push(c);
                }
            }
            if !word.is_empty() {
                tokens.push(Run { text: word, fmt: r.fmt.clone() });
            }
        }
        let mut line: Vec<Run> = vec![];
        let mut line_w = 0.0;
        for t in tokens {
            let w = measure(&t);
            let is_space = t.text == " ";
            if *width > 0.0 && !is_space && line_w + w > *width && line.iter().any(|r| r.text != " ") {
                while line.last().is_some_and(|r| r.text == " ") {
                    line.pop();
                }
                lines.push(std::mem::take(&mut line));
                line_w = 0.0;
            }
            if is_space && line.is_empty() && !lines.is_empty() && *width > 0.0 {
                continue; // no leading spaces on wrapped lines
            }
            // A word wider than the whole box is split between characters.
            if *width > 0.0 && !is_space && w > *width {
                let mut piece = String::new();
                for c in t.text.chars() {
                    let mut cand = piece.clone();
                    cand.push(c);
                    let cw = measure(&Run { text: cand.clone(), fmt: t.fmt.clone() });
                    if !piece.is_empty() && line_w + cw > *width {
                        line.push(Run { text: std::mem::take(&mut piece), fmt: t.fmt.clone() });
                        lines.push(std::mem::take(&mut line));
                        line_w = 0.0;
                        piece.push(c);
                    } else {
                        piece = cand;
                    }
                }
                let pw = measure(&Run { text: piece.clone(), fmt: t.fmt.clone() });
                line.push(Run { text: piece, fmt: t.fmt.clone() });
                line_w += pw;
                continue;
            }
            line_w += w;
            line.push(t);
        }
        lines.push(line);
    }

    // Vertical metrics: each line is as tall as its tallest run.
    let line_h: Vec<f64> = lines
        .iter()
        .map(|l| l.iter().map(|r| r.fmt.height).fold(0.0, f64::max).max(if l.is_empty() { *height } else { 0.0 }))
        .collect();
    let spacing = line_spacing.max(0.25);
    // Baseline of line i, measured down from the top of the block.
    let mut baselines = vec![];
    let mut y = 0.0;
    for (i, h) in line_h.iter().enumerate() {
        y += if i == 0 { *h } else { h * 5.0 / 3.0 * spacing };
        baselines.push(y);
    }
    let block_h = baselines.last().copied().unwrap_or(*height);
    let (row, col) = attach_parts(*attach);
    let dir = Vec2::from_polar(1.0, *rotation);
    let up = dir.perp();
    let top = match row {
        0 => 0.0,
        1 => block_h / 2.0,
        _ => block_h,
    };
    let halign = [HAlign::Left, HAlign::Center, HAlign::Right][col];
    let mut out = vec![];
    for (i, line) in lines.into_iter().enumerate() {
        let base_pt = *pos + up * (top - baselines[i]);
        // Single-format lines keep the column alignment (exact for TEXTEDIT and snaps).
        if line.len() <= 1 {
            let value = line.first().map(|r| r.text.clone()).unwrap_or_default();
            let f = line.first().map(|r| r.fmt.clone()).unwrap_or_else(|| base.clone());
            let t = Shape::Text {
                pos: base_pt,
                height: f.height,
                rotation: *rotation,
                value,
                style: run_style(&f, style, &base),
                width_factor: f.width,
                halign,
                valign: VAlign::Baseline,
            };
            decorate(&t, &f, &mut out);
            out.push(t);
            continue;
        }
        let widths: Vec<f64> = line.iter().map(&measure).collect();
        let total: f64 = widths.iter().sum();
        let mut x = match col {
            0 => 0.0,
            1 => -total / 2.0,
            _ => -total,
        };
        for (r, w) in line.into_iter().zip(widths) {
            let t = Shape::Text {
                pos: base_pt + dir * x,
                height: r.fmt.height,
                rotation: *rotation,
                value: r.text,
                style: run_style(&r.fmt, style, &base),
                width_factor: r.fmt.width,
                halign: HAlign::Left,
                valign: VAlign::Baseline,
            };
            decorate(&t, &r.fmt, &mut out);
            out.push(t);
            x += w;
        }
    }
    out
}

/// Underline, overline and strike-through for a run, as lines.
fn decorate(t: &Shape, f: &Fmt, out: &mut Vec<Shape>) {
    let Some(fr) = t.text_frame() else { return };
    if fr.width <= 0.0 {
        return;
    }
    let mut rule = |k: f64| {
        let a = fr.origin + fr.up * (k * fr.height);
        out.push(Shape::Line { a, b: a + fr.dir * fr.width });
    };
    if f.underline {
        rule(-0.25);
    }
    if f.overline {
        rule(1.25);
    }
    if f.strike {
        rule(0.5);
    }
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

    #[test]
    fn formatted_runs() {
        let base = Fmt {
            font: "simplex.shx".into(),
            height: 2.0,
            width: 1.0,
            oblique: 0.0,
            underline: false,
            overline: false,
            strike: false,
        };
        let p = parse_runs(r"plain {\H1.5x;\LBIG} {\fArial|b1;bold \W0.5;narrow} %%d", &base);
        assert_eq!(p.len(), 1);
        let runs: Vec<(&str, f64, bool, f64)> =
            p[0].iter().map(|r| (r.text.as_str(), r.fmt.height, r.fmt.underline, r.fmt.width)).collect();
        assert_eq!(
            runs,
            vec![
                ("plain ", 2.0, false, 1.0),
                ("BIG", 3.0, true, 1.0),
                (" ", 2.0, false, 1.0),
                ("bold ", 2.0, false, 1.0),
                ("narrow", 2.0, false, 0.5),
                (" °", 2.0, false, 1.0)
            ]
        );
        assert_eq!(p[0][3].fmt.font, "arialbd.ttf");
        assert_eq!(p[0][2].fmt.font, "simplex.shx", "the group's font ends at its brace");
    }

    #[test]
    fn formatted_layout_places_runs_and_rules() {
        crate::font::register_styles([&crate::font::TextStyle::new("MT-SIMPLEX", "simplex.shx")]);
        let m = Shape::MText {
            pos: v2(0., 0.),
            height: 2.0,
            width: 0.0,
            rotation: 0.0,
            attach: 1,
            contents: r"ab{\H2x;\Lcd}ef".into(),
            style: "MT-Simplex".into(),
            line_spacing: 1.0,
        };
        let out = layout(&m);
        let texts: Vec<(String, f64, f64)> = out
            .iter()
            .filter_map(|s| match s {
                Shape::Text { value, pos, height, .. } => Some((value.clone(), pos.x, *height)),
                _ => None,
            })
            .collect();
        assert_eq!(texts.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(), vec!["ab", "cd", "ef"]);
        // Runs follow each other; the line's baseline sits one (tallest) height below the top.
        let w_ab = crate::font::text_width("ab", "MT-Simplex", 2.0, 1.0);
        assert!((texts[1].1 - w_ab).abs() < 1e-9 && texts[1].2 == 4.0);
        let Shape::Text { pos, .. } = &out.iter().find(|s| matches!(s, Shape::Text { .. })).unwrap() else { panic!() };
        assert!((pos.y + 4.0).abs() < 1e-9, "{pos:?}");
        assert_eq!(out.iter().filter(|s| matches!(s, Shape::Line { .. })).count(), 1, "underline under cd");
    }
}
