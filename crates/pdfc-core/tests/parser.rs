//! Lexer and parser: every object type (ISO 32000-1 §7.2, §7.3), read
//! through `Document::load` from hand-written files.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::float_cmp,
    clippy::approx_constant, // 3.14 is the ISO 32000-1 example value
    missing_docs
)]

mod common;

use common::{PdfBuilder, parse_object, pdf_with_object};
use pdfc_core::{Document, Error, LoadOptions, Object, StringFormat};

fn string(body: &[u8]) -> Vec<u8> {
    match parse_object(body).expect("object parses") {
        Object::String(bytes, StringFormat::Literal) => bytes,
        other => panic!("expected a literal string, got {other:?}"),
    }
}

fn hex(body: &[u8]) -> Vec<u8> {
    match parse_object(body).expect("object parses") {
        Object::String(bytes, StringFormat::Hexadecimal) => bytes,
        other => panic!("expected a hex string, got {other:?}"),
    }
}

fn name(body: &[u8]) -> Vec<u8> {
    match parse_object(body).expect("object parses") {
        Object::Name(bytes) => bytes,
        other => panic!("expected a name, got {other:?}"),
    }
}

#[test]
fn null_and_booleans() {
    assert_eq!(parse_object(b"null"), Some(Object::Null));
    assert_eq!(parse_object(b"true"), Some(Object::Boolean(true)));
    assert_eq!(parse_object(b"false"), Some(Object::Boolean(false)));
    assert_eq!(
        parse_object(b"[true false null]"),
        Some(Object::Array(vec![
            Object::Boolean(true),
            Object::Boolean(false),
            Object::Null
        ]))
    );
    // A keyword must end at a delimiter or white space.
    assert_eq!(parse_object(b"truex"), None);
}

#[test]
fn integers() {
    // ISO 32000-1 §7.3.3 examples.
    for (text, value) in [
        (&b"123"[..], 123),
        (b"43445", 43445),
        (b"+17", 17),
        (b"-98", -98),
        (b"0", 0),
        (b"-0", 0),
        (b"9223372036854775807", i64::MAX),
    ] {
        assert_eq!(parse_object(text), Some(Object::Integer(value)), "{text:?}");
    }
}

#[test]
fn reals() {
    // ISO 32000-1 §7.3.3 examples.
    for (text, value) in [
        (&b"34.5"[..], 34.5),
        (b"-3.62", -3.62),
        (b"+123.6", 123.6),
        (b"4.", 4.0),
        (b"-.002", -0.002),
        (b"0.0", 0.0),
        (b".5", 0.5),
    ] {
        assert_eq!(parse_object(text), Some(Object::Real(value)), "{text:?}");
    }
}

#[test]
fn integer_overflow_degrades_to_real() {
    match parse_object(b"99999999999999999999") {
        Some(Object::Real(value)) => assert!((value - 1e20).abs() < 1e6),
        other => panic!("expected a real, got {other:?}"),
    }
}

#[test]
fn malformed_numbers_keep_valid_prefix() {
    // Writers sometimes emit a doubled sign or a second dot.
    assert_eq!(
        parse_object(b"[1.2.3 4]"),
        Some(Object::Array(vec![Object::Real(1.2), Object::Integer(4)]))
    );
    // A lone sign reads as zero.
    assert_eq!(
        parse_object(b"[- 5]"),
        Some(Object::Array(vec![Object::Integer(0), Object::Integer(5)]))
    );
}

#[test]
fn literal_strings_and_balanced_parentheses() {
    // ISO 32000-1 §7.3.4.2 examples.
    assert_eq!(string(b"(This is a string)"), b"This is a string");
    assert_eq!(
        string(b"(Strings may contain balanced parentheses ( ) and\nspecial characters (*!&}^% and so on).)"),
        b"Strings may contain balanced parentheses ( ) and\nspecial characters (*!&}^% and so on)."
    );
    assert_eq!(string(b"()"), b"");
    assert_eq!(string(b"(a(b(c)d)e)"), b"a(b(c)d)e");
    // `%` inside a string is not a comment.
    assert_eq!(string(b"(100% sure)"), b"100% sure");
}

