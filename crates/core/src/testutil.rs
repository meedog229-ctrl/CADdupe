//! Test fixtures shared by the I/O round-trip tests.

use crate::document::Document;
use crate::geom::v2;
use crate::model::{Color, Drawing, HAlign, Layer, PolyVertex, Shape, VAlign};
use crate::nurbs;
use std::f64::consts::{PI, TAU};

/// A drawing with every shape type, awkward numbers, and non-default layer properties.
pub fn sample_drawing() -> Drawing {
    let mut doc = Document::default();
    let mut walls = Layer::new("Walls");
    walls.color = 1;
    walls.locked = true;
    walls.lineweight = 35;
    let w = doc.add_layer(walls);
    let mut hidden = Layer::new("Hidden stuff");
    hidden.on = false;
    hidden.plot = false;
    hidden.linetype = "DASHED".into();
    doc.drawing_mut_for_tests().ltscale = 2.5;
    doc.drawing_mut_for_tests()
        .linetypes
        .insert("MYDOTS".into(), crate::model::Linetype::new("MyDots", "Custom °", &[0.0, -1.25, 4.0, -1.25]));
    let hid = doc.add_layer(hidden);

    // Blocks: "Tag" holds a circle and an attribute definition; "Pair" nests two Tags.
    let l0 = doc.drawing().layer_zero();
    let attdef = Shape::AttDef {
        tag: "ID".into(),
        prompt: "Part number".into(),
        text: Box::new(Shape::Text {
            pos: v2(0., -2.),
            height: 1.0,
            rotation: 0.0,
            value: "P-0".into(),
            style: "Standard".into(),
            width_factor: 1.0,
            halign: HAlign::Center,
            valign: VAlign::Top,
        }),
        invisible: false,
    };
    let mut ring = crate::model::Entity::new(l0, Shape::Circle { center: v2(0., 0.), radius: 1.5 });
    ring.color = Color::ByBlock;
    let tag = crate::block::BlockDef {
        name: "Tag".into(),
        base: v2(0., 0.),
        entities: vec![ring, crate::model::Entity::new(l0, attdef)],
    };
    let nested = |x: f64| Shape::Insert {
        block: "Tag".into(),
        pos: v2(x, 0.),
        scale: v2(1., 1.),
        rotation: 0.0,
        attribs: vec![],
        cache: vec![],
    };
    let pair = crate::block::BlockDef {
        name: "Pair".into(),
        base: v2(2., 0.),
        entities: vec![crate::model::Entity::new(l0, nested(0.)), crate::model::Entity::new(l0, nested(4.))],
    };
    doc.drawing_mut_for_tests().blocks.insert("TAG".into(), tag);
    doc.drawing_mut_for_tests().blocks.insert("PAIR".into(), pair);
    let tag_text = |value: &str, pos| Shape::Text {
        pos,
        height: 1.0,
        rotation: 0.0,
        value: value.into(),
        style: "Standard".into(),
        width_factor: 1.0,
        halign: HAlign::Center,
        valign: VAlign::Top,
    };

    let mut notes = crate::font::TextStyle::new("Notes", "simplex.shx");
    (notes.width, notes.oblique) = (0.8, 15f64.to_radians());
    doc.drawing_mut_for_tests().text_styles.insert("NOTES".into(), notes);
    doc.drawing_mut_for_tests().dimstyles.insert(
        "ARCH".into(),
        crate::dim::DimStyle { name: "Arch".into(), scale: 2.0, decimals: 0, arrow: 3.0, ..Default::default() },
    );
    let dim = |kind, text: Option<&str>, style: &str| Shape::Dimension {
        kind,
        text: text.map(str::to_string),
        text_pos: None,
        style: style.into(),
        cache: vec![],
    };
    use crate::dim::DimKind;

    let shapes = vec![
        dim(DimKind::Linear { a: v2(0., 0.), b: v2(30., 12.), line: v2(5., -8.), angle: 0.0 }, None, "Standard"),
        dim(
            DimKind::Linear { a: v2(0., 0.), b: v2(30., 12.), line: v2(40., 0.), angle: std::f64::consts::FRAC_PI_2 },
            Some("<> max"),
            "Arch",
        ),
        dim(DimKind::Aligned { a: v2(0., 0.), b: v2(30., 12.), line: v2(-3., 8.) }, None, "Standard"),
        dim(DimKind::Angular { center: v2(0., 0.), a: v2(10., 0.), b: v2(5., 9.), arc: v2(12., 6.) }, None, "Standard"),
        dim(DimKind::Radius { center: v2(5., 5.), point: v2(7.5, 5.) }, None, "Standard"),
        dim(DimKind::Diameter { center: v2(5., 5.), point: v2(5., 7.5) }, Some("2 holes"), "Arch"),
        dim(
            DimKind::Ordinate { origin: v2(0., 0.), feature: v2(30., 12.), leader: v2(34., 25.), x_datum: true },
            None,
            "Standard",
        ),
        dim(DimKind::Leader { points: vec![v2(30., 12.), v2(36., 20.)] }, Some(r"Weld here\Pboth sides"), "Standard"),
        Shape::Insert {
            block: "Tag".into(),
            pos: v2(50., 50.),
            scale: v2(-2., 2.),
            rotation: 0.5,
            attribs: vec![crate::block::Attrib {
                tag: "ID".into(),
                text: tag_text("P-17", v2(50., 46.)),
                invisible: false,
            }],
            cache: vec![],
        },
        Shape::Insert {
            block: "Pair".into(),
            pos: v2(60., 50.),
            scale: v2(1., 3.),
            rotation: 0.0,
            attribs: vec![],
            cache: vec![],
        },
        Shape::Line { a: v2(0.1, 0.2), b: v2(1e6 + 0.123456789, -3.0) },
        Shape::Circle { center: v2(5., 5.), radius: 2.5 },
        Shape::Arc { center: v2(-3., 1.), radius: 1. / 3., start: 0.25, end: 5.5 },
        Shape::Polyline {
            vertices: vec![
                PolyVertex { p: v2(0., 0.), bulge: 0.0 },
                PolyVertex { p: v2(10., 0.), bulge: 0.41421356237 },
                PolyVertex { p: v2(10., 10.), bulge: -1.0 },
                PolyVertex { p: v2(0., 10.), bulge: 0.0 },
            ],
            closed: true,
            width: 0.5,
        },
        Shape::Ellipse { center: v2(20., 0.), major: v2(3., 4.), ratio: 0.4, start: 0.0, end: TAU },
        Shape::Ellipse { center: v2(20., 0.), major: v2(-2., 0.), ratio: 0.75, start: 1.0, end: 4.0 },
        Shape::Spline {
            curve: nurbs::interpolate(&[v2(0., 0.), v2(3., 7.), v2(9., -2.), v2(12., 4.)]).unwrap(),
            fit: vec![v2(0., 0.), v2(3., 7.), v2(9., -2.), v2(12., 4.)],
        },
        Shape::Spline {
            curve: nurbs::periodic(&[v2(0., 0.), v2(5., 0.), v2(5., 5.), v2(0., 5.)], 3).unwrap(),
            fit: vec![],
        },
        Shape::Point { p: v2(-7., -7.) },
        Shape::Hatch {
            loops: vec![
                vec![
                    PolyVertex { p: v2(0., -20.), bulge: 0.0 },
                    PolyVertex { p: v2(10., -20.), bulge: 0.5 },
                    PolyVertex { p: v2(10., -10.), bulge: 0.0 },
                ],
                vec![PolyVertex { p: v2(5., -18.), bulge: 1.0 }, PolyVertex { p: v2(6., -18.), bulge: 1.0 }],
            ],
            solid: false,
            pattern: "BRICK".into(),
            angle: 0.25,
            scale: 0.5,
            lines: crate::hatch::builtin_lines("BRICK", 0.25, 0.5).unwrap(),
            assoc: vec![],
        },
        Shape::Hatch {
            loops: vec![vec![
                PolyVertex { p: v2(20., -20.), bulge: 0.0 },
                PolyVertex { p: v2(30., -20.), bulge: 0.0 },
                PolyVertex { p: v2(25., -12.), bulge: 0.0 },
            ]],
            solid: true,
            pattern: "SOLID".into(),
            angle: 0.0,
            scale: 1.0,
            lines: vec![],
            assoc: vec![],
        },
        Shape::MText {
            pos: v2(30., 30.),
            height: 2.0,
            width: 40.0,
            rotation: 0.3,
            attach: 5,
            contents: format!(r"{{\fArial|b1;Title}}\PA long paragraph that wraps — {} ±1°", "x".repeat(300)),
            style: "Notes".into(),
            line_spacing: 1.25,
        },
        Shape::Text {
            pos: v2(1., 2.),
            height: 2.5,
            rotation: PI / 6.0,
            value: "Ø 12 ±0.1° — café".into(),
            style: "Standard".into(),
            width_factor: 0.8,
            halign: HAlign::Right,
            valign: VAlign::Top,
        },
        Shape::Text {
            pos: v2(1., -2.),
            height: 1.0,
            rotation: 0.0,
            value: "plain left baseline".into(),
            style: "Notes".into(),
            width_factor: 1.0,
            halign: HAlign::Left,
            valign: VAlign::Baseline,
        },
    ];
    for (i, s) in shapes.into_iter().enumerate() {
        let h = doc.add_shape(s);
        let mut e = doc.drawing().entities[&h].clone();
        match i % 3 {
            1 => {
                e.color = Color::Aci(3);
                e.linetype = Some("MyDots".into());
                e.ltscale = 0.5;
            }
            2 => {
                e.layer = hid;
                e.lineweight = 50;
            }
            _ => {}
        }
        doc.replace_entity(h, e);
    }
    // Paper space: a title line and a viewport on layout 1.
    doc.active_space = 1;
    doc.add_shape(Shape::Line { a: v2(10., 10.), b: v2(410., 10.) });
    doc.add_shape(Shape::Viewport {
        center: v2(150., 150.),
        width: 200.,
        height: 120.,
        view_center: v2(15., 5.),
        scale: 2.5,
        frozen: vec![],
    });
    // A second, portrait A4 layout with its own border and viewport.
    let l2 = doc.add_layout("Details");
    doc.update_layout(l2, |l| (l.width, l.height) = (210.0, 297.0));
    doc.active_space = l2;
    doc.add_shape(Shape::Line { a: v2(10., 10.), b: v2(200., 10.) });
    doc.add_shape(Shape::Viewport {
        center: v2(105., 150.),
        width: 150.,
        height: 150.,
        view_center: v2(50., 50.),
        scale: 5.0,
        frozen: vec![],
    });
    doc.active_space = 0;
    // A group of the first two model objects and a named view.
    let firsts: Vec<_> = doc.drawing().entities.iter().filter(|(_, e)| e.space == 0).map(|(h, _)| *h).take(2).collect();
    doc.set_group("Pair of things", Some(firsts));
    doc.set_view(
        "Detail A",
        Some(crate::model::NamedView {
            name: "Detail A".into(),
            center: v2(5., 5.),
            width: 40.0,
            height: 30.0,
            space: 0,
        }),
    );
    doc.set_current_layer(w);
    doc.drawing().clone()
}

