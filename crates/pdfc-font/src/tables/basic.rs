//! Small fixed-layout tables: `head`, `hhea`/`vhea`, `maxp`, `OS/2` and
//! `post` header fields (OpenType 1.9 chapter "Required tables").

use crate::error::{FontError, Result};
use crate::reader::{fixed_at, i16_at, u8_at, u16_at, u32_at};

/// Fields of the `head` table.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Head {
    /// Design units per em, 16 to 16 384.
    pub units_per_em: u16,
    /// Union of all glyph bounding boxes: x minimum.
    pub x_min: i16,
    /// Union of all glyph bounding boxes: y minimum.
    pub y_min: i16,
    /// Union of all glyph bounding boxes: x maximum.
    pub x_max: i16,
    /// Union of all glyph bounding boxes: y maximum.
    pub y_max: i16,
    /// Bold (bit 0), italic (bit 1) and other style bits.
    pub mac_style: u16,
    /// `loca` format: 0 for 16-bit offsets, 1 for 32-bit offsets.
    pub index_to_loc_format: i16,
    /// `fontRevision` as a number.
    pub font_revision: f32,
}

/// Size of the `head` table in bytes.
pub(crate) const HEAD_SIZE: usize = 54;

impl Head {
    /// Parses a `head` table.
    pub(crate) fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < HEAD_SIZE {
            return Err(FontError::Truncated);
        }
        let units_per_em = u16_at(data, 18)?;
        if !(16..=16_384).contains(&units_per_em) {
            return Err(FontError::Invalid("head.unitsPerEm out of range"));
        }
        Ok(Self {
            units_per_em,
            font_revision: fixed_at(data, 4)?,
            x_min: i16_at(data, 36)?,
            y_min: i16_at(data, 38)?,
            x_max: i16_at(data, 40)?,
            y_max: i16_at(data, 42)?,
            mac_style: u16_at(data, 44)?,
            index_to_loc_format: i16_at(data, 50)?,
        })
    }
}

/// Fields shared by `hhea` and `vhea`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MetricsHeader {
    /// Typographic ascent (`hhea`) or vertical ascent (`vhea`).
    pub ascender: i16,
    /// Typographic descent, usually negative.
    pub descender: i16,
    /// Extra line spacing.
    pub line_gap: i16,
    /// Largest advance.
    pub advance_max: u16,
    /// Caret slope rise; `caret_slope_run / caret_slope_rise` is the slant.
    pub caret_slope_rise: i16,
    /// Caret slope run.
    pub caret_slope_run: i16,
    /// Number of long metric records in `hmtx` / `vmtx`.
    pub number_of_metrics: u16,
}

impl MetricsHeader {
    /// Parses an `hhea` or `vhea` table.
    pub(crate) fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 36 {
            return Err(FontError::Truncated);
        }
        Ok(Self {
            ascender: i16_at(data, 4)?,
            descender: i16_at(data, 6)?,
            line_gap: i16_at(data, 8)?,
            advance_max: u16_at(data, 10)?,
            caret_slope_rise: i16_at(data, 18)?,
            caret_slope_run: i16_at(data, 20)?,
            number_of_metrics: u16_at(data, 34)?,
        })
    }
}

/// Number of glyphs from `maxp` (versions 0.5 and 1.0).
pub(crate) fn maxp_num_glyphs(data: &[u8]) -> Result<u16> {
    let version = u32_at(data, 0)?;
    if version != 0x0000_5000 && version != 0x0001_0000 {
        return Err(FontError::Invalid("maxp version"));
    }
    let n = u16_at(data, 4)?;
    if n == 0 {
        return Err(FontError::Invalid("font has no glyphs"));
    }
    Ok(n)
}

/// Fields of the `OS/2` table that layout and PDF embedding need.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Os2 {
    /// Table version, 0 to 5.
    pub version: u16,
    /// Average advance of lowercase (v0-2) or all (v3+) glyphs.
    pub x_avg_char_width: i16,
    /// Weight class, 100 (thin) to 900 (black).
    pub weight_class: u16,
    /// Width class, 1 (ultra-condensed) to 9 (ultra-expanded).
    pub width_class: u16,
    /// Embedding permissions.
    pub fs_type: u16,
    /// Strikeout stroke thickness.
    pub strikeout_size: i16,
    /// Strikeout position above the baseline.
    pub strikeout_position: i16,
    /// The ten PANOSE classification bytes.
    pub panose: [u8; 10],
    /// Font selection flags (italic bit 0, bold bit 5, regular bit 6,
    /// use-typo-metrics bit 7).
    pub fs_selection: u16,
    /// Typographic ascender.
    pub typo_ascender: i16,
    /// Typographic descender.
    pub typo_descender: i16,
    /// Typographic line gap.
    pub typo_line_gap: i16,
    /// Windows clipping ascent.
    pub win_ascent: u16,
    /// Windows clipping descent (positive).
    pub win_descent: u16,
    /// Height of lowercase x (version 2 and later), else `None`.
    pub x_height: Option<i16>,
    /// Height of capital letters (version 2 and later), else `None`.
    pub cap_height: Option<i16>,
    /// The Unicode range bits, ulUnicodeRange1..4.
    pub unicode_ranges: [u32; 4],
}

