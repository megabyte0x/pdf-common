//! Form fields and annotations of tagged documents.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pdfc_build::{
    Annotation, Builder, Error, FIELD_NAME_BYTES_MAX, FIELD_OPTIONS_MAX, FIELD_VALUE_BYTES_MAX,
    Field, FieldKind, Font, MARKUP_AREAS_MAX, Role, Tag, UaPart,
};
use pdfc_core::{Dictionary, Document, Object, ObjectId};

#[path = "../../pdfc-font/tests/common/mod.rs"]
mod common;

const BLACK: [f64; 3] = [0.; 3];
const AREA: [f64; 4] = [10., 10., 100., 20.];

fn face() -> Vec<u8> {
    let mut font = common::sample_truetype();
    let characters: Vec<char> = ('a'..='j').chain([' ']).collect();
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

const fn text(value: &str) -> FieldKind<'_> {
    FieldKind::Text {
        value,
        multiline: false,
        length_max: None,
    }
}

const fn field<'f>(name: &'f str, kind: FieldKind<'f>) -> Field<'f> {
    Field {
        name,
        description: "What to enter",
        kind,
        required: false,
        read_only: false,
    }
}

fn dictionary<'d>(document: &'d Document<'_>, value: &Object<'_>) -> &'d Dictionary<'d> {
    document
        .get_dictionary(value.as_reference().unwrap())
        .unwrap()
}

/// The fields of the saved form.
fn fields<'d>(document: &'d Document<'_>) -> Vec<&'d Dictionary<'d>> {
    let form = dictionary(
        document,
        document.catalog().unwrap().get(b"AcroForm").unwrap(),
    );
    let fields = form.get(b"Fields").unwrap().as_array().unwrap();
    fields.iter().map(|id| dictionary(document, id)).collect()
}

fn appearance(document: &Document<'_>, widget: &Dictionary<'_>, state: Option<&str>) -> String {
    let looks = widget.get(b"AP").unwrap().as_dict().unwrap();
    let mut look = looks.get(b"N").unwrap();
    if let Some(state) = state {
        look = look.as_dict().unwrap().get(state.as_bytes()).unwrap();
    }
    let id: ObjectId = look.as_reference().unwrap();
    let stream = document.get_object(id).unwrap().as_stream().unwrap();
    String::from_utf8(pdfc_ops::doc::decode_strict(stream, 1 << 20).unwrap()).unwrap()
}

fn string(dict: &Dictionary<'_>, key: &str) -> String {
    pdfc_ops::text::decode_text(dict.get(key.as_bytes()).unwrap().as_str().unwrap())
}

#[test]
fn every_kind_of_field_is_written_with_its_look() {
    let options = ["ab", "cd", "ef", "gh"];
    for part in [UaPart::Ua1, UaPart::Ua2] {
        let (mut pdf, font, root, page) = start(part);
        let mut add = |entry: Field<'_>, area| {
            let tag = pdf.tag(root, Role::Form).unwrap();
            pdf.field(page, tag, area, (&font, 10.), &entry).unwrap();
        };
        let mut first = field("name", text("abc"));
        first.required = true;
        add(first, AREA);
        let long = FieldKind::Text {
            value: "abc abc abc\ndef",
            multiline: true,
            length_max: Some(15),
        };
        // Room for eight characters of 5 points.
        add(field("notes", long), [10., 40., 44., 60.]);
        add(field("yes", FieldKind::CheckBox { checked: true }), AREA);
        for (option, selected) in [("one", false), ("two", true)] {
            let kind = FieldKind::Radio {
                group: "Which",
                option,
                selected,
            };
            add(field("which", kind), AREA);
        }
        let menu = |menu| FieldKind::Choice {
            options: &options,
            selected: Some(3),
            menu,
        };
        add(field("menu", menu(true)), AREA);
        // Two lines fit.
        add(field("list", menu(false)), [10., 10., 100., 29.]);
        let mut last = field("sign", FieldKind::Signature);
        last.read_only = true;
        add(last, AREA);
        let bytes = pdf.save().unwrap();
        let document = Document::load(&bytes).unwrap();
        // An empty place for a signature is no signature.
        assert!(!pdfc_ops::doc::is_signed(&document));
        let fields = fields(&document);
        let names: Vec<String> = fields.iter().map(|field| string(field, "T")).collect();
        assert_eq!(
            names,
            ["name", "notes", "yes", "which", "menu", "list", "sign"]
        );
        let flags: Vec<i64> = fields
            .iter()
            .map(|field| field.get(b"Ff").unwrap().as_i64().unwrap())
            .collect();
        assert_eq!(flags, [2, 1 << 12, 0, 1 << 15 | 1 << 14, 1 << 17, 0, 1]);
        assert!(
            fields[..3]
                .iter()
                .all(|field| string(field, "TU") == "What to enter")
        );
        assert_eq!(string(fields[0], "V"), "abc");
        let look = appearance(&document, fields[0], None);
        assert!(
            look.contains("/Tx BMC") && look.contains("<000100020003> Tj"),
            "{look}"
        );
        let look = appearance(&document, fields[1], None);
        // "abc abc ", "abc", "def".
        assert_eq!(look.matches(" Tj").count(), 3, "{look}");
        assert_eq!(fields[1].get(b"MaxLen").unwrap().as_i64().unwrap(), 15);
        assert_eq!(fields[2].get(b"AS").unwrap().as_name().unwrap(), b"Yes");
        let ticked = appearance(&document, fields[2], Some("Yes"));
        assert!(ticked.starts_with(&appearance(&document, fields[2], Some("Off"))));
        assert_eq!(fields[3].get(b"V").unwrap().as_name().unwrap(), b"two");
        let buttons = fields[3].get(b"Kids").unwrap().as_array().unwrap();
        let states: Vec<&[u8]> = buttons
            .iter()
            .map(|id| {
                dictionary(&document, id)
                    .get(b"AS")
                    .unwrap()
                    .as_name()
                    .unwrap()
            })
            .collect();
        assert_eq!(states, [&b"Off"[..], b"two"]);
        assert_eq!(string(fields[4], "V"), "gh");
        let look = appearance(&document, fields[5], None);
        // The last two options, with the chosen one marked.
        assert_eq!(fields[5].get(b"TI").unwrap().as_i64().unwrap(), 2);
        assert_eq!(look.matches(" Tj").count(), 2);
        assert!(look.contains("re f 0 g BT"));
        // Each widget knows its tag, and the page lists it.
        let list = document
            .get_dictionary(document.page_ids()[0])
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(list.len(), 8);
        assert!(
            list.iter()
                .all(|id| dictionary(&document, id).has(b"StructParent"))
        );
    }
}

