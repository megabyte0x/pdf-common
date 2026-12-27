use crate::hash::{KeyedMap, keyed_map};
use crate::{FallbackFonts, Fonts, MissingFonts, text::FaceInfo, type1::Type1};
use pdfc_content::{data, invalid};
use pdfc_core::{Error, Result};
use pdfc_font::{CffProgram, Font, GlyphId, Limits, OutlineBuilder, Segment};
use pdfc_ops::std14::StandardFont;
use pdfc_raster::{Path, PathBuilder, Rect, Transform};
use pdfc_text::{Glyph, Source};
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Family {
    Sans,
    Serif,
    Mono,
    Symbol,
}

fn strip_subset_tag(base: &[u8]) -> &[u8] {
    if base.len() > 7 && base[6] == b'+' && base[..6].iter().all(u8::is_ascii_uppercase) {
        &base[7..]
    } else {
        base
    }
}

fn contains_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

pub(super) fn class(base: &[u8], info: &FaceInfo) -> (Family, usize) {
    let name = strip_subset_tag(base);
    let family = if let Some(std14) = info.std14 {
        match std14 {
            StandardFont::Courier
            | StandardFont::CourierBold
            | StandardFont::CourierOblique
            | StandardFont::CourierBoldOblique => Family::Mono,
            StandardFont::TimesRoman
            | StandardFont::TimesBold
            | StandardFont::TimesItalic
            | StandardFont::TimesBoldItalic => Family::Serif,
            StandardFont::Helvetica
            | StandardFont::HelveticaBold
            | StandardFont::HelveticaOblique
            | StandardFont::HelveticaBoldOblique => Family::Sans,
            StandardFont::Symbol | StandardFont::ZapfDingbats => Family::Symbol,
        }
    } else if (info.flags & (1 << 0)) != 0 {
        Family::Mono
    } else if (info.flags & (1 << 1)) != 0 {
        Family::Serif
    } else if (info.flags & (1 << 2)) != 0 && (info.flags & (1 << 5)) == 0 {
        Family::Symbol
    } else if contains_ascii_ci(name, b"courier")
        || contains_ascii_ci(name, b"mono")
        || contains_ascii_ci(name, b"consol")
    {
        Family::Mono
    } else if contains_ascii_ci(name, b"times")
        || contains_ascii_ci(name, b"serif")
        || contains_ascii_ci(name, b"roman")
        || contains_ascii_ci(name, b"georgia")
        || contains_ascii_ci(name, b"garamond")
        || contains_ascii_ci(name, b"minion")
    {
        Family::Serif
    } else if contains_ascii_ci(name, b"symbol")
        || contains_ascii_ci(name, b"dingbat")
        || contains_ascii_ci(name, b"wingding")
    {
        Family::Symbol
    } else {
        Family::Sans
    };

    let bold = matches!(
        info.std14,
        Some(
            StandardFont::HelveticaBold
                | StandardFont::HelveticaBoldOblique
                | StandardFont::TimesBold
                | StandardFont::TimesBoldItalic
                | StandardFont::CourierBold
                | StandardFont::CourierBoldOblique
        )
    ) || (info.flags & (1 << 18)) != 0
        || info.weight.is_some_and(|w| w >= 600.0)
        || contains_ascii_ci(name, b"bold")
        || contains_ascii_ci(name, b"black")
        || contains_ascii_ci(name, b"heavy")
        || contains_ascii_ci(name, b"semibold");

    let italic = matches!(
        info.std14,
        Some(
            StandardFont::HelveticaOblique
                | StandardFont::HelveticaBoldOblique
                | StandardFont::TimesItalic
                | StandardFont::TimesBoldItalic
                | StandardFont::CourierOblique
                | StandardFont::CourierBoldOblique
        )
    ) || (info.flags & (1 << 6)) != 0
        || contains_ascii_ci(name, b"italic")
        || contains_ascii_ci(name, b"oblique");

    let style = (usize::from(italic) << 1) | usize::from(bold);
    (family, style)
}

pub(super) fn std14_for_class(base: &[u8], info: &FaceInfo) -> StandardFont {
    let (family, style) = class(base, info);
    match (family, style) {
        (Family::Sans, 0) => StandardFont::Helvetica,
        (Family::Sans, 1) => StandardFont::HelveticaBold,
        (Family::Sans, 2) => StandardFont::HelveticaOblique,
        (Family::Sans, _) => StandardFont::HelveticaBoldOblique,
        (Family::Serif, 0) => StandardFont::TimesRoman,
        (Family::Serif, 1) => StandardFont::TimesBold,
        (Family::Serif, 2) => StandardFont::TimesItalic,
        (Family::Serif, _) => StandardFont::TimesBoldItalic,
        (Family::Mono, 0) => StandardFont::Courier,
        (Family::Mono, 1) => StandardFont::CourierBold,
        (Family::Mono, 2) => StandardFont::CourierOblique,
        (Family::Mono, _) => StandardFont::CourierBoldOblique,
        (Family::Symbol, _) => StandardFont::Symbol,
    }
}

