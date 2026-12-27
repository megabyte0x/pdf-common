//! Exercise relationships, layout, XML, limits, DOCX/XLSX/PPTX features, and archive rejection.
#![allow(clippy::unwrap_used)]
use pdfc_core::content::parse_content;
use pdfc_office::{Error, Fonts, Limits, convert, convert_with};
use pdfc_ops::doc;
use pdfc_pptx::{
    Background, Cell, Chart, ChartKind, Color, Fill, Grouping, Image, ImageData, LegendPosition,
    LineStyle, Placeholder, PlaceholderKind, Presentation, Rect, Series, Shape, ShapeType, Sizing,
    Slide, SlideMaster, SlideNumber, Styled, Table, TextBody,
};
use pdfc_render::render_page;
use pdfc_text::{ExtractOptions, extract_text_with};
use pdfc_zip::{FileOptions, ZipWriter};
use std::fmt::Write as _;

fn package(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = ZipWriter::new();
    for (name, data) in parts {
        zip.add_file(name, data.as_bytes(), &FileOptions::default())
            .unwrap();
    }
    zip.finish().unwrap()
}

fn package_bin(parts: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zip = ZipWriter::new();
    for (name, data) in parts {
        zip.add_file(name, data, &FileOptions::default()).unwrap();
    }
    zip.finish().unwrap()
}

fn text_from_pdf(output: &[u8]) -> Vec<Vec<String>> {
    let pdf = doc::open_bounded(output).unwrap();
    pdf.page_ids()
        .into_iter()
        .map(|page| {
            let mut lines = vec![];
            for id in doc::content_ids(&pdf, page) {
                let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
                for op in parse_content(&doc::decode_strict(stream, 4 << 20).unwrap()).unwrap() {
                    if op.operator == b"Tj" {
                        lines.push(
                            String::from_utf8_lossy(op.operands[0].as_str().unwrap()).into_owned(),
                        );
                    }
                }
            }
            lines
        })
        .collect()
}

fn text(input: &[u8]) -> Vec<Vec<String>> {
    text_from_pdf(&convert(input).unwrap())
}

fn page_boxes(output: &[u8]) -> Vec<[f64; 4]> {
    let pdf = doc::open_bounded(output).unwrap();
    pdf.page_ids()
        .into_iter()
        .map(|id| {
            let dict = pdf.get_dictionary(id).unwrap();
            let arr = dict.get(b"MediaBox").unwrap().as_array().unwrap();
            [
                arr[0].as_f64().unwrap(),
                arr[1].as_f64().unwrap(),
                arr[2].as_f64().unwrap(),
                arr[3].as_f64().unwrap(),
            ]
        })
        .collect()
}

fn quadrant_png() -> Vec<u8> {
    // 4x4 PNG: TL=red, TR=green, BL=blue, BR=yellow
    let mut rgb = Vec::with_capacity(4 * 4 * 3);
    for y in 0..4 {
        for x in 0..4 {
            let color = match (x < 2, y < 2) {
                (true, true) => [255, 0, 0],     // TL red
                (false, true) => [0, 255, 0],    // TR green
                (true, false) => [0, 0, 255],    // BL blue
                (false, false) => [255, 255, 0], // BR yellow
            };
            rgb.extend_from_slice(&color);
        }
    }
    pdfc_png::encode(
        &rgb,
        4,
        4,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgb),
    )
    .unwrap()
}

// ---------- Original baseline regression tests ----------

#[test]
fn word_runs_breaks_and_entities() {
    let data = package(&[(
        "word/document.xml",
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="word"><w:body><w:p><w:r><w:t>A &amp; </w:t></w:r><w:r><w:t>&#x42;</w:t><w:br/><w:t>next</w:t><w:br w:type="page"/><w:t>last</w:t></w:r></w:p></w:body></w:document>"#,
    )]);
    assert_eq!(text(&data), vec![vec!["A & B", "next"], vec!["last"]]);
}

fn workbook(cell: &str) -> Vec<u8> {
    let first = format!("<worksheet><sheetData><row>{cell}</row></sheetData></worksheet>");
    package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="First" r:id="r2"/><sheet name="Second" r:id="r1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="worksheets/a.xml"/><Relationship Id="r2" Target="/xl/worksheets/b.xml"/></Relationships>"#,
        ),
        (
            "xl/sharedStrings.xml",
            "<sst><si><r><t>Hel</t></r><r><t>lo</t></r></si></sst>",
        ),
        (
            "xl/worksheets/a.xml",
            r#"<worksheet><sheetData><row><c r="A1" t="inlineStr"><is><t>Alpha</t></is></c></row></sheetData></worksheet>"#,
        ),
        ("xl/worksheets/b.xml", &first),
    ])
}

#[test]
fn spreadsheet_order_and_cached_values() {
    let input = workbook(
        r#"<c r="A1" t="s"><v>0</v></c><c r="B1"><f>2+2</f><v>4</v></c><c r="G1" t="b"><v>1</v></c>"#,
    );
    let pages = text(&input);
    assert_eq!(pages.len(), 3);
    assert_eq!(&pages[0][1..], ["Hello", "4"]);
    assert_eq!(pages[1][1], "TRUE");
    assert_eq!(pages[2][1], "Alpha");
    for cell in [
        r#"<c r="A1"><f>42</f></c>"#,
        r#"<c r="A1" t="s"><v>1</v></c>"#,
        r#"<c r="XFE1"/>"#,
    ] {
        assert!(convert(&workbook(cell)).is_err());
    }
}

#[test]
fn generated_presentation_round_trip() {
    let mut deck = Presentation::new();
    for title in ["First", "Second"] {
        let mut slide = Slide::new();
        slide.add_text(Rect::inches(0.5, 0.5, 5., 1.), TextBody::plain(title));
        deck.add_slide(slide).unwrap();
    }
    assert_eq!(text(&deck.write().unwrap()), [["First"], ["Second"]]);
}

#[test]
fn hostile_or_unsupported_packages() {
    for xml in [
        "<!DOCTYPE a><document/>",
        "<document><body></document>",
        "<document><body><p><t>&bad;</t></p></body></document>",
        "<document><body><drawing/></body></document>",
        "<document><body><p><t>😀</t></p></body></document>",
        "<document><body><p a='1' a='2'/></body></document>",
    ] {
        assert!(convert(&package(&[("word/document.xml", xml)])).is_err());
    }
    let deep = format!(
        "<document><body>{}{}</body></document>",
        "<p>".repeat(64),
        "</p>".repeat(64)
    );
    assert!(convert(&package(&[("word/document.xml", &deep)])).is_err());
    assert!(
        convert(&package(&[
            ("word/document.xml", "<document><body/></document>"),
            ("word/vbaProject.bin", "abc")
        ]))
        .is_err()
    );
    assert!(convert(b"broken").is_err());
}

#[test]
fn slide_picture_uses_its_relationship_and_position() {
    let png = pdfc_png::encode(
        &[255, 0, 0],
        1,
        1,
        &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgb),
    )
    .unwrap();
    let mut deck = Presentation::new();
    let mut slide = Slide::new();
    slide.add_image(Image::new(
        ImageData::new(png).unwrap(),
        Rect::inches(1., 1., 2., 1.),
    ));
    deck.add_slide(slide).unwrap();
    let bytes = convert(&deck.write().unwrap()).unwrap();
    let pdf = doc::open_bounded(&bytes).unwrap();
    let content = doc::content_ids(&pdf, pdf.page_ids()[0])[0];
    let operations = parse_content(
        &doc::decode_strict(pdf.get_object(content).unwrap().as_stream().unwrap(), 1024).unwrap(),
    )
    .unwrap();
    let matrix = operations.iter().find(|op| op.operator == b"cm").unwrap();
    assert!((matrix.operands[0].as_f64().unwrap() - 144.).abs() < 0.01);
    assert!((matrix.operands[4].as_f64().unwrap() - 72.).abs() < 0.01);
    assert!(operations.iter().any(|op| op.operator == b"Do"));
}

#[test]
fn word_pagination_and_visibility() {
    let xml = format!(
        "<document><body>{}</body></document>",
        "<p><r><t>Reading</t></r></p>".repeat(100)
    );
    let pages = text(&package(&[("word/document.xml", &xml)]));
    assert!(pages.len() >= 3);
    assert_eq!(pages.iter().map(Vec::len).sum::<usize>(), 100);
    let hidden =
        "<document><body><p><r><rPr><vanish/></rPr><t>hidden</t></r></p></body></document>";
    assert!(convert(&package(&[("word/document.xml", hidden)])).is_err());
}

// ---------- convert_with limits & non-Latin fonts ----------

#[test]
fn convert_with_enforces_exact_and_over_limits() {
    let doc_xml = "<document><body><p><r><t>Hello</t></r></p></body></document>";
    let bytes = package(&[("word/document.xml", doc_xml)]);

    // Input bytes: exact passes, one below fails.
    let ok_lim = Limits {
        max_input_bytes: bytes.len(),
        ..Limits::DEFAULT
    };
    assert!(convert_with(&bytes, &Fonts::new(), ok_lim).is_ok());
    let fail_lim = Limits {
        max_input_bytes: bytes.len() - 1,
        ..Limits::DEFAULT
    };
    assert!(convert_with(&bytes, &Fonts::new(), fail_lim).is_err());

    // XML nodes: document + body + p + r + t = 5 elements.
    assert!(
        convert_with(
            &bytes,
            &Fonts::new(),
            Limits {
                max_xml_nodes: 5,
                ..Limits::DEFAULT
            }
        )
        .is_ok()
    );
    assert!(
        convert_with(
            &bytes,
            &Fonts::new(),
            Limits {
                max_xml_nodes: 4,
                ..Limits::DEFAULT
            }
        )
        .is_err()
    );

    // XML depth: 5 levels (depths 0..=4) -> max_xml_depth 5 passes, 4 fails.
    assert!(
        convert_with(
            &bytes,
            &Fonts::new(),
            Limits {
                max_xml_depth: 5,
                ..Limits::DEFAULT
            }
        )
        .is_ok()
    );
    assert!(
        convert_with(
            &bytes,
            &Fonts::new(),
            Limits {
                max_xml_depth: 4,
                ..Limits::DEFAULT
            }
        )
        .is_err()
    );

    // Page cap: two-page doc succeeds with max_pages=2, fails with max_pages=1.
    let two_pg = package(&[(
        "word/document.xml",
        r#"<document><body><p><r><t>P1</t><br type="page"/><t>P2</t></r></p></body></document>"#,
    )]);
    assert!(
        convert_with(
            &two_pg,
            &Fonts::new(),
            Limits {
                max_pages: 2,
                ..Limits::DEFAULT
            }
        )
        .is_ok()
    );
    assert!(
        convert_with(
            &two_pg,
            &Fonts::new(),
            Limits {
                max_pages: 1,
                ..Limits::DEFAULT
            }
        )
        .is_err()
    );
}

#[test]
fn convert_with_non_latin_and_bidi_fonts() {
    let Ok(dejavu) = std::fs::read("/tmp/pfast/fonts/truetype/dejavu/DejaVuSans.ttf") else {
        return;
    };
    let doc = package(&[(
        "word/document.xml",
        r"<w:document><w:body>
            <w:p><w:r><w:t>Привет мир</w:t></w:r></w:p>
            <w:p><w:r><w:t>Αλφα Βητα</w:t></w:r></w:p>
            <w:p><w:r><w:t>مرحبا</w:t></w:r></w:p>
        </w:body></w:document>",
    )]);
    // Fails without custom font.
    assert!(convert(&doc).is_err());

    // Succeeds with fallback TrueType font and preserves searchable Unicode text.
    let fonts = Fonts::new().fallback(&dejavu);
    let out = convert_with(&doc, &fonts, Limits::DEFAULT).unwrap();
    let pdf = doc::open_bounded(&out).unwrap();
    assert_eq!(pdf.page_ids().len(), 1);
    let extracted = extract_text_with(&pdf, 1, ExtractOptions { actual_text: true }).unwrap();
    assert!(extracted.contains("Привет"), "got: {extracted:?}");
    assert!(extracted.contains("Αλφα"), "got: {extracted:?}");
    assert!(extracted.contains("مرحبا"), "got: {extracted:?}");
}

// ---------- DOCX advanced features ----------

#[test]
fn word_sections_headers_footers_and_page_geometry() {
    let data = package(&[
        (
            "word/document.xml",
            r#"<w:document>
              <w:body>
                <w:p>
                  <w:pPr>
                    <w:sectPr>
                      <w:pgSz w:w="12240" w:h="15840"/>
                      <w:pgMar w:top="1440" w:bottom="1440" w:left="1440" w:right="1440" w:header="720" w:footer="720"/>
                      <w:titlePg/>
                      <w:headerReference w:type="first" r:id="hFirst"/>
                      <w:headerReference w:type="default" r:id="hDef"/>
                      <w:footerReference w:type="default" r:id="fDef"/>
                    </w:sectPr>
                  </w:pPr>
                  <w:r><w:t>Cover</w:t><w:br w:type="page"/><w:t>SecondPage</w:t></w:r>
                </w:p>
                <w:p><w:r><w:t>LandscapeBody</w:t></w:r></w:p>
                <w:sectPr>
                  <w:pgSz w:w="15840" w:h="12240"/>
                  <w:pgMar w:top="720" w:bottom="720" w:left="720" w:right="720"/>
                </w:sectPr>
              </w:body>
            </w:document>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            r#"<Relationships>
              <Relationship Id="hFirst" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
              <Relationship Id="hDef" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/>
              <Relationship Id="fDef" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/>
            </Relationships>"#,
        ),
        (
            "word/header1.xml",
            "<w:hdr><w:p><w:r><w:t>FirstHdr</w:t></w:r></w:p></w:hdr>",
        ),
        (
            "word/header2.xml",
            "<w:hdr><w:p><w:r><w:t>RunningHdr</w:t></w:r></w:p></w:hdr>",
        ),
        (
            "word/footer1.xml",
            "<w:ftr><w:p><w:r><w:t>RunningFtr</w:t></w:r></w:p></w:ftr>",
        ),
    ]);
    let pdf_bytes = convert(&data).unwrap();
    let boxes = page_boxes(&pdf_bytes);
    assert_eq!(boxes.len(), 3);
    assert!((boxes[0][2] - 612.0).abs() < 0.1 && (boxes[0][3] - 792.0).abs() < 0.1);
    assert!((boxes[1][2] - 612.0).abs() < 0.1 && (boxes[1][3] - 792.0).abs() < 0.1);
    assert!((boxes[2][2] - 792.0).abs() < 0.1 && (boxes[2][3] - 612.0).abs() < 0.1);

    let pages = text_from_pdf(&pdf_bytes);
    assert!(pages[0].contains(&"FirstHdr".to_owned()));
    assert!(pages[0].contains(&"Cover".to_owned()));
    assert!(!pages[0].contains(&"RunningHdr".to_owned()));
    assert!(pages[1].contains(&"RunningHdr".to_owned()));
    assert!(pages[1].contains(&"RunningFtr".to_owned()));
    assert!(pages[1].contains(&"SecondPage".to_owned()));
    assert!(pages[2].contains(&"LandscapeBody".to_owned()));
}

