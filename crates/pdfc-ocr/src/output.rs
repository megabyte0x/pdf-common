//! Recognition results and their text and hOCR forms.

use std::fmt::Write as _;

use crate::image::Rect;

/// A recognised word.
#[derive(Clone, Debug, PartialEq)]
pub struct Word {
    /// The text, without surrounding spaces.
    pub text: String,
    /// Bounding box in the input image.
    pub bbox: Rect,
    /// Confidence from 0 to 100, on the same scale as Tesseract's.
    pub confidence: f32,
}

/// A recognised text line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Bounding box in the input image.
    pub bbox: Rect,
    /// Words, left to right.
    pub words: Vec<Word>,
}

/// A block of lines (a paragraph or a column fragment).
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    /// Bounding box in the input image.
    pub bbox: Rect,
    /// Lines, top to bottom.
    pub lines: Vec<Line>,
}

/// The recognised content of one page image.
#[derive(Clone, Debug, PartialEq)]
pub struct Page {
    /// Width of the input image.
    pub width: u32,
    /// Height of the input image.
    pub height: u32,
    /// Blocks in reading order.
    pub blocks: Vec<Block>,
    /// Skew that was corrected before recognition, in degrees.
    pub skew_degrees: f32,
}

impl Line {
    /// The words joined by single spaces.
    #[must_use]
    pub fn text(&self) -> String {
        let words: Vec<&str> = self.words.iter().map(|w| w.text.as_str()).collect();
        words.join(" ")
    }
}

impl Page {
    /// Plain text: one line per text line, a blank line between blocks.
    #[must_use]
    pub fn text(&self) -> String {
        let mut out = String::new();
        for (index, block) in self.blocks.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            for line in &block.lines {
                out.push_str(&line.text());
                out.push('\n');
            }
        }
        out
    }

    /// All words in reading order.
    pub fn words(&self) -> impl Iterator<Item = &Word> {
        self.blocks
            .iter()
            .flat_map(|b| b.lines.iter())
            .flat_map(|l| l.words.iter())
    }

    /// Mean word confidence (0 when there are no words).
    #[must_use]
    pub fn mean_confidence(&self) -> f32 {
        let (sum, count) = self
            .words()
            .fold((0f32, 0u32), |(s, n), w| (s + w.confidence, n + 1));
        if count == 0 { 0.0 } else { sum / count as f32 }
    }

    /// The page as an hOCR 1.2 document (classes `ocr_page`,
    /// `ocr_carea`, `ocr_par`, `ocr_line` and `ocrx_word`, with `bbox` and
    /// `x_wconf` properties).
    #[must_use]
    pub fn to_hocr(&self) -> String {
        let mut out = String::with_capacity(4096);
        out.push_str(concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
            "<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\"\n",
            "    \"http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd\">\n",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\" xml:lang=\"en\" lang=\"en\">\n",
            " <head>\n  <title></title>\n",
            "  <meta http-equiv=\"Content-Type\" content=\"text/html;charset=utf-8\"/>\n",
            "  <meta name=\"ocr-system\" content=\"pdfc-ocr\"/>\n",
            "  <meta name=\"ocr-capabilities\" content=\"ocr_page ocr_carea ocr_par ocr_line ocrx_word ocrp_wconf\"/>\n",
            " </head>\n <body>\n",
        ));
        let page = Rect::new(0, 0, self.width, self.height);
        let _ = writeln!(
            out,
            "  <div class='ocr_page' id='page_1' title='bbox {}; ppageno 0'>",
            bbox(&page)
        );
        let (mut line_id, mut word_id) = (0u32, 0u32);
        for (index, block) in self.blocks.iter().enumerate() {
            let b = index + 1;
            let _ = writeln!(
                out,
                "   <div class='ocr_carea' id='block_1_{b}' title=\"bbox {}\">",
                bbox(&block.bbox)
            );
            let _ = writeln!(
                out,
                "    <p class='ocr_par' id='par_1_{b}' title=\"bbox {}\">",
                bbox(&block.bbox)
            );
            for line in &block.lines {
                line_id += 1;
                let _ = writeln!(
                    out,
                    "     <span class='ocr_line' id='line_1_{line_id}' title=\"bbox {}\">",
                    bbox(&line.bbox)
                );
                for word in &line.words {
                    word_id += 1;
                    let _ = writeln!(
                        out,
                        "      <span class='ocrx_word' id='word_1_{word_id}' title='bbox {}; x_wconf {}'>{}</span>",
                        bbox(&word.bbox),
                        word.confidence.round() as i32,
                        escape(&word.text)
                    );
                }
                out.push_str("     </span>\n");
            }
            out.push_str("    </p>\n   </div>\n");
        }
        out.push_str("  </div>\n </body>\n</html>\n");
        out
    }
}

fn bbox(r: &Rect) -> String {
    format!("{} {} {} {}", r.x0, r.y0, r.x1, r.y1)
}

/// Escapes text for XML content.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    fn page() -> Page {
        let word = |text: &str, x: u32| Word {
            text: text.to_owned(),
            bbox: Rect::new(x, 0, x + 10, 10),
            confidence: 91.6,
        };
        Page {
            width: 100,
            height: 50,
            blocks: vec![
                Block {
                    bbox: Rect::new(0, 0, 40, 10),
                    lines: vec![Line {
                        bbox: Rect::new(0, 0, 40, 10),
                        words: vec![word("a<b", 0), word("c&d", 20)],
                    }],
                },
                Block {
                    bbox: Rect::new(0, 20, 40, 30),
                    lines: vec![Line {
                        bbox: Rect::new(0, 20, 40, 30),
                        words: vec![word("e", 0)],
                    }],
                },
            ],
            skew_degrees: 0.0,
        }
    }

    #[test]
    fn text_and_hocr() {
        let p = page();
        assert_eq!(p.text(), "a<b c&d\n\ne\n");
        assert_eq!(p.words().count(), 3);
        assert!((p.mean_confidence() - 91.6).abs() < 1e-4);
        let hocr = p.to_hocr();
        assert!(hocr.contains("<span class='ocrx_word' id='word_1_2' title='bbox 20 0 30 10; x_wconf 92'>c&amp;d</span>"));
        assert!(hocr.contains("title='bbox 0 0 100 50; ppageno 0'"));
        assert_eq!(hocr.matches("class='ocr_line'").count(), 2);
    }
}