#[test]
fn wrong_fields_are_refused() {
    let (mut pdf, font, root, page) = start(UaPart::Ua1);
    let form = pdf.tag(root, Role::Form).unwrap();
    let paragraph = pdf.tag(root, Role::Paragraph).unwrap();
    // A form tag holds its field and nothing else.
    assert!(invalid(pdf.select_tag(form)));
    assert!(invalid(pdf.tag(form, Role::Span)));
    let font = (&font, 10.);
    let good = field("a", text("abc"));
    assert!(invalid(pdf.field(page, paragraph, AREA, font, &good)));
    let long_name = "n".repeat(FIELD_NAME_BYTES_MAX + 1);
    let long_value = "a".repeat(FIELD_VALUE_BYTES_MAX + 1);
    let many = vec!["a"; FIELD_OPTIONS_MAX + 1];
    let choice = |options, selected| FieldKind::Choice {
        options,
        selected,
        menu: true,
    };
    for (entry, limit) in [
        (field("", text("")), false),
        (field("a.b", text("")), false),
        (field(&long_name, text("")), true),
        (field("a", text("a\nb")), false),
        (field("a", text(&long_value)), true),
        (field("a", choice(&many, None)), true),
        (field("a", choice(&["a"], Some(1))), false),
        (field("a", choice(&["a", ""], None)), false),
        (
            Field {
                description: " ",
                ..good
            },
            false,
        ),
        (
            field(
                "a",
                FieldKind::Text {
                    value: "abc",
                    multiline: false,
                    length_max: Some(2),
                },
            ),
            false,
        ),
        (
            field(
                "a",
                FieldKind::Radio {
                    group: "g",
                    option: "Off",
                    selected: false,
                },
            ),
            false,
        ),
    ] {
        let result = pdf.field(page, form, AREA, font, &entry);
        let expected = if limit {
            matches!(result, Err(Error::Limit(_)))
        } else {
            invalid(result)
        };
        assert!(expected, "{entry:?}");
    }
    assert!(invalid(pdf.field(
        page,
        form,
        [0., 0., 0., 1.],
        font,
        &good
    )));
    assert!(invalid(pdf.field(page, form, AREA, (font.0, 0.), &good)));
    // The font needs the characters of the value.
    assert!(matches!(
        pdf.field(page, form, AREA, font, &field("z", text("xyz"))),
        Err(Error::Unsupported(_))
    ));
    // At the limits.
    let name = "n".repeat(FIELD_NAME_BYTES_MAX);
    pdf.field(
        page,
        form,
        AREA,
        font,
        &field(&name, choice(&many[1..], None)),
    )
    .unwrap();
    // One field for each tag, one name for each field.
    assert!(invalid(pdf.field(page, form, AREA, font, &good)));
    let second = pdf.tag(root, Role::Form).unwrap();
    assert!(invalid(pdf.field(
        page,
        second,
        AREA,
        font,
        &field(&name, text(""))
    )));
    let value = "a".repeat(FIELD_VALUE_BYTES_MAX);
    pdf.field(page, second, AREA, font, &field("long", text(&value)))
        .unwrap();
}