#[test]
fn word_styles_precedence_cycles_and_lists() {
    let data = package(&[
        (
            "word/document.xml",
            r#"<w:document><w:body>
              <w:p>
                <w:pPr><w:pStyle w:val="Heading1"/></w:pPr>
                <w:r><w:t>StyledTitle</w:t></w:r>
                <w:r><w:rPr><w:rStyle w:val="Emph"/><w:color w:val="0000FF"/></w:rPr><w:t>BlueDirect</w:t></w:r>
              </w:p>
              <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>FirstItem</w:t></w:r></w:p>
              <w:p><w:pPr><w:numPr><w:ilvl w:val="1"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>SubItem</w:t></w:r></w:p>
              <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>SecondItem</w:t></w:r></w:p>
              <w:p><w:pPr><w:numPr><w:ilvl w:val="0"/><w:numId w:val="2"/></w:numPr></w:pPr><w:r><w:t>BulletItem</w:t></w:r></w:p>
            </w:body></w:document>"#,
        ),
        (
            "word/styles.xml",
            r#"<w:styles>
              <w:docDefaults><w:rPrDefault><w:rPr><w:sz w:val="22"/></w:rPr></w:rPrDefault></w:docDefaults>
              <w:style w:type="paragraph" w:styleId="Normal" w:default="1"><w:rPr><w:color w:val="111111"/></w:rPr></w:style>
              <w:style w:type="paragraph" w:styleId="Heading1"><w:basedOn w:val="Normal"/><w:pPr><w:spacing w:before="240" w:after="120"/></w:pPr><w:rPr><w:b/><w:sz w:val="36"/><w:color w:val="FF0000"/></w:rPr></w:style>
              <w:style w:type="character" w:styleId="Emph"><w:rPr><w:i/><w:color w:val="00AA00"/></w:rPr></w:style>
            </w:styles>"#,
        ),
        (
            "word/numbering.xml",
            r#"<w:numbering>
              <w:abstractNum w:abstractNumId="10">
                <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/></w:lvl>
                <w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%1.%2."/></w:lvl>
              </w:abstractNum>
              <w:abstractNum w:abstractNumId="20">
                <w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="bullet"/><w:lvlText w:val="•"/></w:lvl>
              </w:abstractNum>
              <w:num w:numId="1"><w:abstractNumId w:val="10"/></w:num>
              <w:num w:numId="2"><w:abstractNumId w:val="20"/></w:num>
            </w:numbering>"#,
        ),
    ]);
    let pdf_bytes = convert(&data).unwrap();
    let pages = text_from_pdf(&pdf_bytes);
    assert_eq!(pages.len(), 1);
    let joined = pages[0].join("|");
    assert!(joined.contains("StyledTitle"));
    assert!(joined.contains("BlueDirect"));
    assert!(joined.contains("1. "));
    assert!(joined.contains("1.a. "));
    assert!(joined.contains("2. "));
    assert!(joined.contains("BulletItem"));

    // Verify 18pt font size (36 half-points) and blue direct override (`0 0 1 rg`) in stream.
    let pdf = doc::open_bounded(&pdf_bytes).unwrap();
    let stream_id = doc::content_ids(&pdf, pdf.page_ids()[0])[0];
    let ops = parse_content(
        &doc::decode_strict(
            pdf.get_object(stream_id).unwrap().as_stream().unwrap(),
            1 << 20,
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        ops.iter().any(
            |op| op.operator == b"Tf" && (op.operands[1].as_f64().unwrap() - 18.0).abs() < 0.01
        )
    );
    assert!(ops.iter().any(|op| {
        op.operator == b"rg"
            && op.operands[0].as_f64().unwrap() < 0.01
            && op.operands[1].as_f64().unwrap() < 0.01
            && op.operands[2].as_f64().unwrap() > 0.99
    }));

    // Style inheritance cycle must be rejected!
    let cyclic = package(&[
        (
            "word/document.xml",
            "<w:document><w:body><w:p><w:r><w:t>X</w:t></w:r></w:p></w:body></w:document>",
        ),
        (
            "word/styles.xml",
            r#"<w:styles>
              <w:style w:type="paragraph" w:styleId="A"><w:basedOn w:val="B"/></w:style>
              <w:style w:type="paragraph" w:styleId="B"><w:basedOn w:val="A"/></w:style>
            </w:styles>"#,
        ),
    ]);
    assert!(convert(&cyclic).is_err());
}

#[test]
fn word_table_repeated_headers_merges_and_oversized_cell_rejection() {
    let mut rows = String::from(
        r#"<w:tr><w:trPr><w:tblHeader/></w:trPr>
           <w:tc><w:tcPr><w:shd w:fill="DDDDDD"/></w:tcPr><w:p><w:r><w:t>ColHeader</w:t></w:r></w:p></w:tc>
           <w:tc><w:tcPr><w:shd w:fill="DDDDDD"/></w:tcPr><w:p><w:r><w:t>ValHeader</w:t></w:r></w:p></w:tc>
           </w:tr>"#,
    );
    for i in 0..45 {
        let _ = write!(
            rows,
            "<w:tr><w:tc><w:p><w:r><w:t>Row{i}</w:t></w:r></w:p></w:tc><w:tc><w:p><w:r><w:t>Val{i}</w:t></w:r></w:p></w:tc></w:tr>"
        );
    }
    let doc_xml = format!(
        r#"<w:document><w:body><w:tbl>
            <w:tblPr><w:tblBorders><w:top w:val="single" w:sz="4"/><w:bottom w:val="single" w:sz="4"/><w:insideH w:val="single" w:sz="4"/><w:insideV w:val="single" w:sz="4"/></w:tblBorders></w:tblPr>
            <w:tblGrid><w:gridCol w:w="5000"/><w:gridCol w:w="5000"/></w:tblGrid>
            {rows}
        </w:tbl></w:body></w:document>"#
    );
    let pages = text(&package(&[("word/document.xml", &doc_xml)]));
    assert!(pages.len() >= 2);
    for page in &pages {
        assert!(page.contains(&"ColHeader".to_owned()));
        assert!(page.contains(&"ValHeader".to_owned()));
    }

    // Oversized cell exceeding printable height must fail.
    let huge_cell = format!(
        r#"<w:document><w:body><w:tbl>
            <w:tblGrid><w:gridCol w:w="5000"/></w:tblGrid>
            <w:tr><w:tc>{}</w:tc></w:tr>
        </w:tbl></w:body></w:document>"#,
        "<w:p><w:r><w:t>Tall</w:t></w:r></w:p>".repeat(80)
    );
    assert!(convert(&package(&[("word/document.xml", &huge_cell)])).is_err());
}

#[test]
fn word_inline_image_and_external_rejection() {
    let png = quadrant_png();
    let doc_xml = r#"<w:document><w:body><w:p><w:r><w:drawing>
      <wp:inline>
        <wp:extent cx="1270000" cy="635000"/>
        <a:graphic><a:graphicData>
          <pic:pic><pic:blipFill><a:blip r:embed="img1"/></pic:blipFill></pic:pic>
        </a:graphicData></a:graphic>
      </wp:inline>
    </w:drawing></w:r></w:p></w:body></w:document>"#;
    let rels = r#"<Relationships><Relationship Id="img1" Target="media/q.png"/></Relationships>"#;
    let pkg = package_bin(&[
        ("word/document.xml", doc_xml.as_bytes()),
        ("word/_rels/document.xml.rels", rels.as_bytes()),
        ("word/media/q.png", &png),
    ]);
    let pdf_bytes = convert(&pkg).unwrap();
    let pdf = doc::open_bounded(&pdf_bytes).unwrap();
    let pixmap = render_page(&pdf, 1, 1.0).unwrap();
    assert!(pixmap.pixels().iter().any(|p| p[0] > 200 && p[1] < 30));

    // External image link must be rejected.
    let ext_rels = r#"<Relationships><Relationship Id="img1" Target="https://example.com/a.png" TargetMode="External"/></Relationships>"#;
    let ext_pkg = package_bin(&[
        ("word/document.xml", doc_xml.as_bytes()),
        ("word/_rels/document.xml.rels", ext_rels.as_bytes()),
    ]);
    assert!(convert(&ext_pkg).is_err());

    // Anchored drawing must be rejected.
    let anchored = "<w:document><w:body><w:p><w:r><w:drawing><wp:anchor/></w:drawing></w:r></w:p></w:body></w:document>";
    assert!(convert(&package(&[("word/document.xml", anchored)])).is_err());
}

// ---------- XLSX advanced features ----------

#[test]
fn spreadsheet_dates_both_systems_and_number_formats() {
    let styles = r#"<styleSheet>
      <numFmts>
        <numFmt numFmtId="164" formatCode="$#,##0.00;($#,##0.00)"/>
        <numFmt numFmtId="165" formatCode="yyyy-mm-dd"/>
      </numFmts>
      <fonts><font><sz val="10"/></font><font><b/><sz val="11"/><color rgb="FF0000FF"/></font></fonts>
      <fills><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="solid"><fgColor rgb="FFFFFF00"/></patternFill></fill></fills>
      <borders><border/></borders>
      <cellXfs>
        <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
        <xf numFmtId="164" fontId="1" fillId="1" borderId="0"/>
        <xf numFmtId="165" fontId="0" fillId="0" borderId="0"/>
        <xf numFmtId="10" fontId="0" fillId="0" borderId="0"/>
      </cellXfs>
    </styleSheet>"#;

    let make_book = |date1904: &str, serial: &str| {
        let sheet = format!(
            r#"<worksheet><sheetData><row r="1">
              <c r="A1" s="1"><v>1234.5</v></c>
              <c r="B1" s="1"><v>-42.1</v></c>
              <c r="C1" s="2"><v>{serial}</v></c>
              <c r="D1" s="3"><v>0.256</v></c>
            </row></sheetData></worksheet>"#
        );
        package(&[
            (
                "xl/workbook.xml",
                &format!(
                    r#"<workbook><workbookPr date1904="{date1904}"/><sheets><sheet name="Dates" r:id="s1"/></sheets></workbook>"#
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships>
                  <Relationship Id="s1" Target="worksheets/s1.xml"/>
                  <Relationship Id="st" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
                </Relationships>"#,
            ),
            ("xl/styles.xml", styles),
            ("xl/worksheets/s1.xml", &sheet),
        ])
    };

    // 1900 date system: 44927 = 2023-01-01; also test phantom Lotus leap day 60 = 1900-02-29.
    let p1900 = text(&make_book("0", "44927"));
    assert_eq!(
        &p1900[0][1..],
        ["$1,234.50", "($42.10)", "2023-01-01", "25.60%"]
    );
    let p_lotus = text(&make_book("0", "60"));
    assert_eq!(p_lotus[0][3], "1900-02-29");

    // 1904 date system: 43465 = 2023-01-01 (1462 days offset), 0 = 1904-01-01.
    let p1904 = text(&make_book("1", "43465"));
    assert_eq!(p1904[0][3], "2023-01-01");
    let p1904_epoch = text(&make_book("1", "0"));
    assert_eq!(p1904_epoch[0][3], "1904-01-01");
}

#[test]
fn spreadsheet_sparse_extremes_merges_and_print_titles() {
    // 1. Sparse extremes: A1 and XFD1048576 must convert cleanly to 2 pages without dense allocation.
    let sparse = package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Sparse" r:id="s1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="s1.xml"/></Relationships>"#,
        ),
        (
            "xl/s1.xml",
            r#"<worksheet><sheetData>
              <row r="1"><c r="A1" t="str"><v>Origin</v></c></row>
              <row r="1048576"><c r="XFD1048576" t="str"><v>Corner</v></c></row>
            </sheetData></worksheet>"#,
        ),
    ]);
    let sp_pages = text(&sparse);
    assert_eq!(sp_pages.len(), 2);
    assert_eq!(sp_pages[0][1], "Origin");
    assert_eq!(sp_pages[1][1], "Corner");

    // 2. Overlapping merges must be rejected; non-overlapping merges succeed.
    let make_merged = |m2: &str| {
        package(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="M" r:id="s1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="s1" Target="s1.xml"/></Relationships>"#,
            ),
            (
                "xl/s1.xml",
                &format!(
                    r#"<worksheet><sheetData>
                      <row r="1"><c r="A1" t="str"><v>MergedTop</v></c><c r="B1" t="str"><v>SlaveIgnored</v></c></row>
                    </sheetData>
                    <mergeCells><mergeCell ref="A1:B2"/><mergeCell ref="{m2}"/></mergeCells></worksheet>"#
                ),
            ),
        ])
    };
    let ok_merge = text(&make_merged("C1:D2"));
    assert_eq!(ok_merge[0][1..], ["MergedTop"]);
    assert!(convert(&make_merged("B2:C3")).is_err());

    // 3. Print area + repeated print titles + manual row break.
    let printed = package(&[
        (
            "xl/workbook.xml",
            r#"<workbook>
              <sheets><sheet name="Report" r:id="s1"/></sheets>
              <definedNames>
                <definedName name="_xlnm.Print_Area" localSheetId="0">Report!$A$1:$B$3</definedName>
                <definedName name="_xlnm.Print_Titles" localSheetId="0">Report!$1:$1</definedName>
              </definedNames>
            </workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="s1.xml"/></Relationships>"#,
        ),
        (
            "xl/s1.xml",
            r#"<worksheet>
              <cols><col min="1" max="2" width="25" customWidth="1"/></cols>
              <sheetData>
                <row r="1" ht="24"><c r="A1" t="str"><v>HdrA</v></c><c r="B1" t="str"><v>HdrB</v></c><c r="C1" t="str"><v>OutsideArea</v></c></row>
                <row r="2"><c r="A2" t="str"><v>Item1</v></c><c r="B2" t="str"><v>10</v></c></row>
                <row r="3"><c r="A3" t="str"><v>Item2</v></c><c r="B3" t="str"><v>20</v></c></row>
              </sheetData>
              <rowBreaks><brk id="2" man="1"/></rowBreaks>
            </worksheet>"#,
        ),
    ]);
    let pr_pages = text(&printed);
    assert_eq!(pr_pages.len(), 2);
    assert!(pr_pages[0].contains(&"HdrA".to_owned()));
    assert!(pr_pages[0].contains(&"Item1".to_owned()));
    assert!(!pr_pages[0].contains(&"OutsideArea".to_owned()));
    // Page 2 must repeat Row 1 title headers and show Row 3.
    assert!(pr_pages[1].contains(&"HdrA".to_owned()));
    assert!(pr_pages[1].contains(&"HdrB".to_owned()));
    assert!(pr_pages[1].contains(&"Item2".to_owned()));
}

// ---------- PPTX advanced features ----------

