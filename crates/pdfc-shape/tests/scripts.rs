//! Independent comparisons with installed fonts and the `HarfBuzz` CLI.
use pdfc_font::{Font, Limits};
use pdfc_shape::{ComplexScript, Direction, shape_bidi, shape_complex};

#[test]
#[ignore = "requires hb-shape, PDFC_DEJAVU_SANS and macOS Kohinoor fonts"]
fn harfbuzz() -> Result<(), Box<dyn std::error::Error>> {
    let sans = std::env::var("PDFC_DEJAVU_SANS")?;
    let mut failures = Vec::new();
    for (path, script, text) in [
        (
            sans.as_str(),
            ComplexScript::Arabic,
            "سَلَام ب\u{651}\u{650}ي پچژ ب‌ب ب‍ب",
        ),
        (
            "/System/Library/Fonts/KohinoorGujarati.ttc",
            ComplexScript::Gujarati,
            "કિ ક્ષિ ર્ક",
        ),
        (
            "/System/Library/Fonts/Supplemental/Gurmukhi Sangam MN.ttc",
            ComplexScript::Gurmukhi,
            "ਕਿ ਸਿ",
        ),
        (
            "/System/Library/Fonts/Kohinoor.ttc",
            ComplexScript::Devanagari,
            "ि",
        ),
        (&sans, ComplexScript::Default, "x\u{301}\u{323}"),
        (
            "/System/Library/Fonts/Kohinoor.ttc",
            ComplexScript::Devanagari,
            "कि क्षि र्क क्र क्ति",
        ),
        (
            "/System/Library/Fonts/KohinoorBangla.ttc",
            ComplexScript::Bengali,
            "কি কে ক্ষি কো কৌ র্ক র্কি কেকে",
        ),
    ] {
        let data = std::fs::read(path)?;
        let font = Font::parse(&data, Limits::DEFAULT)?;
        let run = shape_complex(&font, text, script, &[])?;
        let mut records: Vec<_> = run
            .glyphs
            .iter()
            .map(|g| {
                let placement = if g.x_offset == 0 && g.y_offset == 0 {
                    String::new()
                } else {
                    format!("@{},{}", g.x_offset, g.y_offset)
                };
                format!(
                    "{}={}{placement}+{}",
                    g.glyph.0, g.cluster.start, g.x_advance
                )
            })
            .collect();
        if script == ComplexScript::Arabic {
            records.reverse();
        }
        let out = std::process::Command::new("hb-shape")
            .args(["--no-glyph-names", "--utf8-clusters", path, text])
            .output()?;
        assert!(out.status.success());
        let expected = String::from_utf8(out.stdout)?;
        let actual = format!("[{}]", records.join("|"));
        if actual != expected.trim() {
            failures.push((actual, expected));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    Ok(())
}

#[test]
#[ignore = "requires PDFC_DEJAVU_SANS"]
fn visual_numbers() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read(std::env::var("PDFC_DEJAVU_SANS")?)?;
    let font = Font::parse(&bytes, Limits::DEFAULT)?;
    let text = "A אב12גד";
    let runs = shape_bidi(&font, text, Direction::Auto, &[])?;
    let parts: Vec<_> = runs
        .iter()
        .map(|r| (&text[r.range.clone()], r.level))
        .collect();
    assert_eq!(parts, [("A ", 0), ("גד", 1), ("12", 2), ("אב", 1)]);
    let mut x = 0;
    for r in runs {
        assert_eq!(r.origin, if r.level == 1 { x + r.run.advance } else { x });
        x += r.run.advance;
    }
    Ok(())
}
