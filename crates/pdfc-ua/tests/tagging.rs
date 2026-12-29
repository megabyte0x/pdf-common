//! Giving tags to documents that have none.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod cases;

use std::collections::HashMap;

use cases::font;
use pdfc_build::{Builder, Font, UaPart};
use pdfc_core::content::{Operation, parse_content};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ua::tagging::{
    BlockKind, Question, TAG_CONTENT_BYTES_MAX, TAG_PIECES_MAX, TagError, TagPlan, claim,
};
use pdfc_ua::{Kid, Kind, Rule, Standard, StructureTree, check};

const BLACK: [f64; 3] = [0.; 3];
const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 .•-";
const BOTH: [Standard; 2] = [Standard::Ua1, Standard::Ua2];

/// A font in which each character is 500 wide.
fn face() -> Vec<u8> {
    let mut face = font::sample_truetype();
    let count = LETTERS.chars().count();
    face.common.cmap = LETTERS.chars().zip(1..).collect();
    face.common.advances = vec![500; count + 1];
    let square = vec![vec![
        (0, 0, true),
        (0, 500, true),
        (400, 500, true),
        (400, 0, true),
    ]];
    face.glyphs = vec![font::Glyph::Simple(square); count + 1];
    face.build()
}

struct Sample {
    pdf: Builder,
    font: Font,
}

impl Sample {
    fn new(pages: usize) -> Self {
        let mut pdf = Builder::new();
        let font = pdf.embed_font(&face(), LETTERS).unwrap();
        for _ in 0..pages {
            pdf.add_page(400., 600.).unwrap();
        }
        Self { pdf, font }
    }

    fn text(&mut self, page: usize, size: f64, x: f64, y: f64, text: &str) {
        self.pdf
            .text(page, &self.font, size, [x, y], BLACK, text)
            .unwrap();
    }

    fn line(&mut self, from: [f64; 2], to: [f64; 2]) {
        self.pdf.line(0, from, to, 1., BLACK).unwrap();
    }

    fn done(self) -> Document<'static> {
        Document::load(&self.pdf.save().unwrap())
            .unwrap()
            .into_owned()
    }
}

/// A page with a title, a paragraph over two lines, a list in a list, and a
/// table with a merged cell.
fn report() -> Document<'static> {
    let mut page = Sample::new(1);
    page.text(0, 20., 40., 540., "A Report");
    page.text(0, 10., 40., 510., "The first line goes on with");
    page.text(0, 10., 40., 498., "the second.");
    page.text(0, 10., 40., 470., "•");
    page.text(0, 10., 52., 470., "one");
    page.text(0, 10., 60., 456., "1.");
    page.text(0, 10., 72., 456., "inner");
    page.text(0, 10., 60., 442., "2.");
    page.text(0, 10., 72., 442., "other");
    page.text(0, 10., 40., 428., "•");
    page.text(0, 10., 52., 428., "two");
    page.text(0, 14., 40., 400., "Numbers");
    // Three columns and three rows; the first cell of the last row is two
    // columns wide.
    for y in [380., 360., 340., 320.] {
        page.line([40., y], [340., y]);
    }
    for (x, low) in [(40., 320.), (140., 340.), (240., 320.), (340., 320.)] {
        page.line([x, low], [x, 380.]);
    }
    for (row, y) in [(0, 366.), (1, 346.)] {
        for (column, x) in [(0, 45.), (1, 145.), (2, 245.)] {
            page.text(0, 10., x, y, &format!("c{row}{column}"));
        }
    }
    page.text(0, 10., 45., 326., "wide");
    page.text(0, 10., 245., 326., "end");
    page.done()
}

fn planned(document: &Document<'_>) -> TagPlan {
    let mut plan = TagPlan::propose(document).unwrap();
    plan.title = "Title".into();
    plan.language = "en".into();
    plan
}

