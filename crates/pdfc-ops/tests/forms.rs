//! Interactive forms: listing fields, filling them in and drawing them.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

mod common;

use common::{PageSpec, Rng, dict, flat_document, mutate, name};
use pdfc_core::{DecodeOptions, Decoded, Dictionary, Document, Object, ObjectId, Stream};
use pdfc_ops::OpsError;
use pdfc_ops::forms::{
    FieldKind, FieldValue, FormField, generate_appearances, list_fields, set_field,
};

fn root(doc: &Document<'_>) -> ObjectId {
    doc.trailer.get(b"Root").unwrap().as_reference().unwrap()
}

fn text(value: &str) -> Object<'static> {
    Object::string_literal(value)
}

fn rect(values: [i64; 4]) -> Object<'static> {
    Object::Array(values.iter().map(|&v| Object::Integer(v)).collect())
}

fn refs(ids: &[ObjectId]) -> Object<'static> {
    Object::Array(ids.iter().map(|&id| Object::Reference(id)).collect())
}

/// A state appearance that draws nothing.
fn blank(doc: &mut Document<'_>) -> Object<'static> {
    Object::Reference(doc.add_object(Stream::new(
        dict([
            ("Type", name("XObject")),
            ("Subtype", name("Form")),
            ("BBox", rect([0, 0, 12, 12])),
            ("Resources", Object::Dictionary(Dictionary::new())),
        ]),
        Vec::new(),
    )))
}

/// A two-page document with one field of every kind.
fn form_document(version: &str) -> Document<'static> {
    let mut doc = flat_document(
        version,
        &[
            PageSpec::new("one", [0, 0, 400, 600], None),
            PageSpec::new("two", [0, 0, 400, 600], None),
        ],
    );
    let helvetica = doc.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name("Helvetica")),
        ("Encoding", name("WinAnsiEncoding")),
    ]));
    // A font the drawing code must not use: no Windows encoding.
    let odd = doc.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name("Times-Roman")),
    ]));
    let widget = |extra: Vec<(&str, Object<'static>)>, area: [i64; 4]| {
        let mut entries = Dictionary::new();
        entries.set("Type", name("Annot"));
        entries.set("Subtype", name("Widget"));
        entries.set("Rect", rect(area));
        for (key, value) in extra {
            entries.set(key, value);
        }
        entries
    };
    let mut page_one = Vec::new();
    let mut page_two = Vec::new();
    let mut top = Vec::new();

    // person.first and person.last: a parent that only groups.
    let person = doc.new_object_id();
    let first = doc.add_object(widget(
        vec![
            ("T", text("first")),
            ("Parent", Object::Reference(person)),
            ("V", text("Ada")),
        ],
        [50, 500, 250, 520],
    ));
    let last = doc.add_object(widget(
        vec![
            ("T", text("last")),
            ("Parent", Object::Reference(person)),
            ("Q", Object::Integer(2)),
            ("MaxLen", Object::Integer(10)),
            (
                "MK",
                Object::Dictionary(dict([
                    (
                        "BG",
                        Object::Array(vec![
                            Object::Real(0.9),
                            Object::Real(0.9),
                            Object::Integer(1),
                        ]),
                    ),
                    ("BC", Object::Array(vec![Object::Integer(0)])),
                ])),
            ),
        ],
        [50, 470, 250, 490],
    ));
    doc.objects.insert(
        person,
        Object::Dictionary(dict([
            ("T", text("person")),
            ("FT", name("Tx")),
            ("Kids", refs(&[first, last])),
        ])),
    );
    page_one.extend([first, last]);
    top.push(person);

    let notes = doc.add_object(widget(
        vec![
            ("T", text("notes")),
            ("FT", name("Tx")),
            ("Ff", Object::Integer(1 << 12)),
            ("DA", text("/Helv 0 Tf 0 0 1 rg")),
        ],
        [50, 380, 250, 450],
    ));
    let code = doc.add_object(widget(
        vec![
            ("T", text("code")),
            ("FT", name("Tx")),
            ("Ff", Object::Integer(1 << 24)),
            ("MaxLen", Object::Integer(4)),
            ("DA", text("/Odd 10 Tf 0 g")),
        ],
        [50, 350, 130, 370],
    ));
    let secret = doc.add_object(widget(
        vec![
            ("T", text("secret")),
            ("FT", name("Tx")),
            ("Ff", Object::Integer(1 << 13)),
        ],
        [150, 350, 250, 370],
    ));
    page_one.extend([notes, code, secret]);
    top.extend([notes, code, secret]);

    // A check box with its two appearances, and one with none.
    let on = blank(&mut doc);
    let off = blank(&mut doc);
    let agree = doc.add_object(widget(
        vec![
            ("T", text("agree")),
            ("FT", name("Btn")),
            ("V", name("Off")),
            ("AS", name("Off")),
            (
                "AP",
                Object::Dictionary(dict([(
                    "N",
                    Object::Dictionary(dict([("Yes", on), ("Off", off)])),
                )])),
            ),
        ],
        [50, 320, 62, 332],
    ));
    let bare = doc.add_object(widget(
        vec![("T", text("bare")), ("FT", name("Btn"))],
        [80, 320, 92, 332],
    ));
    page_one.extend([agree, bare]);
    top.extend([agree, bare]);

    // A radio group shown on both pages.
    let colour = doc.new_object_id();
    let mut buttons = Vec::new();
    for (state, area) in [("red", [50, 290, 62, 302]), ("blue", [80, 290, 92, 302])] {
        let on = blank(&mut doc);
        let off = blank(&mut doc);
        buttons.push(doc.add_object(widget(
            vec![
                ("Parent", Object::Reference(colour)),
                ("AS", name("Off")),
                (
                    "AP",
                    Object::Dictionary(dict([(
                        "N",
                        Object::Dictionary(dict([(state, on), ("Off", off)])),
                    )])),
                ),
            ],
            area,
        )));
    }
    doc.objects.insert(
        colour,
        Object::Dictionary(dict([
            ("T", text("colour")),
            ("FT", name("Btn")),
            ("Ff", Object::Integer((1 << 15) | 2)),
            ("Kids", refs(&buttons)),
        ])),
    );
    page_one.push(buttons[0]);
    page_two.push(buttons[1]);
    top.push(colour);

    let options = Object::Array(vec![
        Object::Array(vec![text("de"), text("Germany")]),
        Object::Array(vec![text("fr"), text("France")]),
        text("Peru"),
    ]);
    let country = doc.add_object(widget(
        vec![
            ("T", text("country")),
            ("FT", name("Ch")),
            ("Ff", Object::Integer(1 << 17)),
            ("Opt", options.clone()),
        ],
        [50, 250, 250, 270],
    ));
    let free = doc.add_object(widget(
        vec![
            ("T", text("free")),
            ("FT", name("Ch")),
            ("Ff", Object::Integer((1 << 17) | (1 << 18))),
            ("Opt", options.clone()),
        ],
        [50, 220, 250, 240],
    ));
    let visited = doc.add_object(widget(
        vec![
            ("T", text("visited")),
            ("FT", name("Ch")),
            ("Ff", Object::Integer(1 << 21)),
            ("Opt", options),
            ("MK", Object::Dictionary(dict([("R", Object::Integer(90))]))),
        ],
        [50, 100, 250, 200],
    ));
    let sign = doc.add_object(widget(
        vec![("T", text("sign")), ("FT", name("Sig"))],
        [50, 50, 250, 90],
    ));
    let send = doc.add_object(widget(
        vec![
            ("T", text("send")),
            ("FT", name("Btn")),
            ("Ff", Object::Integer(1 << 16)),
            ("MK", Object::Dictionary(dict([("CA", text("Send"))]))),
        ],
        [260, 50, 320, 90],
    ));
    page_two.extend([country, free, visited, sign, send]);
    top.extend([country, free, visited, sign, send]);

    let form = doc.add_object(dict([
        ("Fields", refs(&top)),
        ("NeedAppearances", Object::Boolean(true)),
        ("DA", text("/Helv 0 Tf 0 g")),
        (
            "DR",
            Object::Dictionary(dict([(
                "Font",
                Object::Dictionary(dict([
                    ("Helv", Object::Reference(helvetica)),
                    ("Odd", Object::Reference(odd)),
                ])),
            )])),
        ),
    ]));
    let pages = doc.page_ids();
    for (page, widgets) in [(pages[0], page_one), (pages[1], page_two)] {
        for &widget in &widgets {
            doc.get_dictionary_mut(widget)
                .unwrap()
                .set("P", Object::Reference(page));
        }
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("Annots", refs(&widgets));
    }
    doc.get_dictionary_mut(root(&doc))
        .unwrap()
        .set("AcroForm", Object::Reference(form));
    doc
}

