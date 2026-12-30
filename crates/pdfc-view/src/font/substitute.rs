//! Stand-ins for fonts that a document does not embed.
use super::builtin::{Family, bundled};
use super::cmap::Collection;
use super::program::{Program, name_unicode, same_glyph};
use super::system;
use pdfc_encoding::pdf::BuiltinEncoding;
use std::sync::{Arc, OnceLock};

/// Bits of `/Flags` in a font descriptor.
pub(super) const FIXED_PITCH: u32 = 1;
pub(super) const SERIF: u32 = 1 << 1;
pub(super) const SYMBOLIC: u32 = 1 << 2;
pub(super) const NONSYMBOLIC: u32 = 1 << 5;
pub(super) const ITALIC: u32 = 1 << 6;
pub(super) const FORCE_BOLD: u32 = 1 << 18;
/// How far upright letters lean when an italic is not to be had.
const SLANT: f64 = 0.212;
/// `/FontWeight` from which a font counts as bold.
const BOLD_WEIGHT_MIN: f64 = 600.0;

/// A font name reduced to its letters and digits in lower case, without the
/// tag of a subset.
pub(super) fn plain(name: &[u8]) -> String {
    let name = match name.get(6) {
        Some(b'+') if name[..6].iter().all(u8::is_ascii_uppercase) => &name[7..],
        _ => name,
    };
    name.iter()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| char::from(b.to_ascii_lowercase()))
        .collect()
}

/// What a document says about a font it does not embed.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Wanted<'a> {
    pub(super) name: &'a [u8],
    pub(super) flags: u32,
    pub(super) weight: f64,
    pub(super) angle: f64,
    pub(super) collection: Option<Collection>,
}

/// A font to draw with, and others for the glyphs it lacks.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // the traits of a style
pub(super) struct Substitute {
    first: Arc<Program>,
    /// The bundled family that `first` is or is closest to.
    pub(super) family: Family,
    bold: bool,
    italic: bool,
    /// Whether `first` is a font of this machine.
    installed: bool,
    /// Whether it is the font that the document names.
    exact: bool,
    pub(super) wingdings: bool,
    /// The horizontal shear of a font made italic.
    pub(super) slant: f64,
    serif: bool,
    collection: Option<Collection>,
    cjk: OnceLock<Option<Arc<Program>>>,
}

/// Font names that belong to a standard family.
fn standard_family(plain: &str) -> Option<Family> {
    let starts = |list: &[&str]| list.iter().any(|p| plain.starts_with(p));
    if starts(&[
        "symbolmt",
        "symbolps",
        "symbolbold",
        "symbolitalic",
        "symbolneu",
    ]) || plain == "symbol"
    {
        Some(Family::Symbol)
    } else if plain.contains("dingbat") {
        Some(Family::Dingbats)
    } else if starts(&[
        "arial",
        "helvetica",
        "helv",
        "liberationsans",
        "nimbussan",
        "arimo",
        "texgyreheros",
    ]) {
        Some(Family::Sans)
    } else if starts(&[
        "times",
        "liberationserif",
        "nimbusrom",
        "tinos",
        "texgyretermes",
        "timesnewroman",
    ]) {
        Some(Family::Serif)
    } else if starts(&[
        "courier",
        "liberationmono",
        "nimbusmon",
        "cousine",
        "texgyrecursor",
    ]) {
        Some(Family::Mono)
    } else {
        None
    }
}

/// The closest family for any other font.
fn similar_family(plain: &str, flags: u32) -> Family {
    let has = |list: &[&str]| list.iter().any(|p| plain.contains(p));
    if flags & FIXED_PITCH != 0
        || has(&[
            "mono",
            "courier",
            "consol",
            "typewriter",
            "lettergothic",
            "fixedsys",
            "lucidacons",
            "monaco",
            "menlo",
        ])
    {
        Family::Mono
    } else if has(&[
        "sans", "gothic", "grotes", "verdana", "tahoma", "calibri", "univers", "frutiger", "futura",
    ]) {
        Family::Sans
    } else if flags & SERIF != 0
        || has(&[
            "roman",
            "serif",
            "garamond",
            "georgia",
            "palatino",
            "century",
            "minion",
            "bookman",
            "cambria",
            "caslon",
            "baskerville",
            "bodoni",
            "antiqua",
            "schoolbook",
            "charter",
            "mincho",
            "kozmin",
            "heiseimin",
            "ryumin",
            "myungjo",
            "myeongjo",
            "song",
            "simsun",
            "ming",
            "batang",
            "cmr1",
            "cmti",
            "cmbx",
        ])
    {
        Family::Serif
    } else {
        Family::Sans
    }
}

