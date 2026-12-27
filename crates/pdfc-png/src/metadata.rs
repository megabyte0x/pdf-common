//! Ancillary metadata chunks: `gAMA`, `cHRM`, `sRGB`, `iCCP`, `pHYs`,
//! `tEXt`, `zTXt` and `iTXt` (PNG specification, clause 11.3).

use pdfc_flate::{InflateError, InflateOptions};

use crate::chunk::{self, be_u32};
use crate::{DecodeError, EncodeError};

/// Image metadata from the ancillary chunks this crate understands.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    /// Image gamma times 100 000 (`gAMA`); 45 455 means 1/2.2.
    pub gamma: Option<u32>,
    /// Primary chromaticities and white point (`cHRM`).
    pub chromaticities: Option<Chromaticities>,
    /// The image is in the sRGB colour space with this intent (`sRGB`).
    pub srgb_intent: Option<RenderingIntent>,
    /// Embedded ICC profile (`iCCP`), decompressed.
    pub icc_profile: Option<IccProfile>,
    /// Pixel size or aspect ratio (`pHYs`).
    pub physical_dimensions: Option<PhysicalDimensions>,
    /// Text entries (`tEXt`, `zTXt`, `iTXt`) in file order.
    pub texts: Vec<TextEntry>,
}

/// CIE 1931 x,y chromaticities times 100 000 (`cHRM`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Chromaticities {
    /// White point x.
    pub white_x: u32,
    /// White point y.
    pub white_y: u32,
    /// Red x.
    pub red_x: u32,
    /// Red y.
    pub red_y: u32,
    /// Green x.
    pub green_x: u32,
    /// Green y.
    pub green_y: u32,
    /// Blue x.
    pub blue_x: u32,
    /// Blue y.
    pub blue_y: u32,
}

/// ICC rendering intent of an `sRGB` chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RenderingIntent {
    /// 0: perceptual.
    Perceptual,
    /// 1: relative colorimetric.
    RelativeColorimetric,
    /// 2: saturation.
    Saturation,
    /// 3: absolute colorimetric.
    AbsoluteColorimetric,
}

/// An embedded ICC profile (`iCCP`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct IccProfile {
    /// Profile name, 1 to 79 Latin-1 characters.
    pub name: String,
    /// The profile itself, decompressed.
    pub data: Vec<u8>,
}

/// Unit of a `pHYs` chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PhysicalUnit {
    /// Only the aspect ratio is known.
    Unknown,
    /// Pixels per metre.
    Meter,
}

/// Pixel density or aspect ratio (`pHYs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PhysicalDimensions {
    /// Pixels per unit along x.
    pub x_pixels_per_unit: u32,
    /// Pixels per unit along y.
    pub y_pixels_per_unit: u32,
    /// The unit.
    pub unit: PhysicalUnit,
}

/// Character set of a text entry, which picks its chunk type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextEncoding {
    /// ISO 8859-1 text (`tEXt`, or `zTXt` when compressed).
    Latin1,
    /// UTF-8 text with optional language tags (`iTXt`).
    Utf8,
}

/// One text entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TextEntry {
    /// Keyword, 1 to 79 printable Latin-1 characters ("Title", "Author", ...).
    pub keyword: String,
    /// The text.
    pub text: String,
    /// Which character set, and so which chunk type, the entry uses.
    pub encoding: TextEncoding,
    /// Whether the text is (or is to be) zlib-compressed.
    pub compressed: bool,
    /// `iTXt` language tag (empty when unknown or for Latin-1 entries).
    pub language_tag: String,
    /// `iTXt` keyword translated into the language (may be empty).
    pub translated_keyword: String,
}

impl TextEntry {
    /// An uncompressed Latin-1 (`tEXt`) entry.
    #[must_use]
    pub fn latin1(keyword: &str, text: &str) -> Self {
        Self {
            keyword: keyword.to_owned(),
            text: text.to_owned(),
            encoding: TextEncoding::Latin1,
            compressed: false,
            language_tag: String::new(),
            translated_keyword: String::new(),
        }
    }

    /// A UTF-8 (`iTXt`) entry.
    #[must_use]
    pub fn utf8(keyword: &str, text: &str, compressed: bool) -> Self {
        Self {
            encoding: TextEncoding::Utf8,
            compressed,
            ..Self::latin1(keyword, text)
        }
    }
}

/// Longest keyword or profile name the specification allows.
const KEYWORD_MAX_BYTES: usize = 79;

/// Reads metadata chunks while charging their decoded size to a budget.
#[derive(Debug)]
pub(crate) struct MetadataReader {
    budget_bytes: usize,
}

