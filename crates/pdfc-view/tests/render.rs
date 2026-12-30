//! Small pages whose pixels are known.
#![allow(clippy::unwrap_used)]
use pdfc_view::{Bitmap, Document, Error, RenderOptions};
use std::fmt::Write;
use std::sync::Arc;
use std::time::Duration;

/// A page of 100 by 100 points. `objects` are numbered from 5 on; without
/// `table` there is no cross-reference table.
fn file(resources: &str, content: &str, objects: &[&str], table: bool) -> Vec<u8> {
    let stream = format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let page = format!(
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {resources} >> >>"
    );
    let first = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &page,
        &stream,
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut places = Vec::new();
    for (i, o) in first.iter().chain(objects).enumerate() {
        places.push(out.len());
        write!(out, "{} 0 obj\n{o}\nendobj\n", i + 1).unwrap();
    }
    let at = out.len();
    let n = places.len() + 1;
    if table {
        write!(out, "xref\n0 {n}\n0000000000 65535 f \n").unwrap();
        for p in places {
            writeln!(out, "{p:010} 00000 n ").unwrap();
        }
    }
    write!(
        out,
        "trailer\n<< /Size {n} /Root 1 0 R >>\nstartxref\n{at}\n%%EOF\n"
    )
    .unwrap();
    out.into_bytes()
}

fn draw(file: Vec<u8>, side: u32, options: &RenderOptions) -> Bitmap {
    let doc = Arc::new(Document::open(file).unwrap());
    let page = doc.page(1).unwrap();
    doc.render(&page, side, side, options).unwrap()
}

fn plain(resources: &str, content: &str, objects: &[&str]) -> Bitmap {
    draw(
        file(resources, content, objects, true),
        100,
        &RenderOptions::default(),
    )
}

/// The pixel at `x`, `y` points from the lower left corner.
fn at(image: &Bitmap, x: u32, y: u32) -> [u8; 3] {
    let scale = image.width / 100;
    let row = image.height - 1 - y * scale;
    let i = (row * image.width + x * scale) as usize * 3;
    [image.rgb[i], image.rgb[i + 1], image.rgb[i + 2]]
}

const WHITE: [u8; 3] = [255; 3];
const RED: [u8; 3] = [255, 0, 0];

#[test]
fn fills_what_is_inside() {
    let image = plain(
        "",
        "1 0 0 rg 10 10 30 30 re f 0 0 1 rg 50 50 m 90 50 l 90 90 l h f",
        &[],
    );
    assert_eq!(at(&image, 10, 10), RED);
    assert_eq!(at(&image, 39, 39), RED);
    assert_eq!(at(&image, 40, 39), WHITE);
    assert_eq!(at(&image, 85, 55), [0, 0, 255]);
    assert_eq!(at(&image, 55, 85), WHITE);
}

#[test]
fn covers_parts_of_pixels() {
    let image = plain("", "10.5 10 20 20 re f", &[]);
    let edge = at(&image, 10, 15)[0];
    assert!((126..=129).contains(&edge), "{edge}");
}

#[test]
fn even_odd_leaves_holes() {
    let content = "1 0 0 rg 10 10 80 80 re 30 30 40 40 re f*";
    let image = plain("", content, &[]);
    assert_eq!(at(&image, 50, 50), WHITE);
    assert_eq!(at(&image, 20, 50), RED);
}

#[test]
fn clips_and_restores() {
    let content = "q 20 20 20 20 re W n 1 0 0 rg 0 0 100 100 re f Q 0 1 0 rg 60 60 20 20 re f";
    let image = plain("", content, &[]);
    assert_eq!(at(&image, 25, 25), RED);
    assert_eq!(at(&image, 50, 50), WHITE);
    assert_eq!(at(&image, 65, 65), [0, 255, 0]);
}

#[test]
fn blends_with_what_is_there() {
    let states = "/ExtGState << /M << /BM /Multiply >> /H << /ca 0.5 >> >>";
    let content =
        "1 1 0 rg 0 0 50 100 re f /M gs 0 1 1 rg 0 0 100 50 re f /H gs 0 g 60 60 20 20 re f";
    let image = plain(states, content, &[]);
    assert_eq!(at(&image, 25, 25), [0, 255, 0]);
    assert_eq!(at(&image, 75, 25), [0, 255, 255]);
    let half = at(&image, 70, 70)[0];
    assert!((126..=129).contains(&half), "{half}");
}

#[test]
fn tiles_a_pattern() {
    let tile = "<< /Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] \
                /XStep 20 /YStep 20 /Resources << >> /Length 23 >>\nstream\n1 0 0 rg 0 0 10 10 re f\nendstream";
    let content = "/Pattern cs /P scn 0 0 100 100 re f";
    let image = plain("/Pattern << /P 5 0 R >>", content, &[tile]);
    for i in 0..5 {
        assert_eq!(at(&image, 20 * i + 5, 45), RED);
        assert_eq!(at(&image, 20 * i + 15, 45), WHITE);
    }
}