/// The words of a name that only tell its style.
fn without_style(plain: &str) -> String {
    let mut s = plain.to_owned();
    for word in ["bold", "italic", "oblique", "regular", "normal"] {
        s = s.replace(word, "");
    }
    for tail in ["psmt", "mt", "ps"] {
        if s.len() > tail.len() + 3
            && let Some(cut) = s.strip_suffix(tail)
        {
            s.truncate(cut.len());
            break;
        }
    }
    s
}

/// Fonts made to replace others with the same measures.
fn twin(name: &str) -> Option<&'static str> {
    Some(match name {
        "calibri" => "carlito",
        "cambria" => "caladea",
        _ => return None,
    })
}

/// An installed font of that name: its program and whether it is slanted.
fn installed(plain: &str, bold: bool, italic: bool) -> Option<(Arc<Program>, bool)> {
    if let Some(f) = system::find(&[plain]) {
        return Some((f, true));
    }
    let base = without_style(plain);
    for base in [Some(base.as_str()), twin(&base)].into_iter().flatten() {
        let (b, i) = (
            if bold { "bold" } else { "" },
            if italic { "italic" } else { "" },
        );
        let styled = format!("{base}{b}{i}");
        if let Some(f) = system::find(&[&styled]) {
            return Some((f, true));
        }
        let (half, upright) = (format!("{base}{b}"), format!("{base}{i}"));
        if let Some(f) = system::find(&[&half]) {
            return Some((f, !italic));
        }
        if let Some(f) = system::find(&[&upright, base]) {
            return Some((f, !italic));
        }
    }
    None
}

impl Substitute {
    pub(super) fn choose(w: &Wanted<'_>) -> Option<Self> {
        let plain = plain(w.name);
        let has = |list: &[&str]| list.iter().any(|p| plain.contains(p));
        let bold = has(&["bold", "black", "heavy", "demi"])
            || w.flags & FORCE_BOLD != 0
            || w.weight >= BOLD_WEIGHT_MIN;
        let italic = has(&["italic", "oblique", "kursiv", "slanted"])
            || w.flags & ITALIC != 0
            || (w.angle != 0.0 && w.angle.abs() < 45.0);
        let wingdings = plain.starts_with("wingdings");
        let standard = standard_family(&plain);
        let family = match standard {
            Some(f) => f,
            None if wingdings || plain.starts_with("webdings") => Family::Dingbats,
            None => similar_family(&plain, w.flags),
        };
        let serif = family == Family::Serif;
        let (mut first, mut slant) = (None, 0.0);
        let mut exact = false;
        if matches!(standard, Some(Family::Sans | Family::Serif | Family::Mono)) {
            // The very font, if it is here; otherwise the bundled ones are as
            // good as any other.
            first = system::find_standard(&plain);
            exact = first.is_some();
        } else if standard.is_none()
            && !plain.is_empty()
            && let Some((f, slanted)) = installed(&plain, bold, italic)
        {
            first = Some(f);
            exact = true;
            slant = if slanted { 0.0 } else { SLANT };
        }
        let installed = first.is_some();
        let mut this = Self {
            first: match first {
                Some(f) => f,
                None => bundled(family, bold, italic)?,
            },
            family,
            bold,
            italic,
            installed,
            exact,
            wingdings: wingdings && !installed,
            slant,
            serif,
            collection: w.collection,
            cjk: OnceLock::new(),
        };
        if !installed
            && w.collection.is_some()
            && let Some(f) = this.cjk_font(w.collection)
        {
            this.first = f;
            this.installed = true;
            this.slant = if italic { SLANT } else { 0.0 };
        }
        Some(this)
    }

    fn cjk_font(&self, collection: Option<Collection>) -> Option<Arc<Program>> {
        let c = collection?;
        self.cjk
            .get_or_init(|| system::cjk(c, self.serif, self.bold))
            .clone()
    }