impl MetadataReader {
    pub(crate) const fn new(budget_bytes: usize) -> Self {
        Self { budget_bytes }
    }

    /// Takes in one ancillary chunk. Malformed chunks are skipped, as the
    /// specification allows for ancillary data; only the size limit is an
    /// error.
    pub(crate) fn read(
        &mut self,
        kind: [u8; 4],
        data: &[u8],
        metadata: &mut Metadata,
    ) -> Result<(), DecodeError> {
        match kind {
            chunk::GAMA => metadata.gamma = metadata.gamma.or(be_u32(data, 0)),
            chunk::CHRM => {
                metadata.chromaticities = metadata.chromaticities.or(parse_chromaticities(data));
            }
            chunk::SRGB => metadata.srgb_intent = metadata.srgb_intent.or(parse_intent(data)),
            chunk::PHYS => {
                metadata.physical_dimensions =
                    metadata.physical_dimensions.or(parse_physical(data));
            }
            chunk::ICCP if metadata.icc_profile.is_none() => {
                metadata.icc_profile = self.parse_icc(data)?;
            }
            chunk::TEXT | chunk::ZTXT | chunk::ITXT => {
                if let Some(entry) = self.parse_text(kind, data)? {
                    metadata.texts.push(entry);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn charge(&mut self, bytes: usize) -> Result<(), DecodeError> {
        self.budget_bytes = self
            .budget_bytes
            .checked_sub(bytes)
            .ok_or(DecodeError::LimitExceeded("metadata bytes"))?;
        Ok(())
    }

    /// Inflates a zlib stream within the remaining budget; `None` when the
    /// stream is malformed (the chunk is then skipped).
    fn inflate(&mut self, compressed: &[u8]) -> Result<Option<Vec<u8>>, DecodeError> {
        let options = InflateOptions {
            max_output: self.budget_bytes,
            ..InflateOptions::default()
        };
        match pdfc_flate::zlib_decompress_with(compressed, &options) {
            Ok(data) => {
                self.charge(data.len())?;
                Ok(Some(data))
            }
            Err(InflateError::OutputLimitExceeded) => {
                Err(DecodeError::LimitExceeded("metadata bytes"))
            }
            Err(_) => Ok(None),
        }
    }

    fn parse_icc(&mut self, data: &[u8]) -> Result<Option<IccProfile>, DecodeError> {
        let Some((name, rest)) = split_keyword(data) else {
            return Ok(None);
        };
        let Some((&0, compressed)) = rest.split_first() else {
            return Ok(None);
        };
        self.charge(name.len())?;
        Ok(self.inflate(compressed)?.map(|profile| IccProfile {
            name: latin1_to_string(name),
            data: profile,
        }))
    }

    fn parse_text(&mut self, kind: [u8; 4], data: &[u8]) -> Result<Option<TextEntry>, DecodeError> {
        let Some((keyword, rest)) = split_keyword(data) else {
            return Ok(None);
        };
        self.charge(keyword.len())?;
        let keyword = latin1_to_string(keyword);
        if kind == chunk::TEXT {
            self.charge(rest.len())?;
            return Ok(Some(TextEntry::latin1(&keyword, &latin1_to_string(rest))));
        }
        if kind == chunk::ZTXT {
            let Some((&0, compressed)) = rest.split_first() else {
                return Ok(None);
            };
            return Ok(self.inflate(compressed)?.map(|text| TextEntry {
                compressed: true,
                ..TextEntry::latin1(&keyword, &latin1_to_string(&text))
            }));
        }
        self.parse_international(keyword, rest)
    }

    /// The part of an `iTXt` chunk after the keyword.
    fn parse_international(
        &mut self,
        keyword: String,
        rest: &[u8],
    ) -> Result<Option<TextEntry>, DecodeError> {
        let [flag, method, rest @ ..] = rest else {
            return Ok(None);
        };
        if *flag > 1 || (*flag == 1 && *method != 0) {
            return Ok(None);
        }
        let mut fields = rest.splitn(3, |&b| b == 0);
        let (Some(language), Some(translated), Some(body)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Ok(None);
        };
        self.charge(language.len() + translated.len())?;
        let text = if *flag == 1 {
            match self.inflate(body)? {
                Some(text) => text,
                None => return Ok(None),
            }
        } else {
            self.charge(body.len())?;
            body.to_vec()
        };
        let (Ok(text), Ok(translated)) = (String::from_utf8(text), std::str::from_utf8(translated))
        else {
            return Ok(None);
        };
        Ok(Some(TextEntry {
            keyword,
            text,
            encoding: TextEncoding::Utf8,
            compressed: *flag == 1,
            language_tag: latin1_to_string(language),
            translated_keyword: translated.to_owned(),
        }))
    }
}

fn parse_chromaticities(data: &[u8]) -> Option<Chromaticities> {
    if data.len() != 32 {
        return None;
    }
    let value = |index: usize| be_u32(data, index * 4);
    Some(Chromaticities {
        white_x: value(0)?,
        white_y: value(1)?,
        red_x: value(2)?,
        red_y: value(3)?,
        green_x: value(4)?,
        green_y: value(5)?,
        blue_x: value(6)?,
        blue_y: value(7)?,
    })
}

fn parse_intent(data: &[u8]) -> Option<RenderingIntent> {
    match data {
        [0] => Some(RenderingIntent::Perceptual),
        [1] => Some(RenderingIntent::RelativeColorimetric),
        [2] => Some(RenderingIntent::Saturation),
        [3] => Some(RenderingIntent::AbsoluteColorimetric),
        _ => None,
    }
}

fn parse_physical(data: &[u8]) -> Option<PhysicalDimensions> {
    if data.len() != 9 {
        return None;
    }
    let unit = match data[8] {
        0 => PhysicalUnit::Unknown,
        1 => PhysicalUnit::Meter,
        _ => return None,
    };
    Some(PhysicalDimensions {
        x_pixels_per_unit: be_u32(data, 0)?,
        y_pixels_per_unit: be_u32(data, 4)?,
        unit,
    })
}

/// Splits a keyword (1 to 79 bytes, then a zero byte) from the rest.
fn split_keyword(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = data
        .iter()
        .take(KEYWORD_MAX_BYTES + 1)
        .position(|&b| b == 0)?;
    if end == 0 {
        return None;
    }
    Some((&data[..end], &data[end + 1..]))
}

fn latin1_to_string(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| char::from(b)).collect()
}

/// Latin-1 bytes of `text`, or `None` if a character is outside Latin-1.
fn string_to_latin1(text: &str) -> Option<Vec<u8>> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).ok())
        .collect()
}

