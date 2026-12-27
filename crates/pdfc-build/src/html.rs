use super::{Builder, Error, Font, Result, StandardFont};
use pdfc_sanitize::{
    Dom, Limits,
    dom::{NodeId, NodeKind},
};

/// Converts a simple HTML body into paginated text. No external resources
/// are fetched and no scripts run.
///
/// # Errors
/// Rejects unsupported body elements, unrepresentable text and excessive layout.
pub fn html_to_pdf(input: &str) -> Result<Vec<u8>> {
    let dom = pdfc_sanitize::parse_document(
        input,
        &Limits {
            input_bytes_max: 1 << 20,
            nodes_max: 32768,
            depth_max: 64,
            attributes_per_element_max: 64,
        },
    )
    .map_err(|_| Error::Limit("HTML parse"))?;
    let body = dom.body().ok_or(Error::Unsupported("HTML body"))?;
    let mut pdf = Builder::new();
    let page = pdf.add_page(612., 792.)?;
    let mut layout = Layout {
        pdf,
        page,
        y: 738.,
        text: String::new(),
        size: 11.,
    };
    layout.walk(&dom, body, 0)?;
    layout.flush()?;
    layout.pdf.save()
}

struct Layout {
    pdf: Builder,
    page: usize,
    y: f64,
    text: String,
    size: f64,
}

impl Layout {
    fn walk(&mut self, dom: &Dom, id: NodeId, depth: u8) -> Result<()> {
        if depth >= 48 {
            return Err(Error::Limit("HTML depth"));
        }
        let name = match &dom.node(id).kind {
            NodeKind::Text(value) => {
                if self.text.len() + value.len() > 65535 {
                    return Err(Error::Limit("HTML block"));
                }
                for ch in value.chars() {
                    if ch.is_ascii_whitespace() {
                        if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
                            self.text.push(' ');
                        }
                    } else {
                        self.text.push(ch);
                    }
                }
                return Ok(());
            }
            NodeKind::Element(e) => dom.name_text(e.name),
            NodeKind::Comment(_) => return Ok(()),
            _ => return Err(Error::Unsupported("HTML node")),
        };
        let old = self.size;
        let block = match name {
            "span" | "strong" | "b" | "em" | "i" | "a" | "u" | "small" => false,
            "body" | "main" | "article" | "section" | "div" | "p" | "ul" | "li" | "h1" | "h2"
            | "h3" | "h4" | "h5" | "h6" => true,
            "br" => {
                self.text.push('\n');
                return Ok(());
            }
            _ => return Err(Error::Unsupported("HTML element")),
        };
        if block {
            self.flush()?;
            self.size = match name {
                "h1" => 24.,
                "h2" => 20.,
                "h3" | "h4" | "h5" | "h6" => 16.,
                _ => 11.,
            };
            if name == "li" {
                self.text.push_str("• ");
            }
        }
        for child in dom.children(id) {
            self.walk(dom, child, depth + 1)?;
        }
        if block {
            self.flush()?;
            self.size = old;
        }
        Ok(())
    }
    fn flush(&mut self) -> Result<()> {
        if self.text.is_empty() {
            return Ok(());
        }
        let face = if self.size > 11. {
            StandardFont::HelveticaBold
        } else {
            StandardFont::Helvetica
        };
        let font = Font::from(face);
        for line in wrap(face, &self.text, self.size, 504.)? {
            if self.y < 54. {
                self.page = self.pdf.add_page(612., 792.)?;
                self.y = 738.;
            }
            self.pdf
                .text(self.page, &font, self.size, [54., self.y], [0.; 3], &line)?;
            self.y -= self.size * 1.25;
        }
        self.y -= 5.;
        self.text.clear();
        Ok(())
    }
}

/// Wraps text at the last fitting space or, for long words, a glyph boundary.
/// # Errors
/// Rejects oversized input, invalid dimensions and unencodable characters.
pub fn wrap(face: StandardFont, text: &str, size: f64, width: f64) -> Result<Vec<String>> {
    if text.len() > 65535 || !(1.0..=14400.).contains(&width) || !(0.01..=14400.).contains(&size) {
        return Err(Error::Limit("layout box"));
    }
    let mut result = Vec::new();
    for paragraph in text.split('\n') {
        let bytes = super::fonts::standard_bytes(face, paragraph)?;
        let mut line = String::with_capacity(128);
        let mut advance = 0.;
        let mut boundary = None;
        for (ch, code) in paragraph.chars().zip(bytes.iter().copied()) {
            let step = f64::from(face.width(code)) * size / 1000.;
            if step > width {
                return Err(Error::Unsupported("narrow text box"));
            }
            if advance + step > width {
                if result.len() >= 4096 {
                    return Err(Error::Limit("wrapped lines"));
                }
                let (at, used) = boundary.take().unwrap_or((line.len(), advance));
                let rest = line.split_off(at);
                result.push(line);
                line = rest;
                advance -= used;
            }
            line.push(ch);
            advance += step;
            if ch == ' ' {
                boundary = Some((line.len(), advance));
            }
        }
        if result.len() >= 4096 {
            return Err(Error::Limit("wrapped lines"));
        }
        result.push(line);
    }
    Ok(result)
}