    /// The advance of a glyph of the standard 14 fonts where that of the
    /// bundled font is not the same.
    pub(super) fn standard_width(&self, name: &[u8]) -> Option<f64> {
        // Sans, sans bold, serif, serif bold, serif italic and bold italic.
        const WIDTHS: [(&[u8], [u16; 6]); 13] = [
            (b"Lcaron", [0, 0, 0, 0, 611, 0]),
            (b"dcaron", [643, 743, 588, 672, 544, 608]),
            (b"divide", [584, 584, 564, 570, 675, 570]),
            (b"lcaron", [299, 400, 344, 394, 300, 382]),
            (b"lozenge", [471, 0, 471, 0, 471, 0]),
            (b"macron", [333, 333, 333, 333, 333, 333]),
            (b"mu", [556, 611, 500, 556, 500, 0]),
            (b"partialdiff", [476, 0, 476, 0, 476, 0]),
            (b"periodcentered", [278, 278, 250, 250, 0, 0]),
            (b"plusminus", [584, 584, 564, 570, 675, 570]),
            (b"radical", [453, 0, 453, 0, 453, 0]),
            (b"summation", [600, 600, 600, 600, 600, 600]),
            (b"tcaron", [317, 389, 326, 416, 300, 366]),
        ];
        let column = match self.family {
            Family::Sans => usize::from(self.bold),
            Family::Serif => 2 + usize::from(self.bold) + 2 * usize::from(self.italic),
            _ => return None,
        };
        let i = WIDTHS.binary_search_by_key(&name, |w| w.0).ok()?;
        let w = WIDTHS[i].1[column];
        (w > 0 && !self.installed).then(|| f64::from(w) / 1000.0)
    }

    /// The glyph for a character, in the first font that has it.
    pub(super) fn by_unicode(&self, c: u32) -> Option<(Arc<Program>, u32)> {
        // Spaces of all sorts are blank in every font.
        if let Some(g) = in_font(&self.first, c) {
            return Some((self.first.clone(), g));
        }
        let twin = match c {
            0xa0 | 0x2000..=0x200a | 0x202f | 0x205f | 0x3000 => 0x20,
            0xad | 0x2010 | 0x2011 => 0x2d,
            0x2126 => 0x3a9,
            0x3a9 => 0x2126,
            0x394 => 0x2206,
            0x2206 => 0x394,
            0xb5 => 0x3bc,
            0x3bc => 0xb5,
            0x2215 => 0x2044,
            0x2219 => 0xb7,
            _ => 0,
        };
        if twin != 0
            && let Some(g) = in_font(&self.first, twin)
        {
            return Some((self.first.clone(), g));
        }
        let family = match self.family {
            Family::Serif | Family::Mono => self.family,
            _ => Family::Sans,
        };
        for f in [family, Family::Sans, Family::Symbol, Family::Dingbats] {
            if let Some(font) = bundled(f, self.bold, false)
                && let Some(g) = in_font(&font, c)
            {
                return Some((font, g));
            }
        }
        let collection = self.collection.or(match c {
            0x3040..=0x30ff => Some(Collection::Japan1),
            0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7af => Some(Collection::Korea1),
            0x2e80..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef => Some(Collection::Gb1),
            _ => None,
        });
        let font = self.cjk_font(collection)?;
        let g = in_font(&font, c)?;
        Some((font, g))
    }

    /// The glyph with a number in the very font that the document names.
    pub(super) fn by_number(&self, glyph: u32) -> Option<(Arc<Program>, u32)> {
        self.exact.then(|| (self.first.clone(), glyph))
    }

    /// The glyph for a name.
    pub(super) fn by_name(&self, name: &[u8]) -> Option<(Arc<Program>, u32)> {
        let named = |n: &[u8]| {
            // Only the bare fonts are looked up by name first.
            let bare = matches!(*self.first, Program::Cff(_));
            bare.then(|| self.first.by_name(n)).flatten()
        };
        if let Some(g) = named(name).or_else(|| same_glyph(name).iter().find_map(|n| named(n))) {
            return Some((self.first.clone(), g));
        }
        if let Some(c) = name_unicode(name)
            && let Some(found) = self.by_unicode(c)
        {
            return Some(found);
        }
        self.first.by_name(name).map(|g| (self.first.clone(), g))
    }
}

/// The glyph of a character in one font.
fn in_font(font: &Program, c: u32) -> Option<u32> {
    if font.sfnt().is_some() {
        return font.by_unicode(c);
    }
    let c = char::from_u32(c)?;
    [BuiltinEncoding::Symbol, BuiltinEncoding::ZapfDingbats]
        .iter()
        .find_map(|e| font.by_name(e.glyph_name(e.code_for_char(c)?)?.as_bytes()))
}