impl Os2 {
    /// Parses an `OS/2` table. Version 0 tables from old Apple fonts may stop
    /// after `usWinDescent` (78 bytes); shorter tables are rejected.
    pub(crate) fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 78 {
            return Err(FontError::Truncated);
        }
        let version = u16_at(data, 0)?;
        let mut panose = [0u8; 10];
        for (i, p) in panose.iter_mut().enumerate() {
            *p = u8_at(data, 32 + i)?;
        }
        let (x_height, cap_height) = if version >= 2 && data.len() >= 96 {
            (Some(i16_at(data, 86)?), Some(i16_at(data, 88)?))
        } else {
            (None, None)
        };
        Ok(Self {
            version,
            x_avg_char_width: i16_at(data, 2)?,
            weight_class: u16_at(data, 4)?,
            width_class: u16_at(data, 6)?,
            fs_type: u16_at(data, 8)?,
            strikeout_size: i16_at(data, 26)?,
            strikeout_position: i16_at(data, 28)?,
            panose,
            unicode_ranges: [
                u32_at(data, 42)?,
                u32_at(data, 46)?,
                u32_at(data, 50)?,
                u32_at(data, 54)?,
            ],
            fs_selection: u16_at(data, 62)?,
            typo_ascender: i16_at(data, 68)?,
            typo_descender: i16_at(data, 70)?,
            typo_line_gap: i16_at(data, 72)?,
            win_ascent: u16_at(data, 74)?,
            win_descent: u16_at(data, 76)?,
            x_height,
            cap_height,
        })
    }
}

/// Header fields of the `post` table.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PostHeader {
    /// Table version as a 16.16 number (1.0, 2.0, 2.5 or 3.0).
    pub version: u32,
    /// Italic angle in degrees counter-clockwise from vertical.
    pub italic_angle: f32,
    /// Underline position.
    pub underline_position: i16,
    /// Underline thickness.
    pub underline_thickness: i16,
    /// Whether the font is monospaced.
    pub is_fixed_pitch: bool,
}

impl PostHeader {
    /// Parses the 32-byte `post` header.
    pub(crate) fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 32 {
            return Err(FontError::Truncated);
        }
        Ok(Self {
            version: u32_at(data, 0)?,
            italic_angle: fixed_at(data, 4)?,
            underline_position: i16_at(data, 8)?,
            underline_thickness: i16_at(data, 10)?,
            is_fixed_pitch: u32_at(data, 12)? != 0,
        })
    }
}

/// One variation axis from `fvar`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VariationAxis {
    /// Axis tag, e.g. `wght`.
    pub tag: crate::Tag,
    /// Smallest value.
    pub min_value: f32,
    /// Default value.
    pub default_value: f32,
    /// Largest value.
    pub max_value: f32,
    /// Whether the axis should be hidden from users.
    pub hidden: bool,
    /// `name` id of the axis name.
    pub name_id: u16,
}

/// Parses the axis records of an `fvar` table.
pub(crate) fn parse_fvar_axes(data: &[u8]) -> Result<Vec<VariationAxis>> {
    if u16_at(data, 0)? != 1 {
        return Err(FontError::Unsupported("fvar major version"));
    }
    let axes_offset = usize::from(u16_at(data, 4)?);
    let axis_count = usize::from(u16_at(data, 8)?);
    let axis_size = usize::from(u16_at(data, 10)?);
    if axis_size < 20 {
        return Err(FontError::Invalid("fvar axis size"));
    }
    let mut axes = Vec::with_capacity(axis_count);
    for i in 0..axis_count {
        let at = axes_offset + i * axis_size;
        axes.push(VariationAxis {
            tag: crate::Tag::from_u32(u32_at(data, at)?),
            min_value: fixed_at(data, at + 4)?,
            default_value: fixed_at(data, at + 8)?,
            max_value: fixed_at(data, at + 12)?,
            hidden: u16_at(data, at + 16)? & 1 != 0,
            name_id: u16_at(data, at + 18)?,
        });
    }
    Ok(axes)
}
