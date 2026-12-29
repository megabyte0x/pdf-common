//! Tagged creation: what is written, and what is refused.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pdfc_build::{
    Artifact, Builder, CELL_SPAN_MAX, Error, Font, LinkTarget, ListNumbering, PAGE_MARKS_MAX, Role,
    Scope, StandardFont, TAG_DEPTH_MAX, TAG_TEXT_BYTES_MAX, Tag, TaggedHtml, UaPart,
    html_to_tagged_pdf,
};
use pdfc_core::{Dictionary, Document, Object, ObjectId};

#[path = "../../pdfc-font/tests/common/mod.rs"]
mod common;

const BLACK: [f64; 3] = [0.; 3];

/// A font with the letters `a` to `j`, a space and a bullet.
fn face() -> Vec<u8> {
    let mut font = common::sample_truetype();
    let characters: Vec<char> = ('a'..='j').chain([' ', '•']).collect();
    font.common.cmap = characters.iter().copied().zip(1..).collect();
    font.common.advances = vec![500; characters.len() + 1];
    let square = vec![vec![
        (0, 0, true),
        (0, 500, true),
        (400, 500, true),
        (400, 0, true),
    ]];
    font.glyphs = vec![common::Glyph::Simple(square); characters.len() + 1];
    font.build()
}

fn start(part: UaPart) -> (Builder, Font, Tag, usize) {
    let mut pdf = Builder::new();
    let font = pdf.embed_font(&face(), "abcdefghij ").unwrap();
    let root = pdf.start_tagging(part, "Title", "en-US").unwrap();
    let page = pdf.add_page(300., 300.).unwrap();
    (pdf, font, root, page)
}

#[allow(clippy::needless_pass_by_value)] // Reads better at the calls.
fn invalid<T>(result: Result<T, Error>) -> bool {
    matches!(result, Err(Error::Invalid(_)))
}

fn kids<'d>(document: &'d Document<'_>, id: ObjectId) -> Vec<&'d Object<'d>> {
    match document.get_dictionary(id).unwrap().get(b"K") {
        Ok(Object::Array(items)) => items.iter().collect(),
        Ok(item) => vec![item],
        Err(_) => Vec::new(),
    }
}

/// Prints types and content under `id`, checking parents and the parent tree.
fn outline(document: &Document<'_>, id: ObjectId, depth: usize, out: &mut Vec<String>) {
    let element = document.get_dictionary(id).unwrap();
    let kind = String::from_utf8_lossy(element.get(b"S").unwrap().as_name().unwrap());
    out.push(format!("{}{kind}", " ".repeat(depth)));
    for kid in kids(document, id) {
        match kid {
            Object::Reference(kid) => {
                let parent = document.get_dictionary(*kid).unwrap().get(b"P").unwrap();
                assert_eq!(parent, &Object::Reference(id));
                outline(document, *kid, depth + 1, out);
            }
            Object::Integer(mcid) => out.push(format!("{}#{mcid}", " ".repeat(depth + 1))),
            Object::Dictionary(item) => {
                let kind = item.get(b"Type").unwrap().as_name().unwrap();
                out.push(format!(
                    "{}{}",
                    " ".repeat(depth + 1),
                    String::from_utf8_lossy(kind)
                ));
            }
            other => panic!("{other:?}"),
        }
    }
}

fn tree(document: &Document<'_>) -> (Dictionary<'static>, Vec<String>) {
    let root = document.catalog().unwrap().get(b"StructTreeRoot").unwrap();
    let root = document
        .get_dictionary(root.as_reference().unwrap())
        .unwrap();
    let top = root.get(b"K").unwrap().as_array().unwrap()[0]
        .as_reference()
        .unwrap();
    let mut out = Vec::new();
    outline(document, top, 0, &mut out);
    (root.clone().into_owned(), out)
}

fn content(document: &Document<'_>, page: usize) -> String {
    let id = pdfc_ops::doc::content_ids(document, document.page_ids()[page])[0];
    let stream = document.get_object(id).unwrap().as_stream().unwrap();
    String::from_utf8(pdfc_ops::doc::decode_strict(stream, 1 << 20).unwrap()).unwrap()
}

