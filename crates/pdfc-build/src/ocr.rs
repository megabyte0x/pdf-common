//! Invisible OCR text layers over scanned page images.

use std::borrow::Cow;
use std::fmt::Write;

use super::{Builder, Error, Font, ObjectId, Result, push_hex, valid};

/// Most words one OCR layer places (each costs 10 content operands).
pub const OCR_WORDS_MAX: usize = 40_000;
/// Most UTF-8 bytes in one OCR word.
pub const OCR_WORD_BYTES_MAX: usize = 1_024;

/// Fraction of line height added above the line bottom to place the baseline
/// (Helvetica descender is approximately 0.207 em).
const BASELINE_FRACTION: f64 = 0.2;
/// Minimum DPI accepted by [`Builder::add_ocr_page`].
const DPI_MIN: f64 = 1.0;
/// Maximum DPI accepted by [`Builder::add_ocr_page`].
const DPI_MAX: f64 = 2_400.0;
/// PNG file signature.
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// JPEG SOI + marker prefix.
const JPEG_SIGNATURE: &[u8] = &[0xFF, 0xD8, 0xFF];

/// What an OCR layer placed and skipped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OcrLayerReport {
    /// Words drawn as invisible text.
    pub placed: usize,
    /// Words the font cannot encode (left out; the rest of the page is still searchable).
    pub unencodable: usize,
    /// Words with empty text or an empty box.
    pub empty: usize,
}

struct Placement {
    size: f64,
    x: f64,
    baseline: f64,
    tz: f64,
    encoded: Vec<u8>,
}

impl Builder {
    /// Places `ocr`'s words as invisible text over the image area `rect` (`[x, y, w, h]` in points)
    /// on page `i`. Boxes map from `ocr.width × ocr.height` pixels (top-left origin) to `rect`.
    /// The image must already be upright (pass the image `recognize_with` returned boxes for, unrotated).
    ///
    /// # Errors
    /// Rejects an unknown page, invalid `rect`, a zero-sized OCR page, more than
    /// [`OCR_WORDS_MAX`] words, a word over [`OCR_WORD_BYTES_MAX`] bytes, a box outside the
    /// OCR page, or exhausted budgets. On error the page content is unchanged.
    pub fn ocr_text_layer(
        &mut self,
        i: usize,
        ocr: &pdfc_ocr::Page,
        rect: [f64; 4],
        font: &Font,
    ) -> Result<OcrLayerReport> {
        valid(&rect)?;
        let [rx, ry, w, h] = rect;
        if w <= 0.0 || h <= 0.0 || ocr.width == 0 || ocr.height == 0 {
            return Err(Error::Invalid("OCR rect or page size".into()));
        }
        let page = self.page(i)?;

        let mut word_count = 0usize;
        for _ in ocr.words().take(OCR_WORDS_MAX + 1) {
            word_count += 1;
            if word_count > OCR_WORDS_MAX {
                return Err(Error::Limit("OCR words"));
            }
        }

        let sx = w / f64::from(ocr.width);
        let sy = h / f64::from(ocr.height);
        let mut placements: Vec<Placement> = Vec::with_capacity(word_count.min(4096));
        let mut report = OcrLayerReport::default();
        let mut font_id: Option<ObjectId> = None;

        for block in &ocr.blocks {
            for line in &block.lines {
                let line_h = if line.bbox.is_empty() {
                    0.0
                } else {
                    f64::from(line.bbox.height()) * sy
                };
                if line_h <= 0.0 {
                    report.empty += line.words.len();
                    continue;
                }
                let size = line_h;
                let baseline = ry + h - f64::from(line.bbox.y1) * sy + BASELINE_FRACTION * line_h;

                for (k, word) in line.words.iter().enumerate() {
                    if word.bbox.x1 > ocr.width || word.bbox.y1 > ocr.height {
                        return Err(Error::Invalid("OCR word box".into()));
                    }
                    if word.text.len() > OCR_WORD_BYTES_MAX {
                        return Err(Error::Limit("OCR word"));
                    }
                    if word.text.trim().is_empty() || word.bbox.is_empty() {
                        report.empty += 1;
                        continue;
                    }

                    let next = line.words[k + 1..]
                        .iter()
                        .find(|w| !w.text.trim().is_empty() && !w.bbox.is_empty());

                    let (text, target): (Cow<'_, str>, f64) = if let Some(next_word) = next {
                        (
                            Cow::Owned(format!("{} ", word.text)),
                            (f64::from(next_word.bbox.x0) - f64::from(word.bbox.x0)) * sx,
                        )
                    } else {
                        (
                            Cow::Borrowed(word.text.as_str()),
                            f64::from(word.bbox.width()) * sx,
                        )
                    };

                    let (chosen_text, chosen_target, natural) =
                        if let Ok(nat) = font.width(&text, size) {
                            (text, target, nat)
                        } else if next.is_some() {
                            let bare_target = f64::from(word.bbox.width()) * sx;
                            if let Ok(nat) = font.width(&word.text, size) {
                                (Cow::Borrowed(word.text.as_str()), bare_target, nat)
                            } else {
                                report.unencodable += 1;
                                continue;
                            }
                        } else {
                            report.unencodable += 1;
                            continue;
                        };

                    let (id, encoded) = match font.encode(self, &chosen_text) {
                        Ok(pair) => pair,
                        Err(Error::Unsupported(_)) => {
                            report.unencodable += 1;
                            continue;
                        }
                        Err(err) => return Err(err),
                    };

                    if natural <= 0.0 || !chosen_target.is_finite() || chosen_target <= 0.0 {
                        report.empty += 1;
                        continue;
                    }

                    let tz = (100.0 * chosen_target / natural).clamp(1.0, 1000.0);
                    let x = rx + f64::from(word.bbox.x0) * sx;
                    font_id = Some(id);
                    placements.push(Placement {
                        size,
                        x,
                        baseline,
                        tz,
                        encoded: encoded.into_owned(),
                    });
                }
            }
        }

        let Some(id) = font_id else {
            return Ok(report);
        };

        let operands = 1 + 10 * placements.len();
        self.pages[i].after_operands(operands)?;
        if !self.resources.contains_key(&(page, id)) {
            self.check_font_capacity(page)?;
            self.ensure_resource(page, id, b"Font", "F")?;
        }
        let name = &self.resources[&(page, id)];

        let mut ops = String::with_capacity(16 + placements.len() * 64);
        ops.push_str("BT 3 Tr ");
        for p in &placements {
            let _ = write!(
                ops,
                "{name} {:.3} Tf {:.3} Tz 1 0 0 1 {:.3} {:.3} Tm ",
                p.size, p.tz, p.x, p.baseline
            );
            push_hex(&mut ops, &p.encoded);
            ops.push_str(" Tj ");
        }
        ops.push_str("ET");

        self.draw(i, operands, &ops)?;
        report.placed = placements.len();
        Ok(report)
    }