/// Applies `plan` and expects a document that follows the standard.
fn applied(document: &Document<'_>, plan: &TagPlan, standard: Standard) -> Document<'static> {
    let mut document = document.clone().into_owned();
    plan.apply(&mut document, standard).unwrap();
    let report = claim(&mut document, standard).unwrap();
    assert!(
        report.passed(),
        "{:?} {:?}",
        report.findings,
        report.skipped
    );
    // And it does so after it was written and read again.
    let saved = document.save();
    let document = Document::load(&saved).unwrap().into_owned();
    assert!(check(&document, standard).passed());
    document
}

fn kinds(plan: &TagPlan) -> Vec<(&BlockKind, &str)> {
    let real = plan
        .blocks
        .iter()
        .filter(|block| block.kind != BlockKind::Artifact);
    real.map(|block| (&block.kind, block.text.as_str()))
        .collect()
}

/// The kinds of the elements under `parent`, those inside in brackets.
fn outline(document: &Document<'_>) -> String {
    fn put(tree: &StructureTree<'_>, element: &pdfc_ua::Element<'_>, out: &mut String) {
        out.push_str(&String::from_utf8_lossy(element.name));
        let inner: Vec<_> = tree
            .kids(element)
            .iter()
            .filter_map(|kid| match kid {
                Kid::Element(index) => tree.elements().get(*index as usize),
                _ => None,
            })
            .collect();
        if !inner.is_empty() {
            out.push('(');
            for (index, element) in inner.iter().enumerate() {
                if index > 0 {
                    out.push(' ');
                }
                put(tree, element, out);
            }
            out.push(')');
        }
    }
    let tree = StructureTree::read(document).unwrap();
    let mut out = String::new();
    put(&tree, &tree.elements()[0], &mut out);
    out
}

fn first_page(document: &Document<'_>) -> ObjectId {
    document.page_ids()[0]
}

fn operations(document: &Document<'_>, page: ObjectId) -> Vec<Operation> {
    let page = pdfc_content::Page::from_id(document, page).unwrap();
    let content = page
        .dict()
        .get_deref(b"Contents", document)
        .unwrap()
        .as_stream()
        .unwrap();
    parse_content(&pdfc_content::data(content, 1 << 20).unwrap()).unwrap()
}

/// Adds an annotation to the first page.
fn annotate(document: &mut Document<'static>, kind: &str, rect: [i64; 4]) -> ObjectId {
    let page = first_page(document);
    let id = document.add_object(Dictionary::from_iter([
        ("Type", Object::name("Annot")),
        ("Subtype", Object::name(kind)),
        ("Rect", Object::Array(rect.map(Object::Integer).to_vec())),
        ("F", Object::Integer(4)),
    ]));
    let page = document.get_dictionary_mut(page).unwrap();
    let mut list = page
        .get(b"Annots")
        .and_then(Object::as_array)
        .cloned()
        .unwrap_or_default();
    list.push(id.into());
    page.set("Annots", Object::Array(list));
    id
}

fn dictionary<'d>(
    document: &'d mut Document<'static>,
    id: ObjectId,
) -> &'d mut Dictionary<'static> {
    document.get_dictionary_mut(id).unwrap()
}

fn text_of(document: &Document<'_>, id: ObjectId, key: &[u8]) -> Option<String> {
    let dict = document.get_dictionary(id).unwrap();
    let text = dict.get(key).ok()?.as_str().unwrap();
    Some(pdfc_encoding::pdf::decode_text_string(text).text)
}

#[test]
fn a_page_becomes_a_tree() {
    let document = report();
    let plan = planned(&document);
    let list = |ordered| BlockKind::ListItem { ordered };
    assert_eq!(
        kinds(&plan)[..8],
        [
            (&BlockKind::Heading { level: 1 }, "A Report"),
            (
                &BlockKind::Paragraph,
                "The first line goes on with the second."
            ),
            (&list(false), "• one"),
            (&list(true), "1. inner"),
            (&list(true), "2. other"),
            (&list(false), "• two"),
            (&BlockKind::Heading { level: 2 }, "Numbers"),
            (
                &BlockKind::Table {
                    header_rows: 1,
                    header_columns: 0
                },
                "c00 c01 c02 c10 c11 c12 wide end"
            ),
        ]
    );
    let table = plan.blocks.iter().find(|block| block.cells().count() > 0);
    let cells: Vec<_> = table.unwrap().cells().collect();
    assert_eq!(cells[2], ["wide", "end"]);
    assert_eq!(plan.open_questions(), []);
    let row = "TR(TD TD TD)";
    let tree = format!(
        "Document(H1 P L(LI(Lbl LBody(L(LI(Lbl LBody) LI(Lbl LBody)))) LI(Lbl LBody)) H2 \
         Table(TR(TH TH TH) {row} TR(TD TD)))"
    );
    for standard in BOTH {
        assert_eq!(outline(&applied(&document, &plan, standard)), tree);
    }
}

