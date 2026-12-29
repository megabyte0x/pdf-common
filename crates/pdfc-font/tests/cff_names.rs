//! Finding the glyphs of CFF programs by their names.
#![allow(clippy::unwrap_used)]

mod common;

use pdfc_font::{CffProgram, GlyphId, Limits};

#[test]
fn a_string_that_is_no_text_hides_no_glyph() {
    let mut glyph = common::Cs::default();
    glyph.args(&[500], common::cs::ENDCHAR);
    let glyphs = [glyph.0.clone(), glyph.0.clone(), glyph.0];
    let strings = [b"\xF1\xCB".to_vec(), b"other".to_vec(), b"named".to_vec()];
    let program = common::cff_table_with_strings(&glyphs, &[34, 393], &[], &[], &strings);
    let program = CffProgram::parse(program, Limits::DEFAULT).unwrap();
    // `A` is one of the standard strings.
    assert_eq!(program.glyph(None, Some("A")).unwrap(), GlyphId(1));
    assert_eq!(program.glyph(None, Some("named")).unwrap(), GlyphId(2));
    assert!(program.glyph(None, Some("other")).is_err());
    assert!(program.glyph(None, Some("absent")).is_err());
}