#[test]
fn literal_string_escapes() {
    // Table 3 of ISO 32000-1 §7.3.4.2.
    assert_eq!(
        string(br"(\n\r\t\b\f\(\)\\)"),
        b"\n\r\t\x08\x0C()\\".to_vec()
    );
    // An unknown escape yields the character itself.
    assert_eq!(string(br"(\q\/)"), b"q/");
    // A trailing backslash before the closing parenthesis escapes it.
    assert_eq!(string(br"(a\)b)"), b"a)b");
}

#[test]
fn literal_string_octal_escapes() {
    // §7.3.4.2: "\053" is '+', "\0053" is 0x05 followed by '3'.
    assert_eq!(string(br"(\053)"), b"+");
    assert_eq!(string(br"(\0053)"), b"\x053");
    assert_eq!(string(br"(\53)"), b"+");
    assert_eq!(string(br"(\5x)"), b"\x05x");
    assert_eq!(string(br"(\000\377)"), b"\x00\xFF");
    // High-order overflow is ignored: \777 = 511 -> 0xFF.
    assert_eq!(string(br"(\777)"), b"\xFF");
    // An 8 or 9 is not octal.
    assert_eq!(string(br"(\18)"), b"\x018");
}

#[test]
fn literal_string_line_continuation_and_end_of_line() {
    // §7.3.4.2: a backslash at the end of a line continues the string.
    assert_eq!(
        string(b"(These \\\ntwo strings \\\r\nare the same.)"),
        b"These two strings are the same."
    );
    assert_eq!(string(b"(a\\\rb)"), b"ab");
    // An unescaped end-of-line marker is read as a single LF.
    assert_eq!(string(b"(a\r\nb\rc\nd)"), b"a\nb\nc\nd");
}

#[test]
fn unterminated_string_is_rejected() {
    // Object 4 cannot be parsed, so it is absent; the rest still loads.
    let binding = pdf_with_object(b"(never closed");
    let doc = Document::load(&binding).unwrap();
    assert!(!doc.objects.contains_key(&(4, 0)));
    assert_eq!(doc.get_pages().len(), 1);
}

#[test]
fn hexadecimal_strings() {
    // §7.3.4.3 examples.
    assert_eq!(
        hex(b"<4E6F762073686D6F7A206B6120706F702E>"),
        b"Nov shmoz ka pop."
    );
    assert_eq!(hex(b"<901FA3>"), [0x90, 0x1F, 0xA3]);
    assert_eq!(hex(b"<901FA>"), [0x90, 0x1F, 0xA0]);
    assert_eq!(hex(b"<>"), b"");
    // White space is ignored and both cases are accepted.
    assert_eq!(hex(b"<9 0\n1f\ta3 >"), [0x90, 0x1F, 0xA3]);
    // An invalid digit makes the object unparseable.
    assert_eq!(parse_object(b"<9G>"), None);
}

#[test]
fn names_and_number_sign_escapes() {
    // §7.3.5, Table 4.
    assert_eq!(name(b"/Name1"), b"Name1");
    assert_eq!(
        name(b"/A;Name_With-Various***Characters?"),
        b"A;Name_With-Various***Characters?"
    );
    assert_eq!(name(b"/1.2"), b"1.2");
    assert_eq!(name(b"/$$"), b"$$");
    assert_eq!(name(b"/@pattern"), b"@pattern");
    assert_eq!(name(b"/.notdef"), b".notdef");
    assert_eq!(name(b"/Lime#20Green"), b"Lime Green");
    assert_eq!(name(b"/paired#28#29parentheses"), b"paired()parentheses");
    assert_eq!(name(b"/The_Key_of_F#23_Minor"), b"The_Key_of_F#_Minor");
    assert_eq!(name(b"/A#42"), b"AB");
    assert_eq!(name(b"/#e9t#C3#A9"), b"\xE9t\xC3\xA9");
    // The empty name is valid.
    assert_eq!(name(b"/"), b"");
    // A '#' not followed by two hex digits is kept literally.
    assert_eq!(name(b"/a#zz"), b"a#zz");
    assert_eq!(name(b"/a#4"), b"a#4");
    // Names end at delimiters.
    assert_eq!(
        parse_object(b"[/A/B(c)/D]"),
        Some(Object::Array(vec![
            Object::name("A"),
            Object::name("B"),
            Object::string_literal("c"),
            Object::name("D"),
        ]))
    );
}

