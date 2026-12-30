//! Program and resource limits.
#![allow(clippy::unwrap_used)]
mod common;
use common::{array, fixture};
use pdfc_content::{Context, Event, Page, WalkBudget, WalkOptions, check_stream, walk_stream};
use pdfc_core::{
    Dictionary, Error, Object, Stream,
    content::{ContentLimits, parse_program},
};
use pdfc_raster::Transform;

#[test]
fn scoped_matrix_and_stream_array() {
    let (mut doc, page, resources) = fixture(b"");
    let form = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 1, 1])),
            ("Matrix", array(&[1, 0, 0, 1, 2, 3])),
        ]),
        b"1 1 m".to_vec(),
    ));
    doc.get_dictionary_mut(resources).unwrap().set(
        "XObject",
        Dictionary::from_iter([("X", Object::from(form))]),
    );
    let a = doc.add_object(Stream::new(
        Dictionary::new(),
        b"q 2 0 0 3 10 20 cm /X Do Q".to_vec(),
    ));
    let b = doc.add_object(Stream::new(Dictionary::new(), b"q Q 0 0 m".to_vec()));
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Contents", vec![a.into(), b.into()]);
    // `Q` ends one stream and `q` starts the next: two operators.
    let mut positions = Vec::new();
    Page::new(&doc, 1)
        .unwrap()
        .walk(|ctx, e| {
            if matches!(e, Event::Op(_)) {
                positions.push((ctx.matrix.e as i32, ctx.matrix.f as i32));
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(positions, [(14, 29), (0, 0)]);
}
#[test]
fn nested_operands_consume_shared_budget() {
    let mut left = 4;
    let limits = ContentLimits::default();
    parse_program(b"[1 2] 0 d", &limits, &mut left).unwrap();
    assert_eq!(left, 0);
    assert!(matches!(
        parse_program(b"[] TJ", &limits, &mut left),
        Err(Error::Limit(_))
    ));
}
#[test]
fn malformed_and_deep_programs_fail() {
    for bad in [
        "Q",
        "42",
        "/X Do",
        "1 cm",
        "unknown",
        "1 q",
        &"q ".repeat(129),
    ] {
        let (doc, _, _) = fixture(bad.as_bytes());
        assert!(
            Page::new(&doc, 1).unwrap().walk(|_, _| Ok(())).is_err(),
            "{bad}"
        );
    }
}
#[test]
fn form_cycle_hits_depth_limit() {
    let (mut doc, _, res) = fixture(b"/X Do");
    let form = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 1, 1])),
        ]),
        b"/X Do".to_vec(),
    ));
    doc.get_dictionary_mut(res).unwrap().set(
        "XObject",
        Dictionary::from_iter([("X", Object::from(form))]),
    );
    assert!(matches!(
        Page::new(&doc, 1).unwrap().walk(|_, _| Ok(())),
        Err(Error::Limit(_))
    ));
}

#[test]
fn check_stream_admits_indirect_jbig2_globals_only_for_terminal_filter() {
    let globals_ref = Object::Reference((10, 0));
    let globals_dict = Object::Dictionary(Dictionary::from_iter([(
        "JBIG2Globals",
        globals_ref.clone(),
    )]));

    // Valid: single JBIG2Decode filter with indirect JBIG2Globals.
    let single = Stream::new(
        Dictionary::from_iter([
            ("Filter", Object::name("JBIG2Decode")),
            ("DecodeParms", globals_dict.clone()),
        ]),
        vec![],
    );
    check_stream(&single).unwrap();

    // Valid: filter array with terminal JBIG2Decode at matching DecodeParms index.
    let chained = Stream::new(
        Dictionary::from_iter([
            (
                "Filter",
                Object::Array(vec![
                    Object::name("FlateDecode"),
                    Object::name("JBIG2Decode"),
                ]),
            ),
            (
                "DecodeParms",
                Object::Array(vec![Object::Null, globals_dict.clone()]),
            ),
        ]),
        vec![],
    );
    check_stream(&chained).unwrap();

    // Invalid: non-JBIG2 filter, mismatched slot, non-terminal JBIG2, or wrong value types.
    for (filters, parms) in [
        (Object::name("FlateDecode"), globals_dict.clone()),
        (
            Object::Array(vec![
                Object::name("FlateDecode"),
                Object::name("JBIG2Decode"),
            ]),
            Object::Array(vec![globals_dict.clone(), Object::Null]),
        ),
        (
            Object::Array(vec![
                Object::name("JBIG2Decode"),
                Object::name("FlateDecode"),
            ]),
            Object::Array(vec![globals_dict.clone(), Object::Null]),
        ),
        (
            Object::Array(vec![
                Object::name("FlateDecode"),
                Object::name("JBIG2Decode"),
            ]),
            globals_dict,
        ),
        (
            Object::name("JBIG2Decode"),
            Dictionary::from_iter([("JBIG2Globals", Object::from(42))]).into(),
        ),
        (
            Object::name("JBIG2Decode"),
            Dictionary::from_iter([("JBIG2Globals", Object::string_literal("raw"))]).into(),
        ),
        (
            Object::name("JBIG2Decode"),
            Dictionary::from_iter([("Other", globals_ref)]).into(),
        ),
    ] {
        let bad = Stream::new(
            Dictionary::from_iter([("Filter", filters), ("DecodeParms", parms)]),
            vec![],
        );
        assert!(matches!(check_stream(&bad), Err(Error::Unsupported(_))));
    }
}

