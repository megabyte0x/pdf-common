//! Pictures: format sniffing, pixel-size parsing, sizing modes and the
//! media parts they are stored in (ECMA-376 Part 1, 19.3.1.37 `pic`,
//! 20.1.8.14 `blip`; the SVG extension follows [MS-ODRAWXML] 2.3.10 `svgBlip`).
//!
//! Header parsing follows the PNG specification (IHDR, ISO/IEC 15948),
//! JPEG (ITU-T T.81, B.1.1: SOF markers), `GIF89a` (logical screen
//! descriptor) and SVG 1.1 (`width`, `height`, `viewBox` of the root).

use std::collections::HashMap;
use std::sync::Arc;

use crate::PptxError;
use crate::rels::DrawCtx;
use crate::shape::{ShapeType, Transform, write_cnvpr, write_geometry, write_xfrm};
use crate::text::Hyperlink;
use crate::units::{Frame, Length, Rect, emu_from_f64};
use crate::xml::Xml;

/// Bytes of an SVG document searched for the root element.
const SVG_SNIFF_BYTES: usize = 64 * 1024;
/// Largest pixel dimension accepted from a header.
const PIXELS_MAX: u32 = 1 << 24;

/// Image encodings that can be embedded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ImageFormat {
    /// PNG.
    Png,
    /// JPEG (JFIF or Exif).
    Jpeg,
    /// GIF.
    Gif,
    /// SVG, embedded with a PNG fallback.
    Svg,
}

impl ImageFormat {
    /// File extension used for the media part.
    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Gif => "gif",
            Self::Svg => "svg",
        }
    }

    /// MIME content type of the media part.
    #[must_use]
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Svg => "image/svg+xml",
        }
    }
}

/// Encoded image bytes with their format and pixel size. Cloning is cheap
/// (the bytes are shared), and the same data used many times is stored once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageData {
    bytes: Arc<[u8]>,
    format: ImageFormat,
    size_px: Option<(u32, u32)>,
    /// PNG shown by readers without SVG support (SVG only).
    fallback: Option<Arc<[u8]>>,
}

impl ImageData {
    /// Sniffs the format of `bytes` (PNG, JPEG, GIF or SVG) and reads the
    /// pixel size from its header. An SVG gets a transparent 1×1 PNG
    /// fallback; use [`ImageData::svg`] to supply a real one.
    ///
    /// # Errors
    ///
    /// [`PptxError::InvalidImage`] for an unknown format or a corrupt header.
    pub fn new(bytes: impl Into<Arc<[u8]>>) -> Result<Self, PptxError> {
        let bytes = bytes.into();
        let format = sniff(&bytes).ok_or(PptxError::InvalidImage("unknown image format"))?;
        if format == ImageFormat::Svg {
            return Self::svg(bytes, None);
        }
        let size_px = Some(raster_size(format, &bytes)?);
        Ok(Self {
            bytes,
            format,
            size_px,
            fallback: None,
        })
    }

    /// An SVG image with a PNG fallback for readers that cannot draw SVG.
    /// Without a fallback, a transparent 1×1 PNG is used.
    ///
    /// # Errors
    ///
    /// [`PptxError::InvalidImage`] if `svg` has no `<svg` root or the
    /// fallback is not a valid PNG.
    pub fn svg(
        svg: impl Into<Arc<[u8]>>,
        fallback_png: Option<Arc<[u8]>>,
    ) -> Result<Self, PptxError> {
        let svg = svg.into();
        if sniff(&svg) != Some(ImageFormat::Svg) {
            return Err(PptxError::InvalidImage(
                "SVG data has no <svg> root element",
            ));
        }
        let mut size_px = svg_size(&svg);
        let fallback = match fallback_png {
            Some(png) => {
                let png_size = raster_size(ImageFormat::Png, &png)?;
                size_px = size_px.or(Some(png_size));
                png
            }
            None => transparent_png().into(),
        };
        Ok(Self {
            bytes: svg,
            format: ImageFormat::Svg,
            size_px,
            fallback: Some(fallback),
        })
    }

    /// The format.
    #[must_use]
    pub fn format(&self) -> ImageFormat {
        self.format
    }