/// The empty name does not run into the value after it.
#[test]
fn an_empty_name_is_written_apart_from_its_value() {
    let source = b"<</ 5 0 R/A[/ 7/ true/ null/ 1.5/(s)//B]>>";
    let object = parse_object(source).unwrap();
    let dict = object.as_dict().unwrap();
    assert_eq!(dict.get(b"").unwrap().as_reference().unwrap(), (5, 0));
    let written = object.to_bytes();
    assert_eq!(Object::parse(&written).unwrap(), object);
    assert_eq!(written, source);
}

#[test]
fn arrays() {
    // §7.3.6 example.
    assert_eq!(
        parse_object(b"[549 3.14 false (Ralph) /SomeName]"),
        Some(Object::Array(vec![
            Object::Integer(549),
            Object::Real(3.14),
            Object::Boolean(false),
            Object::string_literal("Ralph"),
            Object::name("SomeName"),
        ]))
    );
    assert_eq!(parse_object(b"[]"), Some(Object::Array(vec![])));
    assert_eq!(
        parse_object(b"[[1][[2]]<<>>]"),
        Some(Object::Array(vec![
            Object::Array(vec![Object::Integer(1)]),
            Object::Array(vec![Object::Array(vec![Object::Integer(2)])]),
            Object::Dictionary(pdfc_core::Dictionary::new()),
        ]))
    );
    assert_eq!(parse_object(b"[1 2"), None);
}

#[test]
fn dictionaries() {
    // §7.3.7 example.
    let object = parse_object(
        b"<< /Type /Example\n/Subtype /DictionaryExample\n/Version 0.01\n/IntegerItem 12\n\
          /StringItem (a string)\n/Subdictionary << /Item1 0.4\n/Item2 true\n\
          /LastItem (not!)\n/VeryLastItem (OK)\n>>\n>>",
    )
    .unwrap();
    let dict = object.as_dict().unwrap();
    assert_eq!(dict.len(), 6);
    assert!(dict.has_type(b"Example"));
    assert_eq!(dict.get(b"Version").unwrap(), &Object::Real(0.01));
    assert_eq!(dict.get(b"IntegerItem").unwrap().as_i64().unwrap(), 12);
    let sub = dict.get(b"Subdictionary").unwrap().as_dict().unwrap();
    assert_eq!(sub.get(b"VeryLastItem").unwrap().as_str().unwrap(), b"OK");
    assert!(sub.get(b"Item2").unwrap().as_bool().unwrap());
    // Insertion order is kept.
    let keys: Vec<&[u8]> = dict.iter().map(|(k, _)| k).collect();
    assert_eq!(keys[0], b"Type");
    assert_eq!(keys[5], b"Subdictionary");
}

#[test]
fn dictionary_quirks() {
    // A duplicate key: the last value wins.
    let object = parse_object(b"<</A 1 /B 2 /A 3>>").unwrap();
    let dict = object.as_dict().unwrap();
    assert_eq!(dict.len(), 2);
    assert_eq!(dict.get(b"A").unwrap(), &Object::Integer(3));
    // Many duplicates (the hashed slow path).
    let mut text = b"<<".to_vec();
    for i in 0..40 {
        text.extend_from_slice(format!("/K{} {i} ", i % 20).as_bytes());
    }
    text.extend_from_slice(b">>");
    let object = parse_object(&text).unwrap();
    let dict = object.as_dict().unwrap();
    assert_eq!(dict.len(), 20);
    assert_eq!(dict.get(b"K3").unwrap(), &Object::Integer(23));
    // A key without a value is dropped.
    let object = parse_object(b"<</A 1 /B>>").unwrap();
    assert_eq!(object.as_dict().unwrap().len(), 1);
    // A non-name key is an error.
    assert_eq!(parse_object(b"<<1 2>>"), None);
    assert_eq!(parse_object(b"<</A 1>"), None);
}