/// Checks and encodes a keyword: 1 to 79 printable Latin-1 characters.
fn keyword_bytes(keyword: &str) -> Result<Vec<u8>, EncodeError> {
    let bytes =
        string_to_latin1(keyword).ok_or(EncodeError::InvalidMetadata("keyword is not Latin-1"))?;
    let printable = bytes.iter().all(|&b| (32..=126).contains(&b) || b >= 161);
    if bytes.is_empty() || bytes.len() > KEYWORD_MAX_BYTES || !printable {
        return Err(EncodeError::InvalidMetadata(
            "keyword must be 1 to 79 printable Latin-1 characters",
        ));
    }
    Ok(bytes)
}

/// Writes the chunks that must precede `PLTE`: `gAMA`, `cHRM`, `sRGB`,
/// `iCCP`.
pub(crate) fn write_color_chunks(
    out: &mut Vec<u8>,
    metadata: &Metadata,
    level: u8,
) -> Result<(), EncodeError> {
    if let Some(gamma) = metadata.gamma {
        chunk::write_chunk(out, chunk::GAMA, &gamma.to_be_bytes());
    }
    if let Some(c) = metadata.chromaticities {
        let values = [
            c.white_x, c.white_y, c.red_x, c.red_y, c.green_x, c.green_y, c.blue_x, c.blue_y,
        ];
        let data: Vec<u8> = values.iter().flat_map(|v| v.to_be_bytes()).collect();
        chunk::write_chunk(out, chunk::CHRM, &data);
    }
    if let Some(intent) = metadata.srgb_intent {
        let code = match intent {
            RenderingIntent::Perceptual => 0u8,
            RenderingIntent::RelativeColorimetric => 1,
            RenderingIntent::Saturation => 2,
            RenderingIntent::AbsoluteColorimetric => 3,
        };
        chunk::write_chunk(out, chunk::SRGB, &[code]);
    }
    if let Some(icc) = &metadata.icc_profile {
        let mut data = keyword_bytes(&icc.name)?;
        data.extend_from_slice(&[0, 0]);
        data.extend_from_slice(&pdfc_flate::zlib_compress(&icc.data, level.max(1)));
        write_bounded(out, chunk::ICCP, &data)?;
    }
    Ok(())
}

/// Writes `pHYs` and the text chunks, which may go anywhere before `IDAT`.
pub(crate) fn write_other_chunks(
    out: &mut Vec<u8>,
    metadata: &Metadata,
    level: u8,
) -> Result<(), EncodeError> {
    if let Some(p) = metadata.physical_dimensions {
        let mut data = Vec::with_capacity(9);
        data.extend_from_slice(&p.x_pixels_per_unit.to_be_bytes());
        data.extend_from_slice(&p.y_pixels_per_unit.to_be_bytes());
        data.push(u8::from(p.unit == PhysicalUnit::Meter));
        chunk::write_chunk(out, chunk::PHYS, &data);
    }
    for entry in &metadata.texts {
        let (kind, data) = text_chunk(entry, level.max(1))?;
        write_bounded(out, kind, &data)?;
    }
    Ok(())
}