    /// Width and height in pixels, when the header gives them.
    #[must_use]
    pub fn size_px(&self) -> Option<(u32, u32)> {
        self.size_px
    }

    /// The encoded bytes.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Total bytes stored for this image (including an SVG fallback).
    pub(crate) fn stored_bytes(&self) -> usize {
        self.bytes.len() + self.fallback.as_ref().map_or(0, |f| f.len())
    }

    fn key(&self) -> usize {
        Arc::as_ptr(&self.bytes).cast::<u8>() as usize
    }
}

/// Recognises the format from magic numbers.
fn sniff(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormat::Png);
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(ImageFormat::Jpeg);
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some(ImageFormat::Gif);
    }
    let head = &bytes[..bytes.len().min(SVG_SNIFF_BYTES)];
    find(head, b"<svg").map(|_| ImageFormat::Svg)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn checked_size(w: u32, h: u32) -> Result<(u32, u32), PptxError> {
    if w == 0 || h == 0 || w > PIXELS_MAX || h > PIXELS_MAX {
        return Err(PptxError::InvalidImage("pixel size out of range"));
    }
    Ok((w, h))
}

/// Pixel size from a PNG, JPEG or GIF header.
fn raster_size(format: ImageFormat, b: &[u8]) -> Result<(u32, u32), PptxError> {
    let be32 = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    match format {
        ImageFormat::Png => {
            if b.len() < 24 || &b[12..16] != b"IHDR" || !b.starts_with(b"\x89PNG") {
                return Err(PptxError::InvalidImage("PNG without IHDR"));
            }
            checked_size(be32(16), be32(20))
        }
        ImageFormat::Gif => {
            if b.len() < 10 {
                return Err(PptxError::InvalidImage("truncated GIF header"));
            }
            let w = u32::from(u16::from_le_bytes([b[6], b[7]]));
            let h = u32::from(u16::from_le_bytes([b[8], b[9]]));
            checked_size(w, h)
        }
        ImageFormat::Jpeg => jpeg_size(b),
        ImageFormat::Svg => Err(PptxError::InvalidImage("SVG is not a raster format")),
    }
}

/// Walks JPEG marker segments up to the first start-of-frame.
fn jpeg_size(b: &[u8]) -> Result<(u32, u32), PptxError> {
    let truncated = PptxError::InvalidImage("JPEG without a frame header");
    let mut i = 2usize;
    // Each pass consumes at least two bytes, so this ends.
    while i + 1 < b.len() {
        if b[i] != 0xFF {
            return Err(PptxError::InvalidImage("corrupt JPEG marker"));
        }
        let marker = b[i + 1];
        i += 2;
        match marker {
            0xFF => i -= 1, // fill byte: re-read from the second 0xFF
            0x01 | 0xD0..=0xD7 => {}
            0xD9 | 0xDA => return Err(truncated),
            _ => {
                if i + 2 > b.len() {
                    return Err(truncated);
                }
                let len = usize::from(u16::from_be_bytes([b[i], b[i + 1]]));
                let is_sof = matches!(marker, 0xC0..=0xCF) && !matches!(marker, 0xC4 | 0xC8 | 0xCC);
                if is_sof {
                    if len < 7 || i + 7 > b.len() {
                        return Err(truncated);
                    }
                    let h = u32::from(u16::from_be_bytes([b[i + 3], b[i + 4]]));
                    let w = u32::from(u16::from_be_bytes([b[i + 5], b[i + 6]]));
                    return checked_size(w, h);
                }
                if len < 2 {
                    return Err(PptxError::InvalidImage("corrupt JPEG segment length"));
                }
                i += len;
            }
        }
    }
    Err(truncated)
}

/// Size of an SVG from the root's `width`/`height`, else its `viewBox`.
fn svg_size(svg: &[u8]) -> Option<(u32, u32)> {
    let head = &svg[..svg.len().min(SVG_SNIFF_BYTES)];
    let start = find(head, b"<svg")?;
    let end = head[start..].iter().position(|&c| c == b'>')? + start;
    let tag = std::str::from_utf8(&head[start..end]).ok()?;
    let length = |name: &str| attr_value(tag, name).and_then(parse_css_px);
    if let (Some(w), Some(h)) = (length("width"), length("height")) {
        return to_pixels(w, h);
    }
    let view_box = attr_value(tag, "viewBox")?;
    let nums: Vec<f64> = view_box
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|s| !s.is_empty())
        .take(5)
        .filter_map(|s| s.parse().ok())
        .collect();
    match nums.as_slice() {
        [_, _, w, h] => to_pixels(*w, *h),
        _ => None,
    }
}

