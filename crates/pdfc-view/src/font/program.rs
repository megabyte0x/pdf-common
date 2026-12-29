//! A font program of any kind, and the glyph names all of them share.
use super::cff::Cff;
use super::read::Blob;
use super::truetype::{TrueType, is_sfnt};
use super::type1::Type1;
use crate::path::Path;
use pdfc_encoding::pdf::{GlyphList, glyph_name_to_char};
use std::sync::Arc;

#[derive(Debug)]
#[allow(clippy::large_enum_variant)] // always behind an `Arc`
pub(super) enum Program {
    TrueType(TrueType),
    Cff(Cff),
    /// CFF outlines in an sfnt container.
    OpenType(TrueType, Cff),
    Type1(Type1),
}

impl Program {
    /// Reads a font by what its data look like, not by what it is called.
    pub(super) fn parse(data: Arc<Vec<u8>>, number: u32) -> Option<Self> {
        let blob = Blob::new(data);
        let d = blob.bytes();
        if is_sfnt(d) {
            let sfnt = TrueType::parse(&blob, number)?;
            if sfnt.cff.is_empty() {
                return Some(Self::TrueType(sfnt));
            }
            let cff = Cff::parse(&sfnt.cff)?;
            return Some(Self::OpenType(sfnt, cff));
        }
        if d.starts_with(b"%!") || d.first() == Some(&0x80) {
            return Type1::parse(d).map(Self::Type1);
        }
        if d.first() == Some(&1)
            && let Some(cff) = Cff::parse(&blob)
        {
            return Some(Self::Cff(cff));
        }
        // Something in front of the font, or no header at all.
        Type1::parse(d)
            .map(Self::Type1)
            .or_else(|| Cff::parse(&blob).map(Self::Cff))
            .or_else(|| {
                let sfnt = TrueType::parse(&blob, 0)?;
                sfnt.cff.is_empty().then_some(Self::TrueType(sfnt))
            })
    }

    /// A glyph's outline and advance in units of the em.
    pub(super) fn outline(&self, glyph: u32) -> Option<(Path, Option<f64>)> {
        match self {
            Self::TrueType(t) => Some((t.outline(glyph), self.advance(glyph))),
            Self::Cff(c) => c.outline(glyph).map(|(p, w)| (p, Some(w))),
            Self::OpenType(_, c) => c
                .outline(glyph)
                .map(|(p, w)| (p, self.advance(glyph).or(Some(w)))),
            Self::Type1(t) => t.outline(glyph).map(|(p, w)| (p, Some(w))),
        }
    }

    /// A glyph's advance in units of the em.
    pub(super) fn advance(&self, glyph: u32) -> Option<f64> {
        match self {
            Self::TrueType(t) | Self::OpenType(t, _) => {
                t.metrics(glyph).map(|(advance, _)| advance / t.units)
            }
            Self::Cff(c) => c.outline(glyph).map(|(_, w)| w),
            Self::Type1(t) => t.outline(glyph).map(|(_, w)| w),
        }
    }

    pub(super) const fn glyph_count(&self) -> usize {
        match self {
            Self::TrueType(t) => t.glyphs,
            Self::Cff(c) | Self::OpenType(_, c) => c.glyph_count(),
            Self::Type1(t) => t.glyph_count(),
        }
    }

    pub(super) fn by_name(&self, name: &[u8]) -> Option<u32> {
        match self {
            Self::TrueType(t) => t.by_name(name),
            Self::Cff(c) | Self::OpenType(_, c) => c.by_name(name),
            Self::Type1(t) => t.by_name(name),
        }
    }

    pub(super) const fn sfnt(&self) -> Option<&TrueType> {
        match self {
            Self::TrueType(t) | Self::OpenType(t, _) => Some(t),
            _ => None,
        }
    }

    /// The glyph of a Unicode character in a font with a character map.
    pub(super) fn by_unicode(&self, c: u32) -> Option<u32> {
        let t = self.sfnt()?;
        t.lookup(t.unicode_map()?, c)
    }
}

/// The Unicode character a glyph name stands for.
pub(super) fn name_unicode(name: &[u8]) -> Option<u32> {
    let name = std::str::from_utf8(name).ok()?;
    if let Some(c) = glyph_name_to_char(name, GlyphList::ZapfDingbats) {
        return Some(u32::from(c));
    }
    // Forms the specification does not have, but fonts do.
    let hex = |s: &str| {
        let ok = (4..=6).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit());
        ok.then(|| u32::from_str_radix(s, 16).ok())?
    };
    name.strip_prefix("uni")
        .or_else(|| name.strip_prefix("u+"))
        .or_else(|| name.strip_prefix('u'))
        .and_then(|s| hex(s.split(['.', '_']).next()?))
}

/// The number in names such as `g12`, `glyph12`, `cid34`, `index5`, `G6`.
pub(super) fn name_number(name: &[u8]) -> Option<u32> {
    let digits = name.iter().rev().take_while(|b| b.is_ascii_digit()).count();
    let (word, digits) = name.split_at(name.len() - digits);
    let known: [&[u8]; 9] = [
        b"g", b"G", b"gid", b"GID", b"glyph", b"cid", b"CID", b"index", b"c",
    ];
    if !known.contains(&word) || digits.is_empty() || digits.len() > 6 {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

/// Other names of the same glyph.
pub(super) fn same_glyph(name: &[u8]) -> &'static [&'static [u8]] {
    match name {
        b"nbspace" | b"nonbreakingspace" | b"uni00A0" => &[b"space"],
        b"sfthyphen" | b"softhyphen" | b"uni00AD" | b"minus" => &[b"hyphen"],
        b"hyphen" => &[b"sfthyphen", b"minus"],
        b"Delta" => &[b"increment", b"uni0394"],
        b"increment" => &[b"Delta", b"uni2206"],
        b"Omega" => &[b"Ohm", b"uni03A9"],
        b"Ohm" => &[b"Omega", b"uni2126"],
        b"mu" => &[b"mu1", b"uni00B5"],
        b"mu1" => &[b"mu", b"uni03BC"],
        b"periodcentered" => &[b"middot", b"bulletoperator"],
        b"middot" => &[b"periodcentered"],
        b"macron" => &[b"overscore"],
        b"overscore" => &[b"macron"],
        b"Euro" => &[b"euro", b"uni20AC"],
        b"euro" => &[b"Euro"],
        b"fraction" => &[b"divisionslash"],
        b"fi" => &[b"f_i", b"uniFB01"],
        b"fl" => &[b"f_l", b"uniFB02"],
        b"ff" => &[b"f_f", b"uniFB00"],
        b"ffi" => &[b"f_f_i", b"uniFB03"],
        b"ffl" => &[b"f_f_l", b"uniFB04"],
        b"f_i" => &[b"fi"],
        b"f_l" => &[b"fl"],
        b"f_f" => &[b"ff"],
        b"Tcommaaccent" => &[b"Tcedilla"],
        b"tcommaaccent" => &[b"tcedilla"],
        b"Tcedilla" => &[b"Tcommaaccent"],
        b"tcedilla" => &[b"tcommaaccent"],
        b"dotlessj" => &[b"uni0237"],
        _ => &[],
    }
}