fn text_chunk(entry: &TextEntry, level: u8) -> Result<([u8; 4], Vec<u8>), EncodeError> {
    let mut data = keyword_bytes(&entry.keyword)?;
    data.push(0);
    match entry.encoding {
        TextEncoding::Latin1 => {
            let text = string_to_latin1(&entry.text).ok_or(EncodeError::InvalidMetadata(
                "Latin-1 text has other characters",
            ))?;
            if entry.compressed {
                data.push(0);
                data.extend_from_slice(&pdfc_flate::zlib_compress(&text, level));
                Ok((chunk::ZTXT, data))
            } else {
                data.extend_from_slice(&text);
                Ok((chunk::TEXT, data))
            }
        }
        TextEncoding::Utf8 => {
            let language = string_to_latin1(&entry.language_tag)
                .filter(|tag| tag.iter().all(|&b| b.is_ascii_graphic() || b == b' '))
                .ok_or(EncodeError::InvalidMetadata("language tag is not ASCII"))?;
            if entry.translated_keyword.contains('\0') {
                return Err(EncodeError::InvalidMetadata(
                    "translated keyword has a zero",
                ));
            }
            data.extend_from_slice(&[u8::from(entry.compressed), 0]);
            data.extend_from_slice(&language);
            data.push(0);
            data.extend_from_slice(entry.translated_keyword.as_bytes());
            data.push(0);
            if entry.compressed {
                data.extend_from_slice(&pdfc_flate::zlib_compress(entry.text.as_bytes(), level));
            } else {
                data.extend_from_slice(entry.text.as_bytes());
            }
            Ok((chunk::ITXT, data))
        }
    }
}

fn write_bounded(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) -> Result<(), EncodeError> {
    if data.len() > chunk::CHUNK_DATA_MAX_BYTES {
        return Err(EncodeError::InvalidMetadata("entry larger than a chunk"));
    }
    chunk::write_chunk(out, kind, data);
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn keywords_are_validated() {
        assert!(keyword_bytes("Title").is_ok());
        assert!(keyword_bytes("").is_err());
        assert!(keyword_bytes(&"k".repeat(80)).is_err());
        assert!(keyword_bytes("tab\there").is_err());
        assert!(keyword_bytes("日本").is_err());
    }

    #[test]
    fn text_chunks_round_trip() {
        let entries = [
            TextEntry::latin1("Title", "café"),
            TextEntry {
                compressed: true,
                ..TextEntry::latin1("Comment", &"z".repeat(500))
            },
            TextEntry {
                language_tag: "ja".into(),
                translated_keyword: "題名".into(),
                ..TextEntry::utf8("Title", "日本語のテキスト", true)
            },
            TextEntry::utf8("Author", "ünïcode", false),
        ];
        for entry in entries {
            let (kind, data) = text_chunk(&entry, 6).expect("valid");
            let mut reader = MetadataReader::new(1 << 20);
            let mut metadata = Metadata::default();
            reader
                .read(kind, &data, &mut metadata)
                .expect("within budget");
            assert_eq!(metadata.texts, vec![entry]);
        }
    }

    #[test]
    fn budget_limits_decompressed_text() {
        let entry = TextEntry {
            compressed: true,
            ..TextEntry::latin1("Big", &"a".repeat(100_000))
        };
        let (kind, data) = text_chunk(&entry, 9).expect("valid");
        let mut reader = MetadataReader::new(50_000);
        let mut metadata = Metadata::default();
        assert_eq!(
            reader.read(kind, &data, &mut metadata),
            Err(DecodeError::LimitExceeded("metadata bytes"))
        );
    }

    #[test]
    fn malformed_chunks_are_skipped() {
        let mut reader = MetadataReader::new(1 << 20);
        let mut metadata = Metadata::default();
        for (kind, data) in [
            (chunk::TEXT, &b"no separator"[..]),
            (chunk::ZTXT, b"k\0\x01junk"),
            (chunk::ITXT, b"k\0\x02\0"),
            (chunk::ICCP, b"\0\0"),
            (chunk::CHRM, b"short"),
            (chunk::PHYS, b"\0\0\0\x01\0\0\0\x01\x07"),
            (chunk::SRGB, b"\x09"),
        ] {
            reader.read(kind, data, &mut metadata).expect("skipped");
        }
        assert_eq!(metadata, Metadata::default());
    }
}