#[test]
fn references() {
    assert_eq!(
        parse_object(b"[1 0 R 12 3 R 4 5]"),
        Some(Object::Array(vec![
            Object::Reference((1, 0)),
            Object::Reference((12, 3)),
            Object::Integer(4),
            Object::Integer(5),
        ]))
    );
    // Lenient forms used by some writers.
    assert_eq!(
        parse_object(b"[3 0R 4 0 R5 0 R]"),
        Some(Object::Array(vec![
            Object::Reference((3, 0)),
            Object::Reference((4, 0)),
            Object::Reference((5, 0)),
        ]))
    );
    // `R` followed by a letter is another token, so these are integers.
    assert_eq!(parse_object(b"[1 0 RG]"), None);
    // Out-of-range generation: not a reference.
    assert_eq!(
        parse_object(b"[1 70000 R]"),
        None,
        "a bare R is not an object"
    );
    // A signed number never starts a reference.
    assert_eq!(
        parse_object(b"[+1 0]"),
        Some(Object::Array(vec![Object::Integer(1), Object::Integer(0)]))
    );
}

#[test]
fn comments_are_white_space() {
    assert_eq!(
        parse_object(b"[1 % a comment ] (not a string\n2 %another\r3]"),
        Some(Object::Array(vec![
            Object::Integer(1),
            Object::Integer(2),
            Object::Integer(3),
        ]))
    );
    assert_eq!(
        parse_object(b"<</A%c\n/B>>"),
        Some(Object::Dictionary(pdfc_core::Dictionary::from_iter([(
            "A",
            Object::name("B")
        )])))
    );
    // Comments between `N G obj` and the object, and around keywords.
    let mut b = PdfBuilder::new("1.4");
    b.raw(b"% leading comment\n");
    let offset = b.len();
    b.raw(b"1 0 obj % comment\n<</Type /Catalog /Pages 2 0 R>> % c\nendobj\n");
    b.offsets.insert(1, (offset, 0));
    b.object(2, 0, b"<</Type /Pages /Kids [] /Count 0>>");
    let xref = b.xref_table("/Size 3 /Root 1 0 R % trailer comment\n");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert!(doc.catalog().unwrap().has_type(b"Catalog"));
}

#[test]
fn white_space_characters() {
    // NUL, TAB, LF, FF, CR and SPACE all separate tokens (Table 1).
    assert_eq!(
        parse_object(b"[1\x002\t3\n4\x0C5\r6 7]"),
        Some(Object::Array((1..=7).map(Object::Integer).collect()))
    );
}

#[test]
fn streams_with_various_end_of_line_markers() {
    for (eol, expected) in [
        (&b"\r\n"[..], &b"hello"[..]),
        (b"\n", b"hello"),
        (b"\r", b"hello"),
    ] {
        let mut b = PdfBuilder::new("1.4");
        let mut body = b"<</Length 5>>stream".to_vec();
        body.extend_from_slice(eol);
        body.extend_from_slice(b"hello\nendstream");
        b.object(1, 0, &body);
        let xref = b.xref_table("/Size 2");
        let doc_bytes = b.finish(xref);
        let doc = Document::load(&doc_bytes).unwrap();
        let stream = doc.get_object((1, 0)).unwrap().as_stream().unwrap();
        assert_eq!(&*stream.content, expected, "eol {eol:?}");
    }
}

#[test]
fn stream_content_may_contain_the_endstream_keyword() {
    let data = b"binary endstream inside";
    let mut b = PdfBuilder::new("1.4");
    b.stream(1, "", data);
    let xref = b.xref_table("/Size 2");
    let binding = b.finish(xref);
    let doc = Document::load(&binding).unwrap();
    assert_eq!(
        &*doc.get_object((1, 0)).unwrap().as_stream().unwrap().content,
        data
    );
}