#[test]
fn presentation_master_placeholders_shapes_tables_and_charts() {
    let mut deck = Presentation::new();
    let master = SlideMaster::new("TitleAndData")
        .background(Background::Color(Color::from_u32(0x00F5_F7FA)))
        .placeholder(Placeholder::new(
            "Title",
            PlaceholderKind::Title,
            Rect::inches(0.5, 0.3, 9.0, 0.8),
        ))
        .slide_number(SlideNumber {
            rect: Rect::inches(9.0, 5.1, 0.6, 0.3),
            ..SlideNumber::default()
        });
    let layout_id = deck.define_master(master).unwrap();

    // Slide 1: master placeholder + preset shapes + table
    let mut s1 = Slide::with_layout(layout_id);
    let mut badge = Shape::new(ShapeType::RoundRect, Rect::inches(0.5, 1.4, 3.0, 1.2))
        .fill(Fill::solid(Color::from_u32(0x0044_72C4)))
        .text("Badge");
    badge.line = Some(LineStyle::new(Color::from_u32(0x001F_4E79), 1.5));
    s1.add_placeholder_text("Title", TextBody::plain("Quarterly Deck").bold())
        .add_shape(badge)
        .add_shape(
            Shape::new(ShapeType::Ellipse, Rect::inches(0.5, 2.9, 2.5, 1.2))
                .fill(Fill::solid(Color::from_u32(0x0070_AD47)))
                .text("Circle"),
        )
        .add_table(Table::new(
            Rect::inches(4.0, 1.4, 5.2, 2.2),
            vec![
                vec![Cell::new("Region").bold(), Cell::new("Sales").bold()],
                vec![Cell::new("North"), Cell::new("1,200")],
                vec![Cell::new("South"), Cell::new("980")],
            ],
        ));
    deck.add_slide(s1).unwrap();

    // Slide 2: cached column chart + cached line chart
    let mut s2 = Slide::new();
    let mut col_chart = Chart::new(ChartKind::Column, Rect::inches(0.4, 0.4, 4.4, 4.2))
        .title("Revenue")
        .categories(["Q1", "Q2", "Q3"])
        .series(Series::new("2025", vec![10.0, 25.0, 18.0]))
        .series(Series::new("2026", vec![15.0, 30.0, 24.0]));
    col_chart.legend = Some(LegendPosition::Bottom);
    col_chart.show_values = true;
    let mut line_chart = Chart::new(ChartKind::Line, Rect::inches(5.1, 0.4, 4.4, 4.2))
        .title("Trend")
        .categories(["Jan", "Feb", "Mar"])
        .series(Series::new("Active", vec![5.0, 12.0, 9.0]));
    line_chart.grouping = Grouping::Standard;
    line_chart.markers = true;
    s2.add_chart(col_chart).add_chart(line_chart);
    deck.add_slide(s2).unwrap();

    let pptx = deck.write().unwrap();
    let pdf_bytes = convert(&pptx).unwrap();
    let pages = text_from_pdf(&pdf_bytes);
    assert_eq!(pages.len(), 2);

    let p1 = pages[0].join(" ");
    assert!(p1.contains("Quarterly Deck"), "p1={p1}");
    assert!(p1.contains("Badge"), "p1={p1}");
    assert!(p1.contains("Circle"), "p1={p1}");
    assert!(p1.contains("Region") && p1.contains("1,200"), "p1={p1}");

    let p2 = pages[1].join(" ");
    assert!(
        p2.contains("Revenue") && p2.contains("Q1") && p2.contains("2026"),
        "p2={p2}"
    );
    assert!(
        p2.contains("Trend") && p2.contains("Jan") && p2.contains("Active"),
        "p2={p2}"
    );

    // Render slide 1 & 2 via pdfc-render (using embedded font when available) to verify painted shapes & charts.
    if let Ok(dejavu) = std::fs::read("/tmp/pfast/fonts/truetype/dejavu/DejaVuSans.ttf") {
        let fonts = Fonts::new()
            .add("Arial", false, false, &dejavu)
            .add("Arial", true, false, &dejavu)
            .add("Helvetica", false, false, &dejavu)
            .add("Helvetica", true, false, &dejavu)
            .fallback(&dejavu);
        let embedded_pdf = convert_with(&pptx, &fonts, Limits::DEFAULT).unwrap();
        let pdf = doc::open_bounded(&embedded_pdf).unwrap();
        let px1 = render_page(&pdf, 1, 0.5).unwrap();
        assert!(px1.pixels().iter().any(|p| p[2] > 150 && p[0] < 100)); // blue RoundRect
        let px2 = render_page(&pdf, 2, 0.5).unwrap();
        assert!(
            px2.pixels()
                .iter()
                .any(|p| p[0] < 200 || p[1] < 200 || p[2] < 200)
        );
    }

    // Also verify horizontal stacked bar chart with explicit labels.
    let mut bar_deck = Presentation::new();
    let mut bar_slide = Slide::new();
    let mut bar_chart = Chart::new(ChartKind::Bar, Rect::inches(0.5, 0.5, 6.0, 4.0))
        .title("Horizontal")
        .categories(["East", "West"])
        .series(Series::new("Hardware", vec![30.0, 45.0]))
        .series(Series::new("Software", vec![20.0, 35.0]));
    bar_chart.grouping = Grouping::Stacked;
    bar_slide.add_chart(bar_chart);
    bar_deck.add_slide(bar_slide).unwrap();
    let bar_pages = text(&bar_deck.write().unwrap());
    let bp = bar_pages[0].join(" ");
    assert!(bp.contains("Horizontal") && bp.contains("East") && bp.contains("Software"));

    // Unsupported pie chart must fail.
    let mut bad = Presentation::new();
    let mut bs = Slide::new();
    bs.add_chart(
        Chart::new(ChartKind::Pie, Rect::inches(1., 1., 4., 3.))
            .categories(["A", "B"])
            .series(Series::new("S", vec![1.0, 2.0])),
    );
    bad.add_slide(bs).unwrap();
    assert!(convert(&bad.write().unwrap()).is_err());
}

#[test]
fn presentation_picture_crop_rotate_and_nested_group_transforms() {
    // 1. Cropped and rotated picture using pdfc-pptx + verify rendered pixel color!
    let mut deck = Presentation::new();
    let mut slide = Slide::new();
    let mut img = Image::new(
        ImageData::new(quadrant_png()).unwrap(),
        Rect::inches(1.0, 1.0, 2.0, 2.0),
    )
    .sizing(Sizing::Crop {
        left_pct: 0.0,
        top_pct: 0.0,
        right_pct: 50.0,
        bottom_pct: 50.0,
    }); // TL red quadrant only!
    img.transform.rotation_deg = 90.0;
    slide.add_image(img);
    deck.add_slide(slide).unwrap();
    let pdf_bytes = convert(&deck.write().unwrap()).unwrap();
    let pdf = doc::open_bounded(&pdf_bytes).unwrap();
    let content_id = doc::content_ids(&pdf, pdf.page_ids()[0])[0];
    let ops = parse_content(
        &doc::decode_strict(
            pdf.get_object(content_id).unwrap().as_stream().unwrap(),
            4096,
        )
        .unwrap(),
    )
    .unwrap();
    // graphic_transformed emits clipping (`W`, `n`) and affine `cm`!
    assert!(ops.iter().any(|op| op.operator == b"W"));
    assert!(ops.iter().any(|op| op.operator == b"cm"));
    // Render and confirm ONLY red pixels (and white background) appear — green/blue/yellow were cropped!
    let pix = render_page(&pdf, 1, 0.5).unwrap();
    let has_red = pix
        .pixels()
        .iter()
        .any(|p| p[0] > 200 && p[1] < 40 && p[2] < 40);
    let has_blue = pix.pixels().iter().any(|p| p[2] > 200 && p[0] < 40);
    assert!(has_red);
    assert!(!has_blue);

    // 2. Nested `p:grpSp` transforms with scale + translate + z-order + group depth cap.
    let grp_slide = r#"<p:sld><p:cSld><p:spTree>
      <p:grpSp>
        <p:nvGrpSpPr><p:cNvPr id="2" name="Outer"/></p:nvGrpSpPr>
        <p:grpSpPr><a:xfrm><a:off x="1270000" y="1270000"/><a:ext cx="5080000" cy="2540000"/><a:chOff x="0" y="0"/><a:chExt cx="2540000" cy="1270000"/></a:xfrm></p:grpSpPr>
        <p:sp>
          <p:nvSpPr><p:cNvPr id="3" name="Bottom"/></p:nvSpPr>
          <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1270000" cy="635000"/></a:xfrm><a:prstGeom prst="rect"/><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></p:spPr>
          <p:txBody><a:p><a:r><a:t>FirstZ</a:t></a:r></a:p></p:txBody>
        </p:sp>
        <p:grpSp>
          <p:nvGrpSpPr><p:cNvPr id="4" name="Inner"/></p:nvGrpSpPr>
          <p:grpSpPr><a:xfrm><a:off x="1270000" y="0"/><a:ext cx="1270000" cy="1270000"/><a:chOff x="0" y="0"/><a:chExt cx="1270000" cy="1270000"/></a:xfrm></p:grpSpPr>
          <p:sp>
            <p:nvSpPr><p:cNvPr id="5" name="Top"/></p:nvSpPr>
            <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1270000" cy="635000"/></a:xfrm></p:spPr>
            <p:txBody><a:p><a:r><a:t>SecondZ</a:t></a:r></a:p></p:txBody>
          </p:sp>
        </p:grpSp>
      </p:grpSp>
    </p:spTree></p:cSld></p:sld>"#;
    let grp_pkg = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId r:id="s1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="slides/s1.xml"/></Relationships>"#,
        ),
        ("ppt/slides/s1.xml", grp_slide),
    ]);
    let grp_out = convert_with(
        &grp_pkg,
        &Fonts::new(),
        Limits {
            max_group_depth: 2,
            ..Limits::DEFAULT
        },
    )
    .unwrap();
    assert_eq!(text_from_pdf(&grp_out), vec![vec!["FirstZ", "SecondZ"]]);
    // Group depth 1 rejects the 2-level nested group!
    assert!(
        convert_with(
            &grp_pkg,
            &Fonts::new(),
            Limits {
                max_group_depth: 1,
                ..Limits::DEFAULT
            }
        )
        .is_err()
    );
}

#[test]
fn presentation_rejects_missing_chart_cache_and_inheritance_cycle() {
    // Chart without numCache must fail.
    let no_cache = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId r:id="s1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="slides/s1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/s1.xml",
            r#"<p:sld><p:cSld><p:spTree>
              <p:graphicFrame>
                <p:nvGraphicFramePr><p:cNvPr id="2" name="Chart"/></p:nvGraphicFramePr>
                <p:xfrm><a:off x="0" y="0"/><a:ext cx="5080000" cy="3810000"/></p:xfrm>
                <a:graphic><a:graphicData><c:chart r:id="ch1"/></a:graphicData></a:graphic>
              </p:graphicFrame>
            </p:spTree></p:cSld></p:sld>"#,
        ),
        (
            "ppt/slides/_rels/s1.xml.rels",
            r#"<Relationships><Relationship Id="ch1" Target="../charts/c1.xml"/></Relationships>"#,
        ),
        (
            "ppt/charts/c1.xml",
            r#"<c:chartSpace><c:chart><c:plotArea><c:barChart><c:barDir val="col"/><c:ser><c:val><c:numRef><c:f>Sheet1!$B$2:$B$4</c:f></c:numRef></c:val></c:ser></c:barChart></c:plotArea></c:chart></c:chartSpace>"#,
        ),
    ]);
    assert!(convert(&no_cache).is_err());

    // Layout pointing back to slide (cycle) must fail.
    let cyclic = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId r:id="s1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="slides/s1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/s1.xml",
            "<p:sld><p:cSld><p:spTree/></p:cSld></p:sld>",
        ),
        (
            "ppt/slides/_rels/s1.xml.rels",
            r#"<Relationships><Relationship Id="l1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="s1.xml"/></Relationships>"#,
        ),
    ]);
    assert!(convert(&cyclic).is_err());
}

#[test]
fn presentation_placeholder_inherits_geometry_and_theme_color() {
    let pkg = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId r:id="s1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="slides/s1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/s1.xml",
            r#"<p:sld><p:cSld><p:spTree>
              <p:sp>
                <p:nvSpPr><p:cNvPr id="2" name="Title"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
                <p:spPr/>
                <p:txBody><a:p><a:r><a:t>InheritedTitle</a:t></a:r></a:p></p:txBody>
              </p:sp>
            </p:spTree></p:cSld></p:sld>"#,
        ),
        (
            "ppt/slides/_rels/s1.xml.rels",
            r#"<Relationships><Relationship Id="l1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/l1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slideLayouts/l1.xml",
            r#"<p:sldLayout><p:cSld><p:spTree>
              <p:sp>
                <p:nvSpPr><p:cNvPr id="2" name="TitlePh"/><p:nvPr><p:ph type="title"/></p:nvPr></p:nvSpPr>
                <p:spPr><a:xfrm><a:off x="914400" y="457200"/><a:ext cx="7315200" cy="914400"/></a:xfrm></p:spPr>
              </p:sp>
            </p:spTree></p:cSld></p:sldLayout>"#,
        ),
        (
            "ppt/slideLayouts/_rels/l1.xml.rels",
            r#"<Relationships><Relationship Id="m1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/m1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slideMasters/m1.xml",
            r#"<p:sldMaster>
              <p:cSld><p:spTree/></p:cSld>
              <p:clrMap bg1="lt1" tx1="dk1" accent1="accent1"/>
              <p:txStyles><p:titleStyle><a:lvl1pPr algn="ctr"><a:defRPr sz="2800" b="1"><a:solidFill><a:schemeClr val="accent1"/></a:solidFill></a:defRPr></a:lvl1pPr></p:titleStyle></p:txStyles>
            </p:sldMaster>"#,
        ),
        (
            "ppt/slideMasters/_rels/m1.xml.rels",
            r#"<Relationships><Relationship Id="t1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/theme" Target="../theme/theme1.xml"/></Relationships>"#,
        ),
        (
            "ppt/theme/theme1.xml",
            r#"<a:theme><a:themeElements><a:clrScheme name="Custom"><a:accent1><a:srgbClr val="0080FF"/></a:accent1></a:clrScheme></a:themeElements></a:theme>"#,
        ),
    ]);
    let pdf_bytes = convert(&pkg).unwrap();
    assert_eq!(text_from_pdf(&pdf_bytes), vec![vec!["InheritedTitle"]]);
    let pdf = doc::open_bounded(&pdf_bytes).unwrap();
    let sid = doc::content_ids(&pdf, pdf.page_ids()[0])[0];
    let ops = parse_content(
        &doc::decode_strict(pdf.get_object(sid).unwrap().as_stream().unwrap(), 4096).unwrap(),
    )
    .unwrap();
    // Inherited 28pt size and theme accent1 (#0080FF) color!
    assert!(
        ops.iter().any(
            |op| op.operator == b"Tf" && (op.operands[1].as_f64().unwrap() - 28.0).abs() < 0.01
        )
    );
    assert!(ops.iter().any(|op| {
        op.operator == b"rg"
            && op.operands[0].as_f64().unwrap() < 0.01
            && (op.operands[1].as_f64().unwrap() - 128.0 / 255.0).abs() < 0.02
            && op.operands[2].as_f64().unwrap() > 0.99
    }));
}