#[test]
fn radio_buttons_of_a_group_differ() {
    let (mut pdf, font, root, page) = start(UaPart::Ua1);
    let mut add = |name, option, selected| {
        let tag = pdf.tag(root, Role::Form).unwrap();
        let kind = FieldKind::Radio {
            group: "Which",
            option,
            selected,
        };
        pdf.field(page, tag, AREA, (&font, 10.), &field(name, kind))
    };
    add("a", "one", true).unwrap();
    assert!(invalid(add("a", "one", false)));
    assert!(invalid(add("a", "two", true)));
    add("a", "two", false).unwrap();
    add("b", "one", true).unwrap();
}

#[test]
fn fields_need_a_tagged_document() {
    let (mut other, font, root, page) = start(UaPart::Ua1);
    let tag = other.tag(root, Role::Form).unwrap();
    let mut plain = Builder::new();
    plain.add_page(100., 100.).unwrap();
    let entry = field("a", text(""));
    assert!(invalid(plain.field(page, tag, AREA, (&font, 10.), &entry)));
    assert!(invalid(plain.annotate(
        page,
        tag,
        &[AREA],
        Annotation::Comment,
        "x"
    )));
}

#[test]
fn annotations_carry_their_text_and_files() {
    let (mut pdf, font, root, page) = start(UaPart::Ua1);
    let marked = [[10., 50., 40., 10.], [10., 38., 20., 10.]];
    let file = Annotation::Attachment {
        name: "data.csv",
        media_type: "text/csv",
        data: b"a,b\n",
    };
    for (annotation, areas) in [
        (Annotation::Comment, &[AREA][..]),
        (Annotation::Highlight([1., 1., 0.]), &marked),
        (Annotation::Underline([1., 0., 0.]), &marked),
        (Annotation::StrikeOut([1., 0., 0.]), &marked),
        (file, &[AREA]),
    ] {
        let tag = pdf.tag(root, Role::Annotation).unwrap();
        pdf.select_tag(tag).unwrap();
        pdf.text(page, &font, 9., [10., 50.], BLACK, "ab").unwrap();
        assert!(invalid(pdf.annotate(page, tag, areas, annotation, "")));
        assert!(invalid(pdf.annotate(page, tag, &[], annotation, "Why")));
        pdf.annotate(page, tag, areas, annotation, "Why").unwrap();
    }
    let tag = pdf.tag(root, Role::Annotation).unwrap();
    assert!(invalid(pdf.annotate(
        page,
        tag,
        &marked,
        Annotation::Comment,
        "x"
    )));
    let many = vec![AREA; MARKUP_AREAS_MAX + 1];
    let color = Annotation::Highlight(BLACK);
    assert!(matches!(
        pdf.annotate(page, tag, &many, color, "x"),
        Err(Error::Limit(_))
    ));
    pdf.annotate(page, tag, &many[1..], color, "x").unwrap();
    for (name, media_type) in [("", "a/b"), ("a/b", "a/b"), ("a", "ab"), ("a", "a/b c")] {
        let file = Annotation::Attachment {
            name,
            media_type,
            data: b"",
        };
        assert!(invalid(pdf.annotate(page, tag, &[AREA], file, "x")));
    }
    let paragraph = pdf.tag(root, Role::Paragraph).unwrap();
    assert!(invalid(pdf.annotate(page, paragraph, &[AREA], color, "x")));
    let bytes = pdf.save().unwrap();
    let document = Document::load(&bytes).unwrap();
    let page = document.get_dictionary(document.page_ids()[0]).unwrap();
    let list: Vec<&Dictionary<'_>> = page
        .get(b"Annots")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|id| dictionary(&document, id))
        .collect();
    let kinds: Vec<&[u8]> = list
        .iter()
        .map(|dict| dict.get(b"Subtype").unwrap().as_name().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            &b"Text"[..],
            b"Highlight",
            b"Underline",
            b"StrikeOut",
            b"FileAttachment",
            b"Highlight"
        ]
    );
    // Four corners for each area, and a frame around all of them.
    assert_eq!(
        list[1]
            .get(b"QuadPoints")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        16
    );
    let frame: Vec<f64> = list[1]
        .get(b"Rect")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_f64().unwrap())
        .collect();
    assert_eq!(frame, [10., 38., 50., 60.]);
    let file = dictionary(&document, list[4].get(b"FS").unwrap());
    let stream = file
        .get(b"EF")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"F")
        .unwrap();
    let stream = document
        .get_object(stream.as_reference().unwrap())
        .unwrap()
        .as_stream()
        .unwrap();
    assert_eq!(pdfc_ops::doc::decode_strict(stream, 99).unwrap(), b"a,b\n");
}
