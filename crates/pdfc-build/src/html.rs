use std::collections::BTreeSet;
use std::ops::Range;

use super::{
    Builder, Error, Font, LinkTarget, ListNumbering, Result, Role, StandardFont, Tag, UaPart,
};
use pdfc_sanitize::{
    Dom, Limits,
    dom::{NodeId, NodeKind},
};

/// Most links in one HTML block.
pub const HTML_BLOCK_LINKS_MAX: usize = 1_024;

/// Page size, margins and line spacing of the HTML layout, in points.
const PAGE: [f64; 2] = [612., 792.];
const LEFT: f64 = 54.;
const TOP: f64 = 738.;
const BOTTOM: f64 = 54.;
const LINE_WIDTH: f64 = 504.;
const BODY_SIZE: f64 = 11.;
const LINE_SPACING: f64 = 1.25;

/// Converts a simple HTML body into paginated text. No external resources
/// are fetched and no scripts run.
///
/// # Errors
/// Rejects unsupported body elements, unrepresentable text and excessive layout.
pub fn html_to_pdf(input: &str) -> Result<Vec<u8>> {
    let dom = parse(input)?;
    Layout::new(Builder::new())?.convert(&dom)
}

/// What [`html_to_tagged_pdf`] needs besides the HTML.
#[derive(Clone, Copy, Debug)]
pub struct TaggedHtml<'a> {
    /// The standard to write for.
    pub part: UaPart,
    /// Document title.
    pub title: &'a str,
    /// Main language, such as `en-US`.
    pub language: &'a str,
    /// TrueType or CFF font for body text.
    pub regular: &'a [u8],
    /// TrueType or CFF font for headings.
    pub bold: &'a [u8],
}

/// Converts the HTML that [`html_to_pdf`] accepts into tagged PDF, with the
/// same layout in the given fonts. Headings, paragraphs, lists and links get
/// their tags, `a` elements with an `href` become link annotations, and
/// headings become bookmarks.
///
/// The output carries a PDF/UA identifier. See [`Builder::start_tagging`]
/// for what that does and does not promise.
///
/// # Errors
/// As [`html_to_pdf`]; also rejects skipped heading levels, list items
/// outside a list, characters missing from the fonts, link addresses that
/// are not ASCII and more than [`HTML_BLOCK_LINKS_MAX`] links in one block.
pub fn html_to_tagged_pdf(input: &str, options: &TaggedHtml<'_>) -> Result<Vec<u8>> {
    let dom = parse(input)?;
    let mut used = [BTreeSet::from([' ', '•']), BTreeSet::from([' '])];
    collect_characters(
        &dom,
        dom.body().ok_or(Error::Unsupported("HTML body"))?,
        &mut used,
    );
    let mut pdf = Builder::new();
    let mut embed = |data, characters: &BTreeSet<char>| {
        pdf.embed_font(data, &characters.iter().collect::<String>())
    };
    let regular = embed(options.regular, &used[0])?;
    let bold = embed(options.bold, &used[1])?;
    let root = pdf.start_tagging(options.part, options.title, options.language)?;
    let mut layout = Layout::new(pdf)?;
    layout.tags = Some(TagState {
        fonts: [regular, bold],
        holder: root,
        links: Vec::new(),
    });
    layout.convert(&dom)
}

fn parse(input: &str) -> Result<Dom> {
    pdfc_sanitize::parse_document(
        input,
        &Limits {
            input_bytes_max: 1 << 20,
            nodes_max: 32768,
            depth_max: 64,
            attributes_per_element_max: 64,
        },
    )
    .map_err(|_| Error::Limit("HTML parse"))
}

fn heading_level(name: &str) -> Option<u8> {
    match name.as_bytes() {
        [b'h', level @ b'1'..=b'6'] => Some(level - b'0'),
        _ => None,
    }
}

/// Characters of body text and of headings.
fn collect_characters(dom: &Dom, body: NodeId, used: &mut [BTreeSet<char>; 2]) {
    let mut stack = vec![(body, false)];
    // Every node has one parent, so each is pushed once.
    while let Some((id, heading)) = stack.pop() {
        let heading = match &dom.node(id).kind {
            NodeKind::Text(value) => {
                let visible = value.chars().filter(|ch| !ch.is_ascii_whitespace());
                used[usize::from(heading)].extend(visible);
                continue;
            }
            NodeKind::Element(e) => heading || heading_level(dom.name_text(e.name)).is_some(),
            _ => continue,
        };
        stack.extend(dom.children(id).map(|child| (child, heading)));
    }
}