#[test]
fn only_marks_are_added_to_the_content() {
    let document = report();
    let before = operations(&document, first_page(&document));
    let document = applied(&document, &planned(&document), Standard::Ua1);
    let mut after = operations(&document, first_page(&document));
    let marks = |op: &Operation| matches!(op.operator.as_slice(), b"BDC" | b"BMC" | b"EMC");
    assert!(after.iter().filter(|op| marks(op)).count() > 20);
    after.retain(|op| !marks(op));
    assert_eq!(before, after);
}

#[test]
fn what_a_person_must_say_is_asked() {
    let mut page = Sample::new(2);
    page.text(0, 10., 40., 500., "text");
    let mut document = page.done();
    // A curve on the first page, and nothing but a picture on the second.
    let pages = document.page_ids();
    let picture = document.add_object(Object::Stream(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Image")),
            ("Width", Object::Integer(1)),
            ("Height", Object::Integer(1)),
            ("BitsPerComponent", Object::Integer(8)),
            ("ColorSpace", Object::name("DeviceGray")),
        ]),
        vec![0],
    )));
    let mut content: Vec<Object<'static>> = Vec::new();
    for text in ["\n0 0 m 50 80 90 90 99 0 c f", "300 0 0 500 9 9 cm /P Do"] {
        let stream = Stream::new(Dictionary::new(), text.as_bytes().to_vec());
        content.push(document.add_object(Object::Stream(stream)).into());
    }
    let first = dictionary(&mut document, pages[0]);
    let own = first.get(b"Contents").unwrap().clone();
    first.set("Contents", Object::Array(vec![own, content[0].clone()]));
    let second = dictionary(&mut document, pages[1]);
    second.set("Contents", content[1].clone());
    let resources = Dictionary::from_iter([("XObject", Dictionary::from_iter([("P", picture)]))]);
    second.set("Resources", resources);

    let mut plan = TagPlan::propose(&document).unwrap();
    assert_eq!(
        plan.open_questions(),
        [
            Question::Title,
            Question::Language,
            Question::PageWithoutText(2),
            Question::Figure(1),
            Question::Figure(2),
        ]
    );
    let mut copy = document.clone();
    let missing = plan.apply(&mut copy, Standard::Ua1);
    assert_eq!(missing, Err(TagError::Plan("no title")));
    plan.title = "T".into();
    plan.language = "not a language".into();
    assert!(matches!(
        plan.apply(&mut copy, Standard::Ua1),
        Err(TagError::Plan(_))
    ));
    assert_eq!(copy.save(), document.save());

    // Without the descriptions the document may not claim anything.
    plan.language = "en".into();
    plan.apply(&mut copy, Standard::Ua1).unwrap();
    let before = copy.save();
    let report = claim(&mut copy, Standard::Ua1).unwrap();
    assert!(!report.passed());
    assert!(
        report
            .findings
            .iter()
            .all(|found| found.rule == Rule::FigureAlt)
    );
    assert_eq!(copy.save(), before);
    for block in &mut plan.blocks {
        if let BlockKind::Figure { alt } = &mut block.kind {
            *alt = "A curve".into();
        }
    }
    applied(&document, &plan, Standard::Ua1);
}