    /// Appends a page sized `image_px * 72 / dpi`, draws the PNG or JPEG `image` over it
    /// and places the OCR layer over the image. Returns the page index and the report.
    ///
    /// On error the builder should be discarded.
    ///
    /// # Errors
    /// Rejects unknown image formats, `dpi` outside `1.0..=2400.0`, an OCR page whose size
    /// differs from the image, and everything [`Builder::ocr_text_layer`] rejects.
    pub fn add_ocr_page(
        &mut self,
        image: &[u8],
        ocr: &pdfc_ocr::Page,
        dpi: f64,
        font: &Font,
    ) -> Result<(usize, OcrLayerReport)> {
        if !dpi.is_finite() || !(DPI_MIN..=DPI_MAX).contains(&dpi) {
            return Err(Error::Invalid("DPI".into()));
        }
        let graphic = if image.starts_with(PNG_SIGNATURE) {
            self.embed_png(image)?
        } else if image.starts_with(JPEG_SIGNATURE) {
            self.embed_jpeg(image)?
        } else {
            return Err(Error::Unsupported("OCR image format"));
        };

        let dict = &self.pdf.get_object(graphic.id)?.as_stream()?.dict;
        let w_px = dict.get(b"Width")?.as_i64()?;
        let h_px = dict.get(b"Height")?.as_i64()?;
        if w_px != i64::from(ocr.width) || h_px != i64::from(ocr.height) {
            return Err(Error::Invalid("OCR page size".into()));
        }

        let w_pt = f64::from(ocr.width) * 72.0 / dpi;
        let h_pt = f64::from(ocr.height) * 72.0 / dpi;
        let page = self.add_page(w_pt, h_pt)?;
        self.graphic(page, &graphic, [0.0, 0.0, w_pt, h_pt])?;
        let report = self.ocr_text_layer(page, ocr, [0.0, 0.0, w_pt, h_pt], font)?;
        Ok((page, report))
    }
}