#[test]
fn drawing_lands_in_the_selected_tag() {
    let (mut pdf, font, root, page) = start(UaPart::Ua1);
    let other = pdf.add_page(300., 300.).unwrap();
    let heading = pdf
        .tag(
            root,
            Role::Heading {
                level: 1,
                title: "ab",
            },
        )
        .unwrap();
    pdf.select_tag(heading).unwrap();
    pdf.text(page, &font, 20., [10., 250.], BLACK, "ab")
        .unwrap();
    pdf.text(page, &font, 20., [10., 230.], BLACK, "cd")
        .unwrap();
    let paragraph = pdf.tag(root, Role::Paragraph).unwrap();
    pdf.select_tag(paragraph).unwrap();
    pdf.text(page, &font, 9., [10., 200.], BLACK, "ef").unwrap();
    pdf.select_artifact(Artifact::Layout).unwrap();
    pdf.line(page, [0., 0.], [9., 9.], 1., BLACK).unwrap();
    pdf.select_tag(paragraph).unwrap();
    pdf.text(other, &font, 9., [10., 200.], BLACK, "gh")
        .unwrap();
    let bytes = pdf.save().unwrap();
    let document = Document::load(&bytes).unwrap();
    let (_, tags) = tree(&document);
    assert_eq!(tags, ["Document", " H1", "  #0", " P", "  #1", "  MCR"]);
    let first = content(&document, 0);
    // Two lines of one heading share one marked-content sequence.
    assert_eq!(first.matches("BDC").count(), 3);
    assert_eq!(first.matches("EMC").count(), 3);
    assert!(first.starts_with("/H1 <</MCID 0>> BDC\n"));
    assert!(first.contains("EMC\n/Artifact <</Type /Layout>> BDC\n"));
    assert!(content(&document, 1).starts_with("/P <</MCID 0>> BDC\n"));
    assert_eq!(document.version, "1.7");
    let bookmarks = pdfc_ops::outline::read_bookmarks(&document).unwrap();
    assert_eq!(
        (bookmarks[0].title.as_str(), bookmarks[0].page),
        ("ab", Some(0))
    );
}