fn to_pixels(w: f64, h: f64) -> Option<(u32, u32)> {
    let ok = |v: f64| v.is_finite() && v >= 1.0 && v <= f64::from(PIXELS_MAX);
    (ok(w) && ok(h)).then(|| (w.round() as u32, h.round() as u32))
}

/// The value of attribute `name` in a start tag.
fn attr_value<'t>(tag: &'t str, name: &str) -> Option<&'t str> {
    let mut rest = tag;
    // Each pass moves past one occurrence of `name`.
    while let Some(pos) = rest.find(name) {
        let before = rest[..pos].chars().next_back();
        let after = rest[pos + name.len()..].trim_start();
        rest = &rest[pos + name.len()..];
        if !before.is_some_and(|c| c.is_ascii_whitespace()) {
            continue;
        }
        let Some(value) = after.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next()?;
        if quote != '"' && quote != '\'' {
            return None;
        }
        let body = &value[1..];
        return body.find(quote).map(|e| &body[..e]);
    }
    None
}

/// A CSS length in pixels (96 per inch); percentages are not sizes.
fn parse_css_px(value: &str) -> Option<f64> {
    let v = value.trim();
    let units: [(&str, f64); 7] = [
        ("px", 1.0),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
        ("", 1.0),
    ];
    for (suffix, scale) in units {
        if let Some(num) = v.strip_suffix(suffix) {
            return num.trim().parse::<f64>().ok().map(|n| n * scale);
        }
    }
    None
}

/// A transparent 1×1 RGBA PNG.
fn transparent_png() -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8; 4], data: &[u8]| {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = pdfc_flate::crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    };
    chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0, 0, 0]);
    chunk(b"IDAT", &pdfc_flate::zlib_compress(&[0, 0, 0, 0, 0], 6));
    chunk(b"IEND", &[]);
    png
}

/// How a picture fills its rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Sizing {
    /// Stretched to the rectangle.
    #[default]
    Stretch,
    /// Scaled to fit inside the rectangle, keeping its aspect, centred.
    Contain,
    /// Scaled to cover the rectangle, keeping its aspect; the overflow is
    /// cropped evenly from both sides.
    Cover,
    /// Shows only part of the source: percent cut from each side.
    Crop {
        /// Percent of the width cut from the left.
        left_pct: f64,
        /// Percent of the height cut from the top.
        top_pct: f64,
        /// Percent of the width cut from the right.
        right_pct: f64,
        /// Percent of the height cut from the bottom.
        bottom_pct: f64,
    },
}

/// Outline shape of a picture.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ImageShape {
    /// Rectangular.
    #[default]
    Rect,
    /// Clipped to an ellipse (a circle in a square frame).
    Ellipse,
    /// Rounded corners of the given radius.
    RoundRect(Length),
}

/// A picture on a slide or master.
#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    /// The image.
    pub data: ImageData,
    /// Position and size of the frame.
    pub rect: Rect,
    /// How the image fills the frame.
    pub sizing: Sizing,
    /// Clipping outline.
    pub shape: ImageShape,
    /// Rotation and flips.
    pub transform: Transform,
    /// Transparency in percent.
    pub transparency_pct: f64,
    /// Link opened when the picture is clicked.
    pub hyperlink: Option<Hyperlink>,
    /// Alternative text for accessibility.
    pub alt_text: Option<String>,
    /// Name shown in the selection pane.
    pub name: Option<String>,
}

impl Image {
    /// A picture filling `rect`.
    #[must_use]
    pub fn new(data: ImageData, rect: Rect) -> Self {
        Self {
            data,
            rect,
            sizing: Sizing::Stretch,
            shape: ImageShape::Rect,
            transform: Transform::default(),
            transparency_pct: 0.0,
            hyperlink: None,
            alt_text: None,
            name: None,
        }
    }