#[test]
fn documents_that_cannot_be_tagged_are_refused() {
    let refused = |document: &Document<'_>| TagPlan::propose(document).unwrap_err();
    let tagged = cases::sound(UaPart::Ua1);
    let tagged = Document::load(&tagged).unwrap();
    assert_eq!(refused(&tagged), TagError::Tagged);

    let mut signed = report();
    let field = annotate(&mut signed, "Widget", [0, 0, 9, 9]);
    let value = Dictionary::from_iter([
        ("Type", Object::name("Sig")),
        ("Filter", Object::name("Adobe.PPKLite")),
        (
            "ByteRange",
            Object::Array([0, 1, 2, 3].map(Object::Integer).to_vec()),
        ),
        ("Contents", Object::string_literal("signature")),
    ]);
    let value = signed.add_object(value);
    let dict = dictionary(&mut signed, field);
    dict.set("FT", Object::name("Sig"));
    dict.set("T", Object::string_literal("s"));
    dict.set("V", value);
    let form = Dictionary::from_iter([
        ("Fields", Object::Array(vec![field.into()])),
        ("SigFlags", Object::Integer(3)),
    ]);
    let catalog = signed.trailer.get(b"Root").unwrap().as_reference().unwrap();
    dictionary(&mut signed, catalog).set("AcroForm", form);
    assert_eq!(refused(&signed), TagError::Signed);

    // A plan is for one document only.
    let plan = planned(&report());
    let mut other = Sample::new(2).done();
    assert_eq!(
        plan.apply(&mut other, Standard::Ua1),
        Err(TagError::Changed)
    );
    let mut changed = report();
    let page = first_page(&changed);
    let empty = Object::Stream(Stream::new(Dictionary::new(), b"q Q".to_vec()));
    let empty = changed.add_object(empty);
    dictionary(&mut changed, page).set("Contents", empty);
    let before = changed.save();
    assert_eq!(
        plan.apply(&mut changed, Standard::Ua1),
        Err(TagError::Changed)
    );
    assert_eq!(changed.save(), before);
}

#[test]
fn a_plan_can_be_corrected() {
    let document = report();
    let mut plan = planned(&document);
    assert!(plan.join(0));
    assert_eq!(
        plan.blocks[0].text,
        "A Report The first line goes on with the second."
    );
    plan.blocks[0].kind = BlockKind::Quote;
    let table = plan
        .blocks
        .iter()
        .position(|block| block.cells().count() > 0);
    let table = table.unwrap();
    assert!(!plan.join(table), "a table joins nothing");
    plan.blocks[table - 1].kind = BlockKind::Caption;
    plan.blocks[table].kind = BlockKind::Table {
        header_rows: 0,
        header_columns: 1,
    };
    // The list goes, and what is left of it is decoration.
    plan.blocks
        .retain(|block| !matches!(block.kind, BlockKind::ListItem { .. }));
    let result = applied(&document, &plan, Standard::Ua1);
    assert_eq!(
        outline(&result),
        "Document(BlockQuote(P) Table(Caption TR(TH TD TD) TR(TH TD TD) TR(TH TD)))"
    );
    plan.blocks[0].kind = BlockKind::Heading { level: 7 };
    let mut copy = document.clone();
    assert!(matches!(
        plan.apply(&mut copy, Standard::Ua1),
        Err(TagError::Plan(_))
    ));
    plan.blocks[0].kind = BlockKind::Table {
        header_rows: 1,
        header_columns: 0,
    };
    assert!(matches!(
        plan.apply(&mut copy, Standard::Ua1),
        Err(TagError::Plan(_))
    ));
}

/// Moves the content of the first page into a form that the page draws
/// `times` times.
fn into_form(document: &mut Document<'static>, times: usize) -> ObjectId {
    let page = first_page(document);
    let dict = document.get_dictionary(page).unwrap().clone();
    let resources = dict.get_deref(b"Resources", document).unwrap().clone();
    let content = dict.get(b"Contents").unwrap().as_reference().unwrap();
    let mut form = document
        .get_object(content)
        .unwrap()
        .as_stream()
        .unwrap()
        .clone();
    form.dict.set("Subtype", Object::name("Form"));
    form.dict.set(
        "BBox",
        Object::Array([0, 0, 400, 600].map(Object::Integer).to_vec()),
    );
    form.dict.set("Resources", resources);
    let form = document.add_object(Object::Stream(form));
    let content = Stream::new(Dictionary::new(), b"/X Do\n".repeat(times));
    let content = document.add_object(Object::Stream(content));
    let resources = Dictionary::from_iter([("XObject", Dictionary::from_iter([("X", form)]))]);
    let page = dictionary(document, page);
    page.set("Contents", content);
    page.set("Resources", resources);
    form
}

