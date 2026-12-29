//! One report, built as a tagged PDF/UA-1 file by pdfc-build and by krilla,
//! the PDF writer behind Typst, with the same text at the same places and
//! the same tags.

use std::collections::HashMap;
use std::fs;
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::Arc;

use krilla::configure::{Accessibility, ConfigurationBuilder};
use krilla::destination::XyzDestination;
use krilla::geom::{PathBuilder, Point, Rect};
use krilla::metadata::Metadata;
use krilla::outline::{Outline, OutlineNode};
use krilla::page::PageSettings;
use krilla::surface::Surface;
use krilla::tagging::{
    Artifact as KrillaArtifact, ArtifactType, ContentTag, Identifier, Node, SpanTag,
    TableHeaderScope, Tag, TagGroup, TagTree,
};
use krilla::text::{Font as KrillaFont, GlyphId, KrillaGlyph};
use krilla::{Document, SerializeSettings};
use pdfc_build::{Artifact, Builder, Role, Scope, Tag as TagHandle, UaPart};

const BLACK: [f64; 3] = [0.; 3];
const WIDTH: f64 = 595.;
const HEIGHT: f64 = 842.;
const LEFT: f64 = 60.;
/// Paragraphs of one line on each page.
pub const PARAGRAPHS: usize = 30;
/// Rows of the table on each page, without its header.
pub const ROWS: usize = 6;
const COLUMNS: [&str; 3] = ["Region", "Orders", "Returns"];
const CHARACTERS: &str = " ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789.,:-";

/// Structure elements of a report of `pages` pages, without the root.
#[must_use]
pub fn element_count(pages: usize) -> usize {
    let table = 1 + 2 + (ROWS + 1) * (1 + COLUMNS.len());
    1 + pages * (1 + PARAGRAPHS + table + 1)
}

/// `DejaVu` Sans, from the directory the font benchmark uses.
#[must_use]
pub fn font_bytes() -> Option<Vec<u8>> {
    let root = std::env::var_os("PDFC_BENCH_FONT_DIR").unwrap_or_else(|| "/usr/share/fonts".into());
    fs::read(PathBuf::from(root).join("truetype/dejavu/DejaVuSans.ttf")).ok()
}

fn heading(page: usize) -> String {
    format!("Section {}", page + 1)
}

fn paragraph(page: usize, line: usize) -> String {
    format!(
        "Paragraph {line} of section {}: offline tools keep every byte on the device.",
        page + 1
    )
}

fn cell(page: usize, row: usize, column: usize) -> String {
    if column == 0 {
        format!("Area {row}")
    } else {
        format!("{}", (page * 31 + row * 7 + column * 13) % 997)
    }
}

/// Distance of a paragraph's baseline from the top of the page.
fn paragraph_top(line: usize) -> f64 {
    90. + 15. * line as f64
}

fn row_top(row: usize) -> f64 {
    560. + 16. * row as f64
}

/// The report made by pdfc-build. Without `tagged`, the same drawing goes
/// into a file without tags.
#[must_use]
pub fn pdfc_report(font: &[u8], pages: usize, tagged: bool) -> Vec<u8> {
    let mut pdf = Builder::new();
    let face = pdf.embed_font(font, CHARACTERS).expect("font");
    let root = tagged.then(|| {
        pdf.start_tagging(UaPart::Ua1, "Report", "en")
            .expect("tagging")
    });
    let group = |pdf: &mut Builder, parent: Option<TagHandle>, role: Role<'_>| {
        parent.map(|parent| pdf.tag(parent, role).expect("tag"))
    };
    // As `group`, for elements that are drawn into.
    let element = |pdf: &mut Builder, parent: Option<TagHandle>, role: Role<'_>| {
        if let Some(tag) = group(pdf, parent, role) {
            pdf.select_tag(tag).expect("select");
        }
    };
    for number in 0..pages {
        let page = pdf.add_page(WIDTH, HEIGHT).expect("page");
        let text = |pdf: &mut Builder, size, x, top, text: &str| {
            pdf.text(page, &face, size, [x, HEIGHT - top], BLACK, text)
                .expect("text");
        };
        let title = heading(number);
        let level = if number == 0 { 1 } else { 2 };
        element(
            &mut pdf,
            root,
            Role::Heading {
                level,
                title: &title,
            },
        );
        text(&mut pdf, 18., LEFT, 60., &title);
        for line in 0..PARAGRAPHS {
            element(&mut pdf, root, Role::Paragraph);
            text(
                &mut pdf,
                10.,
                LEFT,
                paragraph_top(line),
                &paragraph(number, line),
            );
        }
        let table = group(&mut pdf, root, Role::Table);
        let head = group(&mut pdf, table, Role::TableHead);
        let row = group(&mut pdf, head, Role::Row);
        for (column, name) in COLUMNS.iter().enumerate() {
            let role = Role::HeaderCell {
                scope: Scope::Column,
                columns: 1,
                rows: 1,
            };
            element(&mut pdf, row, role);
            text(&mut pdf, 10., LEFT + 120. * column as f64, row_top(0), name);
        }
        let body = group(&mut pdf, table, Role::TableBody);
        for index in 1..=ROWS {
            let row = group(&mut pdf, body, Role::Row);
            for column in 0..COLUMNS.len() {
                let role = Role::Cell {
                    columns: 1,
                    rows: 1,
                };
                element(&mut pdf, row, role);
                let value = cell(number, index, column);
                text(
                    &mut pdf,
                    10.,
                    LEFT + 120. * column as f64,
                    row_top(index),
                    &value,
                );
            }
        }
        element(&mut pdf, root, Role::Figure { alt: "A bar" });
        pdf.rectangle(page, [LEFT, HEIGHT - 740., 200., 30.], BLACK, true)
            .expect("bar");
        if tagged {
            pdf.select_artifact(Artifact::Footer).expect("artifact");
        }
        let text = |pdf: &mut Builder, value: &str| {
            pdf.text(page, &face, 8., [290., 30.], BLACK, value)
                .expect("text");
        };
        text(&mut pdf, &format!("{}", number + 1));
    }
    pdf.save().expect("save")
}