    /// Sets the sizing mode.
    #[must_use]
    pub fn sizing(mut self, sizing: Sizing) -> Self {
        self.sizing = sizing;
        self
    }

    /// Sets the clipping outline.
    #[must_use]
    pub fn shape(mut self, shape: ImageShape) -> Self {
        self.shape = shape;
        self
    }

    /// Rotates clockwise by `degrees`.
    #[must_use]
    pub fn rotate(mut self, degrees: f64) -> Self {
        self.transform.rotation_deg = degrees;
        self
    }

    /// Sets the transparency in percent.
    #[must_use]
    pub fn transparency(mut self, pct: f64) -> Self {
        self.transparency_pct = pct;
        self
    }

    /// Sets a click link.
    #[must_use]
    pub fn link(mut self, link: Hyperlink) -> Self {
        self.hyperlink = Some(link);
        self
    }

    /// Sets the alternative text.
    #[must_use]
    pub fn alt_text(mut self, text: impl Into<String>) -> Self {
        self.alt_text = Some(text.into());
        self
    }
}

/// Source cropping in 1000ths of a percent (left, top, right, bottom).
type SrcRect = [i64; 4];

/// The frame actually drawn and the cropping of the source.
fn layout(image: &Image, frame: Frame) -> (Frame, Option<SrcRect>) {
    let pct = |v: f64| emu_from_f64(v.clamp(-1000.0, 100.0) * 1000.0);
    let Some((iw, ih)) = image.data.size_px else {
        return (frame, None);
    };
    let (iw, ih, bw, bh) = (f64::from(iw), f64::from(ih), frame.w as f64, frame.h as f64);
    match image.sizing {
        Sizing::Stretch => (frame, None),
        Sizing::Crop {
            left_pct,
            top_pct,
            right_pct,
            bottom_pct,
        } => (
            frame,
            Some([pct(left_pct), pct(top_pct), pct(right_pct), pct(bottom_pct)]),
        ),
        Sizing::Contain => {
            let scale = (bw / iw).min(bh / ih);
            let (w, h) = (emu_from_f64(iw * scale), emu_from_f64(ih * scale));
            let fitted = Frame {
                x: frame.x + (frame.w - w) / 2,
                y: frame.y + (frame.h - h) / 2,
                w: w.max(0),
                h: h.max(0),
            };
            (fitted, None)
        }
        Sizing::Cover => {
            if bw <= 0.0 || bh <= 0.0 {
                return (frame, None);
            }
            let (image_aspect, box_aspect) = (iw / ih, bw / bh);
            let cut = if image_aspect > box_aspect {
                let side = (1.0 - box_aspect / image_aspect) / 2.0 * 100.0;
                [pct(side), 0, pct(side), 0]
            } else {
                let side = (1.0 - image_aspect / box_aspect) / 2.0 * 100.0;
                [0, pct(side), 0, pct(side)]
            };
            (frame, Some(cut))
        }
    }
}

/// URI of the SVG blip extension.
const SVG_EXT_URI: &str = "{96DAC541-7B7A-43D3-8B79-37D633B846F1}";

/// Writes a `<p:pic>` element.
pub(crate) fn write_picture(
    x: &mut Xml,
    image: &Image,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let frame = image
        .rect
        .resolve(ctx.slide_width_emu, ctx.slide_height_emu);
    let (frame, src) = layout(image, frame);
    let id = ctx.shape_id();
    x.raw("<p:pic><p:nvPicPr>");
    write_cnvpr(
        x,
        id,
        image.name.as_deref(),
        "Picture",
        image.alt_text.as_deref(),
        image.hyperlink.as_ref(),
        ctx,
    )?;
    x.raw("<p:cNvPicPr><a:picLocks noChangeAspect=\"1\"/></p:cNvPicPr><p:nvPr/></p:nvPicPr>");
    write_blip_fill(
        x,
        "p:blipFill",
        &image.data,
        image.transparency_pct,
        src,
        ctx,
    )?;
    x.raw("<p:spPr>");
    write_xfrm(x, "a:xfrm", frame, image.transform);
    match image.shape {
        ImageShape::Rect => write_geometry(x, ShapeType::Rect, &[]),
        ImageShape::Ellipse => write_geometry(x, ShapeType::Ellipse, &[]),
        ImageShape::RoundRect(r) => {
            let slide = (ctx.slide_width_emu, ctx.slide_height_emu);
            let adj = [(
                "adj".to_owned(),
                crate::shape::corner_adjust(r, frame, slide),
            )];
            write_geometry(x, ShapeType::RoundRect, &adj);
        }
    }
    x.raw("</p:spPr></p:pic>");
    Ok(())
}