fn field<'f>(fields: &'f [FormField], name: &str) -> &'f FormField {
    fields
        .iter()
        .find(|field| field.name == name)
        .unwrap_or_else(|| panic!("no field {name}"))
}

/// The decoded content of a widget's normal appearance, as text, and its
/// dictionary.
fn appearance(doc: &Document<'_>, widget: ObjectId) -> (String, Dictionary<'static>) {
    let ap = doc
        .dereference(doc.get_dictionary(widget).unwrap().get(b"AP").unwrap())
        .as_dict()
        .unwrap();
    let stream = doc.dereference(ap.get(b"N").unwrap()).as_stream().unwrap();
    let Decoded::Data(data) = stream.decode(&DecodeOptions::default()).unwrap() else {
        panic!("an appearance is not an image");
    };
    (
        String::from_utf8(data).unwrap(),
        stream.dict.clone().into_owned(),
    )
}

fn hex(text: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::from("<");
    for byte in text.bytes() {
        write!(out, "{byte:02X}").unwrap();
    }
    out.push('>');
    out
}

fn state(doc: &Document<'_>, widget: ObjectId) -> String {
    let dict = doc.get_dictionary(widget).unwrap();
    String::from_utf8(dict.get(b"AS").unwrap().as_name().unwrap().to_vec()).unwrap()
}

