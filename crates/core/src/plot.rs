//! Plotting: model space at a scale, or a layout at 1:1, to SVG or PDF.
//!
//! A [`PlotJob`] is a list of device-independent items in paper millimetres (origin
//! bottom-left, y up). Both backends consume the same items; viewport contents are clipped
//! by the output format's own clip paths, so no geometry needs cutting.

use crate::geom::{v2, Aabb, Vec2};
use crate::layout::{fit_scale, viewport_matrix, viewport_rect};
use crate::model::{aci_rgb, Color, Drawing, Entity, Shape};
use crate::xform::Affine2;
use std::fmt::Write as _;

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Path {
        pts: Vec<Vec2>,
        width: f64,
        rgb: [u8; 3],
    },
    Dot {
        p: Vec2,
        width: f64,
        rgb: [u8; 3],
    },
    /// Filled loops. Even-odd (hatches, glyphs: nested loops are holes) or nonzero (pieces
    /// of a wide polyline, all counter-clockwise, so overlaps stay filled and no seams show).
    Fill {
        loops: Vec<Vec<Vec2>>,
        rgb: [u8; 3],
        even_odd: bool,
    },
    /// Invisible text (for search and copy) over the visible glyphs: `origin` is the
    /// baseline-left corner, `width` the text box width.
    Text {
        origin: Vec2,
        angle: f64,
        height: f64,
        width: f64,
        value: String,
        rgb: [u8; 3],
    },
    /// A raster image (IMAGE): the file at `path` stretched over the parallelogram with
    /// corner `pos` (the image's bottom-left) and edges `u` (along the bottom) and `v` (up).
    Image {
        path: String,
        pos: Vec2,
        u: Vec2,
        v: Vec2,
    },
    ClipBegin(Aabb),
    ClipEnd,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlotJob {
    pub width: f64,
    pub height: f64,
    pub items: Vec<Item>,
}

/// Color-dependent plot styles, like a CAD program's .ctb tables: what each palette color
/// prints as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlotStyles {
    /// Colors as drawn (white prints black on white paper).
    #[default]
    None,
    /// Everything black.
    Monochrome,
    /// Each color as the gray of its brightness.
    Grayscale,
    /// The drawing's pen table (`PENS`): per color an output color, lineweight and screening.
    Pens,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotOptions {
    pub styles: PlotStyles,
}

/// Paper ink color and pen width (mm) for an object of palette color `index` drawn with
/// lineweight `lw`, under the plot style table.
fn pen(d: &Drawing, index: u8, lw: f64, styles: PlotStyles) -> ([u8; 3], f64) {
    let natural = if index == 7 { [0, 0, 0] } else { aci_rgb(index) };
    match styles {
        PlotStyles::None => (natural, lw),
        PlotStyles::Monochrome => ([0, 0, 0], lw),
        PlotStyles::Grayscale => {
            let [r, g, b] = natural;
            let y = (0.299 * r as f64 + 0.587 * g as f64 + 0.114 * b as f64).round() as u8;
            ([y, y, y], lw)
        }
        PlotStyles::Pens => {
            let Some(p) = d.pens.get(&index) else { return (natural, lw) };
            let base = match p.color {
                Some(0) => [0, 0, 0],
                Some(c) => pen(d, c, lw, PlotStyles::None).0,
                None => natural,
            };
            // Screening blends toward white paper (100 % = full ink).
            let s = p.screening.min(100) as f64 / 100.0;
            let screened = base.map(|c| (255.0 - (255.0 - c as f64) * s).round() as u8);
            (screened, p.lineweight.unwrap_or(lw))
        }
    }
}

struct Emitter<'a> {
    d: &'a Drawing,
    m: Affine2,
    /// Paper millimetres per drawing unit (for flattening tolerance and text sizes).
    k: f64,
    opts: PlotOptions,
    out: Vec<Item>,
    /// Layers frozen in the viewport being plotted.
    frozen: Vec<crate::model::Handle>,
}