#[test]
fn remaining_limit_boundaries_and_word_vmerge() {
    // 1. max_cells, max_parts, max_xml_attributes, max_style_depth, max_image_pixels.
    let sheet = workbook(r#"<c r="A1"><v>1</v></c><c r="B1"><v>2</v></c>"#);
    // Workbook has 3 cells total (A1 in sheet a, A1+B1 in sheet b).
    assert!(
        convert_with(
            &sheet,
            &Fonts::new(),
            Limits {
                max_cells: 3,
                ..Limits::DEFAULT
            }
        )
        .is_ok()
    );
    assert!(
        convert_with(
            &sheet,
            &Fonts::new(),
            Limits {
                max_cells: 2,
                ..Limits::DEFAULT
            }
        )
        .is_err()
    );

    // max_xml_attributes: element with 3 attributes passes at 3, fails at 2.
    let attr_doc = package(&[(
        "word/document.xml",
        r#"<document a="1" b="2" c="3"><body><p><r><t>ok</t></r></p></body></document>"#,
    )]);
    assert!(
        convert_with(
            &attr_doc,
            &Fonts::new(),
            Limits {
                max_xml_attributes: 3,
                ..Limits::DEFAULT
            }
        )
        .is_ok()
    );
    assert!(
        convert_with(
            &attr_doc,
            &Fonts::new(),
            Limits {
                max_xml_attributes: 2,
                ..Limits::DEFAULT
            }
        )
        .is_err()
    );

    // max_style_depth: 3-deep style chain passes at 3, fails at 2.
    let styled = package(&[
        (
            "word/document.xml",
            r#"<w:document><w:body><w:p><w:pPr><w:pStyle w:val="S3"/></w:pPr><w:r><w:t>ok</w:t></w:r></w:p></w:body></w:document>"#,
        ),
        (
            "word/styles.xml",
            r#"<w:styles>
              <w:style w:type="paragraph" w:styleId="S1"/>
              <w:style w:type="paragraph" w:styleId="S2"><w:basedOn w:val="S1"/></w:style>
              <w:style w:type="paragraph" w:styleId="S3"><w:basedOn w:val="S2"/></w:style>
            </w:styles>"#,
        ),
    ]);
    assert!(
        convert_with(
            &styled,
            &Fonts::new(),
            Limits {
                max_style_depth: 3,
                ..Limits::DEFAULT
            }
        )
        .is_ok()
    );
    assert!(
        convert_with(
            &styled,
            &Fonts::new(),
            Limits {
                max_style_depth: 2,
                ..Limits::DEFAULT
            }
        )
        .is_err()
    );

    // max_image_pixels: 4x4=16px PNG passes at 16, fails at 15.
    let png = quadrant_png();
    let img_doc = package_bin(&[
        (
            "word/document.xml",
            br#"<w:document><w:body><w:p><w:r><w:drawing><wp:inline><wp:extent cx="635000" cy="635000"/><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="i1"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p></w:body></w:document>"#,
        ),
        (
            "word/_rels/document.xml.rels",
            br#"<Relationships><Relationship Id="i1" Target="media/q.png"/></Relationships>"#,
        ),
        ("word/media/q.png", &png),
    ]);
    assert!(
        convert_with(
            &img_doc,
            &Fonts::new(),
            Limits {
                max_image_pixels: 16,
                ..Limits::DEFAULT
            }
        )
        .is_ok()
    );
    assert!(
        convert_with(
            &img_doc,
            &Fonts::new(),
            Limits {
                max_image_pixels: 15,
                ..Limits::DEFAULT
            }
        )
        .is_err()
    );

    // 2. Word table with gridSpan + vMerge + pageBreakBefore.
    let tbl_doc = package(&[(
        "word/document.xml",
        r#"<w:document><w:body>
          <w:tbl>
            <w:tblGrid><w:gridCol w:w="3000"/><w:gridCol w:w="3000"/></w:tblGrid>
            <w:tr><w:tc><w:tcPr><w:gridSpan w:val="2"/></w:tcPr><w:p><w:r><w:t>SpanHeader</w:t></w:r></w:p></w:tc></w:tr>
            <w:tr>
              <w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>VertMerged</w:t></w:r></w:p></w:tc>
              <w:tc><w:p><w:r><w:t>Right1</w:t></w:r></w:p></w:tc>
            </w:tr>
            <w:tr>
              <w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>
              <w:tc><w:p><w:r><w:t>Right2</w:t></w:r></w:p></w:tc>
            </w:tr>
          </w:tbl>
          <w:p><w:pPr><w:pageBreakBefore/></w:pPr><w:r><w:t>AfterBreak</w:t></w:r></w:p>
        </w:body></w:document>"#,
    )]);
    let pages = text(&tbl_doc);
    assert_eq!(pages.len(), 2);
    assert_eq!(
        pages[0],
        vec!["SpanHeader", "VertMerged", "Right1", "Right2"]
    );
    assert_eq!(pages[1], vec!["AfterBreak"]);
}

#[test]
fn reference_pymupdf_and_pdfium_verify_docx_xlsx_pptx() {
    let python = "/tmp/pdfc-ref-codecs/bin/python";
    if !std::path::Path::new(python).exists() {
        return;
    }

    // Generate one real PDF of each format: DOCX (landscape section + table), XLSX (dates + formats), PPTX (shapes + cropped rotated image + chart).
    let docx_pdf = convert(&package(&[(
        "word/document.xml",
        r#"<w:document><w:body>
          <w:p><w:r><w:t>DocxReference</w:t></w:r></w:p>
          <w:sectPr><w:pgSz w:w="15840" w:h="12240"/><w:pgMar w:top="720" w:bottom="720" w:left="720" w:right="720"/></w:sectPr>
        </w:body></w:document>"#,
    )]))
    .unwrap();

    let xlsx_pdf = convert(&package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><workbookPr date1904="0"/><sheets><sheet name="Ref" r:id="s1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="s1.xml"/><Relationship Id="st" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        ),
        (
            "xl/styles.xml",
            r#"<styleSheet><numFmts><numFmt numFmtId="164" formatCode="yyyy-mm-dd"/></numFmts><fonts><font/></fonts><fills><fill/></fills><borders><border/></borders><cellXfs><xf/><xf numFmtId="164"/></cellXfs></styleSheet>"#,
        ),
        (
            "xl/s1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" s="1"><v>44927</v></c></row></sheetData></worksheet>"#,
        ),
    ]))
    .unwrap();

    let mut deck = Presentation::new();
    let mut slide = Slide::new();
    let mut img = Image::new(
        ImageData::new(quadrant_png()).unwrap(),
        Rect::inches(1.0, 1.0, 2.0, 2.0),
    )
    .sizing(Sizing::Crop {
        left_pct: 0.0,
        top_pct: 0.0,
        right_pct: 50.0,
        bottom_pct: 50.0,
    });
    img.transform.rotation_deg = 90.0;
    slide.add_image(img).add_chart(
        Chart::new(ChartKind::Column, Rect::inches(4.0, 0.5, 5.0, 4.0))
            .title("RefChart")
            .categories(["Alpha", "Beta"])
            .series(Series::new("S1", vec![12.0, 28.0])),
    );
    deck.add_slide(slide).unwrap();
    let pptx_pdf = convert(&deck.write().unwrap()).unwrap();

    let tmp_dir = std::env::temp_dir().join("pdfc-office-ref-check");
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let p_docx = tmp_dir.join("docx.pdf");
    let p_xlsx = tmp_dir.join("xlsx.pdf");
    let p_pptx = tmp_dir.join("pptx.pdf");
    std::fs::write(&p_docx, &docx_pdf).unwrap();
    std::fs::write(&p_xlsx, &xlsx_pdf).unwrap();
    std::fs::write(&p_pptx, &pptx_pdf).unwrap();

    let script = r#"
import sys, fitz, pypdfium2 as pdfium

docx_path, xlsx_path, pptx_path = sys.argv[1:4]

# 1. Verify DOCX landscape size and text in both PyMuPDF and PDFium
d = fitz.open(docx_path)
assert len(d) == 1
assert abs(d[0].rect.width - 792.0) < 0.5 and abs(d[0].rect.height - 612.0) < 0.5
assert "DocxReference" in d[0].get_text()
dp = pdfium.PdfDocument(docx_path)
assert len(dp) == 1
assert "DocxReference" in dp[0].get_textpage().get_text_range()

# 2. Verify XLSX formatted date in both PyMuPDF and PDFium
x = fitz.open(xlsx_path)
assert len(x) == 1
assert "2023-01-01" in x[0].get_text()
xp = pdfium.PdfDocument(xlsx_path)
assert "2023-01-01" in xp[0].get_textpage().get_text_range()

# 3. Verify PPTX chart labels AND cropped-rotated red image render crop in both PyMuPDF and PDFium
p = fitz.open(pptx_path)
assert len(p) == 1
txt = p[0].get_text()
assert "RefChart" in txt and "Alpha" in txt and "Beta" in txt
pix = p[0].get_pixmap(dpi=72)
# Sample the center of the image box (1..3 in -> 72..216 pt, center ~144, 144 in top-down coords)
r, g, b = pix.pixel(144, 144)[:3]
assert r > 200 and g < 40 and b < 40, f"expected red crop center, got {(r, g, b)}"

pp = pdfium.PdfDocument(pptx_path)
ptxt = pp[0].get_textpage().get_text_range()
assert "RefChart" in ptxt and "Alpha" in ptxt
pil_img = pp[0].render(scale=1.0).to_pil()
pr, pg, pb = pil_img.getpixel((144, 144))[:3]
assert pr > 200 and pg < 40 and pb < 40, f"pdfium expected red crop center, got {(pr, pg, pb)}"
"#;

    let out = std::process::Command::new(python)
        .arg("-c")
        .arg(script)
        .arg(&p_docx)
        .arg(&p_xlsx)
        .arg(&p_pptx)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert!(
        out.status.success(),
        "reference check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

// ---------- Security, correctness, and boundary regression tests ----------

fn xlsx_with_styles(styles_xml: &str, sheet_xml: &str) -> Vec<u8> {
    package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><workbookPr date1904="0"/><sheets><sheet name="S1" r:id="r1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/><Relationship Id="r2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#,
        ),
        ("xl/styles.xml", styles_xml),
        ("xl/worksheets/sheet1.xml", sheet_xml),
    ])
}

#[test]
fn h1_non_ascii_hex_color_and_date_pattern_do_not_panic() {
    // 1. parse_hex_rgb on 6-byte non-ASCII UTF-8 string "€€".
    let docx = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:p><w:r><w:rPr><w:color w:val="€€"/></w:rPr><w:t>hi</w:t></w:r></w:p></w:body></w:document>"#,
    )]);
    assert_eq!(text(&docx), vec![vec!["hi"]]);

    // 2. render_date_pattern on 'a' followed by multi-byte UTF-8 "a€".
    let styles = r#"<styleSheet><numFmts count="1"><numFmt numFmtId="164" formatCode="yyyy a€"/></numFmts><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="164" applyNumberFormat="1"/></cellXfs></styleSheet>"#;
    let sheet = r#"<worksheet><sheetData><row r="1"><c r="A1" s="1"><v>45000</v></c></row></sheetData></worksheet>"#;
    let xlsx = xlsx_with_styles(styles, sheet);
    let pdf = convert(&xlsx).unwrap();
    let pages = text_from_pdf(&pdf);
    assert_eq!(pages.len(), 1);
}

#[test]
fn h2_docx_gridspan_and_pptx_rowspan_overflow_rejected() {
    // 1. DOCX gridSpan = usize::MAX wrapping col_idx + col_span.
    let docx = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:tbl>
            <w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>
            <w:tr>
                <w:tc><w:p><w:r><w:t>a</w:t></w:r></w:p></w:tc>
                <w:tc><w:tcPr><w:gridSpan w:val="18446744073709551615"/></w:tcPr><w:p><w:r><w:t>b</w:t></w:r></w:p></w:tc>
            </w:tr>
        </w:tbl></w:body></w:document>"#,
    )]);
    assert!(matches!(convert(&docx), Err(Error::Invalid(_))));

    // 2. PPTX rowSpan = usize::MAX wrapping r_idx + row_span.
    let pptx_row = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            r#"<p:sld><p:cSld><p:spTree><p:graphicFrame>
                <p:nvGraphicFramePr><p:cNvPr id="2" name="T"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>
                <p:xfrm><a:off x="0" y="0"/><a:ext cx="4000000" cy="2000000"/></p:xfrm>
                <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">
                    <a:tbl>
                        <a:tblGrid><a:gridCol w="2000000"/></a:tblGrid>
                        <a:tr h="500000"><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>r0</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
                        <a:tr h="500000"><a:tc rowSpan="18446744073709551615"><a:txBody><a:bodyPr/><a:p><a:r><a:t>r1</a:t></a:r></a:p></a:txBody></a:tc></a:tr>
                    </a:tbl>
                </a:graphicData></a:graphic>
            </p:graphicFrame></p:spTree></p:cSld></p:sld>"#,
        ),
    ]);
    assert!(matches!(convert(&pptx_row), Err(Error::Invalid(_))));

    // 3. PPTX gridSpan = usize::MAX wrapping c_idx + col_span.
    let pptx_col = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            r#"<p:sld><p:cSld><p:spTree><p:graphicFrame>
                <p:nvGraphicFramePr><p:cNvPr id="2" name="T"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>
                <p:xfrm><a:off x="0" y="0"/><a:ext cx="4000000" cy="2000000"/></p:xfrm>
                <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">
                    <a:tbl>
                        <a:tblGrid><a:gridCol w="2000000"/><a:gridCol w="2000000"/></a:tblGrid>
                        <a:tr h="500000">
                            <a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>c0</a:t></a:r></a:p></a:txBody></a:tc>
                            <a:tc gridSpan="18446744073709551615"><a:txBody><a:bodyPr/><a:p><a:r><a:t>c1</a:t></a:r></a:p></a:txBody></a:tc>
                        </a:tr>
                    </a:tbl>
                </a:graphicData></a:graphic>
            </p:graphicFrame></p:spTree></p:cSld></p:sld>"#,
        ),
    ]);
    assert!(matches!(convert(&pptx_col), Err(Error::Invalid(_))));
}

#[test]
fn h9_xlsx_axismap_merges_and_print_titles_scaling() {
    // 1. AxisMap O(N log N) sweep-line with 3000 custom rows.
    let mut rows = String::new();
    for i in 1..=3000 {
        let _ = write!(rows, r#"<row r="{i}" ht="15"/>"#);
    }
    let sheet = format!(
        r#"<worksheet><sheetData>{rows}<row r="3001" ht="15"><c r="A3001"><v>42</v></c></row></sheetData></worksheet>"#
    );
    let styles = r#"<styleSheet><cellXfs count="1"><xf numFmtId="0"/></cellXfs></styleSheet>"#;
    let pdf = convert(&xlsx_with_styles(styles, &sheet)).unwrap();
    let pages = text_from_pdf(&pdf);
    assert!(pages.iter().flatten().any(|s| s == "42"));

    // 2. Many non-overlapping vertical merges all starting on row 1 + overlapping merge rejection.
    let mut merge_xml = String::new();
    let col_label = |mut c: u32| -> String {
        let mut s = String::new();
        loop {
            s.push((b'A' + (c % 26) as u8) as char);
            if c < 26 {
                break;
            }
            c = c / 26 - 1;
        }
        s.chars().rev().collect()
    };
    for c in 0..500u32 {
        let cl = col_label(c);
        let _ = write!(merge_xml, r#"<mergeCell ref="{cl}1:{cl}5"/>"#);
    }
    let merge_sheet = format!(
        r#"<worksheet><sheetData><row r="1"><c r="A1"><v>10</v></c></row><row r="2"><c r="A2"><v>99</v></c></row></sheetData><mergeCells>{merge_xml}</mergeCells></worksheet>"#
    );
    let merge_pages = text(&xlsx_with_styles(styles, &merge_sheet));
    assert!(merge_pages.iter().flatten().any(|s| s == "10"));
    assert!(!merge_pages.iter().flatten().any(|s| s == "99"));

    let overlap_sheet = r#"<worksheet><sheetData><row r="1"><c r="A1"><v>1</v></c></row></sheetData><mergeCells><mergeCell ref="A1:C3"/><mergeCell ref="B2:D4"/></mergeCells></worksheet>"#;
    assert!(matches!(
        convert(&xlsx_with_styles(styles, overlap_sheet)),
        Err(Error::Invalid(_))
    ));

    // 3. Print_Titles spanning 16,382 hidden columns + visible col A.
    let mut pt_rows = String::new();
    for r in 1..=60 {
        let _ = write!(
            pt_rows,
            r#"<row r="{r}"><c r="A{r}" t="inlineStr"><is><t>H{r}</t></is></c><c r="XFD{r}"><v>{r}</v></c></row>"#
        );
    }
    let pt_pkg = package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S1" r:id="r1"/></sheets><definedNames><definedName name="_xlnm.Print_Titles" localSheetId="0">'S1'!$A:$XFC</definedName></definedNames></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#,
        ),
        (
            "xl/worksheets/sheet1.xml",
            &format!(
                r#"<worksheet><cols><col min="2" max="16383" hidden="1"/></cols><sheetData>{pt_rows}</sheetData></worksheet>"#
            ),
        ),
    ]);
    let pt_pages = text(&pt_pkg);
    assert!(pt_pages.iter().flatten().any(|s| s == "H1"));
}