/// Writes a blip fill (`tag` is `p:blipFill` for pictures, `a:blipFill`
/// for backgrounds).
pub(crate) fn write_blip_fill(
    x: &mut Xml,
    tag: &str,
    data: &ImageData,
    transparency_pct: f64,
    src: Option<SrcRect>,
    ctx: &mut DrawCtx<'_>,
) -> Result<(), PptxError> {
    let (raster, svg) = ctx.image_rids(data)?;
    x.raw("<");
    x.raw(tag);
    x.raw(" rotWithShape=\"1\"><a:blip");
    crate::rels::write_rid(x, "r:embed", raster);
    x.raw(">");
    if transparency_pct > 0.0 {
        x.raw("<a:alphaModFix");
        x.attr_int(
            "amt",
            emu_from_f64((100.0 - transparency_pct.min(100.0)) * 1000.0),
        );
        x.raw("/>");
    }
    if let Some(svg) = svg {
        x.raw("<a:extLst><a:ext uri=\"");
        x.raw(SVG_EXT_URI);
        x.raw("\"><asvg:svgBlip xmlns:asvg=\"http://schemas.microsoft.com/office/drawing/2016/SVG/main\"");
        crate::rels::write_rid(x, "r:embed", svg);
        x.raw("/></a:ext></a:extLst>");
    }
    x.raw("</a:blip>");
    if let Some([l, t, r, b]) = src {
        x.raw("<a:srcRect");
        for (name, v) in [("l", l), ("t", t), ("r", r), ("b", b)] {
            if v != 0 {
                x.attr_int(name, v);
            }
        }
        x.raw("/>");
    }
    x.raw("<a:stretch><a:fillRect/></a:stretch></");
    x.raw(tag);
    x.raw(">");
    Ok(())
}

/// One stored image: its part names and bytes.
#[derive(Debug, Clone)]
pub(crate) struct MediaEntry {
    /// File name under `ppt/media/` of the raster (or SVG fallback).
    pub(crate) raster_name: String,
    /// File name of the SVG, for SVG images.
    pub(crate) svg_name: Option<String>,
    pub(crate) raster: Arc<[u8]>,
    pub(crate) svg: Option<Arc<[u8]>>,
}

/// Every distinct image of a presentation, numbered in order of first use.
#[derive(Debug, Default)]
pub(crate) struct MediaTable {
    entries: Vec<MediaEntry>,
    by_pointer: HashMap<usize, usize>,
    by_hash: HashMap<u64, Vec<usize>>,
    data: Vec<ImageData>,
    /// Extensions used, for the content-type defaults.
    pub(crate) formats: Vec<ImageFormat>,
}

impl MediaTable {
    /// Registers `data`, reusing an identical earlier image.
    pub(crate) fn register(&mut self, data: &ImageData) {
        if self.by_pointer.contains_key(&data.key()) {
            return;
        }
        let hash = fnv1a(&data.bytes);
        if let Some(candidates) = self.by_hash.get(&hash) {
            let same = candidates.iter().copied().find(|&i| self.data[i] == *data);
            if let Some(i) = same {
                self.by_pointer.insert(data.key(), i);
                return;
            }
        }
        let index = self.entries.len();
        let n = index + 1;
        let entry = if let Some(png) = &data.fallback {
            self.note_format(ImageFormat::Png);
            self.note_format(ImageFormat::Svg);
            MediaEntry {
                raster_name: format!("image{n}.png"),
                svg_name: Some(format!("image{n}.svg")),
                raster: Arc::clone(png),
                svg: Some(Arc::clone(&data.bytes)),
            }
        } else {
            self.note_format(data.format);
            MediaEntry {
                raster_name: format!("image{n}.{}", data.format.extension()),
                svg_name: None,
                raster: Arc::clone(&data.bytes),
                svg: None,
            }
        };
        self.entries.push(entry);
        self.data.push(data.clone());
        self.by_pointer.insert(data.key(), index);
        self.by_hash.entry(hash).or_default().push(index);
    }