#[test]
fn content_without_a_tag_is_refused() {
    let (mut pdf, font, root, page) = start(UaPart::Ua1);
    assert!(invalid(pdf.text(page, &font, 9., [0., 0.], BLACK, "a")));
    assert!(invalid(pdf.line(page, [0., 0.], [9., 9.], 1., BLACK)));
    assert!(invalid(pdf.select_tag(root)));
    let tag = pdf.tag(root, Role::Paragraph).unwrap();
    pdf.select_tag(tag).unwrap();
    assert!(matches!(
        pdf.text(
            page,
            &StandardFont::Helvetica.into(),
            9.,
            [0., 0.],
            BLACK,
            "a"
        ),
        Err(Error::Unsupported(_))
    ));
    let mut plain = Builder::new();
    plain.add_page(9., 9.).unwrap();
    let plain = plain.save().unwrap();
    assert!(matches!(
        pdf.copy_page(&plain, 0),
        Err(Error::Unsupported(_))
    ));
    assert!(matches!(
        pdf.embed_page(&plain, 0),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn tagging_starts_once_on_an_empty_document() {
    let mut pdf = Builder::new();
    for (title, language) in [
        ("", "en"),
        (" ", "en"),
        ("T", ""),
        ("T", "en_US"),
        ("T", "1a"),
        ("T", "abcdefghi"),
    ] {
        assert!(
            invalid(pdf.start_tagging(UaPart::Ua1, title, language)),
            "{title}/{language}"
        );
    }
    pdf.start_tagging(UaPart::Ua1, "T", "de-CH-1996").unwrap();
    assert!(invalid(pdf.start_tagging(UaPart::Ua1, "T", "en")));
    let mut late = Builder::new();
    late.add_page(9., 9.).unwrap();
    assert!(invalid(late.start_tagging(UaPart::Ua1, "T", "en")));
    assert!(invalid(late.select_artifact(Artifact::Layout)));
}

#[test]
fn misplaced_tags_are_refused() {
    let (mut pdf, _, root, _) = start(UaPart::Ua1);
    let cell = Role::Cell {
        columns: 1,
        rows: 1,
    };
    for role in [
        Role::ListItem,
        Role::ListBody,
        Role::Row,
        Role::TableHead,
        cell,
        Role::Caption,
    ] {
        assert!(invalid(pdf.tag(root, role)), "{role:?}");
    }
    let table = pdf.tag(root, Role::Table).unwrap();
    let row = pdf.tag(table, Role::Row).unwrap();
    for role in [Role::Paragraph, cell, Role::Caption, Role::Table] {
        assert!(invalid(pdf.tag(table, role)), "{role:?}");
    }
    assert!(invalid(pdf.tag(row, Role::Paragraph)));
    let inner = pdf.tag(row, cell).unwrap();
    pdf.tag(inner, Role::Paragraph).unwrap();
    for holder in [table, row] {
        assert!(invalid(pdf.select_tag(holder)));
    }
    let list = pdf.tag(root, Role::List(ListNumbering::Decimal)).unwrap();
    pdf.tag(list, Role::Caption).unwrap();
    assert!(invalid(pdf.tag(list, Role::Caption)));
    let (_, _, foreign, _) = start(UaPart::Ua1);
    assert!(invalid(pdf.tag(foreign, Role::Paragraph)));
    assert!(invalid(pdf.select_tag(foreign)));
}

#[test]
fn headings_descriptions_and_spans_are_checked() {
    let (mut pdf, _, root, _) = start(UaPart::Ua1);
    let heading = |level| Role::Heading { level, title: "" };
    assert!(invalid(pdf.tag(root, heading(2))));
    assert!(invalid(pdf.tag(root, heading(0))));
    for level in [1, 2, 3, 1, 2, 2, 3, 4, 5, 6] {
        pdf.tag(root, heading(level)).unwrap();
    }
    assert!(invalid(pdf.tag(root, heading(7))));
    pdf.tag(root, heading(1)).unwrap();
    assert!(invalid(pdf.tag(root, heading(3))));
    assert!(invalid(pdf.tag(root, Role::Figure { alt: "" })));
    assert!(invalid(pdf.tag(root, Role::Formula { alt: "\t" })));
    let long = "x".repeat(TAG_TEXT_BYTES_MAX + 1);
    pdf.tag(root, Role::Figure { alt: &long[1..] }).unwrap();
    assert!(matches!(
        pdf.tag(root, Role::Figure { alt: &long }),
        Err(Error::Limit(_))
    ));
    let table = pdf.tag(root, Role::Table).unwrap();
    let row = pdf.tag(table, Role::Row).unwrap();
    let cell = |columns| Role::HeaderCell {
        scope: Scope::Row,
        columns,
        rows: 1,
    };
    assert!(invalid(pdf.tag(row, cell(0))));
    pdf.tag(row, cell(CELL_SPAN_MAX)).unwrap();
    assert!(invalid(pdf.tag(row, cell(CELL_SPAN_MAX + 1))));
}

#[test]
fn depth_and_marks_are_limited() {
    let (mut pdf, _, root, page) = start(UaPart::Ua1);
    let mut tag = root;
    for _ in 1..TAG_DEPTH_MAX {
        tag = pdf.tag(tag, Role::Division).unwrap();
    }
    assert!(matches!(pdf.tag(tag, Role::Division), Err(Error::Limit(_))));
    let tags = [Role::Paragraph; 2].map(|role| pdf.tag(root, role).unwrap());
    let mut drawn = 0;
    let error = loop {
        pdf.select_tag(tags[drawn % 2]).unwrap();
        match pdf.rectangle(page, [0., 0., 1., 1.], BLACK, true) {
            Ok(()) => drawn += 1,
            Err(error) => break error,
        }
    };
    // The page's operand budget runs out before the mark limit.
    assert!(matches!(error, Error::Limit(_)));
    assert!(drawn <= PAGE_MARKS_MAX && drawn > 40_000);
}

#[test]
fn links_and_notes_are_tied_to_their_tags() {
    for part in [UaPart::Ua1, UaPart::Ua2] {
        let (mut pdf, font, root, page) = start(part);
        let paragraph = pdf.tag(root, Role::Paragraph).unwrap();
        let area = [10., 10., 20., 10.];
        assert!(invalid(pdf.link(
            page,
            paragraph,
            area,
            LinkTarget::Uri("https://a.b/"),
            "x"
        )));
        let link = pdf.tag(paragraph, Role::Link).unwrap();
        pdf.select_tag(link).unwrap();
        pdf.text(page, &font, 9., [10., 10.], BLACK, "ab").unwrap();
        for (target, text) in [
            (LinkTarget::Uri("https://a.b/"), ""),
            (LinkTarget::Uri(""), "x"),
            (LinkTarget::Uri("https://a.b/ c"), "x"),
            (LinkTarget::Uri("https://ä.b/"), "x"),
        ] {
            assert!(invalid(pdf.link(page, link, area, target, text)));
        }
        assert!(invalid(pdf.link(
            page,
            link,
            [0., 0., 0., 1.],
            LinkTarget::Uri("x:y"),
            "x"
        )));
        pdf.link(page, link, area, LinkTarget::Tag(paragraph), "Up")
            .unwrap();
        let note = pdf.tag(root, Role::Note).unwrap();
        pdf.select_tag(note).unwrap();
        pdf.text(page, &font, 9., [10., 30.], BLACK, "cd").unwrap();
        pdf.refer_to_note(link, note).unwrap();
        assert!(invalid(pdf.refer_to_note(note, link)));
        let bytes = pdf.save().unwrap();
        let document = Document::load(&bytes).unwrap();
        let (root, tags) = tree(&document);
        let modern = part == UaPart::Ua2;
        let kind = if modern { " FENote" } else { " Note" };
        assert_eq!(
            tags,
            ["Document", " P", "  Link", "   #0", "   OBJR", kind, "  #1"]
        );
        assert_eq!(root.has(b"Namespaces"), modern);
        assert_eq!(document.version, if modern { "2.0" } else { "1.7" });
        assert_eq!(root.get(b"ParentTreeNextKey").unwrap(), &Object::Integer(2));
        let page = document.get_dictionary(document.page_ids()[0]).unwrap();
        assert_eq!(page.get(b"Tabs").unwrap().as_name().unwrap(), b"S");
        let annotation = page.get(b"Annots").unwrap().as_array().unwrap()[0].as_reference();
        let annotation = document.get_dictionary(annotation.unwrap()).unwrap();
        assert_eq!(
            annotation.get(b"StructParent").unwrap(),
            &Object::Integer(1)
        );
        // PDF 2.0 links point at the tag itself, older ones at its page.
        assert_eq!(annotation.has(b"Dest"), !modern);
        if modern {
            let action = annotation.get(b"A").unwrap().as_dict().unwrap();
            assert!(action.has(b"SD") && action.has(b"D"));
        }
    }
    let (mut pdf, font, root, page) = start(UaPart::Ua1);
    let link = pdf.tag(root, Role::Link).unwrap();
    pdf.select_tag(link).unwrap();
    pdf.text(page, &font, 9., [10., 10.], BLACK, "ab").unwrap();
    let empty = pdf.tag(root, Role::Section).unwrap();
    pdf.link(page, link, [0., 0., 9., 9.], LinkTarget::Tag(empty), "x")
        .unwrap();
    assert!(invalid(pdf.save()));
}

fn html(input: &str) -> Result<Vec<u8>, Error> {
    let face = face();
    html_to_tagged_pdf(
        input,
        &TaggedHtml {
            part: UaPart::Ua1,
            title: "T",
            language: "en",
            regular: &face,
            bold: &face,
        },
    )
}

#[test]
fn html_blocks_lists_and_links_become_tags() {
    let bytes = html(
        "<h1>ab</h1><p>c <a href='https://a.b/'>de</a> f</p>\
         <ul><li>gh</li><li><p>i</p><ul><li>j</li></ul></li></ul>",
    )
    .unwrap();
    let document = Document::load(&bytes).unwrap();
    let (_, tags) = tree(&document);
    let shapes: Vec<&str> = tags
        .iter()
        .map(|line| line.trim_end_matches(char::is_numeric))
        .collect();
    assert_eq!(
        shapes,
        [
            "Document",
            " H",
            "  #",
            " P",
            "  #",
            "  Link",
            "   #",
            "   OBJR",
            "  #",
            " L",
            "  LI",
            "   Lbl",
            "    #",
            "   LBody",
            "    P",
            "     #",
            "  LI",
            "   Lbl",
            "    #",
            "   LBody",
            "    P",
            "     #",
            "    L",
            "     LI",
            "      Lbl",
            "       #",
            "      LBody",
            "       P",
            "        #",
        ]
    );
    assert_eq!(
        pdfc_text::extract_text(&document, 1)
            .unwrap()
            .lines()
            .next(),
        Some("ab")
    );
    assert!(invalid(html("<h2>ab</h2>")));
    assert!(invalid(html("<li>ab</li>")));
    assert!(matches!(
        html("<p>\u{4E00}</p>"),
        Err(Error::Unsupported(_))
    ));
    assert!(html("<table></table>").is_err());
}

#[test]
fn html_links_split_across_lines_stay_one_tag() {
    let words = "ab cd ".repeat(40);
    let input = format!("<p>e <a href='x:y'>{words}</a> f</p>");
    let bytes = html(&input).unwrap();
    let document = Document::load(&bytes).unwrap();
    let (_, tags) = tree(&document);
    assert_eq!(tags.iter().filter(|line| line.trim() == "Link").count(), 1);
    assert!(tags.iter().filter(|line| line.trim() == "OBJR").count() > 1);
}