/// `cargo test --release -p linework-core perf_10k -- --ignored --nocapture`
#[test]
#[ignore]
fn perf_10k() {
    use crate::snap::{find_snap, SnapModes};
    use std::time::Instant;
    let base = sample_drawing();
    let mut doc = Document::default();
    // 10k entities: the 11 sample shapes tiled over a 30×30 grid.
    for gx in 0..30 {
        for gy in 0..31 {
            for e in base.entities.values().filter(|e| e.shape.bbox().size().x < 1000.0) {
                let off = v2(gx as f64 * 40.0, gy as f64 * 40.0);
                let mut s = e.shape.clone();
                translate(&mut s, off);
                doc.add_shape(s);
            }
        }
    }
    let n = doc.drawing().entities.len();
    let t = Instant::now();
    let mut pts = 0;
    for e in doc.drawing().entities.values() {
        pts += e.shape.flatten(0.01).iter().map(Vec::len).sum::<usize>();
    }
    println!("{n} entities: flatten all at 0.01 tolerance in {:?} ({pts} points)", t.elapsed());
    let t = Instant::now();
    let (mut texts, mut gpts) = (0, 0);
    for e in doc.drawing().entities.values() {
        let lines: Vec<Shape> = match &e.shape {
            Shape::Text { .. } => vec![e.shape.clone()],
            Shape::MText { .. } => crate::mtext::layout(&e.shape),
            Shape::Dimension { cache, .. } => {
                cache.iter().filter(|s| matches!(s, Shape::Text { .. })).cloned().collect()
            }
            _ => vec![],
        };
        for l in lines {
            let g = l.text_geometry().unwrap();
            texts += 1;
            gpts += g.strokes.iter().map(Vec::len).sum::<usize>() + g.tri_vertices.len();
        }
    }
    println!("glyph geometry for {texts} text lines in {:?} ({gpts} points)", t.elapsed());
    let t = Instant::now();
    let mut hits = 0;
    for i in 0..1000 {
        let c = v2((i % 37) as f64 * 31.7, (i / 37) as f64 * 43.1);
        hits += find_snap(&doc, c, 2.0, SnapModes(u16::MAX), Some(v2(0., 0.))).is_some() as usize;
    }
    if let Ok(path) = std::env::var("LWK_DUMP10K") {
        let text = crate::dxf::write_dxf(doc.drawing());
        std::fs::write(&path, &text).unwrap();
        let t = Instant::now();
        let (back, _) = crate::dxf::read_dxf(text.as_bytes()).unwrap();
        println!("DXF {} KB: read {} entities in {:?}", text.len() / 1024, back.entities.len(), t.elapsed());
    }
    println!("1000 find_snap calls (all modes, incl. PER/TAN/INT): {:?} ({hits} hits)", t.elapsed());
    perf_edits(doc);
}