/// Tagging state of [`html_to_tagged_pdf`].
struct TagState {
    /// Body and heading fonts.
    fonts: [Font; 2],
    /// The tag that new blocks go into.
    holder: Tag,
    /// Links of the pending block: byte range of the text, and address.
    links: Vec<(Range<usize>, String)>,
}

struct Layout {
    pdf: Builder,
    page: usize,
    y: f64,
    text: String,
    size: f64,
    /// Heading level of the pending block.
    heading: Option<u8>,
    /// `true` until the label of the current list item is drawn.
    bullet: bool,
    tags: Option<TagState>,
}

impl Layout {
    fn new(mut pdf: Builder) -> Result<Self> {
        let page = pdf.add_page(PAGE[0], PAGE[1])?;
        Ok(Self {
            pdf,
            page,
            y: TOP,
            text: String::new(),
            size: BODY_SIZE,
            heading: None,
            bullet: false,
            tags: None,
        })
    }

    fn convert(mut self, dom: &Dom) -> Result<Vec<u8>> {
        let body = dom.body().ok_or(Error::Unsupported("HTML body"))?;
        self.walk(dom, body, 0)?;
        self.flush()?;
        self.pdf.save()
    }

    fn walk(&mut self, dom: &Dom, id: NodeId, depth: u8) -> Result<()> {
        if depth >= 48 {
            return Err(Error::Limit("HTML depth"));
        }
        let element = match &dom.node(id).kind {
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
            NodeKind::Element(e) => e,
            NodeKind::Comment(_) => return Ok(()),
            _ => return Err(Error::Unsupported("HTML node")),
        };
        let name = dom.name_text(element.name);
        let (old_size, old_heading) = (self.size, self.heading);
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
        let mut holder = None;
        if block {
            self.flush()?;
            self.size = match name {
                "h1" => 24.,
                "h2" => 20.,
                "h3" | "h4" | "h5" | "h6" => 16.,
                _ => BODY_SIZE,
            };
            self.heading = heading_level(name);
            holder = self.enter(name)?;
            if name == "li" {
                self.text.push_str(BULLET);
                self.bullet = true;
            }
        }
        let start = self.text.len();
        for child in dom.children(id) {
            self.walk(dom, child, depth + 1)?;
        }
        if name == "a"
            && let Some(tags) = &mut self.tags
            && let Some(href) = element
                .attrs
                .iter()
                .find(|attribute| dom.name_text(attribute.name) == "href")
        {
            tags.add_link(start..self.text.len(), &href.value)?;
        }
        if block {
            self.flush()?;
            self.size = old_size;
            self.heading = old_heading;
            if let (Some(tags), Some(holder)) = (&mut self.tags, holder) {
                tags.holder = holder;
            }
        }
        Ok(())
    }

    /// Opens the tags of a list or list item and returns the tag to go back
    /// to at its end.
    fn enter(&mut self, name: &str) -> Result<Option<Tag>> {
        let Some(tags) = &mut self.tags else {
            return Ok(None);
        };
        let role = match name {
            "ul" => Role::List(ListNumbering::Disc),
            "li" => Role::ListItem,
            _ => return Ok(None),
        };
        let previous = tags.holder;
        tags.holder = self.pdf.tag(previous, role)?;
        Ok(Some(previous))
    }

    fn flush(&mut self) -> Result<()> {
        if self.text.is_empty() {
            return Ok(());
        }
        if self.tags.is_some() {
            self.flush_tagged()?;
        } else {
            let face = if self.size > BODY_SIZE {
                StandardFont::HelveticaBold
            } else {
                StandardFont::Helvetica
            };
            let font = Font::from(face);
            for line in wrap(face, &self.text, self.size, LINE_WIDTH)? {
                self.next_line()?;
                self.pdf
                    .text(self.page, &font, self.size, [LEFT, self.y], [0.; 3], &line)?;
                self.y -= self.size * LINE_SPACING;
            }
        }
        self.y -= 5.;
        self.text.clear();
        Ok(())
    }

    /// Starts a page when the next baseline falls below the margin.
    fn next_line(&mut self) -> Result<()> {
        if self.y < BOTTOM {
            self.page = self.pdf.add_page(PAGE[0], PAGE[1])?;
            self.y = TOP;
        }
        Ok(())
    }