#[test]
fn marks_go_into_forms_that_are_drawn_once() {
    let mut document = report();
    let plain = outline(&applied(&document, &planned(&document), Standard::Ua1));
    let form = into_form(&mut document, 1);
    let result = applied(&document, &planned(&document), Standard::Ua1);
    assert_eq!(outline(&result), plain);
    let has_parents = |document: &Document<'_>, form: ObjectId| {
        let form = document.get_object(form).unwrap().as_stream().unwrap();
        form.dict.has(b"StructParents")
    };
    let mut tagged = document.clone();
    planned(&document)
        .apply(&mut tagged, Standard::Ua1)
        .unwrap();
    assert!(has_parents(&tagged, form));

    // Marks in a form drawn twice would stand for two places.
    let mut twice = report();
    let form = into_form(&mut twice, 2);
    let plan = planned(&twice);
    assert_eq!(kinds(&plan).len(), 2);
    let mut tagged = twice.clone();
    plan.apply(&mut tagged, Standard::Ua1).unwrap();
    assert!(!has_parents(&tagged, form));
    applied(&twice, &plan, Standard::Ua2);
}

#[test]
fn marks_that_lost_their_tree_are_replaced() {
    let mut document = report();
    let page = first_page(&document);
    let content = document.get_dictionary(page).unwrap();
    let content = content.get(b"Contents").unwrap().as_reference().unwrap();
    let Ok(Object::Stream(stream)) = document.get_object_mut(content) else {
        panic!("a content stream");
    };
    let mut bytes = b"/P <</MCID 0 /Lang (de)>> BDC\n".to_vec();
    bytes.extend(pdfc_content::data(stream, 1 << 20).unwrap());
    bytes.extend(b"\nEMC");
    *stream = Stream::new(Dictionary::new(), bytes);
    let dict = dictionary(&mut document, page);
    dict.set("StructParents", Object::Integer(9));
    let result = applied(&document, &planned(&document), Standard::Ua1);
    let mut seen = Vec::new();
    for op in operations(&result, first_page(&result)) {
        if op.operator == b"BDC" {
            let dict = op.operands[1].as_dict().unwrap();
            match dict.get(b"MCID") {
                Ok(id) => seen.push(id.as_i64().unwrap()),
                Err(_) => assert_eq!(dict.get(b"Lang").unwrap().as_str().unwrap(), b"de"),
            }
        }
    }
    assert!(seen.iter().copied().eq(0..seen.len() as i64), "{seen:?}");
}

#[test]
fn annotations_get_their_place_and_their_words() {
    let mut page = Sample::new(2);
    page.text(0, 20., 40., 540., "Top");
    page.text(0, 10., 40., 500., "go to ");
    page.text(0, 10., 70., 500., "chapter two");
    page.text(0, 10., 40., 400., "Name");
    page.text(1, 20., 40., 540., "Two");
    page.text(1, 10., 40., 300., "words");
    let mut document = page.done();
    let pages = document.page_ids();
    let link = annotate(&mut document, "Link", [69, 497, 126, 510]);
    let target = vec![
        pages[1].into(),
        Object::name("XYZ"),
        Object::Integer(0),
        Object::Integer(312),
        Object::Null,
    ];
    dictionary(&mut document, link).set("Dest", Object::Array(target));
    let field = annotate(&mut document, "Widget", [80, 396, 200, 412]);
    let dict = dictionary(&mut document, field);
    dict.set("FT", Object::name("Tx"));
    dict.set("T", Object::string_literal("name"));
    let mark = annotate(&mut document, "Highlight", [40, 538, 72, 556]);
    // Two places of one field.
    let choice = document.new_object_id();
    let places = [380, 360].map(|y| annotate(&mut document, "Widget", [40, y, 52, y + 12]));
    for place in places {
        dictionary(&mut document, place).set("Parent", choice);
    }
    let entries = Dictionary::from_iter([
        ("FT", Object::name("Btn")),
        ("T", Object::string_literal("choice")),
        ("Kids", Object::Array(places.map(Object::from).to_vec())),
    ]);
    document.objects.insert(choice, entries.into());

    let mut plan = planned(&document);
    let found: Vec<_> = plan
        .annotations
        .iter()
        .map(|found| {
            let texts = (found.kind.as_str(), found.name.as_str());
            (texts, found.description.as_str())
        })
        .collect();
    assert_eq!(
        found,
        [
            (("Widget", "name"), "Name"),
            (("Highlight", ""), "Top"),
            (("Widget", "choice"), "Name"),
            (("Widget", "choice"), "Name"),
        ]
    );
    plan.annotations[2].description = "Yes".into();
    plan.annotations[3].description = String::new();
    assert_eq!(plan.open_questions(), [Question::Annotation(3)]);
    plan.annotations[3].description = "No".into();

    let mut tagged = document.clone();
    plan.apply(&mut tagged, Standard::Ua1).unwrap();
    let said = |id, key: &[u8]| text_of(&tagged, id, key);
    assert_eq!(said(link, b"Contents").unwrap(), "chapter two");
    assert_eq!(said(mark, b"Contents").unwrap(), "Top");
    assert_eq!(said(field, b"TU").unwrap(), "Name");
    assert_eq!(said(places[0], b"Contents").unwrap(), "Yes");
    assert_eq!(said(places[1], b"Contents").unwrap(), "No");
    assert_eq!(said(places[1], b"TU"), None);
    assert_eq!(said(choice, b"TU").unwrap(), "Yes, No");
    let tree = "Document(H1 Annot P(Link) P Form Form Form H1 P)";
    assert_eq!(outline(&applied(&document, &plan, Standard::Ua1)), tree);

    // In PDF/UA-2 the link leads to the paragraph, not just to its page.
    plan.apply(&mut document, Standard::Ua2).unwrap();
    let target = document.get_dictionary(link).unwrap();
    let target = target.get(b"Dest").unwrap().as_array().unwrap()[0].as_reference();
    let element = document.get_dictionary(target.unwrap()).unwrap();
    assert_eq!(element.get(b"S").unwrap().as_name().unwrap(), b"P");
    assert_eq!(
        element.get(b"Pg").unwrap().as_reference().unwrap(),
        pages[1]
    );
    assert!(claim(&mut document, Standard::Ua2).unwrap().passed());
}