fn reload(doc: &Document<'_>) -> Document<'static> {
    Document::load(&doc.save_modern()).unwrap().into_owned()
}

/// What the saved file breaks in the object model of PDF.
fn model_errors(doc: &Document<'_>) -> Vec<String> {
    let saved = reload(doc);
    pdfc_check::check(&saved, &pdfc_check::Options::default())
        .findings
        .iter()
        .filter(|finding| finding.kind.severity() == pdfc_check::Severity::Error)
        .map(ToString::to_string)
        .collect()
}

fn export(doc: &Document<'_>, file: &str) {
    if let Ok(dir) = std::env::var("PDFC_FORMS_OUT") {
        std::fs::write(std::path::Path::new(&dir).join(file), doc.save_modern()).unwrap();
    }
}

#[test]
fn fields_are_listed_with_kind_value_and_place() {
    let doc = form_document("1.7");
    let fields = list_fields(&doc).unwrap();
    let names: Vec<&str> = fields.iter().map(|field| field.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "person.first",
            "person.last",
            "notes",
            "code",
            "secret",
            "agree",
            "bare",
            "colour",
            "country",
            "free",
            "visited",
            "sign",
            "send"
        ]
    );
    let first = field(&fields, "person.first");
    assert_eq!(first.value, FieldValue::Text("Ada".into()));
    assert_eq!(first.widgets.len(), 1);
    assert_eq!(first.widgets[0].page, Some(0));
    assert_eq!(first.widgets[0].rect, [50.0, 500.0, 250.0, 520.0]);
    assert_eq!(field(&fields, "person.last").max_len, Some(10));
    assert_eq!(
        field(&fields, "notes").kind,
        FieldKind::Text {
            multiline: true,
            password: false,
            comb: false
        }
    );
    assert!(matches!(
        field(&fields, "code").kind,
        FieldKind::Text { comb: true, .. }
    ));
    assert!(matches!(
        field(&fields, "secret").kind,
        FieldKind::Text { password: true, .. }
    ));
    let agree = field(&fields, "agree");
    assert_eq!(agree.kind, FieldKind::CheckBox);
    assert_eq!(agree.value, FieldValue::State("Off".into()));
    assert_eq!(agree.options[0].export, "Yes");
    let colour = field(&fields, "colour");
    assert_eq!(colour.kind, FieldKind::Radio);
    assert!(colour.required && !colour.read_only);
    let states: Vec<&str> = colour.options.iter().map(|o| o.export.as_str()).collect();
    assert_eq!(states, ["red", "blue"]);
    let on_pages: Vec<Option<usize>> = colour.widgets.iter().map(|w| w.page).collect();
    assert_eq!(on_pages, [Some(0), Some(1)]);
    let country = field(&fields, "country");
    assert_eq!(
        country.kind,
        FieldKind::Choice {
            combo: true,
            editable: false,
            multiple: false
        }
    );
    let shown: Vec<(&str, &str)> = country
        .options
        .iter()
        .map(|o| (o.export.as_str(), o.display.as_str()))
        .collect();
    assert_eq!(
        shown,
        [("de", "Germany"), ("fr", "France"), ("Peru", "Peru")]
    );
    assert_eq!(field(&fields, "sign").kind, FieldKind::Signature);
    assert_eq!(field(&fields, "send").kind, FieldKind::PushButton);
    // No form, no fields.
    let plain = flat_document("1.7", &[PageSpec::new("p", [0, 0, 10, 10], None)]);
    assert_eq!(list_fields(&plain).unwrap().len(), 0);
}

