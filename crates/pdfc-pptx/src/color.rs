//! Colours and solid fills (ECMA-376 Part 1, 20.1.2.3).

use crate::PptxError;
use crate::xml::Xml;

/// A theme colour slot (`ST_SchemeColorVal`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SchemeColor {
    /// Primary text colour.
    Text1,
    /// Secondary text colour.
    Text2,
    /// Primary background colour.
    Background1,
    /// Secondary background colour.
    Background2,
    /// Accent 1.
    Accent1,
    /// Accent 2.
    Accent2,
    /// Accent 3.
    Accent3,
    /// Accent 4.
    Accent4,
    /// Accent 5.
    Accent5,
    /// Accent 6.
    Accent6,
    /// Hyperlink colour.
    Hyperlink,
    /// Followed-hyperlink colour.
    FollowedHyperlink,
}

impl SchemeColor {
    fn as_str(self) -> &'static str {
        match self {
            Self::Text1 => "tx1",
            Self::Text2 => "tx2",
            Self::Background1 => "bg1",
            Self::Background2 => "bg2",
            Self::Accent1 => "accent1",
            Self::Accent2 => "accent2",
            Self::Accent3 => "accent3",
            Self::Accent4 => "accent4",
            Self::Accent5 => "accent5",
            Self::Accent6 => "accent6",
            Self::Hyperlink => "hlink",
            Self::FollowedHyperlink => "folHlink",
        }
    }
}

/// A colour: explicit RGB or a theme slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Color {
    /// sRGB red, green, blue.
    Rgb(u8, u8, u8),
    /// A colour of the presentation's theme.
    Scheme(SchemeColor),
}

impl Color {
    /// Black.
    pub const BLACK: Self = Self::Rgb(0, 0, 0);
    /// White.
    pub const WHITE: Self = Self::Rgb(0xFF, 0xFF, 0xFF);

    /// A colour from `0xRRGGBB`.
    #[must_use]
    pub const fn from_u32(rgb: u32) -> Self {
        Self::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    /// Parses `RRGGBB` or `#RRGGBB` (hex digits in either case).
    ///
    /// # Errors
    ///
    /// [`PptxError::InvalidColor`] for anything else.
    pub fn from_hex(hex: &str) -> Result<Self, PptxError> {
        let digits = hex.strip_prefix('#').unwrap_or(hex);
        let bad = || PptxError::InvalidColor(hex.chars().take(32).collect());
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad());
        }
        let value = u32::from_str_radix(digits, 16).map_err(|_| bad())?;
        Ok(Self::from_u32(value))
    }
}

/// Upper-case hex digits.
const HEX: &[u8; 16] = b"0123456789ABCDEF";

/// Writes `<a:srgbClr val="RRGGBB"/>` or `<a:schemeClr val="..."/>`, with an
/// `<a:alpha>` child when `transparency_pct` is above zero.
pub(crate) fn write_color(x: &mut Xml, color: Color, transparency_pct: f64) {
    let alpha = alpha_1000ths(transparency_pct);
    let tag = match color {
        Color::Rgb(r, g, b) => {
            let mut hex = [0u8; 6];
            for (i, byte) in [r, g, b].into_iter().enumerate() {
                hex[2 * i] = HEX[usize::from(byte >> 4)];
                hex[2 * i + 1] = HEX[usize::from(byte & 15)];
            }
            x.raw("<a:srgbClr val=\"");
            // Hex digits are ASCII.
            x.raw(std::str::from_utf8(&hex).unwrap_or("000000"));
            x.raw("\"");
            "a:srgbClr"
        }
        Color::Scheme(s) => {
            x.raw("<a:schemeClr val=\"");
            x.raw(s.as_str());
            x.raw("\"");
            "a:schemeClr"
        }
    };
    match alpha {
        Some(a) => {
            x.raw("><a:alpha");
            x.attr_int("val", a);
            x.raw("/></");
            x.raw(tag);
            x.raw(">");
        }
        None => x.raw("/>"),
    }
}

/// Opacity in 1000ths of a percent for a transparency in percent, or
/// `None` when fully opaque.
fn alpha_1000ths(transparency_pct: f64) -> Option<i64> {
    if transparency_pct.is_nan() || transparency_pct <= 0.0 {
        return None;
    }
    let opacity = (100.0 - transparency_pct.min(100.0)) * 1000.0;
    Some(opacity.round() as i64)
}

/// How an area is filled.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Fill {
    /// Transparent.
    #[default]
    None,
    /// One colour, `transparency_pct` 0 (opaque) to 100 (invisible).
    Solid {
        /// The colour.
        color: Color,
        /// Transparency in percent.
        transparency_pct: f64,
    },
}

impl Fill {
    /// An opaque solid fill.
    #[must_use]
    pub fn solid(color: Color) -> Self {
        Self::Solid {
            color,
            transparency_pct: 0.0,
        }
    }

    /// A partly transparent solid fill.
    #[must_use]
    pub fn translucent(color: Color, transparency_pct: f64) -> Self {
        Self::Solid {
            color,
            transparency_pct,
        }
    }

    /// Writes `<a:noFill/>` or `<a:solidFill>`.
    pub(crate) fn write(&self, x: &mut Xml) {
        match *self {
            Self::None => x.raw("<a:noFill/>"),
            Self::Solid {
                color,
                transparency_pct,
            } => {
                x.raw("<a:solidFill>");
                write_color(x, color, transparency_pct);
                x.raw("</a:solidFill>");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_parsing() {
        assert_eq!(Color::from_hex("#FF8000"), Ok(Color::Rgb(255, 128, 0)));
        assert_eq!(Color::from_hex("0a0B0c"), Ok(Color::Rgb(10, 11, 12)));
        assert_eq!(Color::from_hex("#A0b1C2"), Ok(Color::from_u32(0x00A0_B1C2)));
        for bad in [
            "", "#", "#12", "FFF", "12345", "GG0000", "#gg0000", "zzzzzz", "+FFFFF", "0x1234",
            "FF00001", "é12345", "ééé",
        ] {
            assert!(Color::from_hex(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn colour_markup() {
        let mut x = Xml::default();
        write_color(&mut x, Color::from_u32(0x0012_ABEF), 0.0);
        write_color(&mut x, Color::Scheme(SchemeColor::Accent2), 25.0);
        assert_eq!(
            x.finish(),
            "<a:srgbClr val=\"12ABEF\"/><a:schemeClr val=\"accent2\"><a:alpha val=\"75000\"/></a:schemeClr>"
        );
        assert_eq!(alpha_1000ths(f64::NAN), None);
        assert_eq!(alpha_1000ths(250.0), Some(0));
    }
}