    /// Draws the pending block inside its own tag, splitting lines where
    /// links start and end.
    fn flush_tagged(&mut self) -> Result<()> {
        let Some(tags) = &mut self.tags else {
            return Ok(());
        };
        let links = std::mem::take(&mut tags.links);
        let text = std::mem::take(&mut self.text);
        let font = &tags.fonts[usize::from(self.size > BODY_SIZE)];
        let lines = wrap_with(&text, self.size, LINE_WIDTH, |ch| {
            font.width(ch.encode_utf8(&mut [0; 4]), 1000.)
        })?;
        let mut label = None;
        if self.bullet {
            label = Some(self.pdf.tag(tags.holder, Role::Label)?);
            tags.holder = self.pdf.tag(tags.holder, Role::ListBody)?;
            self.bullet = false;
        }
        let role = match self.heading {
            Some(level) => Role::Heading {
                level,
                title: text.trim(),
            },
            None => Role::Paragraph,
        };
        let holder = tags.holder;
        let mut block = None;
        let mut open: Vec<Option<Tag>> = vec![None; links.len()];
        for line in lines {
            self.next_line()?;
            let mut x = LEFT;
            // Every pass draws at least one character of the line.
            let mut at = line.start;
            while at < line.end {
                let mut end = line.end;
                let in_label = label.is_some() && at < BULLET.len();
                let mut current = None;
                if in_label {
                    end = end.min(BULLET.len());
                } else {
                    for (index, (range, _)) in links.iter().enumerate() {
                        if range.contains(&at) {
                            current = Some(index);
                            end = end.min(range.end);
                        } else if range.start > at {
                            end = end.min(range.start);
                        }
                    }
                }
                let tag = if let (Some(label), true) = (label, in_label) {
                    label
                } else {
                    let block = match block {
                        Some(tag) => tag,
                        None => *block.insert(self.pdf.tag(holder, role)?),
                    };
                    match current {
                        None => block,
                        Some(index) => match open[index] {
                            Some(tag) => tag,
                            None => *open[index].insert(self.pdf.tag(block, Role::Link)?),
                        },
                    }
                };
                let piece = &text[at..end];
                let Some(tags) = &self.tags else {
                    return Ok(());
                };
                let font = &tags.fonts[usize::from(self.size > BODY_SIZE)];
                let width = font.width(piece, self.size)?;
                self.pdf.select_tag(tag)?;
                self.pdf
                    .text(self.page, font, self.size, [x, self.y], [0.; 3], piece)?;
                if let Some(index) = current {
                    let (range, address) = &links[index];
                    let area = [x, self.y - 0.25 * self.size, width, self.size];
                    self.pdf.link(
                        self.page,
                        tag,
                        area,
                        LinkTarget::Uri(address),
                        text[range.clone()].trim(),
                    )?;
                }
                x += width;
                debug_assert!(end > at);
                at = end;
            }
            self.y -= self.size * LINE_SPACING;
        }
        Ok(())
    }
}

/// Label of a list item.
const BULLET: &str = "• ";

impl TagState {
    /// Records a link around `range`, without the white space at its ends.
    fn add_link(&mut self, range: Range<usize>, address: &str) -> Result<()> {
        if range.is_empty() {
            return Ok(());
        }
        if self.links.len() >= HTML_BLOCK_LINKS_MAX {
            return Err(Error::Limit("HTML links"));
        }
        self.links.push((range, address.trim().to_owned()));
        Ok(())
    }
}

/// Byte ranges of the lines of `text`: [`wrap`] for any font. `width` gives
/// a character's advance in thousandths of the font size.
fn wrap_with(
    text: &str,
    size: f64,
    line_width: f64,
    width: impl Fn(char) -> Result<f64>,
) -> Result<Vec<Range<usize>>> {
    let mut lines = Vec::new();
    let mut push = |range: Range<usize>| {
        if lines.len() >= 4096 {
            return Err(Error::Limit("wrapped lines"));
        }
        lines.push(range);
        Ok(())
    };
    let mut start = 0;
    let mut advance = 0.;
    let mut boundary: Option<(usize, f64)> = None;
    for (at, ch) in text.char_indices() {
        if ch == '\n' {
            push(start..at)?;
            (start, advance, boundary) = (at + 1, 0., None);
            continue;
        }
        let step = width(ch)? * size / 1000.;
        if step > line_width {
            return Err(Error::Unsupported("narrow text box"));
        }
        if advance + step > line_width {
            let (split, used) = boundary.take().unwrap_or((at, advance));
            push(start..split)?;
            start = split;
            advance -= used;
        }
        advance += step;
        if ch == ' ' {
            boundary = Some((at + 1, advance));
        }
    }
    push(start..text.len())?;
    Ok(lines)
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