impl Emitter<'_> {
    fn tol(&self) -> f64 {
        0.01 / self.k // 0.01 mm on paper
    }

    fn entity(&mut self, e: &Entity, color: u8, lw_mm: f64) {
        let (rgb, lw_mm) = pen(self.d, color, lw_mm, self.opts.styles);
        let m = self.m;
        match &e.shape {
            Shape::Insert { cache, attribs, .. } => {
                for c in cache {
                    let Some(cc) = self.d.child_color(e, c) else { continue };
                    let clw = match c.lineweight {
                        crate::model::LW_BYBLOCK => lw_mm,
                        _ => self.d.effective_lineweight(c) as f64 / 100.0,
                    };
                    self.entity(c, cc, clw);
                }
                for a in attribs.iter().filter(|a| !a.invisible) {
                    self.text(&a.text, rgb, lw_mm);
                }
            }
            Shape::Dimension { cache, .. } => {
                for c in cache {
                    self.shape(c, rgb, lw_mm, &(vec![], 1.0));
                }
            }
            _ => {
                let pattern = self.d.effective_pattern(e);
                self.shape(&e.shape, rgb, lw_mm, &pattern);
            }
        }
        let _ = m;
    }

    fn shape(&mut self, s: &Shape, rgb: [u8; 3], lw: f64, pattern: &(Vec<f64>, f64)) {
        let m = self.m;
        match s {
            Shape::Text { .. } => self.text(s, rgb, lw),
            Shape::MText { .. } => {
                for line in crate::mtext::layout(s) {
                    match line {
                        Shape::Line { a, b } => self.path(vec![a, b], lw, rgb), // underline etc.
                        _ => self.text(&line, rgb, lw),
                    }
                }
            }
            Shape::AttDef { .. } => {
                if let Some(t) = s.attdef_display() {
                    self.text(&t, rgb, lw);
                }
            }
            Shape::Point { p } => self.out.push(Item::Dot { p: m.apply(*p), width: lw.max(0.25), rgb }),
            Shape::Image { path, pos, u, v } => self.out.push(Item::Image {
                path: path.clone(),
                pos: m.apply(*pos),
                u: m.apply_vec(*u),
                v: m.apply_vec(*v),
            }),
            // Wide polylines plot as filled pieces, each its own fill (they overlap at joins).
            Shape::Polyline { width, .. } if *width > 0.0 => {
                let loops = s
                    .width_band()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|piece| {
                        let mut l: Vec<Vec2> = piece.into_iter().map(|p| m.apply(p)).collect();
                        if crate::hatch::polygon_area(&l) < 0.0 {
                            l.reverse();
                        }
                        l
                    })
                    .collect();
                self.out.push(Item::Fill { loops, rgb, even_odd: false });
            }
            Shape::Hatch { solid, lines, .. } => {
                let polys = s.hatch_polygons();
                if *solid {
                    self.out.push(Item::Fill {
                        loops: polys.iter().map(|l| l.iter().map(|p| m.apply(*p)).collect()).collect(),
                        rgb,
                        even_odd: true,
                    });
                } else if let Some(segs) = crate::hatch::pattern_segments(&polys, lines, 500_000) {
                    for seg in segs {
                        self.path(seg, lw, rgb);
                    }
                }
            }
            _ => {
                let (pat, scale) = pattern;
                for path in s.flatten(self.tol()) {
                    if pat.is_empty() {
                        self.path(path, lw, rgb);
                    } else {
                        for piece in crate::linetype::apply_pattern(&path, pat, *scale) {
                            self.path(piece, lw, rgb);
                        }
                    }
                }
            }
        }
    }

    fn path(&mut self, pts: Vec<Vec2>, width: f64, rgb: [u8; 3]) {
        let m = self.m;
        match pts.len() {
            0 => {}
            1 => self.out.push(Item::Dot { p: m.apply(pts[0]), width: width.max(0.25), rgb }),
            _ => self.out.push(Item::Path { pts: pts.into_iter().map(|p| m.apply(p)).collect(), width, rgb }),
        }
    }

    /// Text plots as its glyphs (stroked or filled, exactly as on screen), followed by an
    /// invisible text run over the same box so the words stay searchable and copyable.
    fn text(&mut self, s: &Shape, rgb: [u8; 3], lw: f64) {
        let Some(f) = s.text_frame() else { return };
        let Shape::Text { value, .. } = s else { return };
        let m = self.m;
        if let Some(g) = s.text_geometry() {
            for stroke in g.strokes {
                self.path(stroke, lw, rgb);
            }
            if !g.contours.is_empty() {
                self.out.push(Item::Fill {
                    loops: g.contours.iter().map(|l| l.iter().map(|p| m.apply(*p)).collect()).collect(),
                    rgb,
                    even_odd: true,
                });
            }
        }
        self.out.push(Item::Text {
            origin: m.apply(f.origin),
            angle: m.apply_vec(f.dir).angle(),
            height: f.height * self.k,
            width: f.width * self.k,
            value: value.clone(),
            rgb,
        });
    }

    /// Every plottable entity of a space, in drawing order (hatches first).
    fn space(&mut self, space: u32) {
        let d = self.d;
        let mut ents: Vec<&Entity> = d
            .entities
            .values()
            .filter(|e| {
                e.space == space
                    && d.is_visible(e)
                    && d.entity_layer(e).is_none_or(|l| l.plot)
                    && !self.frozen.contains(&e.layer)
            })
            .collect();
        ents.sort_by_key(|e| !matches!(e.shape, Shape::Hatch { .. }));
        for e in ents {
            let lw = d.effective_lineweight(e) as f64 / 100.0;
            self.entity(e, d.effective_color(e), lw);
        }
    }
}