#[test]
fn m4_iso_date_extreme_year_and_axis_tolerance_boundary() {
    // 1. ISO date with year = i32::MAX does not overflow day_of_week.
    let styles = r#"<styleSheet><numFmts count="1"><numFmt numFmtId="164" formatCode="yyyy-mm-dd ddd"/></numFmts><cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="164"/></cellXfs></styleSheet>"#;
    let sheet = r#"<worksheet><sheetData><row r="1"><c r="A1" t="d" s="1"><v>2147483647-03-01</v></c></row></sheetData></worksheet>"#;
    let pages = text(&xlsx_with_styles(styles, sheet));
    assert!(pages.iter().flatten().any(|s| s == "2147483647-03-01"));

    // 2. Row height in (page_limit + 1e-6, page_limit + 0.01] at cur_off == 0.0 fits on page 0.
    // Default Letter landscape: page_h = 612, m_top = 36, m_bottom = 36, header_h = 28 => printable_h = 512.0.
    let edge_sheet = r#"<worksheet><sheetData><row r="1" ht="512.005"><c r="A1"><v>77</v></c></row></sheetData></worksheet>"#;
    let edge_pages = text(&xlsx_with_styles(styles, edge_sheet));
    assert_eq!(edge_pages.len(), 1);
    assert!(edge_pages[0].iter().any(|s| s.contains("R1 C1")));
    assert!(edge_pages[0].iter().any(|s| s == "77"));
}

#[test]
fn m10_docx_default_tbl_style_hf_cache_vmerge_and_pbdr() {
    // 1. Default table style must NOT leak onto non-table body paragraphs.
    let styles_xml = r#"<w:styles>
        <w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:rPr><w:sz w:val="20"/></w:rPr></w:style>
        <w:style w:type="table" w:default="1" w:styleId="TableNormal"><w:rPr><w:sz w:val="40"/></w:rPr></w:style>
    </w:styles>"#;
    let doc_xml = r"<w:document><w:body>
        <w:p><w:r><w:t>BodyText</w:t></w:r></w:p>
    </w:body></w:document>";
    let pkg = package(&[
        ("word/document.xml", doc_xml),
        ("word/styles.xml", styles_xml),
    ]);
    let pdf_bytes = convert(&pkg).unwrap();
    let pdf = doc::open_bounded(&pdf_bytes).unwrap();
    let page = pdf.page_ids()[0];
    let mut tf_sizes = Vec::new();
    for id in doc::content_ids(&pdf, page) {
        let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
        for op in parse_content(&doc::decode_strict(stream, 4 << 20).unwrap()).unwrap() {
            if op.operator == b"Tf" {
                tf_sizes.push(op.operands[1].as_f64().unwrap());
            }
        }
    }
    // Normal is 10pt (20 half-pts); TableNormal is 20pt (40 half-pts) and must not apply.
    assert!(
        tf_sizes.iter().all(|&s| (s - 10.0).abs() < 0.01),
        "got {tf_sizes:?}"
    );

    // 2. Multi-page DOCX (270 pages) with 1 header logo + 1 footer logo must reuse cached H/F
    //    without hitting MAX_INLINE_IMAGES = 512.
    let png = quadrant_png();
    let mut body = String::new();
    for i in 0..270 {
        if i == 0 {
            let _ = write!(body, r"<w:p><w:r><w:t>P{i}</w:t></w:r></w:p>");
        } else {
            let _ = write!(
                body,
                r"<w:p><w:pPr><w:pageBreakBefore/></w:pPr><w:r><w:t>P{i}</w:t></w:r></w:p>"
            );
        }
    }
    body.push_str(r#"<w:sectPr><w:headerReference w:type="default" r:id="rHdr"/><w:footerReference w:type="default" r:id="rFtr"/></w:sectPr>"#);
    let hf_img = r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="190500" cy="190500"/><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="rImg"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let hf_pkg = package_bin(&[
        (
            "word/document.xml",
            format!("<w:document><w:body>{body}</w:body></w:document>").as_bytes(),
        ),
        (
            "word/_rels/document.xml.rels",
            br#"<Relationships><Relationship Id="rHdr" Target="header1.xml"/><Relationship Id="rFtr" Target="footer1.xml"/></Relationships>"#,
        ),
        (
            "word/header1.xml",
            format!("<w:hdr>{hf_img}</w:hdr>").as_bytes(),
        ),
        (
            "word/_rels/header1.xml.rels",
            br#"<Relationships><Relationship Id="rImg" Target="media/logo.png"/></Relationships>"#,
        ),
        (
            "word/footer1.xml",
            format!("<w:ftr>{hf_img}</w:ftr>").as_bytes(),
        ),
        (
            "word/_rels/footer1.xml.rels",
            br#"<Relationships><Relationship Id="rImg" Target="media/logo.png"/></Relationships>"#,
        ),
        ("word/media/logo.png", &png),
    ]);
    let hf_pdf = convert_with(
        &hf_pkg,
        &Fonts::default(),
        Limits {
            max_pages: 300,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(page_boxes(&hf_pdf).len(), 270);

    // 3. Staggered transitive vMerge chunk exceeding body height must be rejected.
    // Page body height = 792 - 72 - 72 = 648pt. Each row is 250pt (5000 twips).
    // Individual 2-row vMerge is 500pt (<= 648pt), but staggered 3-row chain is 750pt (> 648pt).
    let stagger_doc = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:tbl>
            <w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="2000"/></w:tblGrid>
            <w:tr><w:trPr><w:trHeight w:val="5000" w:hRule="atLeast"/></w:trPr>
                <w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc>
                <w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc>
            </w:tr>
            <w:tr><w:trPr><w:trHeight w:val="5000" w:hRule="atLeast"/></w:trPr>
                <w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>
                <w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>C</w:t></w:r></w:p></w:tc>
            </w:tr>
            <w:tr><w:trPr><w:trHeight w:val="5000" w:hRule="atLeast"/></w:trPr>
                <w:tc><w:p><w:r><w:t>D</w:t></w:r></w:p></w:tc>
                <w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>
            </w:tr>
        </w:tbl></w:body></w:document>"#,
    )]);
    assert!(matches!(convert(&stagger_doc), Err(Error::Unsupported(_))));

    // 4. vMerge crossing repeated header row into body row must be rejected.
    let hdr_cross_doc = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:tbl>
            <w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>
            <w:tr><w:trPr><w:tblHeader/></w:trPr>
                <w:tc><w:tcPr><w:vMerge w:val="restart"/></w:tcPr><w:p><w:r><w:t>H</w:t></w:r></w:p></w:tc>
            </w:tr>
            <w:tr>
                <w:tc><w:tcPr><w:vMerge/></w:tcPr><w:p/></w:tc>
            </w:tr>
        </w:tbl></w:body></w:document>"#,
    )]);
    assert!(matches!(
        convert(&hdr_cross_doc),
        Err(Error::Unsupported(_))
    ));

    // 5. Body paragraph <w:pBdr> must draw border lines.
    let pbdr_doc = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:p>
            <w:pPr><w:pBdr><w:bottom w:val="single" w:sz="8" w:color="FF0000"/></w:pBdr></w:pPr>
            <w:r><w:t>Bordered</w:t></w:r>
        </w:p></w:body></w:document>"#,
    )]);
    let pbdr_pdf = convert(&pbdr_doc).unwrap();
    let pdf = doc::open_bounded(&pbdr_pdf).unwrap();
    let page = pdf.page_ids()[0];
    let mut has_stroke = false;
    for id in doc::content_ids(&pdf, page) {
        let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
        for op in parse_content(&doc::decode_strict(stream, 4 << 20).unwrap()).unwrap() {
            if op.operator == b"S" {
                has_stroke = true;
            }
        }
    }
    assert!(has_stroke, "expected paragraph border stroke in PDF");
}

#[test]
fn m11_xlsx_number_formats_and_1900_weekday() {
    let styles = r#"<styleSheet>
        <numFmts count="9">
            <numFmt numFmtId="164" formatCode="0.00 USD"/>
            <numFmt numFmtId="165" formatCode="0 ms"/>
            <numFmt numFmtId="166" formatCode="0 days"/>
            <numFmt numFmtId="167" formatCode="0.00;-0.00;"/>
            <numFmt numFmtId="168" formatCode=";;;"/>
            <numFmt numFmtId="169" formatCode="0.00E+00"/>
            <numFmt numFmtId="170" formatCode="0%%"/>
            <numFmt numFmtId="171" formatCode="yyyy-mm-dd ddd"/>
        </numFmts>
        <cellXfs count="12">
            <xf numFmtId="0"/>
            <xf numFmtId="164"/>
            <xf numFmtId="165"/>
            <xf numFmtId="166"/>
            <xf numFmtId="12"/>
            <xf numFmtId="13"/>
            <xf numFmtId="167"/>
            <xf numFmtId="168"/>
            <xf numFmtId="169"/>
            <xf numFmtId="170"/>
            <xf numFmtId="171"/>
        </cellXfs>
    </styleSheet>"#;
    let sheet = r#"<worksheet><sheetData>
        <row r="1">
            <c r="A1" s="1"><v>42.5</v></c>
            <c r="B1" s="2"><v>42.6</v></c>
            <c r="C1" s="3"><v>5</v></c>
        </row>
        <row r="2">
            <c r="A2" s="4"><v>1.5</v></c>
            <c r="B2" s="4"><v>0.25</v></c>
            <c r="C2" s="4"><v>2</v></c>
            <c r="D2" s="5"><v>3.14159</v></c>
        </row>
        <row r="3">
            <c r="A3" s="6"><v>0</v></c>
            <c r="B3" s="7"><v>42</v></c>
            <c r="C3" s="7" t="inlineStr"><is><t>HiddenText</t></is></c>
        </row>
        <row r="4">
            <c r="A4" s="8"><v>9.999</v></c>
            <c r="B4" s="8"><v>5e-324</v></c>
            <c r="C4" s="9"><v>1e307</v></c>
        </row>
        <row r="5">
            <c r="A5" s="10"><v>59</v></c>
        </row>
    </sheetData></worksheet>"#;
    let flat: Vec<String> = text(&xlsx_with_styles(styles, sheet))
        .into_iter()
        .flatten()
        .collect();
    assert!(flat.iter().any(|s| s == "42.50 USD"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "43 ms"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "5 days"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "1 1/2"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "1/4"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "2"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "3 14/99"), "got {flat:?}");
    assert!(
        !flat.iter().any(|s| s == "0"),
        "empty section leaked 0: {flat:?}"
    );
    assert!(!flat.iter().any(|s| s == "42"), ";;; leaked 42: {flat:?}");
    assert!(
        !flat.iter().any(|s| s == "HiddenText"),
        ";;; leaked text: {flat:?}"
    );
    assert!(flat.iter().any(|s| s == "1.00E+01"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "4.94E-324"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "#NUM!"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "1900-02-28 Tue"), "got {flat:?}");
}

#[test]
fn m12_pptx_charts_placeholder_inheritance_showmastersp_and_empty_para() {
    // 1. Line chart with equal large values 1e17 must produce valid finite PDF (no NaN).
    let mut deck = Presentation::new();
    let mut slide = Slide::new();
    slide.add_chart(
        Chart::new(ChartKind::Line, Rect::inches(1.0, 1.0, 5.0, 3.0))
            .categories(["A", "B"])
            .series(Series::new("Big", vec![1e17, 1e17])),
    );
    deck.add_slide(slide).unwrap();
    let chart_pdf = convert(&deck.write().unwrap()).unwrap();
    let pdf = doc::open_bounded(&chart_pdf).unwrap();
    let page = pdf.page_ids()[0];
    for id in doc::content_ids(&pdf, page) {
        let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
        let raw = doc::decode_strict(stream, 4 << 20).unwrap();
        let s = String::from_utf8_lossy(&raw);
        assert!(
            !s.contains("NaN") && !s.contains("inf"),
            "non-finite content stream: {s}"
        );
    }

    // 2. Stacked column chart overflowing 1e308 + 1e308 must be rejected cleanly.
    let mut deck_ov = Presentation::new();
    let mut slide_ov = Slide::new();
    let mut stacked_chart = Chart::new(ChartKind::Column, Rect::inches(1.0, 1.0, 5.0, 3.0))
        .categories(["A"])
        .series(Series::new("S1", vec![1e308]))
        .series(Series::new("S2", vec![1e308]));
    stacked_chart.grouping = Grouping::Stacked;
    slide_ov.add_chart(stacked_chart);
    deck_ov.add_slide(slide_ov).unwrap();
    assert!(matches!(
        convert(&deck_ov.write().unwrap()),
        Err(Error::Invalid(_))
    ));

    // 3. Placeholder <p:ph idx="1"/> omitting type inherits type="body" from layout and gets bodyStyle (28pt, not otherStyle 12pt).
    // 4. Layout showMasterSp="0" hides MasterLogo while keeping LayoutBadge.
    // 5. Empty <a:p/> advances vertical position so Line1 and Line2 have different Y baselines.
    let pptx = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slideMasters/slideMaster1.xml",
            r#"<p:sldMaster><p:cSld><p:spTree>
                <p:sp>
                    <p:nvSpPr><p:cNvPr id="2" name="M"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
                    <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="2000000" cy="500000"/></a:xfrm></p:spPr>
                    <p:txBody><a:bodyPr/><a:p><a:r><a:t>MasterLogo</a:t></a:r></a:p></p:txBody>
                </p:sp>
            </p:spTree></p:cSld>
            <p:txStyles>
                <p:bodyStyle><a:lvl1pPr><a:defRPr sz="2800"/></a:lvl1pPr></p:bodyStyle>
                <p:otherStyle><a:lvl1pPr><a:defRPr sz="1200"/></a:lvl1pPr></p:otherStyle>
            </p:txStyles></p:sldMaster>"#,
        ),
        (
            "ppt/slideLayouts/slideLayout1.xml",
            r#"<p:sldLayout showMasterSp="0"><p:cSld><p:spTree>
                <p:sp>
                    <p:nvSpPr><p:cNvPr id="2" name="L"/><p:cNvSpPr/><p:nvPr/></p:nvSpPr>
                    <p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="2000000" cy="500000"/></a:xfrm></p:spPr>
                    <p:txBody><a:bodyPr/><a:p><a:r><a:t>LayoutBadge</a:t></a:r></a:p></p:txBody>
                </p:sp>
                <p:sp>
                    <p:nvSpPr><p:cNvPr id="3" name="BodyPh"/><p:cNvSpPr/><p:nvPr><p:ph type="body" idx="1"/></p:nvPr></p:nvSpPr>
                    <p:spPr><a:xfrm><a:off x="914400" y="914400"/><a:ext cx="5000000" cy="4000000"/></a:xfrm></p:spPr>
                </p:sp>
            </p:spTree></p:cSld></p:sldLayout>"#,
        ),
        (
            "ppt/slideLayouts/_rels/slideLayout1.xml.rels",
            r#"<Relationships><Relationship Id="rM" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideMaster" Target="../slideMasters/slideMaster1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            r#"<p:sld><p:cSld><p:spTree>
                <p:sp>
                    <p:nvSpPr><p:cNvPr id="4" name="Body"/><p:cNvSpPr/><p:nvPr><p:ph idx="1"/></p:nvPr></p:nvSpPr>
                    <p:spPr/>
                    <p:txBody><a:bodyPr anchor="ctr"/>
                        <a:p><a:r><a:t>Line1</a:t></a:r></a:p>
                        <a:p/>
                        <a:p><a:r><a:t>Line2</a:t></a:r></a:p>
                    </p:txBody>
                </p:sp>
            </p:spTree></p:cSld></p:sld>"#,
        ),
        (
            "ppt/slides/_rels/slide1.xml.rels",
            r#"<Relationships><Relationship Id="rL" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slideLayout" Target="../slideLayouts/slideLayout1.xml"/></Relationships>"#,
        ),
    ]);
    let pptx_pdf = convert(&pptx).unwrap();
    let slide_text: Vec<String> = text_from_pdf(&pptx_pdf).into_iter().flatten().collect();
    assert!(!slide_text.iter().any(|s| s == "MasterLogo"));
    assert!(slide_text.iter().any(|s| s == "LayoutBadge"));

    let pdf = doc::open_bounded(&pptx_pdf).unwrap();
    let page = pdf.page_ids()[0];
    let mut last_size = 0.0;
    let mut last_y = 0.0;
    let mut line1_info = None;
    let mut line2_info = None;
    for id in doc::content_ids(&pdf, page) {
        let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
        for op in parse_content(&doc::decode_strict(stream, 4 << 20).unwrap()).unwrap() {
            match op.operator.as_slice() {
                b"Tf" => last_size = op.operands[1].as_f64().unwrap(),
                b"Tm" => last_y = op.operands[5].as_f64().unwrap(),
                b"Td" => last_y = op.operands[1].as_f64().unwrap(),
                b"Tj" => {
                    let t = String::from_utf8_lossy(op.operands[0].as_str().unwrap());
                    if t == "Line1" {
                        line1_info = Some((last_size, last_y));
                    } else if t == "Line2" {
                        line2_info = Some((last_size, last_y));
                    }
                }
                _ => (),
            }
        }
    }
    let (s1, y1) = line1_info.unwrap();
    let (s2, y2) = line2_info.unwrap();
    assert!(
        (s1 - 28.0).abs() < 0.01 && (s2 - 28.0).abs() < 0.01,
        "expected 28pt bodyStyle, got {s1}, {s2}"
    );
    // Gap between Line1 and Line2 must include the blank paragraph (~2 * 28 * 1.2 = 67.2pt, not 33.6pt).
    assert!(
        y1 - y2 > 55.0,
        "expected blank paragraph gap > 55pt, got {}",
        y1 - y2
    );
}

