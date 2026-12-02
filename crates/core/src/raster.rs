//! Raster image files for IMAGE objects (PNG and JPEG).

/// Pixel size of an image file, read from its header.
pub fn pixel_size(path: &str) -> Option<(u32, u32)> {
    image::image_dimensions(path).ok()
}

/// An image's pixels as RGBA8, scaled down so neither side exceeds `max_side`.
pub fn load_rgba(path: &str, max_side: u32) -> Option<(u32, u32, Vec<u8>)> {
    let mut img = image::open(path).ok()?;
    if img.width() > max_side || img.height() > max_side {
        img = img.resize(max_side, max_side, image::imageops::FilterType::Triangle);
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some((w, h, rgba.into_raw()))
}

#[cfg(test)]
mod tests {
    use crate::command::Processor;
    use crate::document::Document;
    use crate::geom::{v2, Aabb};
    use crate::model::Shape;

    fn png(dir: &std::path::Path) -> String {
        std::fs::create_dir_all(dir).unwrap();
        let file = dir.join("photo.png");
        // 4×2 pixels: red on the left half, blue on the right, the top-left pixel green.
        let img = image::RgbImage::from_fn(4, 2, |x, y| match (x, y) {
            (0, 0) => image::Rgb([0, 200, 0]),
            (0..2, _) => image::Rgb([255, 0, 0]),
            _ => image::Rgb([0, 0, 255]),
        });
        img.save(&file).unwrap();
        file.display().to_string()
    }

    #[test]
    fn attach_transform_plot_and_dxf() {
        let dir = std::env::temp_dir().join(format!("lwk-image-{}", std::process::id()));
        let file = png(&dir);
        let mut doc = Document::default();
        let mut p = Processor::default();
        for t in ["imageattach", &file, "10,20", "40", "90"] {
            p.submit_text(t, &mut doc, None);
        }
        let e = doc.drawing().entities.values().next().expect("an image");
        let Shape::Image { pos, u, v, .. } = &e.shape else { panic!("{:?}", e.shape) };
        // Width 40 along +Y (rotated 90°), height 20 (aspect 2:4) along -X.
        assert!(
            pos.dist(v2(10., 20.)) < 1e-9 && u.dist(v2(0., 40.)) < 1e-9 && v.dist(v2(-20., 0.)) < 1e-9,
            "{u:?} {v:?}"
        );
        let b = e.shape.bbox();
        assert!(b.min.dist(v2(-10., 20.)) < 1e-9 && b.max.dist(v2(10., 60.)) < 1e-9, "{b:?}");

        // Mirroring keeps the picture readable from the front (u, v stay right-handed).
        let m = e.shape.transformed(&crate::xform::Affine2::mirror(v2(0., 0.), v2(0., 1.)));
        let Shape::Image { u, v, .. } = &m else { panic!() };
        assert!(u.cross(*v) > 0.0);

        // Plots: the picture is embedded in SVG and drawn as an XObject in PDF.
        let d = doc.drawing();
        let (job, _) = crate::plot::plot_model(
            d,
            Aabb::from_points(v2(-20., 0.), v2(20., 80.)),
            (210., 297.),
            Some(1.0),
            crate::plot::PlotOptions { styles: crate::plot::PlotStyles::None },
        );
        assert!(job.items.iter().any(|i| matches!(i, crate::plot::Item::Image { .. })));
        let svg = crate::plot::to_svg(&job);
        assert!(svg.contains("data:image/png;base64,iVBOR"), "{}", &svg[..svg.len().min(400)]);
        let pdf = crate::plot::to_pdf(&job);
        if let Ok(out) = std::env::var("LWK_PLOT") {
            std::fs::write(format!("{out}/image.svg"), &svg).unwrap();
            std::fs::write(format!("{out}/image.pdf"), &pdf).unwrap();
        }
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/XObject << /Im0 6 0 R >>") && text.contains("/Subtype /Image /Width 4 /Height 2"));

        // DXF round trip: IMAGE + IMAGEDEF keep the file and placement.
        let back = crate::dxf::read_dxf(crate::dxf::write_dxf(d).as_bytes()).unwrap().0;
        let img = back.entities.values().find(|e| matches!(e.shape, Shape::Image { .. })).unwrap();
        let Shape::Image { path, pos, u, v } = &img.shape else { unreachable!() };
        assert_eq!(path, &file);
        assert!(pos.dist(v2(10., 20.)) < 1e-6 && u.dist(v2(0., 40.)) < 1e-6 && v.dist(v2(-20., 0.)) < 1e-6);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