#[test]
fn every_field_is_drawn_and_the_flag_goes() {
    let mut doc = form_document("2.0");
    set_field(&mut doc, "secret", &FieldValue::Text("hunter2".into())).unwrap();
    let report = generate_appearances(&mut doc).unwrap();
    assert_eq!(report.fields, 13);
    // 5 text, 2 check boxes, 2 radio buttons, 3 choice fields, and the
    // signature field and the push button, which had no appearance.
    assert_eq!(report.widgets_drawn, 14);
    assert_eq!(report.widgets_skipped, 0);
    assert_eq!(report.characters_replaced, 0);
    assert!(report.need_appearances_removed);
    export(&doc, "drawn.pdf");
    // The test document only claims to be PDF 2.0: its two fonts are bare,
    // as PDF 1.7 allows. Once it is upgraded, the drawn appearances and
    // everything else pass the model; what is left is the one font the
    // upgrade cannot complete, because it has no encoding the upgrade knows.
    let mut upgraded = doc.clone();
    let upgrade = pdfc_ops::pdf20::upgrade(&mut upgraded).unwrap();
    assert_eq!(
        (upgrade.fonts_completed, upgrade.fonts_left_incomplete),
        (1, 1)
    );
    let errors = model_errors(&upgraded);
    assert_eq!(errors.len(), 4, "{errors:#?}");
    assert!(
        errors.iter().all(|error| error.contains("/DR/Font/Odd/")),
        "{errors:#?}"
    );

    let saved = reload(&doc);
    let form = saved
        .dereference(saved.catalog().unwrap().get(b"AcroForm").unwrap())
        .as_dict()
        .unwrap();
    assert!(!form.has(b"NeedAppearances"));
    let fields = list_fields(&saved).unwrap();

    // The stored value, in the field's font, at a size that fits.
    let (content, stream) = appearance(&saved, field(&fields, "person.first").id);
    assert!(content.contains(&hex("Ada")), "{content}");
    assert!(content.starts_with("/Tx BMC"), "{content}");
    assert!(content.contains("/Helv "), "{content}");
    let bbox: Vec<f64> = stream
        .get(b"BBox")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_f64().unwrap())
        .collect();
    assert_eq!(bbox, [0.0, 0.0, 200.0, 20.0]);
    let fonts = stream
        .get(b"Resources")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Font")
        .unwrap()
        .as_dict()
        .unwrap();
    let font = saved
        .get_dictionary(fonts.get(b"Helv").unwrap().as_reference().unwrap())
        .unwrap();
    assert_eq!(
        font.get(b"BaseFont").unwrap().as_name().unwrap(),
        b"Helvetica"
    );

    // A password shows asterisks, never the value.
    let (content, _) = appearance(&saved, field(&fields, "secret").id);
    assert!(content.contains(&hex("*******")) && !content.contains(&hex("hunter2")));

    // Background, border and an empty value.
    let (content, _) = appearance(&saved, field(&fields, "person.last").id);
    assert!(
        content.starts_with("0.9 0.9 1 rg\n0 0 200 20 re f\n0 G\n1 w "),
        "{content}"
    );

    // The check box without appearances got two, and shows Off.
    let bare = field(&fields, "bare").id;
    let normal = saved
        .dereference(saved.get_dictionary(bare).unwrap().get(b"AP").unwrap())
        .as_dict()
        .unwrap()
        .get(b"N")
        .unwrap()
        .as_dict()
        .unwrap()
        .clone();
    assert!(normal.has(b"Yes") && normal.has(b"Off"));
    assert_eq!(state(&saved, bare), "Off");

    // The list box is turned by a quarter and lists every entry.
    let (content, stream) = appearance(&saved, field(&fields, "visited").id);
    for entry in ["Germany", "France", "Peru"] {
        assert!(content.contains(&hex(entry)), "{entry}: {content}");
    }
    let matrix: Vec<i64> = stream
        .get(b"Matrix")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_i64().unwrap())
        .collect();
    assert_eq!(matrix, [0, 1, -1, 0, 200, 0]);

    // PDF 2.0 wants an appearance on every widget with an area. The push
    // button gets its caption, centred; the unsigned signature field an
    // empty one.
    let (content, stream) = appearance(&saved, field(&fields, "send").id);
    assert!(content.contains(&hex("Send")), "{content}");
    assert!(
        stream
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap()
            .has(b"Font")
    );
    let (content, stream) = appearance(&saved, field(&fields, "sign").id);
    assert_eq!(content, "");
    assert!(stream.has_type(b"XObject"));
    // A second pass has no flag left to remove, draws the fields with a
    // value again and leaves the button and the signature field as they are.
    let mut again = saved;
    let before_send = appearance(&again, field(&fields, "send").id);
    let report = generate_appearances(&mut again).unwrap();
    assert!(!report.need_appearances_removed);
    assert_eq!((report.widgets_drawn, report.widgets_skipped), (12, 2));
    assert_eq!(appearance(&again, field(&fields, "send").id), before_send);
}

