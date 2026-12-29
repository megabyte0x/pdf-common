//! The fonts that come with the crate; see `data/fonts/README.md`.
use super::cmap::inflate;
use super::program::Program;
use std::sync::{Arc, OnceLock};

/// Decompressed bytes of a bundled font.
const FONT_BYTES_MAX: usize = 1 << 20;

/// The families that need no font file of their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Family {
    Sans,
    Serif,
    Mono,
    Symbol,
    Dingbats,
}

macro_rules! font {
    ($name:literal) => {
        include_bytes!(concat!("../../data/fonts/", $name, ".z"))
    };
}

static FONTS: [&[u8]; 14] = [
    font!("sans-regular"),
    font!("sans-bold"),
    font!("sans-italic"),
    font!("sans-bolditalic"),
    font!("serif-regular"),
    font!("serif-bold"),
    font!("serif-italic"),
    font!("serif-bolditalic"),
    font!("mono-regular"),
    font!("mono-bold"),
    font!("mono-italic"),
    font!("mono-bolditalic"),
    font!("symbol"),
    font!("dingbats"),
];

/// A bundled font, inflated the first time it is needed.
pub(super) fn bundled(family: Family, bold: bool, italic: bool) -> Option<Arc<Program>> {
    static LOADED: [OnceLock<Option<Arc<Program>>>; 14] = [const { OnceLock::new() }; 14];
    let style = usize::from(bold) + 2 * usize::from(italic);
    let i = match family {
        Family::Sans => style,
        Family::Serif => 4 + style,
        Family::Mono => 8 + style,
        Family::Symbol => 12,
        Family::Dingbats => 13,
    };
    LOADED[i]
        .get_or_init(|| {
            let data = inflate(FONTS[i], FONT_BYTES_MAX)?;
            Program::parse(Arc::new(data), 0).map(Arc::new)
        })
        .clone()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    #[test]
    fn every_bundled_font_has_its_letters() {
        for family in [Family::Sans, Family::Serif, Family::Mono] {
            for style in 0..4 {
                let font = bundled(family, style & 1 != 0, style & 2 != 0).expect("font");
                for c in [
                    'A', 'z', '\u{e9}', '\u{3a9}', '\u{416}', '\u{2022}', '\u{20ac}',
                ] {
                    let g = font.by_unicode(u32::from(c)).expect("glyph");
                    let (path, width) = font.outline(g).expect("outline");
                    assert!(!path.is_empty() && width.is_some_and(|w| w > 0.1 && w < 1.2));
                }
            }
        }
        for (family, names) in [
            (Family::Symbol, ["alpha", "summation", "bullet"]),
            (Family::Dingbats, ["a1", "a20", "a191"]),
        ] {
            let font = bundled(family, false, false).expect("font");
            for name in names {
                let g = font.by_name(name.as_bytes()).expect(name);
                assert!(!font.outline(g).expect("outline").0.is_empty());
            }
        }
    }
}