#[test]
fn nesting_limit() {
    let deep = |depth: usize| {
        let mut text = vec![b'['; depth];
        text.extend(vec![b']'; depth]);
        text
    };
    // Within the default limit.
    assert!(parse_object(&deep(200)).is_some());
    // Beyond the default limit of DEFAULT_MAX_NESTING the object is
    // rejected (Error::Limit internally) and left out.
    assert_eq!(pdfc_core::DEFAULT_MAX_NESTING, 256);
    assert!(parse_object(&deep(300)).is_none());
    // Dictionaries count too.
    let mut dicts = b"<</A ".repeat(300);
    dicts.extend(b">>".repeat(300));
    assert!(parse_object(&dicts).is_none());

    // A custom limit.
    let bytes = pdf_with_object(&deep(20));
    let strict = LoadOptions {
        max_nesting: 10,
        ..LoadOptions::default()
    };
    let doc = Document::load_with(&bytes, &strict).unwrap();
    assert!(!doc.objects.contains_key(&(4, 0)));
    let relaxed = LoadOptions {
        max_nesting: 21,
        ..LoadOptions::default()
    };
    let doc = Document::load_with(&bytes, &relaxed).unwrap();
    assert!(doc.objects.contains_key(&(4, 0)));
    // Very deep input never overflows the stack.
    assert!(parse_object(&deep(100_000)).is_none());
    let excessive = LoadOptions {
        max_nesting: usize::MAX,
        ..LoadOptions::default()
    };
    let bytes = pdf_with_object(&deep(100_000));
    let doc = Document::load_with(&bytes, &excessive).unwrap();
    assert!(!doc.objects.contains_key(&(4, 0)));
}

#[test]
fn object_accessors_and_type_errors() {
    let object = parse_object(b"<</I 1 /R 2.5 /N /x /S (s) /A [1] /B true /Ref 3 0 R>>").unwrap();
    let dict = object.as_dict().unwrap();
    assert_eq!(dict.get(b"I").unwrap().as_f64().unwrap(), 1.0);
    assert_eq!(dict.get(b"R").unwrap().as_f64().unwrap(), 2.5);
    assert_eq!(dict.get(b"N").unwrap().as_name().unwrap(), b"x");
    assert_eq!(dict.get(b"S").unwrap().as_str().unwrap(), b"s");
    assert_eq!(dict.get(b"A").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(dict.get(b"Ref").unwrap().as_reference().unwrap(), (3, 0));
    match dict.get(b"S").unwrap().as_i64() {
        Err(Error::ObjectType { expected, found }) => {
            assert_eq!((expected, found), ("integer", "string"));
        }
        other => panic!("unexpected {other:?}"),
    }
    match dict.get(b"Missing") {
        Err(Error::DictKey(key)) => assert_eq!(key, "Missing"),
        other => panic!("unexpected {other:?}"),
    }
    for (object, type_name) in [
        (Object::Null, "null"),
        (Object::Boolean(true), "boolean"),
        (Object::Integer(1), "integer"),
        (Object::Real(1.0), "real"),
        (Object::string_literal("x"), "string"),
        (Object::name("x"), "name"),
        (Object::Array(vec![]), "array"),
        (
            Object::Dictionary(pdfc_core::Dictionary::new()),
            "dictionary",
        ),
        (Object::Stream(pdfc_core::Stream::default()), "stream"),
        (Object::Reference((1, 0)), "reference"),
    ] {
        assert_eq!(object.type_name(), type_name);
    }
    assert!(Object::Null.is_null());
    assert!(Object::Integer(1).as_dict().is_err());
    assert!(Object::Integer(1).as_stream().is_err());
}

#[test]
fn error_display_and_source() {
    let errors = [
        Error::Header,
        Error::Parse {
            offset: 7,
            reason: "x",
        },
        Error::Xref("x"),
        Error::ObjectNotFound((1, 0)),
        Error::ObjectType {
            expected: "a",
            found: "b",
        },
        Error::DictKey("K".into()),
        Error::Filter {
            filter: "F",
            reason: "r",
        },
        Error::Limit("l"),
        Error::Decryption("d"),
        Error::Unsupported("u"),
        Error::PageTree("p"),
        Error::Io(std::io::Error::other("io")),
    ];
    for error in &errors {
        assert_ne!(error.to_string(), "");
    }
    assert!(std::error::Error::source(&errors[11]).is_some());
    assert!(std::error::Error::source(&errors[0]).is_none());
    assert_eq!(errors[3].to_string(), "object 1 0 R not found");
}