impl Drawing {
    /// Color of an entity nested in a block reference, or None if its layer hides it.
    /// Objects on layer 0 take the reference's layer; ByBlock takes the reference's color.
    pub fn child_color(&self, parent: &Entity, child: &Entity) -> Option<u8> {
        let layer = self.layers.get(&child.layer);
        let on_zero = layer.is_none_or(|l| l.name == "0");
        if !on_zero && !layer.is_some_and(|l| l.is_visible()) {
            return None;
        }
        Some(match child.color {
            Color::Aci(i) => i,
            Color::ByBlock => self.effective_color(parent),
            Color::ByLayer if on_zero => self.layers.get(&parent.layer).map_or(7, |l| l.color),
            Color::ByLayer => layer.map_or(7, |l| l.color),
        })
    }
}

/// Plot model space: `area` (drawing units) onto a `paper` sheet (mm) with a 10 mm margin,
/// at `scale` paper mm per unit, or fitted when `scale` is None. Returns the job and the
/// scale used.
pub fn plot_model(d: &Drawing, area: Aabb, paper: (f64, f64), scale: Option<f64>, opts: PlotOptions) -> (PlotJob, f64) {
    let margin = 10.0;
    let (pw, ph) = (paper.0 - 2.0 * margin, paper.1 - 2.0 * margin);
    let k = scale.unwrap_or_else(|| fit_scale(area, pw, ph));
    let m = viewport_matrix(v2(paper.0 / 2.0, paper.1 / 2.0), area.center(), k);
    let mut em = Emitter { d, m, k, opts, out: vec![], frozen: vec![] };
    em.out.push(Item::ClipBegin(Aabb::from_points(v2(margin, margin), v2(paper.0 - margin, paper.1 - margin))));
    em.space(crate::layout::MODEL);
    em.out.push(Item::ClipEnd);
    (PlotJob { width: paper.0, height: paper.1, items: em.out }, k)
}

