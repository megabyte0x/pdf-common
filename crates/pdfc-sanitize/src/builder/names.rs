//! Element categories used by tree construction (sections 13.2.4.2 and
//! 13.2.6.1), and the SVG/MathML name adjustments of section 13.2.6.5.

use crate::atoms::Name;
use crate::dom::{Element, Namespace};

/// Variants of "has an element in scope".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Default,
    ListItem,
    Button,
    Table,
}

/// MathML text integration points and SVG HTML integration points by
/// name; these also bound the default scope.
fn is_foreign_scope_boundary(element: &Element) -> bool {
    match element.ns {
        Namespace::MathMl => matches!(
            element.name,
            Name::MI | Name::MO | Name::MN | Name::MS | Name::MTEXT | Name::ANNOTATION_XML
        ),
        Namespace::Svg => matches!(
            element.name,
            Name::FOREIGN_OBJECT | Name::DESC | Name::TITLE
        ),
        Namespace::Html => false,
    }
}

pub(crate) fn is_scope_boundary(element: &Element, scope: Scope) -> bool {
    if element.ns != Namespace::Html {
        return match scope {
            Scope::Table => false,
            Scope::Default | Scope::ListItem | Scope::Button => is_foreign_scope_boundary(element),
        };
    }
    let name = element.name;
    match scope {
        Scope::Table => matches!(name, Name::HTML | Name::TABLE | Name::TEMPLATE),
        Scope::Default | Scope::ListItem | Scope::Button => {
            let base = matches!(
                name,
                Name::APPLET
                    | Name::CAPTION
                    | Name::HTML
                    | Name::TABLE
                    | Name::TD
                    | Name::TH
                    | Name::MARQUEE
                    | Name::OBJECT
                    | Name::SELECT
                    | Name::TEMPLATE
            );
            base || (scope == Scope::ListItem && matches!(name, Name::OL | Name::UL))
                || (scope == Scope::Button && name == Name::BUTTON)
        }
    }
}

/// MathML text integration points (`mi`, `mo`, `mn`, `ms`, `mtext`).
pub(crate) fn is_mathml_text_integration_point(element: &Element) -> bool {
    element.ns == Namespace::MathMl
        && matches!(
            element.name,
            Name::MI | Name::MO | Name::MN | Name::MS | Name::MTEXT
        )
}

/// The "special" category of section 13.2.4.2.
pub(crate) fn is_special(element: &Element) -> bool {
    if element.ns != Namespace::Html {
        return is_foreign_scope_boundary(element);
    }
    matches!(
        element.name,
        Name::ADDRESS
            | Name::APPLET
            | Name::AREA
            | Name::ARTICLE
            | Name::ASIDE
            | Name::BASE
            | Name::BASEFONT
            | Name::BGSOUND
            | Name::BLOCKQUOTE
            | Name::BODY
            | Name::BR
            | Name::BUTTON
            | Name::CAPTION
            | Name::CENTER
            | Name::COL
            | Name::COLGROUP
            | Name::DD
            | Name::DETAILS
            | Name::DIR
            | Name::DIV
            | Name::DL
            | Name::DT
            | Name::EMBED
            | Name::FIELDSET
            | Name::FIGCAPTION
            | Name::FIGURE
            | Name::FOOTER
            | Name::FORM
            | Name::FRAME
            | Name::FRAMESET
            | Name::H1
            | Name::H2
            | Name::H3
            | Name::H4
            | Name::H5
            | Name::H6
            | Name::HEAD
            | Name::HEADER
            | Name::HGROUP
            | Name::HR
            | Name::HTML
            | Name::IFRAME
            | Name::IMG
            | Name::INPUT
            | Name::KEYGEN
            | Name::LI
            | Name::LINK
            | Name::LISTING
            | Name::MAIN
            | Name::MARQUEE
            | Name::MENU
            | Name::META
            | Name::NAV
            | Name::NOEMBED
            | Name::NOFRAMES
            | Name::NOSCRIPT
            | Name::OBJECT
            | Name::OL
            | Name::P
            | Name::PARAM
            | Name::PLAINTEXT
            | Name::PRE
            | Name::SCRIPT
            | Name::SEARCH
            | Name::SECTION
            | Name::SELECT
            | Name::SOURCE
            | Name::STYLE
            | Name::SUMMARY
            | Name::TABLE
            | Name::TBODY
            | Name::TD
            | Name::TEMPLATE
            | Name::TEXTAREA
            | Name::TFOOT
            | Name::TH
            | Name::THEAD
            | Name::TITLE
            | Name::TR
            | Name::TRACK
            | Name::UL
            | Name::WBR
            | Name::XMP
    )
}

pub(crate) fn has_implied_end_tag(name: Name) -> bool {
    matches!(
        name,
        Name::DD
            | Name::DT
            | Name::LI
            | Name::OPTGROUP
            | Name::OPTION
            | Name::P
            | Name::RB
            | Name::RP
            | Name::RT
            | Name::RTC
    )
}

pub(crate) fn has_implied_end_tag_thorough(name: Name) -> bool {
    has_implied_end_tag(name)
        || matches!(
            name,
            Name::CAPTION
                | Name::COLGROUP
                | Name::TBODY
                | Name::TD
                | Name::TFOOT
                | Name::TH
                | Name::THEAD
                | Name::TR
        )
}