#[test]
fn text_fields_take_values_and_lay_them_out() {
    let mut doc = form_document("2.0");
    // Right-aligned: the text ends at the inner edge.
    set_field(
        &mut doc,
        "person.last",
        &FieldValue::Text("Lovelace".into()),
    )
    .unwrap();
    let fields = list_fields(&doc).unwrap();
    assert_eq!(
        field(&fields, "person.last").value,
        FieldValue::Text("Lovelace".into())
    );
    let (content, _) = appearance(&doc, field(&fields, "person.last").id);
    let line = content.lines().find(|line| line.ends_with("Tj")).unwrap();
    let x: f64 = line.split(' ').nth(4).unwrap().parse().unwrap();
    let size: f64 = content
        .lines()
        .find(|line| line.ends_with("Tf"))
        .and_then(|line| line.split(' ').nth(1))
        .unwrap()
        .parse()
        .unwrap();
    let width = pdfc_ops::std14::StandardFont::Helvetica.text_width(b"Lovelace", size);
    assert!((x + width - 198.0).abs() < 0.01, "x {x} width {width}");
    assert!(
        size > 8.0 && size < 16.0,
        "auto size {size} for a 20 pt field"
    );

    // Several lines: wrapped at the field's width, in the stated colour.
    let long = "The quick brown fox jumps over the lazy dog, twice over.\nSecond paragraph.";
    set_field(&mut doc, "notes", &FieldValue::Text(long.into())).unwrap();
    let (content, _) = appearance(&doc, field(&fields, "notes").id);
    let shown: Vec<&str> = content
        .lines()
        .filter(|line| line.ends_with("Tj"))
        .collect();
    assert!(shown.len() >= 3, "{content}");
    assert!(content.contains("0 0 1 rg"));
    assert!(content.contains(&hex("Second paragraph.")));

    // A comb field: one character per cell, centred; a font without
    // Windows encoding is replaced by Helvetica under the same name.
    set_field(&mut doc, "code", &FieldValue::Text("7Z9".into())).unwrap();
    let (content, stream) = appearance(&doc, field(&fields, "code").id);
    let cells: Vec<f64> = content
        .lines()
        .filter(|line| line.ends_with("Tj"))
        .map(|line| line.split(' ').nth(4).unwrap().parse().unwrap())
        .collect();
    assert_eq!(cells.len(), 3);
    assert!(
        cells[0] > 0.0 && cells[0] < 20.0 && cells[1] > 20.0 && cells[2] > 40.0,
        "{cells:?}"
    );
    let fonts = stream
        .get(b"Resources")
        .unwrap()
        .as_dict()
        .unwrap()
        .get(b"Font")
        .unwrap()
        .as_dict()
        .unwrap();
    let used = doc
        .get_dictionary(fonts.get(b"Odd").unwrap().as_reference().unwrap())
        .unwrap();
    assert_eq!(
        used.get(b"BaseFont").unwrap().as_name().unwrap(),
        b"Helvetica"
    );

    // Characters outside Windows-1252 are counted; those inside are kept.
    let replaced = set_field(
        &mut doc,
        "person.first",
        &FieldValue::Text("Zoë 日本".into()),
    )
    .unwrap();
    assert_eq!(replaced, 2);
    let (content, _) = appearance(&doc, field(&fields, "person.first").id);
    assert!(content.contains("<5A6FEB203F3F>"), "{content}");
    // The stored value is the real text.
    let saved = reload(&doc);
    assert_eq!(
        field(&list_fields(&saved).unwrap(), "person.first").value,
        FieldValue::Text("Zoë 日本".into())
    );
    export(&doc, "filled.pdf");

    // Clearing.
    set_field(&mut doc, "person.first", &FieldValue::None).unwrap();
    assert_eq!(
        field(&list_fields(&doc).unwrap(), "person.first").value,
        FieldValue::None
    );
    assert!(
        !doc.get_dictionary(field(&fields, "person.first").id)
            .unwrap()
            .has(b"V")
    );
}