/// Plot a layout at 1:1: its paper-space objects plus model space through each viewport.
pub fn plot_layout(d: &Drawing, layout_id: u32, opts: PlotOptions) -> Option<PlotJob> {
    let l = d.layouts.iter().find(|l| l.id == layout_id)?;
    let mut em = Emitter { d, m: Affine2::IDENTITY, k: 1.0, opts, out: vec![], frozen: vec![] };
    for e in d.entities.values().filter(|e| e.space == layout_id && d.is_visible(e)) {
        if let Shape::Viewport { center, width, height, view_center, scale, frozen } = &e.shape {
            em.m = viewport_matrix(*center, *view_center, *scale);
            em.k = *scale;
            em.frozen = frozen.clone();
            em.out.push(Item::ClipBegin(viewport_rect(*center, *width, *height)));
            em.space(crate::layout::MODEL);
            em.out.push(Item::ClipEnd);
            em.frozen.clear();
        }
    }
    em.m = Affine2::IDENTITY;
    em.k = 1.0;
    em.space(layout_id);
    Some(PlotJob { width: l.width, height: l.height, items: em.out })
}

// ---------------------------------------------------------------------- SVG

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

fn esc_xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn to_svg(job: &PlotJob) -> String {
    let h = job.height;
    let f = |v: f64| format!("{:.4}", v).trim_end_matches('0').trim_end_matches('.').to_string();
    let pt = |p: &Vec2| format!("{},{}", f(p.x), f(h - p.y));
    let mut s = String::new();
    let _ = write!(
        s,
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}mm\" height=\"{hh}mm\" viewBox=\"0 0 {w} {hh}\">\n<rect width=\"100%\" height=\"100%\" fill=\"white\"/>\n",
        w = f(job.width),
        hh = f(h)
    );
    let mut clip_id = 0;
    for it in &job.items {
        match it {
            Item::Path { pts, width, rgb } => {
                let d: Vec<String> = pts.iter().map(&pt).collect();
                let _ = writeln!(
                    s,
                    "<path d=\"M{}\" fill=\"none\" stroke=\"{}\" stroke-width=\"{}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/>",
                    d.join(" L"),
                    hex(*rgb),
                    f(*width)
                );
            }
            Item::Dot { p, width, rgb } => {
                let _ = writeln!(
                    s,
                    "<circle cx=\"{}\" cy=\"{}\" r=\"{}\" fill=\"{}\"/>",
                    f(p.x),
                    f(h - p.y),
                    f(width / 2.0),
                    hex(*rgb)
                );
            }
            Item::Fill { loops, rgb, even_odd } => {
                let d: String = loops
                    .iter()
                    .filter(|l| !l.is_empty())
                    .map(|l| format!("M{}Z", l.iter().map(&pt).collect::<Vec<_>>().join(" L")))
                    .collect();
                let _ = writeln!(
                    s,
                    "<path d=\"{d}\" fill=\"{}\" fill-rule=\"{}\" stroke=\"none\"/>",
                    hex(*rgb),
                    if *even_odd { "evenodd" } else { "nonzero" }
                );
            }
            Item::Text { origin, angle, height, width, value, rgb } => {
                // Transparent: the visible glyphs are paths. A monospace face stretched to the
                // box keeps selection highlights where the words are.
                let _ = writeln!(
                    s,
                    "<text x=\"{x}\" y=\"{y}\" transform=\"rotate({r} {x} {y})\" font-family=\"monospace\" font-size=\"{fs}\" textLength=\"{tl}\" lengthAdjust=\"spacingAndGlyphs\" fill=\"{c}\" fill-opacity=\"0\" xml:space=\"preserve\">{t}</text>",
                    x = f(origin.x),
                    y = f(h - origin.y),
                    r = f(-angle.to_degrees()),
                    fs = f(height * 1.4),
                    tl = f(*width),
                    c = hex(*rgb),
                    t = esc_xml(value)
                );
            }
            Item::ClipBegin(r) => {
                clip_id += 1;
                let _ = writeln!(
                    s,
                    "<clipPath id=\"c{clip_id}\"><rect x=\"{}\" y=\"{}\" width=\"{}\" height=\"{}\"/></clipPath><g clip-path=\"url(#c{clip_id})\">",
                    f(r.min.x),
                    f(h - r.max.y),
                    f(r.size().x),
                    f(r.size().y)
                );
            }
            Item::Image { path, pos, u, v } => {
                let Some((mime, bytes)) = image_file(path) else { continue };
                // A 1×1 image mapped onto the parallelogram; SVG's y axis points down.
                let top = *pos + *v;
                let _ = writeln!(
                    s,
                    "<image width=\"1\" height=\"1\" preserveAspectRatio=\"none\" transform=\"matrix({} {} {} {} {} {})\" href=\"data:{mime};base64,{}\"/>",
                    f(u.x),
                    f(-u.y),
                    f(-v.x),
                    f(v.y),
                    f(top.x),
                    f(h - top.y),
                    base64(&bytes)
                );
            }
            Item::ClipEnd => s.push_str("</g>\n"),
        }
    }
    s.push_str("</svg>\n");
    s
}