#[test]
fn l6_pptx_cell_margins_and_numfmt_edge_cases() {
    // 1. Huge PPTX cell margin rejected.
    let pptx = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId id="256" r:id="rId1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Target="slides/slide1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            r#"<p:sld><p:cSld><p:spTree><p:graphicFrame>
                <p:nvGraphicFramePr><p:cNvPr id="2" name="T"/><p:cNvGraphicFramePr/><p:nvPr/></p:nvGraphicFramePr>
                <p:xfrm><a:off x="0" y="0"/><a:ext cx="4000000" cy="2000000"/></p:xfrm>
                <a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/table">
                    <a:tbl>
                        <a:tblGrid><a:gridCol w="2000000"/></a:tblGrid>
                        <a:tr h="500000"><a:tc><a:txBody><a:bodyPr/><a:p><a:r><a:t>hi</a:t></a:r></a:p></a:txBody><a:tcPr marL="18446744073709551615"/></a:tc></a:tr>
                    </a:tbl>
                </a:graphicData></a:graphic>
            </p:graphicFrame></p:spTree></p:cSld></p:sld>"#,
        ),
    ]);
    assert!(matches!(convert(&pptx), Err(Error::Invalid(_))));

    // 2. 1-section `@` text format, escaped `\[Red\]`, and elapsed `[m]:ss` / `[s]`.
    let styles = r#"<styleSheet>
        <numFmts count="4">
            <numFmt numFmtId="164" formatCode="&quot;ID: &quot;@"/>
            <numFmt numFmtId="165" formatCode="0.00 \[Red\]"/>
            <numFmt numFmtId="166" formatCode="[m]:ss"/>
            <numFmt numFmtId="167" formatCode="[s]"/>
        </numFmts>
        <cellXfs count="5">
            <xf numFmtId="0"/>
            <xf numFmtId="164"/>
            <xf numFmtId="165"/>
            <xf numFmtId="166"/>
            <xf numFmtId="167"/>
        </cellXfs>
    </styleSheet>"#;
    let sheet = r#"<worksheet><sheetData>
        <row r="1">
            <c r="A1" s="1" t="inlineStr"><is><t>ABC</t></is></c>
            <c r="B1" s="2"><v>7.5</v></c>
            <c r="C1" s="3"><v>1.5</v></c>
            <c r="D1" s="4"><v>1.5</v></c>
        </row>
    </sheetData></worksheet>"#;
    let flat: Vec<String> = text(&xlsx_with_styles(styles, sheet))
        .into_iter()
        .flatten()
        .collect();
    assert!(flat.iter().any(|s| s == "ID: ABC"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "7.50 [Red]"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "2160:00"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "129600"), "got {flat:?}");
}

#[test]
fn l1_exact_cap_and_cap_plus_one_boundaries() {
    let doc_xml =
        r"<w:document><w:body><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:body></w:document>";
    let docx = package(&[("word/document.xml", doc_xml), ("extra.txt", "pad")]);
    let zip = pdfc_zip::ZipArchive::new(&docx).unwrap();
    let entry_count = zip.len();
    let doc_entry = zip.by_name("word/document.xml").unwrap();
    let part_uncompressed = doc_entry.uncompressed_size as usize;
    let part_compressed = doc_entry.compressed_size;

    // 1. max_zip_entries: exact passes, cap - 1 fails with Error::Limit("ZIP entries").
    assert!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_zip_entries: entry_count,
                ..Limits::default()
            }
        )
        .is_ok()
    );
    assert!(matches!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_zip_entries: entry_count - 1,
                ..Limits::default()
            }
        ),
        Err(Error::Limit("ZIP entries"))
    ));

    // 2. max_parts: 1 part read (`word/document.xml`), exact=1 passes, 0 fails with Error::Limit("Office parts").
    assert!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_parts: 1,
                ..Limits::default()
            }
        )
        .is_ok()
    );
    assert!(matches!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_parts: 0,
                ..Limits::default()
            }
        ),
        Err(Error::Limit("Office parts"))
    ));

    // 3. max_part_bytes: exact passes, exact - 1 fails with Error::Limit("Office part").
    assert!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_part_bytes: part_uncompressed,
                ..Limits::default()
            }
        )
        .is_ok()
    );
    assert!(matches!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_part_bytes: part_uncompressed - 1,
                ..Limits::default()
            }
        ),
        Err(Error::Limit("Office part"))
    ));

    // 4. max_expanded_bytes: exact passes, exact - 1 fails with Error::Limit("expanded package").
    assert!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_expanded_bytes: part_uncompressed,
                ..Limits::default()
            }
        )
        .is_ok()
    );
    assert!(matches!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_expanded_bytes: part_uncompressed - 1,
                ..Limits::default()
            }
        ),
        Err(Error::Limit("expanded package"))
    ));

    // 5. max_compressed_bytes: exact passes, exact - 1 fails with Error::Limit("compressed package work").
    assert!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_compressed_bytes: part_compressed,
                ..Limits::default()
            }
        )
        .is_ok()
    );
    assert!(matches!(
        convert_with(
            &docx,
            &Fonts::default(),
            Limits {
                max_compressed_bytes: part_compressed - 1,
                ..Limits::default()
            }
        ),
        Err(Error::Limit("compressed package work"))
    ));

    // 6. max_cell_text_bytes: single cell with "12345" (5 bytes + 64 overhead = 69 bytes).
    let xlsx = package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S" r:id="r1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="s1.xml"/></Relationships>"#,
        ),
        (
            "xl/s1.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>12345</t></is></c></row></sheetData></worksheet>"#,
        ),
    ]);
    assert!(
        convert_with(
            &xlsx,
            &Fonts::default(),
            Limits {
                max_cell_text_bytes: 69,
                ..Limits::default()
            }
        )
        .is_ok()
    );
    assert!(matches!(
        convert_with(
            &xlsx,
            &Fonts::default(),
            Limits {
                max_cell_text_bytes: 68,
                ..Limits::default()
            }
        ),
        Err(Error::Limit("cell text"))
    ));
}

#[test]
fn meg135_docx_paragraph_trailing_page_break_keeps_bottom_border() {
    let page_has_stroke = |pdf_bytes: &[u8], page_idx: usize| -> bool {
        let pdf = doc::open_bounded(pdf_bytes).unwrap();
        let page = pdf.page_ids()[page_idx];
        doc::content_ids(&pdf, page).into_iter().any(|id| {
            let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
            parse_content(&doc::decode_strict(stream, 4 << 20).unwrap())
                .unwrap()
                .into_iter()
                .any(|op| op.operator == b"S")
        })
    };

    // Paragraph ending with a page break must still render its bottom border on page 0.
    let trailing_br = package(&[(
        "word/document.xml",
        r#"<w:document><w:body>
            <w:p>
                <w:pPr><w:pBdr><w:bottom w:val="single" w:sz="8" w:color="FF0000"/></w:pBdr></w:pPr>
                <w:r><w:t>Before break</w:t><w:br w:type="page"/></w:r>
            </w:p>
            <w:p><w:r><w:t>Next page</w:t></w:r></w:p>
        </w:body></w:document>"#,
    )]);
    let pdf_bytes = convert(&trailing_br).unwrap();
    assert!(
        page_has_stroke(&pdf_bytes, 0),
        "expected bottom border stroke on page 0 when paragraph ends with page break"
    );
    assert!(
        !page_has_stroke(&pdf_bytes, 1),
        "did not expect border stroke on page 1"
    );

    // Paragraph with content both before and after a page break draws bottom border only on page 1.
    let mid_br = package(&[(
        "word/document.xml",
        r#"<w:document><w:body>
            <w:p>
                <w:pPr><w:pBdr><w:bottom w:val="single" w:sz="8" w:color="FF0000"/></w:pBdr></w:pPr>
                <w:r><w:t>Part one</w:t><w:br w:type="page"/><w:t>Part two</w:t></w:r>
            </w:p>
        </w:body></w:document>"#,
    )]);
    let mid_pdf = convert(&mid_br).unwrap();
    assert!(
        !page_has_stroke(&mid_pdf, 0),
        "bottom border should not draw before mid-paragraph page break"
    );
    assert!(
        page_has_stroke(&mid_pdf, 1),
        "bottom border should draw on the final segment after mid-paragraph page break"
    );
}

#[test]
fn meg135_xlsx_elapsed_seconds_with_fractions() {
    let styles = r#"<styleSheet>
        <numFmts count="2">
            <numFmt numFmtId="164" formatCode="[s].0"/>
            <numFmt numFmtId="165" formatCode="[ss].00"/>
        </numFmts>
        <cellXfs count="3">
            <xf numFmtId="0"/>
            <xf numFmtId="164"/>
            <xf numFmtId="165"/>
        </cellXfs>
    </styleSheet>"#;
    let sheet = r#"<worksheet><sheetData>
        <row r="1">
            <c r="A1" s="1"><v>1.5</v></c>
            <c r="B1" s="2"><v>1.5</v></c>
        </row>
    </sheetData></worksheet>"#;
    let flat: Vec<String> = text(&xlsx_with_styles(styles, sheet))
        .into_iter()
        .flatten()
        .collect();
    assert!(flat.iter().any(|s| s == "129600.0"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "129600.00"), "got {flat:?}");
}

#[test]
fn meg135_xlsx_fraction_zero_denominator_placeholder() {
    let styles = r##"<styleSheet>
        <numFmts count="4">
            <numFmt numFmtId="164" formatCode="# 0/0"/>
            <numFmt numFmtId="165" formatCode="# 00/00"/>
            <numFmt numFmtId="166" formatCode="0/0"/>
            <numFmt numFmtId="167" formatCode="# ?/10"/>
        </numFmts>
        <cellXfs count="5">
            <xf numFmtId="0"/>
            <xf numFmtId="164"/>
            <xf numFmtId="165"/>
            <xf numFmtId="166"/>
            <xf numFmtId="167"/>
        </cellXfs>
    </styleSheet>"##;
    let sheet = r#"<worksheet><sheetData>
        <row r="1">
            <c r="A1" s="1"><v>1.5</v></c>
            <c r="B1" s="2"><v>1.25</v></c>
            <c r="C1" s="3"><v>1.5</v></c>
            <c r="D1" s="4"><v>1.5</v></c>
        </row>
    </sheetData></worksheet>"#;
    let flat: Vec<String> = text(&xlsx_with_styles(styles, sheet))
        .into_iter()
        .flatten()
        .collect();
    assert!(flat.iter().any(|s| s == "1 1/2"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "1 1/4"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "3/2"), "got {flat:?}");
    assert!(flat.iter().any(|s| s == "1 5/10"), "got {flat:?}");
}

#[test]
fn meg125_tiny_row_heights_are_floored_for_print_titles() {
    // 2,000 empty title rows of ht="1e-6": before the fix they summed to 0.002 pt and
    // passed the oversized-titles check. Floored to 4 pt they sum to 8,000 pt > 512 - 16,
    // so the oversized-titles check rejects them.
    let mut rows = String::new();
    for r in 1..=2000 {
        let _ = write!(rows, r#"<row r="{r}" ht="1e-6"/>"#);
    }
    let body = r#"<row r="2001"><c r="A2001"><v>1</v></c></row>"#;
    let titles = |rows: &str, last: u32| {
        package(&[
            (
                "xl/workbook.xml",
                &format!(
                    r#"<workbook><sheets><sheet name="S1" r:id="r1"/></sheets><definedNames><definedName name="_xlnm.Print_Titles" localSheetId="0">'S1'!$1:${last}</definedName></definedNames></workbook>"#
                ),
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="r1" Target="worksheets/sheet1.xml"/></Relationships>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                &format!(
                    r#"<worksheet><sheetData>{rows}{body}</sheetData><rowBreaks><brk id="2000" man="1"/></rowBreaks></worksheet>"#
                ),
            ),
        ])
    };
    assert!(matches!(
        convert(&titles(&rows, 2000)),
        Err(Error::Unsupported("oversized print titles"))
    ));

    // Control: three tiny title rows (12 pt after flooring) plus a normal header row
    // still repeat on the next page.
    let mut few = String::new();
    for r in 1..=3 {
        let _ = write!(few, r#"<row r="{r}" ht="1e-6"/>"#);
    }
    few.push_str(r#"<row r="4"><c r="A4" t="inlineStr"><is><t>T4</t></is></c></row>"#);
    let pages = text(&titles(&few, 4));
    assert!(pages.len() >= 2, "got {pages:?}");
    assert!(
        pages.iter().skip(1).any(|p| p.contains(&"T4".to_owned())),
        "expected repeated title on later page, got {pages:?}"
    );
    assert!(
        pages.last().unwrap().contains(&"1".to_owned()),
        "got {pages:?}"
    );

    // A single tiny-height row alongside a normal row still converts and renders.
    let styles = r#"<styleSheet><cellXfs count="1"><xf numFmtId="0"/></cellXfs></styleSheet>"#;
    let tiny = r#"<worksheet><sheetData><row r="1" ht="1e-6"/><row r="2"><c r="A2"><v>55</v></c></row></sheetData></worksheet>"#;
    assert!(
        text(&xlsx_with_styles(styles, tiny))
            .iter()
            .flatten()
            .any(|s| s == "55")
    );
}

#[test]
fn unsupported_inputs_fail_with_named_reasons() {
    let omath = package(&[(
        "word/document.xml",
        "<w:document><w:body><w:p><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:p></w:body></w:document>",
    )]);
    assert!(matches!(
        convert(&omath),
        Err(Error::Unsupported(m)) if m == "Office object or revision"
    ));

    let alt_chunk = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:altChunk r:id="r1"/></w:body></w:document>"#,
    )]);
    assert!(matches!(
        convert(&alt_chunk),
        Err(Error::Unsupported(m)) if m == "Office object or revision"
    ));

    let cust_geom = package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId id="256" r:id="r1"/></p:sldIdLst><p:sldSz cx="9144000" cy="6858000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="slides/slide1.xml"/></Relationships>"#,
        ),
        (
            "ppt/slides/slide1.xml",
            r#"<p:sld><p:cSld><p:spTree><p:sp><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm><a:custGeom/></p:spPr></p:sp></p:spTree></p:cSld></p:sld>"#,
        ),
    ]);
    assert!(matches!(
        convert(&cust_geom),
        Err(Error::Unsupported(m)) if m == "custom shape geometry"
    ));

    let vanish = package(&[(
        "word/document.xml",
        "<w:document><w:body><w:p><w:r><w:rPr><w:vanish/></w:rPr><w:t>secret</w:t></w:r></w:p></w:body></w:document>",
    )]);
    assert!(matches!(
        convert(&vanish),
        Err(Error::Unsupported(m)) if m == "Office object or revision"
    ));

    let macros = package(&[
        (
            "word/document.xml",
            "<w:document><w:body><w:p><w:r><w:t>hi</w:t></w:r></w:p></w:body></w:document>",
        ),
        ("word/vbaProject.bin", "macro"),
    ]);
    assert!(matches!(
        convert(&macros),
        Err(Error::Unsupported(m)) if m == "macros"
    ));
}