#[test]
fn buttons_and_choices_take_values() {
    let mut doc = form_document("1.7");
    let fields = list_fields(&doc).unwrap();
    let agree = field(&fields, "agree").id;
    set_field(&mut doc, "agree", &FieldValue::State("Yes".into())).unwrap();
    assert_eq!(state(&doc, agree), "Yes");
    set_field(&mut doc, "agree", &FieldValue::State("Off".into())).unwrap();
    assert_eq!(state(&doc, agree), "Off");

    // A check box without appearances takes a state of the caller's choice.
    let bare = field(&fields, "bare").id;
    set_field(&mut doc, "bare", &FieldValue::State("On".into())).unwrap();
    assert_eq!(state(&doc, bare), "On");
    let now = list_fields(&doc).unwrap();
    assert_eq!(field(&now, "bare").value, FieldValue::State("On".into()));
    assert_eq!(field(&now, "bare").options[0].export, "On");

    // One radio button on, the other off.
    let buttons: Vec<ObjectId> = field(&fields, "colour")
        .widgets
        .iter()
        .map(|w| w.id)
        .collect();
    set_field(&mut doc, "colour", &FieldValue::State("blue".into())).unwrap();
    assert_eq!(
        (state(&doc, buttons[0]), state(&doc, buttons[1])),
        ("Off".into(), "blue".into())
    );
    set_field(&mut doc, "colour", &FieldValue::State("red".into())).unwrap();
    assert_eq!(
        (state(&doc, buttons[0]), state(&doc, buttons[1])),
        ("red".into(), "Off".into())
    );
    assert_eq!(
        doc.get_dictionary(field(&fields, "colour").id)
            .unwrap()
            .get(b"V")
            .unwrap()
            .as_name()
            .unwrap(),
        b"red"
    );

    // A drop-down list shows the display text of the stored export value.
    set_field(&mut doc, "country", &FieldValue::Choices(vec!["fr".into()])).unwrap();
    let (content, _) = appearance(&doc, field(&fields, "country").id);
    assert!(content.contains(&hex("France")) && !content.contains(&hex("Germany")));
    assert_eq!(
        field(&list_fields(&doc).unwrap(), "country").value,
        FieldValue::Choices(vec!["fr".into()])
    );
    // An editable one takes anything.
    set_field(
        &mut doc,
        "free",
        &FieldValue::Choices(vec!["Atlantis".into()]),
    )
    .unwrap();
    let (content, _) = appearance(&doc, field(&fields, "free").id);
    assert!(content.contains(&hex("Atlantis")));

    // A list box highlights each chosen entry and records the positions.
    let chosen = vec!["Peru".to_owned(), "de".to_owned()];
    set_field(&mut doc, "visited", &FieldValue::Choices(chosen)).unwrap();
    let (content, _) = appearance(&doc, field(&fields, "visited").id);
    assert_eq!(
        content.matches("0.6 0.7569 0.8549 rg").count(),
        2,
        "{content}"
    );
    let visited = doc.get_dictionary(field(&fields, "visited").id).unwrap();
    let positions: Vec<i64> = visited
        .get(b"I")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n.as_i64().unwrap())
        .collect();
    assert_eq!(positions, [0, 2]);
    export(&doc, "chosen.pdf");
    let saved = reload(&doc);
    assert_eq!(
        field(&list_fields(&saved).unwrap(), "visited").value,
        FieldValue::Choices(vec!["Peru".into(), "de".into()])
    );
}