/// The characters of Wingdings that other fonts have too, or similar ones.
pub(super) fn wingdings(code: u8) -> Option<u32> {
    const CHARACTERS: [(u8, u16); 82] = [
        (0x21, 0x270f),
        (0x22, 0x2702),
        (0x23, 0x2701),
        (0x28, 0x260e),
        (0x29, 0x2706),
        (0x2a, 0x2709),
        (0x3e, 0x2707),
        (0x3f, 0x270d),
        (0x41, 0x270c),
        (0x46, 0x261e),
        (0x4a, 0x263a),
        (0x51, 0x2708),
        (0x52, 0x263c),
        (0x54, 0x2744),
        (0x56, 0x271e),
        (0x58, 0x2720),
        (0x59, 0x2721),
        (0x6c, 0x25cf),
        (0x6d, 0x274d),
        (0x6e, 0x25a0),
        (0x6f, 0x25a1),
        (0x70, 0x25a1),
        (0x71, 0x2751),
        (0x72, 0x2752),
        (0x73, 0x25c6),
        (0x74, 0x25c6),
        (0x75, 0x25c6),
        (0x76, 0x2756),
        (0x77, 0x25c6),
        (0x78, 0x2717),
        (0x7b, 0x2740),
        (0x7c, 0x273f),
        (0x7d, 0x275d),
        (0x7e, 0x275e),
        (0x81, 0x2460),
        (0x82, 0x2461),
        (0x83, 0x2462),
        (0x84, 0x2463),
        (0x85, 0x2464),
        (0x86, 0x2465),
        (0x87, 0x2466),
        (0x88, 0x2467),
        (0x89, 0x2468),
        (0x8a, 0x2469),
        (0x8c, 0x2776),
        (0x8d, 0x2777),
        (0x8e, 0x2778),
        (0x8f, 0x2779),
        (0x90, 0x277a),
        (0x91, 0x277b),
        (0x92, 0x277c),
        (0x93, 0x277d),
        (0x94, 0x277e),
        (0x95, 0x277f),
        (0x9e, 0x00b7),
        (0x9f, 0x2022),
        (0xa0, 0x25aa),
        (0xa1, 0x25cb),
        (0xa7, 0x25aa),
        (0xa8, 0x25a1),
        (0xaa, 0x2726),
        (0xab, 0x2605),
        (0xac, 0x2736),
        (0xad, 0x2734),
        (0xae, 0x2739),
        (0xaf, 0x2735),
        (0xb5, 0x272a),
        (0xb6, 0x2730),
        (0xd8, 0x27a2),
        (0xdf, 0x2190),
        (0xe0, 0x2192),
        (0xe1, 0x2191),
        (0xe2, 0x2193),
        (0xe8, 0x2794),
        (0xef, 0x2190),
        (0xf0, 0x2192),
        (0xf1, 0x2191),
        (0xf2, 0x2193),
        (0xfb, 0x2717),
        (0xfc, 0x2713),
        (0xfd, 0x2717),
        (0xfe, 0x2713),
    ];
    let i = CHARACTERS.binary_search_by_key(&code, |&(c, _)| c).ok()?;
    Some(u32::from(CHARACTERS[i].1))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    fn family(name: &str, flags: u32) -> (Family, bool, f64) {
        let w = Wanted {
            name: name.as_bytes(),
            flags,
            ..Wanted::default()
        };
        let s = Substitute::choose(&w).expect("substitute");
        (s.family, s.bold, s.slant)
    }

    #[test]
    fn names_choose_a_family_and_a_style() {
        assert_eq!(family("ABCDEF+ArialMT", 0), (Family::Sans, false, 0.0));
        assert_eq!(family("Arial,BoldItalic", 0), (Family::Sans, true, 0.0));
        assert_eq!(
            family("TimesNewRomanPS-BoldMT", 0),
            (Family::Serif, true, 0.0)
        );
        assert_eq!(family("CourierNew", 0), (Family::Mono, false, 0.0));
        assert_eq!(family("SymbolMT", 0).0, Family::Symbol);
        assert_eq!(family("ZapfDingbats", 0).0, Family::Dingbats);
        assert_eq!(family("Nobody-Has-This", SERIF).0, Family::Serif);
        assert_eq!(family("Nobody-Has-This", FIXED_PITCH).0, Family::Mono);
        assert_eq!(
            family("Nobody-Has-This", FORCE_BOLD),
            (Family::Sans, true, 0.0)
        );
    }

    #[test]
    fn every_character_of_wingdings_has_a_glyph() {
        let w = Wanted {
            name: b"Wingdings",
            ..Wanted::default()
        };
        let s = Substitute::choose(&w).expect("substitute");
        let lost: Vec<u8> = (0..=255)
            .filter(|&code| wingdings(code).is_some_and(|c| s.by_unicode(c).is_none()))
            .collect();
        assert!(!s.wingdings || lost.is_empty(), "{lost:x?}");
    }
}