#[derive(Eq, PartialEq, Hash)]
enum Mapping {
    Scalar(char),
    Other(String),
}

pub(super) struct Outline {
    pub id: usize,
    pub path: Path,
    pub bounds: Option<Rect>,
    pub grid_aligned: bool,
    pub advance: Option<f32>,
}

enum Program<'a> {
    Sfnt(Box<Font<'a>>),
    Compact(Box<CffProgram>),
    Postscript(Type1),
}
pub(super) struct Cache<'a> {
    named: Fonts<'a>,
    fallback: FallbackFonts<'a>,
    missing: MissingFonts,
    programs: KeyedMap<usize, Program<'a>>,
    paths: KeyedMap<(usize, u32, Option<u16>, Mapping), Outline>,
    bytes: usize,
    segments: u32,
}
impl<'a> Cache<'a> {
    pub(super) fn new(
        named: Fonts<'a>,
        fallback: FallbackFonts<'a>,
        missing: MissingFonts,
    ) -> Self {
        Self {
            named,
            fallback,
            missing,
            programs: keyed_map(8),
            paths: keyed_map(128),
            bytes: 32 << 20,
            segments: 500_000,
        }
    }
    fn program(&mut self, src: &Source<'_>, info: &FaceInfo) -> Result<Option<usize>> {
        let substitute = if src.file.is_none() {
            let found = self
                .named
                .iter()
                .find(|(name, _)| *name == src.base)
                .map(|(_, bytes)| *bytes)
                .or_else(|| {
                    let (family, style) = class(src.base, info);
                    match family {
                        Family::Sans => self.fallback.sans[style].or(self.fallback.sans[0]),
                        Family::Serif => self.fallback.serif[style].or(self.fallback.serif[0]),
                        Family::Mono => self.fallback.mono[style].or(self.fallback.mono[0]),
                        Family::Symbol => self.fallback.symbol,
                    }
                });
            match found {
                Some(bytes) => Some(bytes),
                None => match self.missing {
                    MissingFonts::Error => {
                        return Err(Error::Unsupported("missing substitute font"));
                    }
                    MissingFonts::Skip => return Ok(None),
                },
            }
        } else {
            None
        };
        let key = if let Some(file) = src.file {
            std::ptr::from_ref(file) as usize
        } else {
            substitute.ok_or(invalid("font"))?.as_ptr() as usize
        };
        if self.programs.contains_key(&key) {
            return Ok(Some(key));
        }
        if self.programs.len() >= 32 {
            return Err(Error::Limit("font programs"));
        }
        let limit = self.bytes.min(16 << 20);
        let bytes = if let Some(file) = src.file {
            Cow::Owned(data(file, limit)?)
        } else {
            let bytes = substitute.ok_or(invalid("font"))?;
            if bytes.len() > limit {
                return Err(Error::Limit("font file"));
            }
            Cow::Borrowed(bytes)
        };
        self.bytes -= bytes.len();
        let limits = Limits {
            max_input_bytes: limit,
            max_decompressed_bytes: limit,
            max_glyph_points: 8192,
            max_charstring_ops: 8192,
            max_composite_components: 256,
            ..Limits::default()
        };
        let program = if bytes.starts_with(b"%!") {
            Program::Postscript(Type1::parse(&bytes)?)
        } else if bytes.first() == Some(&1) {
            Program::Compact(Box::new(
                CffProgram::parse(bytes.into_owned(), limits).map_err(|_| invalid("CFF font"))?,
            ))
        } else {
            if bytes.starts_with(b"wOF") {
                return Err(Error::Unsupported("web font"));
            }
            let face = match bytes {
                Cow::Borrowed(data) => Font::parse(data, limits),
                Cow::Owned(data) => Font::parse(&data, limits).map(Font::into_owned),
            }
            .map_err(|_| invalid("sfnt font"))?;
            Program::Sfnt(Box::new(face))
        };
        self.programs.insert(key, program);
        Ok(Some(key))
    }
    pub(super) fn path(
        &mut self,
        g: &Glyph<&str>,
        src: &Source<'_>,
        info: &FaceInfo,
    ) -> Result<Option<&Outline>> {
        use std::collections::hash_map::Entry;
        let Some(id) = self.program(src, info)? else {
            return Ok(None);
        };
        let program = self.programs.get(&id).ok_or(invalid("font cache"))?;
        let text = if matches!(program, Program::Sfnt(_)) {
            g.text
        } else {
            src.name.unwrap_or(g.text)
        };
        let mut chars = text.chars();
        let mapping = match (chars.next(), chars.next()) {
            (Some(c), None) => Mapping::Scalar(c),
            _ => Mapping::Other(text.to_owned()),
        };
        let index = self.paths.len();
        match self.paths.entry((id, g.code, src.gid, mapping)) {
            Entry::Occupied(entry) => Ok(Some(entry.into_mut())),
            Entry::Vacant(entry) => {
                if index >= 4096 {
                    return Err(Error::Limit("unique glyphs"));
                }
                let Some((path, advance)) = program.outline(g, src, info, self.missing)? else {
                    return Ok(None);
                };
                self.segments = self
                    .segments
                    .checked_sub(path.len() as u32)
                    .ok_or(Error::Limit("glyph outlines"))?;
                let bounds = (!path
                    .segments()
                    .any(|s| matches!(s, pdfc_raster::Segment::CubicTo(..))))
                .then(|| path.bounds())
                .flatten();
                let grid_aligned = path.points().iter().all(|p| (p.y * 4096.).fract() == 0.);
                Ok(Some(entry.insert(Outline {
                    id: index,
                    bounds,
                    path,
                    grid_aligned,
                    advance,
                })))
            }
        }
    }
}
impl Program<'_> {
    fn outline(
        &self,
        g: &Glyph<&str>,
        src: &Source<'_>,
        info: &FaceInfo,
        missing: MissingFonts,
    ) -> Result<Option<(Path, Option<f32>)>> {
        let mut out = OutlineBuilder::default();
        let is_substitute = src.file.is_none();
        let (units, advance) = match self {
            Self::Sfnt(font) => {
                let gid = if !is_substitute && let Some(id) = src.gid {
                    GlyphId(id)
                } else {
                    let mut chars = g.text.chars();
                    let found = match (chars.next(), chars.next()) {
                        (Some(c), None) if c != '\u{FFFD}' => font.glyph_for_char(c),
                        (None, None)
                            if is_substitute && class(src.base, info).0 == Family::Symbol =>
                        {
                            char::from_u32(0xF000 + g.code).and_then(|c| font.glyph_for_char(c))
                        }
                        _ => {
                            if is_substitute && missing == MissingFonts::Skip {
                                return Ok(None);
                            }
                            if g.text.is_empty() {
                                return Err(invalid("glyph text"));
                            }
                            return Err(Error::Unsupported("simple glyph mapping"));
                        }
                    };
                    match found {
                        Some(id) => id,
                        None if is_substitute && missing == MissingFonts::Skip => return Ok(None),
                        None => return Err(invalid("missing font glyph")),
                    }
                };
                font.outline(gid, &mut out)
                    .map_err(|_| invalid("sfnt outline"))?;
                let upem = f32::from(font.units_per_em());
                let adv = (upem > 0.)
                    .then(|| font.advance_width(gid).map(|w| f32::from(w) / upem))
                    .flatten();
                (upem, adv)
            }
            Self::Compact(font) => {
                let id = font
                    .glyph(if is_substitute { None } else { src.gid }, src.name)
                    .map_err(|_| invalid("CFF mapping"))?;
                font.outline(id, &mut out)
                    .map_err(|_| invalid("CFF outline"))?;
                (1000., None)
            }
            Self::Postscript(font) => {
                font.outline(src.name.ok_or(invalid("Type 1 glyph name"))?, &mut out)?;
                (1000., None)
            }
        };
        if out.segments.len() > 8192 || units <= 0. {
            return Err(Error::Limit("glyph geometry"));
        }
        let mut path = PathBuilder::new();
        for segment in out.segments {
            match segment {
                Segment::MoveTo(x, y) => path.move_to(x, y),
                Segment::LineTo(x, y) => path.line_to(x, y),
                Segment::QuadTo(x, y, u, v) => path.quad_to(x, y, u, v),
                Segment::CurveTo(x, y, u, v, w, z) => path.cubic_to(x, y, u, v, w, z),
                Segment::Close => path.close(),
            };
        }
        Ok(Some((
            path.finish()
                .transform(Transform::scale(1. / units, 1. / units)),
            advance,
        )))
    }
}