    fn note_format(&mut self, f: ImageFormat) {
        if !self.formats.contains(&f) {
            self.formats.push(f);
        }
    }

    /// The entry of a registered image.
    pub(crate) fn lookup(&self, data: &ImageData) -> Option<&MediaEntry> {
        self.by_pointer.get(&data.key()).map(|&i| &self.entries[i])
    }

    /// All entries in order.
    pub(crate) fn entries(&self) -> &[MediaEntry] {
        &self.entries
    }
}

/// FNV-1a over the bytes, for finding duplicate images.
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01B3);
    }
    h ^ bytes.len() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        b.extend_from_slice(&w.to_be_bytes());
        b.extend_from_slice(&h.to_be_bytes());
        b.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
        b
    }

    #[test]
    fn sizes_from_headers() {
        assert_eq!(
            ImageData::new(png(640, 480)).map(|d| d.size_px()),
            Ok(Some((640, 480)))
        );
        let gif = b"GIF89a\x20\x00\x10\x00rest".to_vec();
        assert_eq!(ImageData::new(gif).map(|d| d.size_px()), Ok(Some((32, 16))));
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xE0, 0, 4, 0, 0, 0xFF, 0xFF, 0xC0, 0, 11, 8, 0, 20, 0, 30, 1, 1,
            0x11, 0,
        ];
        assert_eq!(
            ImageData::new(jpeg.to_vec()).map(|d| d.size_px()),
            Ok(Some((30, 20)))
        );
        let svg = br#"<?xml version="1.0"?><svg xmlns="x" width="2in" height='48pt'></svg>"#;
        assert_eq!(
            ImageData::new(svg.to_vec()).map(|d| d.size_px()),
            Ok(Some((192, 64)))
        );
        let vb = br#"<svg viewBox="0 0 300 150"><rect/></svg>"#;
        assert_eq!(
            ImageData::new(vb.to_vec()).map(|d| d.size_px()),
            Ok(Some((300, 150)))
        );
        let none = br#"<svg width="100%"></svg>"#;
        assert_eq!(ImageData::new(none.to_vec()).map(|d| d.size_px()), Ok(None));
    }

    #[test]
    fn corrupt_headers_are_errors() {
        assert!(ImageData::new(b"nope".to_vec()).is_err());
        assert!(ImageData::new(png(0, 5)).is_err());
        assert!(ImageData::new(png(5, 5)[..20].to_vec()).is_err());
        assert!(ImageData::new(vec![0xFF, 0xD8, 0xFF]).is_err());
        assert!(ImageData::new(vec![0xFF, 0xD8, 0xFF, 0xC0, 0, 2]).is_err());
        assert!(ImageData::new(vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 1]).is_err());
        assert!(ImageData::new(b"GIF89a\x01".to_vec()).is_err());
    }

    #[test]
    fn fallback_png_is_valid() {
        let p = transparent_png();
        assert_eq!(raster_size(ImageFormat::Png, &p), Ok((1, 1)));
    }

    #[test]
    fn contain_and_cover() {
        let data = ImageData::new(png(200, 100)).unwrap_or_else(|_| unreachable!());
        let frame = Frame {
            x: 0,
            y: 0,
            w: 1000,
            h: 1000,
        };
        let img = Image::new(data, Rect::default()).sizing(Sizing::Contain);
        let (f, src) = layout(&img, frame);
        assert_eq!((f.x, f.y, f.w, f.h, src), (0, 250, 1000, 500, None));
        let img = img.sizing(Sizing::Cover);
        let (f, src) = layout(&img, frame);
        assert_eq!(f, frame);
        assert_eq!(src, Some([25_000, 0, 25_000, 0]));
    }
}