#[test]
fn draws_an_image() {
    let content = "q 40 0 0 40 10 10 cm BI /W 2 /H 1 /BPC 8 /CS /G /F /AHx ID 00FF> EI Q";
    let image = plain("", content, &[]);
    assert_eq!(at(&image, 15, 30), [0; 3]);
    assert_eq!(at(&image, 45, 30), WHITE);
}

#[test]
fn reads_a_file_without_its_table() {
    let made = file("", "1 0 0 rg 10 10 30 30 re f", &[], false);
    let image = draw(made, 100, &RenderOptions::default());
    assert_eq!(at(&image, 20, 20), RED);
}

#[test]
fn threads_make_no_difference() {
    let mut content = String::new();
    for i in 0..500 {
        let (x, y) = (i * 37 % 100, i * 61 % 100);
        writeln!(
            content,
            "0.{} 0.3 0.{} rg {x} {y} 7.3 4.1 re f",
            i % 10,
            i % 7
        )
        .unwrap();
    }
    let with = |threads| {
        let options = RenderOptions {
            threads,
            ..RenderOptions::default()
        };
        draw(file("", &content, &[], true), 300, &options)
    };
    let one = with(1);
    assert_eq!(one, with(2));
    assert_eq!(one, with(7));
}

// Shapes that share their borders leave nothing between them once each pixel
// is looked at in many places.
#[test]
fn refining_closes_seams() {
    let mut content = String::from("0 g\n");
    let edge = |i: i32| {
        let t = f64::from(i) / 400.0 * std::f64::consts::TAU;
        [50.0 + 90.0 * t.cos(), 50.0 + 90.0 * t.sin()]
    };
    for i in 0..400 {
        let ([ax, ay], [bx, by]) = (edge(i), edge(i + 1));
        writeln!(content, "50 50 m {ax:.4} {ay:.4} l {bx:.4} {by:.4} l f").unwrap();
    }
    let made = file("", &content, &[], true);
    let options = RenderOptions {
        refine: Some(Duration::from_secs(60)),
        ..RenderOptions::default()
    };
    let image = draw(made, 100, &options);
    // In the middle the shapes are narrower than the places that are looked
    // at.
    for (i, v) in image.rgb.iter().enumerate() {
        let (x, y) = (i / 3 % 100, i / 300);
        assert!(
            *v == 0 || x.abs_diff(50).max(y.abs_diff(50)) < 15,
            "{v} at {x}, {y}"
        );
    }
}

#[test]
fn an_image_is_used_again() {
    let doc = Arc::new(Document::open(file("", "1 0 0 rg 10 10 30 30 re f", &[], true)).unwrap());
    let page = doc.page(1).unwrap();
    let options = RenderOptions::default();
    let fresh = doc.render(&page, 100, 100, &options).unwrap();
    let mut used = Bitmap {
        width: 100,
        height: 100,
        rgb: vec![7; 90_000],
    };
    doc.render_into(&page, &mut used, &options).unwrap();
    assert_eq!(used, fresh);
    (used.width, used.height) = (0, 5);
    assert_eq!(
        doc.render_into(&page, &mut used, &options),
        Err(Error::PageSize)
    );
}

#[test]
fn damage_is_no_reason_to_panic() {
    let whole = file(
        "",
        "q 1 0 0 rg 10 10 30 30 re f Q (text) Tj [1 2",
        &[],
        true,
    );
    for cut in (0..whole.len()).step_by(7) {
        if let Ok(doc) = Document::open(whole[..cut].to_vec()) {
            let doc = Arc::new(doc);
            if let Ok(page) = doc.page(1) {
                let _ = doc.render(&page, 20, 20, &RenderOptions::default());
            }
        }
    }
}

#[test]
fn an_annotation_is_blended_as_one_group() {
    // Yellow on the left half, and over the lower half an annotation that
    // paints cyan twice, the second time over itself.
    let paint = "0 1 1 rg 0 0 100 50 re f 0 1 1 rg 0 0 100 50 re f";
    let shown = |mode: &str, group: &str| {
        let form = format!(
            "<< /Subtype /Form /BBox [0 0 100 50] {group} /Length {} >>\nstream\n{paint}\nendstream",
            paint.len()
        );
        let annotation =
            format!("<< /Subtype /Highlight /Rect [0 0 100 50] /AP << /N 5 0 R >> {mode} >>");
        let file = file("", "1 1 0 rg 0 0 50 100 re f", &[&form, &annotation], true);
        let file = String::from_utf8(file).unwrap();
        // The table is found again by reading the file through.
        let file = file.replace("/Type /Page /Parent", "/Type /Page /Annots [6 0 R] /Parent");
        let image = draw(file.into_bytes(), 100, &RenderOptions::default());
        [at(&image, 25, 25), at(&image, 75, 25), at(&image, 25, 75)]
    };
    let (cyan, green, yellow) = ([0, 255, 255], [0, 255, 0], [255, 255, 0]);
    let group = "/Group << /S /Transparency /I true >>";
    for group in ["", group] {
        assert_eq!(shown("", group), [cyan, cyan, yellow]);
        assert_eq!(shown("/BM /Multiply", group), [green, cyan, yellow]);
        assert_eq!(shown("/BM /Normal", group), [cyan, cyan, yellow]);
    }
}