/// Glyphs and advances of the characters of the report, looked up once per
/// document as pdfc-build does when it embeds the font.
struct Glyphs {
    font: KrillaFont,
    map: HashMap<char, (u32, f32)>,
}

impl Glyphs {
    fn new(font: &[u8]) -> Self {
        let parsed = pdfc_font::Font::parse(font, pdfc_font::Limits::default()).expect("font");
        let units = f32::from(parsed.units_per_em());
        let map = CHARACTERS
            .chars()
            .map(|c| {
                let glyph = parsed.glyph_for_char(c).expect("glyph");
                let advance = f32::from(parsed.advance_width(glyph).expect("advance"));
                (c, (u32::from(glyph.0), advance / units))
            })
            .collect();
        Self {
            font: KrillaFont::new(Arc::new(font.to_vec()).into(), 0).expect("krilla font"),
            map,
        }
    }

    fn draw(&self, surface: &mut Surface<'_>, size: f32, x: f64, top: f64, text: &str) {
        let glyphs: Vec<KrillaGlyph> = text
            .char_indices()
            .map(|(at, c)| {
                let (glyph, advance) = self.map[&c];
                let range = at..at + c.len_utf8();
                KrillaGlyph::new(GlyphId::new(glyph), advance, 0., 0., 0., range, None)
            })
            .collect();
        let start = Point::from_xy(x as f32, top as f32);
        surface.draw_glyphs(start, &glyphs, self.font.clone(), text, size, false);
    }

    fn tagged(
        &self,
        surface: &mut Surface<'_>,
        size: f32,
        x: f64,
        top: f64,
        text: &str,
    ) -> Identifier {
        let id = surface.start_tagged(ContentTag::Span(SpanTag::empty()));
        self.draw(surface, size, x, top, text);
        surface.end_tagged();
        id
    }
}

/// The report made by krilla, with its PDF/UA-1 validation on.
#[must_use]
pub fn krilla_report(font: &[u8], pages: usize) -> Vec<u8> {
    let configuration = ConfigurationBuilder::new()
        .with_accessibility_validator(Accessibility::UA1)
        .finish()
        .expect("configuration");
    let mut document = Document::new_with(SerializeSettings {
        configuration,
        ..SerializeSettings::default()
    });
    let glyphs = Glyphs::new(font);
    let mut tree = TagTree::new();
    let mut outline = Outline::new();
    for number in 0..pages {
        let size = PageSettings::from_wh(WIDTH as f32, HEIGHT as f32).expect("size");
        let mut page = document.start_page_with(size);
        let mut surface = page.surface();
        let title = heading(number);
        let id = glyphs.tagged(&mut surface, 18., LEFT, 60., &title);
        let level = NonZeroU16::new(if number == 0 { 1 } else { 2 }).expect("level");
        tree.push(TagGroup::with_children(
            Tag::Hn(level, Some(title.clone())),
            vec![id.into()],
        ));
        let place = XyzDestination::new(number, Point::from_xy(LEFT as f32, 42.));
        outline.push_child(OutlineNode::new(title, place));
        for line in 0..PARAGRAPHS {
            let text = paragraph(number, line);
            let id = glyphs.tagged(&mut surface, 10., LEFT, paragraph_top(line), &text);
            tree.push(TagGroup::with_children(Tag::P, vec![id.into()]));
        }
        let mut row = TagGroup::new(Tag::TR);
        for (column, name) in COLUMNS.iter().enumerate() {
            let x = LEFT + 120. * column as f64;
            let id = glyphs.tagged(&mut surface, 10., x, row_top(0), name);
            row.push(TagGroup::with_children(
                Tag::TH(TableHeaderScope::Column),
                vec![id.into()],
            ));
        }
        let head = TagGroup::with_children(Tag::THead, vec![row.into()]);
        let mut body = TagGroup::new(Tag::TBody);
        for index in 1..=ROWS {
            let mut row = TagGroup::new(Tag::TR);
            for column in 0..COLUMNS.len() {
                let x = LEFT + 120. * column as f64;
                let value = cell(number, index, column);
                let id = glyphs.tagged(&mut surface, 10., x, row_top(index), &value);
                row.push(TagGroup::with_children(Tag::TD, vec![id.into()]));
            }
            body.push(row);
        }
        let table: Vec<Node> = vec![head.into(), body.into()];
        tree.push(TagGroup::with_children(Tag::Table, table));
        let id = surface.start_tagged(ContentTag::Other);
        let mut path = PathBuilder::new();
        let bar = Rect::from_xywh(LEFT as f32, 710., 200., 30.).expect("bar");
        path.push_rect(bar);
        surface.draw_path(&path.finish().expect("path"));
        surface.end_tagged();
        tree.push(TagGroup::with_children(
            Tag::Figure(Some("A bar".to_string())),
            vec![id.into()],
        ));
        let footer = KrillaArtifact::with_kind(ArtifactType::Footer);
        surface.start_tagged(ContentTag::Artifact(footer));
        glyphs.draw(
            &mut surface,
            8.,
            290.,
            HEIGHT - 30.,
            &format!("{}", number + 1),
        );
        surface.end_tagged();
        surface.finish();
        page.finish();
    }
    document.set_tag_tree(tree);
    document.set_outline(outline);
    document.set_metadata(
        Metadata::new()
            .title("Report".to_string())
            .language("en".to_string()),
    );
    document.finish().expect("krilla")
}