/// An image file's bytes and MIME type, if it is a PNG or JPEG that can be read.
fn image_file(path: &str) -> Option<(&'static str, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    let mime = match image::guess_format(&bytes).ok()? {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        _ => return None,
    };
    Some((mime, bytes))
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            s.push(if i <= c.len() { A[(n >> shift & 63) as usize] as char } else { '=' });
        }
    }
    s
}

// ---------------------------------------------------------------------- PDF

const PT: f64 = 72.0 / 25.4;

/// Windows-1252 bytes for the PDF's WinAnsiEncoding (unmappable characters become '?').
fn win_ansi(s: &str) -> Vec<u8> {
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ',
    ];
    s.chars()
        .map(|c| match c {
            '⌀' => 0xD8, // diameter sign → Ø
            c if (c as u32) < 0x80 => c as u8,
            c if (0xA0..=0xFF).contains(&(c as u32)) => c as u8,
            c => HIGH.iter().position(|&h| h == c).map_or(b'?', |i| 0x80 + i as u8),
        })
        .collect()
}

fn pdf_string(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![b'('];
    for &b in bytes {
        if matches!(b, b'(' | b')' | b'\\') {
            out.push(b'\\');
        }
        out.push(b);
    }
    out.push(b')');
    out
}

pub fn to_pdf(job: &PlotJob) -> Vec<u8> {
    let n = |v: f64| {
        let s = format!("{:.3}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    let p = |q: &Vec2| format!("{} {}", n(q.x * PT), n(q.y * PT));
    let col = |rgb: [u8; 3]| {
        format!("{} {} {}", n(rgb[0] as f64 / 255.0), n(rgb[1] as f64 / 255.0), n(rgb[2] as f64 / 255.0))
    };
    let mut c: Vec<u8> = b"1 J 1 j\n".to_vec();
    // Image XObjects: (width, height, RGB8 pixels compressed), one per drawn image.
    let mut images: Vec<(u32, u32, Vec<u8>)> = vec![];
    let mut image_ids: std::collections::HashMap<&str, usize> = Default::default();
    for it in &job.items {
        match it {
            Item::Path { pts, width, rgb } => {
                let mut s = format!("{} w {} RG {} m", n(width * PT), col(*rgb), p(&pts[0]));
                for q in &pts[1..] {
                    let _ = write!(s, " {} l", p(q));
                }
                s.push_str(" S\n");
                c.extend_from_slice(s.as_bytes());
            }
            Item::Dot { p: q, width, rgb } => {
                // A zero-length line with round caps is a dot.
                c.extend_from_slice(
                    format!("{} w {} RG {} m {} l S\n", n(width * PT), col(*rgb), p(q), p(q)).as_bytes(),
                );
            }
            Item::Fill { loops, rgb, even_odd } => {
                let mut s = format!("{} rg", col(*rgb));
                for l in loops.iter().filter(|l| !l.is_empty()) {
                    let _ = write!(s, " {} m", p(&l[0]));
                    for q in &l[1..] {
                        let _ = write!(s, " {} l", p(q));
                    }
                    s.push_str(" h");
                }
                s.push_str(if *even_odd { " f*\n" } else { " f\n" });
                c.extend_from_slice(s.as_bytes());
            }
            Item::Text { origin, angle, height, width, value, rgb } => {
                // Invisible (render mode 3) Courier over the glyphs: advance 0.6 em, size from
                // the cap height, horizontal scaling (Tz) to span the model's box width.
                let size = height / 0.6 * PT;
                let count = value.chars().count().max(1) as f64;
                let tz = 100.0 * (width * PT) / (0.6 * size * count);
                let (sn, cs) = angle.sin_cos();
                c.extend_from_slice(
                    format!(
                        "BT 3 Tr {} rg /F1 {} Tf {} Tz {} {} {} {} {} {} Tm ",
                        col(*rgb),
                        n(size),
                        n(tz),
                        n(cs),
                        n(sn),
                        n(-sn),
                        n(cs),
                        n(origin.x * PT),
                        n(origin.y * PT)
                    )
                    .as_bytes(),
                );
                c.extend(pdf_string(&win_ansi(value)));
                c.extend_from_slice(b" Tj ET\n");
            }
            Item::ClipBegin(r) => {
                c.extend_from_slice(
                    format!(
                        "q {} {} {} {} re W n\n",
                        n(r.min.x * PT),
                        n(r.min.y * PT),
                        n(r.size().x * PT),
                        n(r.size().y * PT)
                    )
                    .as_bytes(),
                );
            }
            Item::Image { path, pos, u, v } => {
                let id = match image_ids.get(path.as_str()) {
                    Some(&id) => id,
                    None => {
                        let Ok(img) = image::open(path) else { continue };
                        let rgb = img.to_rgb8();
                        let (w, hh) = rgb.dimensions();
                        images.push((w, hh, miniz_oxide::deflate::compress_to_vec_zlib(rgb.as_raw(), 6)));
                        image_ids.insert(path, images.len() - 1);
                        images.len() - 1
                    }
                };
                c.extend_from_slice(
                    format!(
                        "q {} {} {} {} {} cm /Im{id} Do Q\n",
                        n(u.x * PT),
                        n(u.y * PT),
                        n(v.x * PT),
                        n(v.y * PT),
                        p(pos)
                    )
                    .as_bytes(),
                );
            }
            Item::ClipEnd => c.extend_from_slice(b"Q\n"),
        }
    }
    let content = miniz_oxide::deflate::compress_to_vec_zlib(&c, 6);

    let mut out: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets = vec![];
    let mut obj = |out: &mut Vec<u8>, body: &[u8]| {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", offsets.len()).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    };
    obj(&mut out, b"<< /Type /Catalog /Pages 2 0 R >>");
    obj(&mut out, b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    obj(
        &mut out,
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources << /Font << /F1 5 0 R >>{} >> /Contents 4 0 R >>",
            n(job.width * PT),
            n(job.height * PT),
            if images.is_empty() {
                String::new()
            } else {
                // The image objects follow the font (object 5).
                let refs: String = (0..images.len()).map(|i| format!(" /Im{i} {} 0 R", 6 + i)).collect();
                format!(" /XObject <<{refs} >>")
            }
        )
        .as_bytes(),
    );
    let mut stream = format!("<< /Length {} /Filter /FlateDecode >>\nstream\n", content.len()).into_bytes();
    stream.extend_from_slice(&content);
    stream.extend_from_slice(b"\nendstream");
    obj(&mut out, &stream);
    obj(&mut out, b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>");
    for (w, hh, data) in &images {
        let mut s = format!(
            "<< /Type /XObject /Subtype /Image /Width {w} /Height {hh} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} /Filter /FlateDecode >>\nstream\n",
            data.len()
        )
        .into_bytes();
        s.extend_from_slice(data);
        s.extend_from_slice(b"\nendstream");
        obj(&mut out, &s);
    }
    obj(&mut out, b"<< /Producer (LineWork) >>");
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R /Info {} 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1,
            offsets.len()
        )
        .as_bytes(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Document;

    fn drawing() -> Drawing {
        let mut doc = Document::default();
        doc.add_shape(Shape::Line { a: v2(0., 0.), b: v2(100., 0.) });
        doc.add_shape(Shape::Circle { center: v2(50., 25.), radius: 20. });
        doc.add_shape(Shape::Text {
            pos: v2(10., 40.),
            height: 5.0,
            rotation: 0.0,
            value: "Ø50 (x)".into(),
            style: "Standard".into(),
            width_factor: 1.0,
            halign: crate::model::HAlign::Left,
            valign: crate::model::VAlign::Baseline,
        });
        doc.active_space = 1;
        doc.add_shape(Shape::Viewport {
            center: v2(210., 148.5),
            width: 300.,
            height: 200.,
            view_center: v2(50., 25.),
            scale: 2.0,
            frozen: vec![],
        });
        doc.drawing().clone()
    }

    #[test]
    fn model_plot_scales_and_centers() {
        let d = drawing();
        let area = d.extents().unwrap();
        let (job, k) =
            plot_model(&d, area, (420.0, 297.0), Some(1.0), PlotOptions { styles: crate::plot::PlotStyles::None });
        assert_eq!(k, 1.0);
        let Item::Path { pts, width, rgb } = &job.items[1] else { panic!("{:?}", job.items[1]) };
        // 100 units at 1:1 → 100 mm, centred on the sheet; default lineweight 0.25 mm; white → black.
        assert!((pts[1].x - pts[0].x - 100.0).abs() < 1e-9);
        assert!((pts[0].x + pts[1].x - 420.0).abs() < 1e-9);
        assert_eq!((*width, *rgb), (0.25, [0, 0, 0]));
        let (_, fit) =
            plot_model(&d, area, (420.0, 297.0), None, PlotOptions { styles: crate::plot::PlotStyles::Monochrome });
        assert!((fit - 4.0).abs() < 1e-9, "100 units fit in 400 mm: {fit}");
    }

    #[test]
    fn layout_plot_clips_viewports_and_outputs_parse() {
        let d = drawing();
        let job = plot_layout(&d, 1, PlotOptions { styles: crate::plot::PlotStyles::None }).unwrap();
        assert!(matches!(job.items[0], Item::ClipBegin(_)));
        // Model line through the viewport at 2:1: model (0,0) → paper (210 − 100, 148.5 − 50).
        let Item::Path { pts, .. } = &job.items[1] else { panic!() };
        assert!(pts[0].dist(v2(110., 98.5)) < 1e-9);
        assert!(job.items.iter().any(|i| matches!(i, Item::ClipEnd)));
        let svg = to_svg(&job);
        assert!(svg.contains("clip-path") && svg.contains("Ø50 (x)") && svg.ends_with("</svg>\n"));
        let pdf = to_pdf(&job);
        assert!(pdf.starts_with(b"%PDF-1.4") && pdf.ends_with(b"%%EOF\n"));
        // The xref offsets point at the objects.
        let tail = String::from_utf8_lossy(&pdf[pdf.len() - 40..]).to_string();
        let xref_at: usize = tail.rsplit("startxref\n").next().unwrap().lines().next().unwrap().parse().unwrap();
        assert!(pdf[xref_at..].starts_with(b"xref"));
        assert_eq!(win_ansi("Ø ° ± ⌀ €"), vec![0xD8, b' ', 0xB0, b' ', 0xB1, b' ', 0xD8, b' ', 0x80]);
        assert_eq!(pdf_string(b"a(b)\\"), b"(a\\(b\\)\\\\)".to_vec());
    }
}