#[test]
fn bad_values_are_refused_and_change_nothing() {
    let mut doc = form_document("1.7");
    let before = doc.save();
    let cases: Vec<(&str, FieldValue)> = vec![
        ("nobody", FieldValue::Text("x".into())),
        ("person", FieldValue::Text("x".into())),
        ("person.last", FieldValue::Text("eleven chars".into())),
        ("person.first", FieldValue::State("Yes".into())),
        ("agree", FieldValue::Text("yes".into())),
        ("agree", FieldValue::State("Maybe".into())),
        ("colour", FieldValue::State("green".into())),
        ("country", FieldValue::Choices(vec!["Atlantis".into()])),
        (
            "country",
            FieldValue::Choices(vec!["de".into(), "fr".into()]),
        ),
        (
            "visited",
            FieldValue::Choices(vec!["de".into(), "nowhere".into()]),
        ),
        ("visited", FieldValue::Text("de".into())),
    ];
    for (name, value) in cases {
        let error = set_field(&mut doc, name, &value).unwrap_err();
        assert!(matches!(error, OpsError::Invalid(_)), "{name}: {error}");
    }
    for name in ["sign", "send"] {
        let error = set_field(&mut doc, name, &FieldValue::None).unwrap_err();
        assert!(matches!(error, OpsError::Unsupported(_)), "{name}: {error}");
    }
    assert_eq!(
        doc.save(),
        before,
        "a refused value leaves the document as it was"
    );
}

#[test]
fn odd_forms_are_read_and_drawn_without_trouble() {
    // A field tree that loops, a widget without a rectangle, a default
    // appearance full of noise and a value of the wrong type.
    let mut doc = flat_document("1.7", &[PageSpec::new("p", [0, 0, 200, 200], None)]);
    let looped = doc.new_object_id();
    let child = doc.add_object(dict([
        ("T", text("child")),
        ("Kids", refs(&[looped])),
        ("FT", name("Tx")),
    ]));
    doc.objects.insert(
        looped,
        Object::Dictionary(dict([("T", text("loop")), ("Kids", refs(&[child]))])),
    );
    let no_rect = doc.add_object(dict([
        ("T", text("norect")),
        ("FT", name("Tx")),
        ("V", text("x")),
    ]));
    let noisy = doc.add_object(dict([
        ("T", text("noisy")),
        ("FT", name("Tx")),
        ("Rect", rect([10, 10, 5, 5])),
        (
            "DA",
            text("q 1 0 0 1 Tm /F#20 nan Tf 1 2 rg (x) Tj /Helv 1e400 Tf //x 9 Tf 0.5 g"),
        ),
        ("V", Object::Integer(7)),
    ]));
    let tiny = doc.add_object(dict([
        ("T", text("tiny")),
        ("FT", name("Tx")),
        ("Rect", rect([10, 10, 10, 10])),
        ("V", text("x")),
    ]));
    let form = dict([("Fields", refs(&[looped, no_rect, noisy, tiny, (9999, 0)]))]);
    doc.get_dictionary_mut(root(&doc))
        .unwrap()
        .set("AcroForm", form);
    let fields = list_fields(&doc).unwrap();
    let names: Vec<&str> = fields.iter().map(|f| f.name.as_str()).collect();
    // The looping branch is cut; the rest is read.
    assert_eq!(names, ["norect", "noisy", "tiny"]);
    assert_eq!(field(&fields, "noisy").value, FieldValue::None);
    let report = generate_appearances(&mut doc).unwrap();
    assert_eq!(
        report.widgets_drawn, 1,
        "only the noisy field has a usable rectangle"
    );
    let (content, _) = appearance(&doc, noisy);
    assert!(content.contains("0.5 g\n/Helv "), "{content}");
    assert_eq!(reload(&doc).page_ids().len(), 1);

    // Damaged copies of a real form never bring the readers down.
    let bytes = form_document("1.7").save();
    let mut rng = Rng::new(0xf0_0d);
    let mut drawn = 0_usize;
    for _ in 0..400 {
        let damaged = mutate(&bytes, &mut rng);
        let Ok(doc) = Document::load(&damaged) else {
            continue;
        };
        let mut doc = doc.into_owned();
        let _ = list_fields(&doc);
        if let Ok(report) = generate_appearances(&mut doc) {
            drawn += report.widgets_drawn;
        }
        let _ = set_field(&mut doc, "person.first", &FieldValue::Text("x".into()));
        let _ = set_field(&mut doc, "colour", &FieldValue::State("red".into()));
    }
    assert!(
        drawn > 500,
        "only {drawn} widgets drawn over the damaged copies"
    );
}