#[test]
fn word_tracked_changes_and_fields() {
    // 1. w:ins shown, w:del dropped (including delText and nested drawings), rPrChange ignored.
    let doc = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:p>
            <w:pPr><w:pPrChange w:id="1"/></w:pPr>
            <w:r><w:rPr><w:rPrChange w:id="2"/></w:rPr><w:t>A</w:t></w:r>
            <w:ins><w:r><w:t>B</w:t></w:r></w:ins>
            <w:del><w:r><w:delText>X</w:delText><w:drawing><wp:anchor/></w:drawing></w:r></w:del>
            <w:r><w:t>C</w:t></w:r>
        </w:p></w:body></w:document>"#,
    )]);
    let pages = text(&doc);
    assert_eq!(pages, vec![vec!["ABC"]]);
    assert!(!pages[0].iter().any(|s| s.contains('X')));

    // Same revision tag in an XLSX shared string is still rejected.
    let xlsx_rev = package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="S" r:id="r1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="r1" Target="worksheets/s1.xml"/></Relationships>"#,
        ),
        (
            "xl/sharedStrings.xml",
            "<sst><si><ins><r><t>B</t></r></ins></si></sst>",
        ),
        (
            "xl/worksheets/s1.xml",
            r#"<worksheet><sheetData><row><c r="A1" t="s"><v>0</v></c></row></sheetData></worksheet>"#,
        ),
    ]);
    assert!(matches!(
        convert(&xlsx_rev),
        Err(Error::Unsupported("Office object or revision"))
    ));

    // 2. moveFrom / moveTo: moved text appears once at moveTo position.
    let moved = package(&[(
        "word/document.xml",
        "<w:document><w:body><w:p>
            <w:r><w:t>start </w:t></w:r>
            <w:moveFrom><w:r><w:t>MOVED</w:t></w:r></w:moveFrom>
            <w:r><w:t>mid </w:t></w:r>
            <w:moveTo><w:r><w:t>MOVED</w:t></w:r></w:moveTo>
        </w:p></w:body></w:document>",
    )]);
    assert_eq!(text(&moved), vec![vec!["start mid MOVED"]]);

    // 3. Table rows with trPr/del absent and trPr/ins present.
    let tbl = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:tbl>
            <w:tblGrid><w:gridCol w:w="2880"/></w:tblGrid>
            <w:tr><w:trPr><w:del/></w:trPr><w:tc><w:p><w:r><w:t>DeletedRow</w:t></w:r></w:p></w:tc></w:tr>
            <w:tr><w:trPr><w:ins/></w:trPr><w:tc><w:p><w:r><w:t>InsertedRow</w:t></w:r></w:p></w:tc></w:tr>
        </w:tbl></w:body></w:document>"#,
    )]);
    let tbl_pages = text(&tbl);
    assert_eq!(tbl_pages, vec![vec!["InsertedRow"]]);

    // 4. fldSimple DATE renders its cached run.
    let date_fld = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:p>
            <w:fldSimple w:instr="DATE"><w:r><w:t>1 Jan</w:t></w:r></w:fldSimple>
        </w:p></w:body></w:document>"#,
    )]);
    assert_eq!(text(&date_fld), vec![vec!["1 Jan"]]);

    // 5. Footer PAGE field on 3-page document (default start=1, and start=5).
    let make_page_doc = |pg_num_type: &str, footer_xml: &str| {
        package(&[
            (
                "word/document.xml",
                &format!(
                    r#"<w:document xmlns:w="w" xmlns:r="r"><w:body>
                        <w:p><w:r><w:t>P1</w:t><w:br w:type="page"/><w:t>P2</w:t><w:br w:type="page"/><w:t>P3</w:t></w:r></w:p>
                        <w:sectPr><w:footerReference w:type="default" r:id="rFtr"/>{pg_num_type}</w:sectPr>
                    </w:body></w:document>"#
                ),
            ),
            (
                "word/_rels/document.xml.rels",
                r#"<Relationships><Relationship Id="rFtr" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/></Relationships>"#,
            ),
            ("word/footer1.xml", footer_xml),
        ])
    };

    let simple_ftr = r#"<w:ftr><w:p><w:fldSimple w:instr=" PAGE "><w:r><w:t>99</w:t></w:r></w:fldSimple></w:p></w:ftr>"#;
    let p_default = text(&make_page_doc("", simple_ftr));
    assert_eq!(p_default.len(), 3);
    assert!(
        p_default[0].contains(&"1".to_owned()),
        "got {:?}",
        p_default[0]
    );
    assert!(
        p_default[1].contains(&"2".to_owned()),
        "got {:?}",
        p_default[1]
    );
    assert!(
        p_default[2].contains(&"3".to_owned()),
        "got {:?}",
        p_default[2]
    );

    let complex_ftr = r#"<w:ftr><w:p>
        <w:r><w:fldChar w:fldCharType="begin"/></w:r>
        <w:r><w:instrText> page </w:instrText></w:r>
        <w:r><w:fldChar w:fldCharType="separate"/></w:r>
        <w:r><w:t>0</w:t></w:r>
        <w:r><w:fldChar w:fldCharType="end"/></w:r>
    </w:p></w:ftr>"#;
    let p_start5 = text(&make_page_doc(r#"<w:pgNumType w:start="5"/>"#, complex_ftr));
    assert_eq!(p_start5.len(), 3);
    assert!(
        p_start5[0].contains(&"5".to_owned()),
        "got {:?}",
        p_start5[0]
    );
    assert!(
        p_start5[1].contains(&"6".to_owned()),
        "got {:?}",
        p_start5[1]
    );
    assert!(
        p_start5[2].contains(&"7".to_owned()),
        "got {:?}",
        p_start5[2]
    );

    // 6. Field limits: 1,024 instrText bytes OK, 1,025 Limit; 64 nested fields OK, 65 Limit.
    let instr_doc = |n: usize| {
        let s = "A".repeat(n);
        package(&[(
            "word/document.xml",
            &format!(
                r#"<w:document><w:body><w:p>
                    <w:r><w:fldChar w:fldCharType="begin"/></w:r>
                    <w:r><w:instrText>{s}</w:instrText></w:r>
                    <w:r><w:fldChar w:fldCharType="separate"/></w:r>
                    <w:r><w:t>ok</w:t></w:r>
                    <w:r><w:fldChar w:fldCharType="end"/></w:r>
                </w:p></w:body></w:document>"#
            ),
        )])
    };
    assert!(convert(&instr_doc(1024)).is_ok());
    assert!(matches!(
        convert(&instr_doc(1025)),
        Err(Error::Limit("field instruction"))
    ));

    let nest_doc = |depth: usize| {
        let mut runs = String::new();
        for _ in 0..depth {
            runs.push_str(r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r>"#);
        }
        for _ in 0..depth {
            runs.push_str(r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#);
        }
        package(&[(
            "word/document.xml",
            &format!("<w:document><w:body><w:p>{runs}</w:p></w:body></w:document>"),
        )])
    };
    assert!(convert(&nest_doc(64)).is_ok());
    assert!(matches!(
        convert(&nest_doc(65)),
        Err(Error::Limit("field nesting"))
    ));
}

#[test]
fn word_anchored_pictures() {
    let png = quadrant_png();
    let rels = br#"<Relationships><Relationship Id="rImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/img.png"/></Relationships>"#;

    let make_doc = |body_xml: &str| {
        let doc = format!(
            r#"<w:document xmlns:w="w" xmlns:r="r" xmlns:wp="wp" xmlns:a="a" xmlns:pic="pic"><w:body>{body_xml}</w:body></w:document>"#
        );
        package_bin(&[
            ("word/document.xml", doc.as_bytes()),
            ("word/_rels/document.xml.rels", rels),
            ("word/media/img.png", &png),
        ])
    };

    let anchor_xml = |behind: &str, wrap: &str, pos_h: &str, pos_v: &str, w_pt: u64, h_pt: u64| {
        let cx = w_pt * 12700;
        let cy = h_pt * 12700;
        format!(
            r#"<w:drawing><wp:anchor behindDoc="{behind}">
                {pos_h}
                {pos_v}
                <wp:extent cx="{cx}" cy="{cy}"/>
                {wrap}
                <a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="rImg"/></pic:blipFill></pic:pic></a:graphicData></a:graphic>
            </wp:anchor></w:drawing>"#
        )
    };

    let parse_page_ops = |pdf_bytes: &[u8]| {
        let pdf = doc::open_bounded(pdf_bytes).unwrap();
        let page = pdf.page_ids()[0];
        let mut ops = Vec::new();
        for id in doc::content_ids(&pdf, page) {
            let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
            ops.extend(parse_content(&doc::decode_strict(stream, 4 << 20).unwrap()).unwrap());
        }
        ops
    };

    let extract_text_positions = |pdf_bytes: &[u8]| -> Vec<(String, f64, f64)> {
        let ops = parse_page_ops(pdf_bytes);
        let mut cur = (0.0, 0.0);
        let mut out = Vec::new();
        for op in ops {
            if op.operator == b"BT" {
                cur = (0.0, 0.0);
            } else if op.operator == b"Tm" && op.operands.len() == 6 {
                cur = (
                    op.operands[4].as_f64().unwrap(),
                    op.operands[5].as_f64().unwrap(),
                );
            } else if op.operator == b"Td" && op.operands.len() == 2 {
                cur = (
                    cur.0 + op.operands[0].as_f64().unwrap(),
                    cur.1 + op.operands[1].as_f64().unwrap(),
                );
            } else if op.operator == b"Tj" {
                let s = String::from_utf8_lossy(op.operands[0].as_str().unwrap()).into_owned();
                out.push((s, cur.0, cur.1));
            }
        }
        out
    };

    let extract_image_cms = |pdf_bytes: &[u8]| -> Vec<[f64; 6]> {
        let ops = parse_page_ops(pdf_bytes);
        let mut last_cm = None;
        let mut out = Vec::new();
        for op in ops {
            if op.operator == b"cm" && op.operands.len() == 6 {
                last_cm = Some([
                    op.operands[0].as_f64().unwrap(),
                    op.operands[1].as_f64().unwrap(),
                    op.operands[2].as_f64().unwrap(),
                    op.operands[3].as_f64().unwrap(),
                    op.operands[4].as_f64().unwrap(),
                    op.operands[5].as_f64().unwrap(),
                ]);
            } else if op.operator == b"Do"
                && let Some(cm) = last_cm.take()
            {
                out.push(cm);
            }
        }
        out
    };

    // 1. Page-relative wrapNone anchor at (72, 72) with size 60x40: cm origin is (72, 792 - 72 - 40).
    // Body text positions match a document without the anchor.
    let plain_pdf = convert(&make_doc(
        "<w:p><w:r><w:t>Hello</w:t></w:r></w:p><w:p><w:r><w:t>World</w:t></w:r></w:p>",
    ))
    .unwrap();
    let wrap_none = anchor_xml(
        "0",
        "<wp:wrapNone/>",
        r#"<wp:positionH relativeFrom="page"><wp:posOffset>914400</wp:posOffset></wp:positionH>"#,
        r#"<wp:positionV relativeFrom="page"><wp:posOffset>914400</wp:posOffset></wp:positionV>"#,
        60,
        40,
    );
    let anchored_pdf = convert(&make_doc(&format!(
        "<w:p><w:r>{wrap_none}<w:t>Hello</w:t></w:r></w:p><w:p><w:r><w:t>World</w:t></w:r></w:p>"
    )))
    .unwrap();
    let cms = extract_image_cms(&anchored_pdf);
    assert_eq!(cms.len(), 1);
    assert!((cms[0][4] - 72.0).abs() < 0.1, "cm={:?}", cms[0]);
    assert!(
        (cms[0][5] - (792.0 - 72.0 - 40.0)).abs() < 0.1,
        "cm={:?}",
        cms[0]
    );
    assert_eq!(
        extract_text_positions(&plain_pdf),
        extract_text_positions(&anchored_pdf)
    );

    // 2. wrapTopAndBottom: paragraph after anchor moves down by h (40 pt).
    let wrap_tb = anchor_xml(
        "0",
        "<wp:wrapTopAndBottom/>",
        r#"<wp:positionH relativeFrom="margin"><wp:posOffset>0</wp:posOffset></wp:positionH>"#,
        r#"<wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV>"#,
        60,
        40,
    );
    let tb_pdf = convert(&make_doc(&format!(
        "<w:p><w:r>{wrap_tb}<w:t>Hello</w:t></w:r></w:p><w:p><w:r><w:t>World</w:t></w:r></w:p>"
    )))
    .unwrap();
    let plain_pos = extract_text_positions(&plain_pdf);
    let tb_pos = extract_text_positions(&tb_pdf);
    assert_eq!(plain_pos[0].2, tb_pos[0].2);
    assert!(
        ((plain_pos[1].2 - tb_pos[1].2) - 40.0).abs() < 0.1,
        "plain={:?} tb={:?}",
        plain_pos[1],
        tb_pos[1]
    );

    // 3. behindDoc="1": Do comes before the first Tj on that page.
    let behind = anchor_xml(
        "1",
        "<wp:wrapNone/>",
        r#"<wp:positionH relativeFrom="page"><wp:posOffset>914400</wp:posOffset></wp:positionH>"#,
        r#"<wp:positionV relativeFrom="page"><wp:posOffset>914400</wp:posOffset></wp:positionV>"#,
        60,
        40,
    );
    let behind_pdf = convert(&make_doc(&format!(
        "<w:p><w:r><w:t>Foreground</w:t>{behind}</w:r></w:p>"
    )))
    .unwrap();
    let ops = parse_page_ops(&behind_pdf);
    let first_do = ops.iter().position(|o| o.operator == b"Do").unwrap();
    let first_tj = ops.iter().position(|o| o.operator == b"Tj").unwrap();
    assert!(
        first_do < first_tj,
        "expected Do ({first_do}) before Tj ({first_tj})"
    );

    // 4. align center horizontally in margin box (±0.5 pt): margin_left=54, body_w=504, w=100 -> x = 54 + (504-100)/2 = 256.
    let centered = anchor_xml(
        "0",
        "<wp:wrapNone/>",
        r#"<wp:positionH relativeFrom="margin"><wp:align>center</wp:align></wp:positionH>"#,
        r#"<wp:positionV relativeFrom="margin"><wp:posOffset>0</wp:posOffset></wp:positionV>"#,
        100,
        40,
    );
    let center_pdf = convert(&make_doc(&format!(
        "<w:p><w:r>{centered}<w:t>Hi</w:t></w:r></w:p>"
    )))
    .unwrap();
    let c_cms = extract_image_cms(&center_pdf);
    assert!((c_cms[0][4] - 256.0).abs() <= 0.5, "cm={:?}", c_cms[0]);

    // 5. Unsupported relativeFrom="leftMargin".
    let bad_rel = anchor_xml(
        "0",
        "<wp:wrapNone/>",
        r#"<wp:positionH relativeFrom="leftMargin"><wp:posOffset>0</wp:posOffset></wp:positionH>"#,
        r#"<wp:positionV relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionV>"#,
        60,
        40,
    );
    assert!(matches!(
        convert(&make_doc(&format!("<w:p><w:r>{bad_rel}</w:r></w:p>"))),
        Err(Error::Unsupported("anchor position"))
    ));

    // 6. Image extending past the page.
    let outside = anchor_xml(
        "0",
        "<wp:wrapNone/>",
        r#"<wp:positionH relativeFrom="page"><wp:posOffset>7620000</wp:posOffset></wp:positionH>"#,
        r#"<wp:positionV relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionV>"#,
        60,
        40,
    );
    assert!(matches!(
        convert(&make_doc(&format!("<w:p><w:r>{outside}</w:r></w:p>"))),
        Err(Error::Unsupported("anchored image outside page"))
    ));

    // 7. 512 total images (inline + anchored) OK, 513 -> Limit("inline images").
    let inline_one = r#"<w:drawing><wp:inline><wp:extent cx="127000" cy="127000"/><a:graphic><a:graphicData><pic:pic><pic:blipFill><a:blip r:embed="rImg"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing>"#;
    let anchored_one = anchor_xml(
        "0",
        "<wp:wrapNone/>",
        r#"<wp:positionH relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionH>"#,
        r#"<wp:positionV relativeFrom="page"><wp:posOffset>0</wp:posOffset></wp:positionV>"#,
        10,
        10,
    );
    let build_many = |n_inline: usize, n_anchored: usize| {
        let mut body = String::from("<w:p><w:r>");
        for _ in 0..n_inline {
            body.push_str(inline_one);
        }
        for _ in 0..n_anchored {
            body.push_str(&anchored_one);
        }
        body.push_str("</w:r></w:p>");
        make_doc(&body)
    };
    let limits = Limits {
        max_parts: 2048,
        ..Limits::DEFAULT
    };
    assert!(convert_with(&build_many(256, 256), &Fonts::new(), limits).is_ok());
    assert!(matches!(
        convert_with(&build_many(256, 257), &Fonts::new(), limits),
        Err(Error::Limit("inline images"))
    ));
}

#[test]
fn word_nested_tables() {
    // 1. 2x2 outer table with borders; cell (1,1) contains a 2x1 nested table with "x" and "y".
    let nested_doc = package(&[(
        "word/document.xml",
        r#"<w:document><w:body><w:tbl>
            <w:tblPr><w:tblBorders>
                <w:top w:val="single" w:sz="4" w:color="000000"/>
                <w:bottom w:val="single" w:sz="4" w:color="000000"/>
                <w:left w:val="single" w:sz="4" w:color="000000"/>
                <w:right w:val="single" w:sz="4" w:color="000000"/>
                <w:insideH w:val="single" w:sz="4" w:color="000000"/>
                <w:insideV w:val="single" w:sz="4" w:color="000000"/>
            </w:tblBorders></w:tblPr>
            <w:tblGrid><w:gridCol w:w="2880"/><w:gridCol w:w="2880"/></w:tblGrid>
            <w:tr>
                <w:tc><w:p><w:r><w:t>r0c0</w:t></w:r></w:p></w:tc>
                <w:tc><w:p><w:r><w:t>r0c1</w:t></w:r></w:p></w:tc>
            </w:tr>
            <w:tr>
                <w:tc><w:p><w:r><w:t>r1c0</w:t></w:r></w:p></w:tc>
                <w:tc>
                    <w:tbl>
                        <w:tblGrid><w:gridCol w:w="2000"/></w:tblGrid>
                        <w:tr><w:tc><w:p><w:r><w:t>x</w:t></w:r></w:p></w:tc></w:tr>
                        <w:tr><w:tc><w:p><w:r><w:t>y</w:t></w:r></w:p></w:tc></w:tr>
                    </w:tbl>
                </w:tc>
            </w:tr>
        </w:tbl></w:body></w:document>"#,
    )]);
    let pdf_bytes = convert(&nested_doc).unwrap();
    let pages = text_from_pdf(&pdf_bytes);
    assert_eq!(pages.len(), 1);
    assert!(pages[0].contains(&"x".to_owned()), "got {:?}", pages[0]);
    assert!(pages[0].contains(&"y".to_owned()), "got {:?}", pages[0]);

    // Verify "x" and "y" are positioned inside outer cell (1,1)'s border bounds.
    // Outer table: x0=54, col0=144, col1=144 => cell (1,1) x in [198, 342].
    let pdf = doc::open_bounded(&pdf_bytes).unwrap();
    let page = pdf.page_ids()[0];
    let mut ops = Vec::new();
    for id in doc::content_ids(&pdf, page) {
        let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
        ops.extend(parse_content(&doc::decode_strict(stream, 4 << 20).unwrap()).unwrap());
    }
    let mut cell11_y_bounds: Option<(f64, f64)> = None;
    let mut cur_m = (0.0, 0.0);
    let mut cur_t = (0.0, 0.0);
    let mut pos_x = None;
    let mut pos_y = None;
    for op in &ops {
        if op.operator == b"m" && op.operands.len() == 2 {
            cur_m = (
                op.operands[0].as_f64().unwrap(),
                op.operands[1].as_f64().unwrap(),
            );
        } else if op.operator == b"l" && op.operands.len() == 2 {
            let l = (
                op.operands[0].as_f64().unwrap(),
                op.operands[1].as_f64().unwrap(),
            );
            // Left border of cell (1,1) is vertical at x=198.0
            if (cur_m.0 - 198.0).abs() < 0.5 && (l.0 - 198.0).abs() < 0.5 {
                let y_lo = cur_m.1.min(l.1);
                let y_hi = cur_m.1.max(l.1);
                // Pick the lower row (row 1) border.
                cell11_y_bounds = Some(match cell11_y_bounds {
                    Some((prev_lo, prev_hi)) if prev_lo < y_lo => (prev_lo, prev_hi),
                    _ => (y_lo, y_hi),
                });
            }
        } else if op.operator == b"BT" {
            cur_t = (0.0, 0.0);
        } else if op.operator == b"Td" && op.operands.len() == 2 {
            cur_t = (
                cur_t.0 + op.operands[0].as_f64().unwrap(),
                cur_t.1 + op.operands[1].as_f64().unwrap(),
            );
        } else if op.operator == b"Tj" {
            let s = String::from_utf8_lossy(op.operands[0].as_str().unwrap());
            if s == "x" {
                pos_x = Some(cur_t);
            } else if s == "y" {
                pos_y = Some(cur_t);
            }
        }
    }
    let (y_lo, y_hi) = cell11_y_bounds.unwrap();
    let px = pos_x.unwrap();
    let py = pos_y.unwrap();
    assert!(px.0 > 198.0 && px.0 < 342.0, "px={px:?}");
    assert!(py.0 > 198.0 && py.0 < 342.0, "py={py:?}");
    assert!(
        px.1 > y_lo && px.1 < y_hi,
        "px={px:?} bounds=({y_lo},{y_hi})"
    );
    assert!(
        py.1 > y_lo && py.1 < y_hi,
        "py={py:?} bounds=({y_lo},{y_hi})"
    );
    assert!(px.1 > py.1, "expected x above y: px={px:?} py={py:?}");

    // 2. Depth 3 is Ok, depth 4 gives Err(Limit("table nesting")).
    let nested_depth = |depth: usize| {
        let mut inner = String::from("<w:p><w:r><w:t>deep</w:t></w:r></w:p>");
        for _ in 0..depth {
            inner = format!("<w:tbl><w:tr><w:tc>{inner}</w:tc></w:tr></w:tbl>");
        }
        package(&[(
            "word/document.xml",
            &format!("<w:document><w:body>{inner}</w:body></w:document>"),
        )])
    };
    assert!(convert(&nested_depth(3)).is_ok());
    assert!(matches!(
        convert(&nested_depth(4)),
        Err(Error::Limit("table nesting"))
    ));

    // 3. Nested table taller than a page gives Err(Unsupported("oversized table cell")).
    let mut tall_rows = String::new();
    for _ in 0..80 {
        tall_rows.push_str(
            r#"<w:tr><w:trPr><w:trHeight w:val="360"/></w:trPr><w:tc><w:p><w:r><w:t>row</w:t></w:r></w:p></w:tc></w:tr>"#,
        );
    }
    let oversized = package(&[(
        "word/document.xml",
        &format!(
            "<w:document><w:body><w:tbl><w:tr><w:tc><w:tbl>{tall_rows}</w:tbl></w:tc></w:tr></w:tbl></w:body></w:document>"
        ),
    )]);
    assert!(matches!(
        convert(&oversized),
        Err(Error::Unsupported("oversized table cell"))
    ));
}

#[test]
fn spreadsheet_overflow_spill_and_truncation() {
    let make_xlsx = |sheet_xml: &str| {
        package(&[
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="S" r:id="r1"/></sheets></workbook>"#,
            ),
            (
                "xl/_rels/workbook.xml.rels",
                r#"<Relationships><Relationship Id="r1" Target="worksheets/s1.xml"/></Relationships>"#,
            ),
            ("xl/worksheets/s1.xml", sheet_xml),
        ])
    };

    let extract_text_ops = |pdf_bytes: &[u8]| -> Vec<(String, f64, f64, f64)> {
        let pdf = doc::open_bounded(pdf_bytes).unwrap();
        let page = pdf.page_ids()[0];
        let mut cur_pos = (0.0, 0.0);
        let mut cur_size = 0.0;
        let mut out = Vec::new();
        for id in doc::content_ids(&pdf, page) {
            let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
            for op in parse_content(&doc::decode_strict(stream, 4 << 20).unwrap()).unwrap() {
                if op.operator == b"BT" {
                    cur_pos = (0.0, 0.0);
                } else if op.operator == b"Tf" && op.operands.len() == 2 {
                    cur_size = op.operands[1].as_f64().unwrap();
                } else if op.operator == b"Td" && op.operands.len() == 2 {
                    cur_pos = (
                        cur_pos.0 + op.operands[0].as_f64().unwrap(),
                        cur_pos.1 + op.operands[1].as_f64().unwrap(),
                    );
                } else if op.operator == b"Tj" {
                    let s = String::from_utf8_lossy(op.operands[0].as_str().unwrap()).into_owned();
                    out.push((s, cur_pos.0, cur_pos.1, cur_size));
                }
            }
        }
        out
    };

    // 1. A1 holds a 200-char string, B1:D1 empty, E1 holds "STOP".
    // Narrow columns (width=8 -> ~42 pt each): A1..D1 = 168 pt, E1 starts at margin_left + 168.
    // 200 'W' chars at 4pt in Helvetica (~3.78 pt/char) = 756 pt > 168 pt, so it spills through D1 and truncates before E1.
    let long_str = "W".repeat(200);
    let sheet1 = format!(
        r#"<worksheet>
            <cols><col min="1" max="5" width="8" customWidth="1"/></cols>
            <sheetData><row r="1">
                <c r="A1" t="inlineStr"><is><t>{long_str}</t></is></c>
                <c r="E1" t="inlineStr"><is><t>STOP</t></is></c>
            </row></sheetData>
        </worksheet>"#
    );
    let pdf1 = convert(&make_xlsx(&sheet1)).unwrap();
    let ops1 = extract_text_ops(&pdf1);
    let a1_op = ops1.iter().find(|(s, ..)| s.starts_with("WW")).unwrap();
    let e1_op = ops1.iter().find(|(s, ..)| s == "STOP").unwrap();
    assert!(long_str.starts_with(&a1_op.0), "not a prefix: {}", a1_op.0);
    assert!(a1_op.0.len() < long_str.len(), "expected truncation");
    // Must have spilled past A1 alone (A1 inner_w is ~36pt -> <=9 'W' at 4pt; spilled ~162pt -> ~42 'W').
    assert!(
        a1_op.0.len() > 20,
        "expected spill through D1, got len {}",
        a1_op.0.len()
    );
    let a1_w = pdfc_build::StandardFont::Helvetica.text_width(a1_op.0.as_bytes(), a1_op.3);
    let e1_left_edge = e1_op.1 - 3.0; // undo pad_x
    assert!(
        a1_op.1 + a1_w <= e1_left_edge + 0.1,
        "spilled text end {} exceeds E1 left edge {}",
        a1_op.1 + a1_w,
        e1_left_edge
    );

    // 2. Right-aligned number never spills: shrinks and truncates inside its own cell.
    let big_num = "9".repeat(80);
    let sheet2 = format!(
        r#"<worksheet>
            <cols><col min="1" max="5" width="6" customWidth="1"/></cols>
            <sheetData><row r="1">
                <c r="C1" t="str"><v>{big_num}</v></c>
                <c r="D1"><v>1234567890123456789012345678901234567890</v></c>
            </row></sheetData>
        </worksheet>"#
    );
    // Use an actual numeric cell in D1 (CellKind::Number, default right-aligned) with a very narrow column.
    let sheet_num = r#"<worksheet>
        <cols><col min="1" max="5" width="3" customWidth="1"/></cols>
        <sheetData><row r="1">
            <c r="C1"><v>123456789012345</v></c>
        </row></sheetData>
    </worksheet>"#;
    let pdf_num = convert(&make_xlsx(sheet_num)).unwrap();
    let ops_num = extract_text_ops(&pdf_num);
    let num_op = ops_num.iter().find(|(s, ..)| s.starts_with('1')).unwrap();
    // Column width = 3 * 5.25 = 15.75 pt, inner_w = 9.75 pt; at 4pt each digit is ~2.22 pt -> at most ~4 digits.
    assert!(
        num_op.0.len() <= 5,
        "numeric cell should truncate without spilling, got '{}'",
        num_op.0
    );
    assert!(convert(&make_xlsx(&sheet2)).is_ok());

    // 3. SPILL_CELLS_MAX = 64: 64 empty neighbours are used (65 cells total), 65th isn't.
    // Landscape Legal (paperSize="5", 1008 pt wide): 70 columns of 12 pt = 840 pt on 1 page.
    // 65 cells total = 65 * 12 - 6 = 774 pt.
    // At base_size 9 pt, Helvetica 'A' width is ~6.003 pt:
    // 128 'A's = 768.4 pt <= 774 pt -> fits in A1 + 64 neighbours at full 9 pt.
    // 130 'A's = 780.4 pt > 774 pt -> would need the 65th neighbour, so it shrinks below 9 pt.
    let spill_sheet = |count: usize| {
        let s = "A".repeat(count);
        make_xlsx(&format!(
            r#"<worksheet>
                <cols><col min="1" max="70" width="2" customWidth="1"/></cols>
                <sheetData><row r="1">
                    <c r="A1" t="inlineStr"><is><t>{s}</t></is></c>
                </row></sheetData>
                <pageSetup paperSize="5" orientation="landscape"/>
            </worksheet>"#
        ))
    };
    let pdf_64 = convert(&spill_sheet(128)).unwrap();
    let ops_64 = extract_text_ops(&pdf_64);
    let op_64 = ops_64.iter().find(|(s, ..)| s.starts_with("AAA")).unwrap();
    assert_eq!(op_64.0.len(), 128);
    assert!(
        (op_64.3 - 9.0).abs() < 0.05,
        "expected full 9pt across 64 neighbours, got size {}",
        op_64.3
    );

    let pdf_65 = convert(&spill_sheet(130)).unwrap();
    let ops_65 = extract_text_ops(&pdf_65);
    let op_65 = ops_65.iter().find(|(s, ..)| s.starts_with("AAA")).unwrap();
    assert!(
        op_65.3 < 8.95,
        "expected shrink because 65th neighbour is not used, got size {}",
        op_65.3
    );

    // 4. Newline without wrapText still fails with Unsupported("cell text overflow").
    let nl_sheet = make_xlsx(
        r#"<worksheet><sheetData><row r="1">
            <c r="A1" t="inlineStr"><is><t>line1&#10;line2</t></is></c>
        </row></sheetData></worksheet>"#,
    );
    assert!(matches!(
        convert(&nl_sheet),
        Err(Error::Unsupported("cell text overflow"))
    ));
}