/// Whole-drawing editing operations at 10k entities.
#[cfg(test)]
fn perf_edits(mut doc: Document) {
    use crate::command::Processor;
    use std::time::Instant;
    let time = |label: &str, t: Instant| println!("{label:<44} {:>10.2?}", t.elapsed());
    let all = doc.drawing().extents_in(0).unwrap();

    let t = Instant::now();
    let boxes: usize = doc.drawing().entities.values().map(|e| e.shape.bbox().size().len() as usize).sum();
    time(&format!("bbox of every object ({boxes})"), t);
    let t = Instant::now();
    let moved: Vec<Shape> = doc
        .drawing()
        .entities
        .values()
        .map(|e| e.shape.transformed(&crate::xform::Affine2::translate(v2(5., 5.))))
        .collect();
    time(&format!("transform every object ({})", moved.len()), t);
    let t = Instant::now();
    let sel = doc.select_rect(all, false);
    time(&format!("window select ({} objects)", sel.len()), t);

    let mut p = Processor::default();
    doc.selection = sel.into_iter().collect();
    let t = Instant::now();
    p.run("MOVE", &mut doc);
    p.submit_text("0,0", &mut doc, None);
    p.submit_text("@5,5", &mut doc, None);
    time("MOVE everything", t);
    let t = Instant::now();
    doc.undo();
    time("undo", t);
    let t = Instant::now();
    doc.redo();
    time("redo", t);

    // A square among the tiles: hatching inside it should not cost the whole drawing.
    let sq = |x: f64, y: f64| crate::model::PolyVertex { p: v2(x, y), bulge: 0.0 };
    let vertices = vec![sq(605., 605.), sq(615., 605.), sq(615., 615.), sq(605., 615.)];
    doc.add_shape(Shape::Polyline { vertices, closed: true, width: 0.0 });
    for (label, pick) in [
        ("HATCH inside a small square", "610,610"),
        ("HATCH outside the drawing", "-50,-50"),
        ("HATCH in open space between tiles", "38,38"),
    ] {
        let t = Instant::now();
        p.run("HATCH", &mut doc);
        p.submit_text(pick, &mut doc, None);
        p.submit_text("", &mut doc, None);
        time(label, t);
        println!("    {:?}", p.log.iter().rev().find(|l| l.contains("oundary")));
    }

    let t = Instant::now();
    let text = crate::dxf::write_dxf(doc.drawing());
    time(&format!("DXF write ({} KB)", text.len() / 1024), t);

    let dir = std::env::temp_dir().join(format!("lwk-perf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("p.lwk");
    let t = Instant::now();
    crate::store::save(doc.drawing(), &doc.settings, &path).unwrap();
    time("native save", t);
    let t = Instant::now();
    let (d, _) = crate::store::load(&path).unwrap();
    time("native load", t);
    let t = Instant::now();
    let doc2 = Document::new(d);
    time("open document (resolve + R-tree build)", t);
    let _ = std::fs::remove_dir_all(&dir);

    let t = Instant::now();
    let (job, _) = crate::plot::plot_model(
        doc2.drawing(),
        all,
        (420.0, 297.0),
        None,
        crate::plot::PlotOptions { styles: crate::plot::PlotStyles::None },
    );
    time("plot model", t);
    let t = Instant::now();
    let pdf = crate::plot::to_pdf(&job);
    time(&format!("PDF ({} KB)", pdf.len() / 1024), t);
}

#[cfg(test)]
fn translate(s: &mut Shape, d: crate::geom::Vec2) {
    match s {
        Shape::Line { a, b } => {
            *a += d;
            *b += d;
        }
        Shape::Circle { center, .. } | Shape::Arc { center, .. } | Shape::Ellipse { center, .. } => *center += d,
        Shape::Polyline { vertices, .. } => vertices.iter_mut().for_each(|v| v.p += d),
        Shape::Spline { curve, fit } => {
            curve.ctrl.iter_mut().for_each(|p| *p += d);
            fit.iter_mut().for_each(|p| *p += d);
        }
        Shape::Point { p } | Shape::Image { pos: p, .. } => *p += d,
        Shape::Text { pos, .. } | Shape::MText { pos, .. } | Shape::Insert { pos, .. } => *pos += d,
        Shape::Dimension { kind, .. } => kind.points_mut().into_iter().for_each(|p| *p += d),
        Shape::Viewport { center, .. } => *center += d,
        Shape::Hatch { loops, lines, .. } => {
            loops.iter_mut().flatten().for_each(|v| v.p += d);
            lines.iter_mut().for_each(|l| l.base += d);
        }
        Shape::AttDef { text, .. } => translate(text, d),
    }
}

/// `LWK_PLOT=dir cargo test -p linework-core plot_sample -- --ignored` writes model and
/// layout plots of the sample drawing as PDF and SVG for checking in other tools.
#[test]
#[ignore]
fn plot_sample() {
    use crate::plot::*;
    let dir = std::path::PathBuf::from(std::env::var("LWK_PLOT").expect("set LWK_PLOT"));
    let mut d = sample_drawing();
    d.resolve_all();
    let area = d.extents_in(0).unwrap();
    let (job, _) = plot_model(
        &d,
        crate::geom::Aabb::from_points(area.min, crate::geom::v2(80., 60.)),
        (420.0, 297.0),
        None,
        PlotOptions { styles: crate::plot::PlotStyles::None },
    );
    std::fs::write(dir.join("model.pdf"), to_pdf(&job)).unwrap();
    std::fs::write(dir.join("model.svg"), to_svg(&job)).unwrap();
    let job = plot_layout(&d, 1, PlotOptions { styles: crate::plot::PlotStyles::None }).unwrap();
    std::fs::write(dir.join("layout.pdf"), to_pdf(&job)).unwrap();
    std::fs::write(dir.join("layout.svg"), to_svg(&job)).unwrap();
}
