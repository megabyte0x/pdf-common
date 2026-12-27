//! The theme part (ECMA-376 Part 1, 20.1.6 `theme`) and the default text
//! styles of the master and the presentation.

use crate::xml::{NS_A, Xml};

/// Fonts and colours of the presentation's theme.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    /// Font of titles (the theme's major font).
    pub heading_font: String,
    /// Font of body text (the theme's minor font).
    pub body_font: String,
    /// Colours dk1, lt1, dk2, lt2, accent1..=accent6, hlink, folHlink as
    /// `0xRRGGBB`.
    pub colors: [u32; 12],
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            heading_font: "Arial".to_owned(),
            body_font: "Arial".to_owned(),
            colors: [
                0x00_0000, 0xFF_FFFF, 0x44_546A, 0xE7_E6E6, 0x44_72C4, 0xED_7D31, 0xA5_A5A5,
                0xFF_C000, 0x5B_9BD5, 0x70_AD47, 0x05_63C1, 0x95_4F72,
            ],
        }
    }
}

/// Element names of the colour slots, in schema order.
const COLOR_SLOTS: [&str; 12] = [
    "dk1", "lt1", "dk2", "lt2", "accent1", "accent2", "accent3", "accent4", "accent5", "accent6",
    "hlink", "folHlink",
];

/// The theme part.
pub(crate) fn theme_xml(theme: &Theme) -> String {
    let mut x = Xml::document(4096);
    x.raw("<a:theme xmlns:a=\"");
    x.raw(NS_A);
    x.raw("\" name=\"Theme\"><a:themeElements><a:clrScheme name=\"Theme\">");
    for (slot, rgb) in COLOR_SLOTS.iter().zip(theme.colors) {
        x.raw("<a:");
        x.raw(slot);
        x.raw(">");
        crate::color::write_color(&mut x, crate::Color::from_u32(rgb), 0.0);
        x.raw("</a:");
        x.raw(slot);
        x.raw(">");
    }
    x.raw("</a:clrScheme><a:fontScheme name=\"Theme\">");
    for (tag, face) in [
        ("a:majorFont", &theme.heading_font),
        ("a:minorFont", &theme.body_font),
    ] {
        x.raw("<");
        x.raw(tag);
        x.raw("><a:latin");
        x.attr("typeface", face);
        x.raw("/><a:ea typeface=\"\"/><a:cs typeface=\"\"/></");
        x.raw(tag);
        x.raw(">");
    }
    x.raw("</a:fontScheme><a:fmtScheme name=\"Theme\"><a:fillStyleLst>");
    for _ in 0..3 {
        x.raw("<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>");
    }
    x.raw("</a:fillStyleLst><a:lnStyleLst>");
    for w in [6350, 12700, 19050] {
        x.raw("<a:ln");
        x.attr_int("w", w);
        x.raw("><a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill></a:ln>");
    }
    x.raw("</a:lnStyleLst><a:effectStyleLst>");
    for _ in 0..3 {
        x.raw("<a:effectStyle><a:effectLst/></a:effectStyle>");
    }
    x.raw("</a:effectStyleLst><a:bgFillStyleLst>");
    for _ in 0..3 {
        x.raw("<a:solidFill><a:schemeClr val=\"phClr\"/></a:solidFill>");
    }
    x.raw("</a:bgFillStyleLst></a:fmtScheme></a:themeElements><a:objectDefaults/><a:extraClrSchemeLst/></a:theme>");
    x.finish()
}

/// One `<a:lvlNpPr>` with a default run property block.
fn write_level(x: &mut Xml, level: usize, mar_l: i64, size: i64, font: &str, bullet: bool) {
    x.raw("<a:lvl");
    x.int(level as i64);
    x.raw("pPr");
    x.attr_int("marL", mar_l);
    if bullet {
        x.raw(" indent=\"-228600\"");
    }
    x.raw(" algn=\"l\" defTabSz=\"914400\" rtl=\"0\" eaLnBrk=\"1\" latinLnBrk=\"0\" hangingPunct=\"1\">");
    if bullet {
        x.raw("<a:spcBef><a:spcPts val=\"1000\"/></a:spcBef><a:buFont typeface=\"Arial\"/><a:buChar char=\"&#8226;\"/>");
    } else {
        x.raw("<a:buNone/>");
    }
    x.raw("<a:defRPr");
    x.attr_int("sz", size);
    x.raw(" kern=\"1200\"><a:solidFill><a:schemeClr val=\"tx1\"/></a:solidFill><a:latin");
    x.attr("typeface", font);
    x.raw("/><a:ea typeface=\"+mn-ea\"/><a:cs typeface=\"+mn-cs\"/></a:defRPr></a:lvl");
    x.int(level as i64);
    x.raw("pPr>");
}

/// The master's title, body and other text styles.
pub(crate) fn write_text_styles(x: &mut Xml) {
    x.raw("<p:titleStyle>");
    write_level(x, 1, 0, 4400, "+mj-lt", false);
    x.raw("</p:titleStyle><p:bodyStyle>");
    for level in 1..=9 {
        let size = [2800, 2400, 2000, 1800, 1800, 1800, 1800, 1800, 1800][level - 1];
        write_level(
            x,
            level,
            228_600 + 457_200 * (level as i64 - 1),
            size,
            "+mn-lt",
            true,
        );
    }
    x.raw("</p:bodyStyle><p:otherStyle>");
    write_other_levels(x);
    x.raw("</p:otherStyle>");
}

/// Nine plain levels at 18 points (other text and the presentation default).
fn write_other_levels(x: &mut Xml) {
    for level in 1..=9 {
        write_level(
            x,
            level,
            457_200 * (level as i64 - 1),
            1800,
            "+mn-lt",
            false,
        );
    }
}

/// `<p:defaultTextStyle>` of presentation.xml.
pub(crate) fn write_default_text_style(x: &mut Xml) {
    x.raw("<p:defaultTextStyle><a:defPPr><a:defRPr lang=\"en-US\"/></a:defPPr>");
    write_other_levels(x);
    x.raw("</p:defaultTextStyle>");
}

/// `<p:notesStyle>` of the notes master.
pub(crate) fn write_notes_style(x: &mut Xml) {
    x.raw("<p:notesStyle>");
    for level in 1..=9 {
        write_level(
            x,
            level,
            457_200 * (level as i64 - 1),
            1200,
            "+mn-lt",
            false,
        );
    }
    x.raw("</p:notesStyle>");
}