#[test]
fn headings_can_become_bookmarks() {
    let mut page = Sample::new(2);
    for (at, size, text) in [(0, 20., "One"), (0, 16., "Inner"), (1, 20., "Two")] {
        page.text(at, size, 40., 500. + 2. * size, text);
        page.text(at, 10., 40., 300. + size, "some words of text");
    }
    let document = page.done();
    let mut plan = planned(&document);
    let bookmarks = |document: &Document<'_>| pdfc_ops::outline::read_bookmarks(document).unwrap();
    assert_eq!(bookmarks(&applied(&document, &plan, Standard::Ua1)), []);
    plan.add_bookmarks = true;
    for standard in BOTH {
        let result = bookmarks(&applied(&document, &plan, standard));
        let titles: Vec<_> = result.iter().map(|one| one.title.as_str()).collect();
        assert_eq!(titles, ["One", "Two"]);
        assert_eq!(result[0].children[0].title, "Inner");
    }
}

#[test]
fn turned_pages_are_read_as_shown() {
    let mut page = Sample::new(1);
    page.text(0, 20., 40., 540., "Heading");
    page.text(0, 10., 40., 500., "some words of text");
    let mut document = page.done();
    let id = first_page(&document);
    // A page whose content was turned to stand upright after `Rotate`.
    let turn = Stream::new(Dictionary::new(), b"0 1 -1 0 600 0 cm".to_vec());
    let turn = document.add_object(Object::Stream(turn));
    let dict = dictionary(&mut document, id);
    let own = dict.get(b"Contents").unwrap().clone();
    dict.set("Contents", Object::Array(vec![turn.into(), own]));
    dict.set("Rotate", Object::Integer(90));
    let size = [0, 0, 600, 400].map(Object::Integer).to_vec();
    dict.set("MediaBox", Object::Array(size));
    let plan = planned(&document);
    assert_eq!(
        kinds(&plan),
        [
            (&BlockKind::Heading { level: 1 }, "Heading"),
            (&BlockKind::Paragraph, "some words of text")
        ]
    );
    // Bounds are in the units of the page, before it is turned.
    let [left, bottom, right, top] = plan.blocks[0].bounds;
    assert!(left < 60. && right > 60. && bottom < 41. && top > 100.);
    applied(&document, &plan, Standard::Ua2);
}