#[test]
fn page_user_unit_and_invalid_units() {
    let (mut doc, page, _) = fixture(b"");
    assert_eq!(
        Page::new(&doc, 1).unwrap().user_unit().to_bits(),
        1.0f32.to_bits()
    );
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("UserUnit", Object::Real(2.5));
    let p = Page::new(&doc, 1).unwrap();
    assert_eq!(p.user_unit().to_bits(), 2.5f32.to_bits());
    assert_eq!(
        p.bounds.map(f32::to_bits),
        [0.0f32, 0.0, 100.0, 100.0].map(f32::to_bits)
    );

    doc.get_dictionary_mut(page)
        .unwrap()
        .set("UserUnit", Object::Real(75_000.0));
    assert_eq!(
        Page::new(&doc, 1).unwrap().user_unit().to_bits(),
        75_000.0f32.to_bits()
    );

    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, 75_001.0] {
        doc.get_dictionary_mut(page)
            .unwrap()
            .set("UserUnit", Object::Real(bad));
        assert!(Page::new(&doc, 1).is_err(), "{bad}");
    }
}

#[test]
fn walk_with_optional_content_and_type3_metrics() {
    let (mut doc, _, res) = fixture(b"/Visible Do /Hidden Do");
    let vis_oc = doc.add_object(Dictionary::from_iter([("Type", Object::name("OCG"))]));
    let hid_oc = doc.add_object(Dictionary::from_iter([("Type", Object::name("OCG"))]));
    let vis_form = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 10, 10])),
            ("OC", vis_oc.into()),
        ]),
        b"1 2 m".to_vec(),
    ));
    let hid_form = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 10, 10])),
            ("OC", hid_oc.into()),
        ]),
        b"3 4 m".to_vec(),
    ));
    doc.get_dictionary_mut(res).unwrap().set(
        "XObject",
        Dictionary::from_iter([
            ("Visible", Object::from(vis_form)),
            ("Hidden", Object::from(hid_form)),
        ]),
    );
    let page = Page::new(&doc, 1).unwrap();
    assert!(matches!(
        page.walk(|_, _| Ok(())),
        Err(Error::Unsupported("optional content"))
    ));
    let budget = WalkBudget::default();
    let mut visited = 0usize;
    let mut is_vis = |obj: &Object<'_>| Ok(obj.as_reference().ok() == Some(vis_oc));
    page.walk_with(
        &budget,
        WalkOptions {
            allow_type3_metrics: false,
            allow_optional_content: true,
        },
        &mut is_vis,
        &mut |_, ev| {
            if matches!(ev, Event::Op(_)) {
                visited += 1;
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(visited, 1);

    // Type 3 d0/d1 are admitted only when allow_type3_metrics is enabled.
    let glyph_stream = Stream::new(
        Dictionary::new(),
        b"500 0 0 0 500 700 d1 0 0 10 10 re f".to_vec(),
    );
    let ctx = Context::new(&doc, None, Transform::IDENTITY);
    let mut allow = |_: &Object<'_>| Ok(true);
    assert!(
        walk_stream(
            ctx,
            &glyph_stream,
            1,
            &budget,
            WalkOptions::default(),
            &mut allow,
            &mut |_, _| Ok(()),
        )
        .is_err()
    );
    let mut ops = 0usize;
    walk_stream(
        ctx,
        &glyph_stream,
        1,
        &budget,
        WalkOptions {
            allow_type3_metrics: true,
            allow_optional_content: false,
        },
        &mut allow,
        &mut |_, ev| {
            if matches!(ev, Event::Op(_)) {
                ops += 1;
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(ops, 3);
}

#[test]
fn failed_decode_consumes_expanded_budget() {
    let (doc, _, _) = fixture(b"");
    // 0x07: not a zlib header (method 7), and as raw DEFLATE BFINAL=1 BTYPE=11 (invalid),
    // so both pdfc-core Flate attempts fail. 8 KiB * 2 * 1032 > 16 MiB, so the charge
    // equals the whole remaining budget.
    let mut corrupt = vec![0x07u8];
    corrupt.resize(8 << 10, 0);
    let bad = Stream::new(
        Dictionary::from_iter([("Filter", Object::name("FlateDecode"))]),
        corrupt,
    );
    let good = Stream::new(Dictionary::new(), b"0 0 m".to_vec());
    let ctx = Context::new(&doc, None, Transform::IDENTITY);
    // Control: a fresh budget walks the good stream.
    assert!(
        walk_stream(
            ctx,
            &good,
            0,
            &WalkBudget::default(),
            WalkOptions::default(),
            &mut |_: &Object<'_>| Ok(true),
            &mut |_: Context<'_>, _: Event<'_, '_>| Ok(()),
        )
        .is_ok()
    );
    let budget = WalkBudget::default();
    let first = walk_stream(
        ctx,
        &bad,
        0,
        &budget,
        WalkOptions::default(),
        &mut |_: &Object<'_>| Ok(true),
        &mut |_: Context<'_>, _: Event<'_, '_>| Ok(()),
    );
    assert!(first.is_err() && !matches!(first, Err(Error::Limit(_))));
    assert!(matches!(
        walk_stream(
            ctx,
            &good,
            0,
            &budget,
            WalkOptions::default(),
            &mut |_: &Object<'_>| Ok(true),
            &mut |_: Context<'_>, _: Event<'_, '_>| Ok(()),
        ),
        Err(Error::Limit(_))
    ));
}

/// Event trace of a page walk: operator names, matrices and the outcome.
fn trace(program: &[u8]) -> (Vec<String>, String) {
    let (mut doc, _, resources) = fixture(program);
    let form = doc.add_object(Stream::new(
        Dictionary::from_iter([
            ("Subtype", Object::name("Form")),
            ("BBox", array(&[0, 0, 1, 1])),
            ("Matrix", array(&[2, 0, 0, 2, 1, 1])),
        ]),
        b"0 0 1 1 re f".to_vec(),
    ));
    doc.get_dictionary_mut(resources).unwrap().set(
        "XObject",
        Dictionary::from_iter([("X", Object::from(form))]),
    );
    let mut events = Vec::new();
    let result = Page::new(&doc, 1).unwrap().walk(|ctx, e| {
        let m = ctx.matrix;
        let label = match e {
            Event::Save => "q".to_owned(),
            Event::Restore => "Q".to_owned(),
            Event::Begin(_) => "begin".to_owned(),
            Event::End => "end".to_owned(),
            Event::Image(_) => "image".to_owned(),
            Event::Op(op) => format!(
                "{} {:?}",
                String::from_utf8_lossy(&op.operator),
                op.operands
            ),
        };
        events.push(format!(
            "{label} [{} {} {} {} {} {}]",
            m.a, m.b, m.c, m.d, m.e, m.f
        ));
        Ok(())
    });
    (events, format!("{result:?}"))
}

#[test]
fn flat_programs_walk_like_core_programs() {
    // A trailing comment sends the same program through the core parser.
    for program in [
        "q 1 0 0 1 5 6 cm 1 0 0 rg 0 0 15 22 re f Q 0 0 m 4 4 l S",
        "q 2 0 0 2 0 0 cm /X Do Q /X Do BT /F1 9 Tf (abc) Tj 0 -15 Td (d) Tj ET",
        "q q 1 0 0 1 3 3 cm",
        "Q",
        "q Q Q",
        "1 2 3 re f 0 0 1 1 re",
        "xyz",
        "0 0 m 1 2 3 xyz",
        "0 d0",
        "1 2 d0",
        "/a 1 2 3 4 5 cm",
        "1 2 3 4 5 /a cm",
        "1 sc 1 2 3 4 5 scn /P scn",
        "999999999 0 0 999999999 0 0 cm 999999999 0 0 999999999 0 0 cm \
         999999999 0 0 999999999 0 0 cm 999999999 0 0 999999999 0 0 cm 0 0 m",
        "999999999 0 0 999999999 0 0 cm 999999999 0 0 999999999 0 0 cm \
         999999999 0 0 999999999 0 0 cm 999999999 0 0 999999999 0 0 cm q Q",
        "q 1 0 0 1 1 1 cm /Missing Do Q",
        &"q ".repeat(129),
    ] {
        let flat = trace(program.as_bytes());
        let core = trace(format!("{program}\n%core").as_bytes());
        assert_eq!(flat, core, "{program}");
    }
}