pub(crate) fn is_heading(name: Name) -> bool {
    matches!(
        name,
        Name::H1 | Name::H2 | Name::H3 | Name::H4 | Name::H5 | Name::H6
    )
}

/// Start tags that break out of foreign content (section 13.2.6.5).
pub(crate) fn breaks_out_of_foreign_content(name: Name) -> bool {
    is_heading(name)
        || matches!(
            name,
            Name::B
                | Name::BIG
                | Name::BLOCKQUOTE
                | Name::BODY
                | Name::BR
                | Name::CENTER
                | Name::CODE
                | Name::DD
                | Name::DIV
                | Name::DL
                | Name::DT
                | Name::EM
                | Name::EMBED
                | Name::HEAD
                | Name::HR
                | Name::I
                | Name::IMG
                | Name::LI
                | Name::LISTING
                | Name::MENU
                | Name::META
                | Name::NOBR
                | Name::OL
                | Name::P
                | Name::PRE
                | Name::RUBY
                | Name::S
                | Name::SMALL
                | Name::SPAN
                | Name::STRONG
                | Name::STRIKE
                | Name::SUB
                | Name::SUP
                | Name::TABLE
                | Name::TT
                | Name::U
                | Name::UL
                | Name::VAR
        )
}

/// SVG element names whose case the parser restores (section 13.2.6.5,
/// table "SVG tag name adjustments"), sorted by their lower-case form.
const SVG_TAG_NAMES: [&str; 37] = [
    "altGlyph",
    "altGlyphDef",
    "altGlyphItem",
    "animateColor",
    "animateMotion",
    "animateTransform",
    "clipPath",
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feConvolveMatrix",
    "feDiffuseLighting",
    "feDisplacementMap",
    "feDistantLight",
    "feDropShadow",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feImage",
    "feMerge",
    "feMergeNode",
    "feMorphology",
    "feOffset",
    "fePointLight",
    "feSpecularLighting",
    "feSpotLight",
    "feTile",
    "feTurbulence",
    "foreignObject",
    "glyphRef",
    "linearGradient",
    "radialGradient",
    "textPath",
];

/// SVG attribute names whose case the parser restores (section
/// 13.2.6.1, "adjust SVG attributes"), sorted by their lower-case form.
const SVG_ATTRIBUTE_NAMES: [&str; 58] = [
    "attributeName",
    "attributeType",
    "baseFrequency",
    "baseProfile",
    "calcMode",
    "clipPathUnits",
    "diffuseConstant",
    "edgeMode",
    "filterUnits",
    "glyphRef",
    "gradientTransform",
    "gradientUnits",
    "kernelMatrix",
    "kernelUnitLength",
    "keyPoints",
    "keySplines",
    "keyTimes",
    "lengthAdjust",
    "limitingConeAngle",
    "markerHeight",
    "markerUnits",
    "markerWidth",
    "maskContentUnits",
    "maskUnits",
    "numOctaves",
    "pathLength",
    "patternContentUnits",
    "patternTransform",
    "patternUnits",
    "pointsAtX",
    "pointsAtY",
    "pointsAtZ",
    "preserveAlpha",
    "preserveAspectRatio",
    "primitiveUnits",
    "refX",
    "refY",
    "repeatCount",
    "repeatDur",
    "requiredExtensions",
    "requiredFeatures",
    "specularConstant",
    "specularExponent",
    "spreadMethod",
    "startOffset",
    "stdDeviation",
    "stitchTiles",
    "surfaceScale",
    "systemLanguage",
    "tableValues",
    "targetX",
    "targetY",
    "textLength",
    "viewBox",
    "viewTarget",
    "xChannelSelector",
    "yChannelSelector",
    "zoomAndPan",
];

fn lookup_case_insensitive(table: &[&'static str], lower: &str) -> Option<&'static str> {
    table
        .binary_search_by(|entry| {
            let a = entry.bytes().map(|b| b.to_ascii_lowercase());
            a.cmp(lower.bytes())
        })
        .ok()
        .map(|index| table[index])
}

/// The case-restored SVG element name for a lower-case tag name.
pub(crate) fn svg_tag_name(lower: &str) -> Option<&'static str> {
    lookup_case_insensitive(&SVG_TAG_NAMES, lower)
}

/// The case-restored SVG attribute name for a lower-case attribute name.
pub(crate) fn svg_attribute_name(lower: &str) -> Option<&'static str> {
    lookup_case_insensitive(&SVG_ATTRIBUTE_NAMES, lower)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted_by_lowercase(table: &[&str]) -> bool {
        table
            .windows(2)
            .all(|w| w[0].to_ascii_lowercase() < w[1].to_ascii_lowercase())
    }

    #[test]
    fn adjustment_tables_are_sorted() {
        assert!(sorted_by_lowercase(&SVG_TAG_NAMES));
        assert!(sorted_by_lowercase(&SVG_ATTRIBUTE_NAMES));
        assert_eq!(svg_tag_name("foreignobject"), Some("foreignObject"));
        assert_eq!(svg_attribute_name("viewbox"), Some("viewBox"));
        assert_eq!(svg_attribute_name("width"), None);
    }
}