#[test]
fn running_heads_and_contents() {
    let mut page = Sample::new(4);
    for at in 0..4 {
        page.text(at, 8., 40., 580., "The Book");
        page.text(at, 10., 40., 300., &format!("page text {at}"));
        page.text(at, 8., 200., 20., &format!("{}", at + 1));
    }
    for (index, y) in [500., 488., 476.].into_iter().enumerate() {
        page.text(0, 10., 40., y, "Chapter");
        page.text(0, 10., 300., y, &format!("{}", index + 2));
    }
    let document = page.done();
    let plan = planned(&document);
    let found = kinds(&plan);
    let contents = |text| (&BlockKind::ContentsEntry, text);
    assert_eq!(
        found[..3],
        [
            contents("Chapter 2"),
            contents("Chapter 3"),
            contents("Chapter 4")
        ]
    );
    assert_eq!(found.len(), 7, "{found:?}");
    let one = outline(&applied(&document, &plan, Standard::Ua1));
    assert_eq!(one, "Document(TOC(TOCI(P) TOCI(P) TOCI(P)) P P P P)");
    let two = outline(&applied(&document, &plan, Standard::Ua2));
    assert_eq!(two, "Document(L(LI(LBody) LI(LBody) LI(LBody)) P P P P)");
}

#[test]
fn a_title_that_readers_cannot_find_is_written_again() {
    let mut document = report();
    let packet = r#"<?xpacket begin="" id="W5M0MpCehiHzreSzNTczkc9d"?><x:xmpmeta xmlns:x="adobe:ns:meta/">
<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
<rdf:Description rdf:about="" xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:pdfuaid="http://www.aiim.org/pdfua/ns/id/" pdfuaid:part="1"><dc:title>Old</dc:title><dc:format>application/pdf</dc:format></rdf:Description>
</rdf:RDF></x:xmpmeta><?xpacket end="w"?>"#;
    pdfc_ops::metadata::set_xmp(&mut document, packet.as_bytes()).unwrap();
    let mut plan = planned(&document);
    plan.title = "A < B & C".into();
    let result = applied(&document, &plan, Standard::Ua2);
    let packet = pdfc_ops::metadata::read_xmp(&result).unwrap();
    let properties: HashMap<_, _> = pdfc_ops::xmp::read_properties(&packet)
        .unwrap()
        .into_iter()
        .map(|property| (property.name, property.value))
        .collect();
    assert_eq!(properties["title"], "A < B & C");
    assert_eq!(properties["format"], "application/pdf");
    assert_eq!(properties["part"], "2");
    assert!(!String::from_utf8(packet).unwrap().contains("Old"));
}

/// A document of `pages` pages that all show `content`.
fn repeated(content: &[u8], pages: usize) -> Document<'static> {
    let mut document = Sample::new(pages).done();
    let mut stream = Stream::new(Dictionary::new(), content.to_vec());
    stream.compress(1);
    let content = document.add_object(Object::Stream(stream));
    for page in document.page_ids() {
        dictionary(&mut document, page).set("Contents", content);
    }
    document
}

#[test]
fn pieces_are_limited() {
    let pages = 16;
    let full = b"f\n".repeat(TAG_PIECES_MAX / pages);
    let mut document = repeated(&full, pages);
    assert!(TagPlan::propose(&document).is_ok());
    let page = first_page(&document);
    let more = Object::Stream(Stream::new(Dictionary::new(), b"f".to_vec()));
    let more = document.add_object(more);
    let dict = dictionary(&mut document, page);
    let own = dict.get(b"Contents").unwrap().clone();
    dict.set("Contents", Object::Array(vec![own, more.into()]));
    assert_eq!(
        TagPlan::propose(&document).unwrap_err(),
        TagError::Limit("pieces of content")
    );
}

#[test]
fn content_is_limited() {
    let document = repeated(&vec![b' '; TAG_CONTENT_BYTES_MAX], 1);
    assert!(TagPlan::propose(&document).is_ok());
    let document = repeated(&vec![b' '; TAG_CONTENT_BYTES_MAX + 1], 1);
    assert!(matches!(
        TagPlan::propose(&document),
        Err(TagError::Content(_))
    ));
}

#[test]
fn the_tree_has_no_kind_of_its_own() {
    let document = report();
    let document = applied(&document, &planned(&document), Standard::Ua1);
    let tree = StructureTree::read(&document).unwrap();
    assert!(
        tree.elements()
            .iter()
            .all(|element| element.kind().is_some())
    );
    assert_eq!(tree.elements()[0].kind(), Some(Kind::Document));
}
