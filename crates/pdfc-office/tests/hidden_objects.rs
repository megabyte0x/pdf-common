//! Hidden slide objects must never enter the PDF's contents or resources.
#![allow(clippy::unwrap_used)]

use pdfc_core::{Object, content::parse_content};
use pdfc_office::convert;
use pdfc_ops::doc;
use pdfc_zip::{FileOptions, ZipWriter};

const GEOMETRY: &str =
    r#"<p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="3000000" cy="1000000"/></a:xfrm></p:spPr>"#;

fn deck(flag: &str, include_image: bool) -> Vec<u8> {
    let slide = format!(
        r#"<p:sld><p:cSld><p:spTree>
        <p:sp><p:nvSpPr><p:cNvPr hidden="false"/></p:nvSpPr>{GEOMETRY}
            <p:txBody><a:p><a:r><a:t>public</a:t></a:r></a:p></p:txBody></p:sp>
        <p:sp><p:nvSpPr><p:cNvPr hidden="{flag}"/></p:nvSpPr>{GEOMETRY}
            <p:txBody><a:p><a:r><a:t>private</a:t></a:r></a:p></p:txBody></p:sp>
        <p:pic><p:nvPicPr><p:cNvPr hidden="{flag}"/></p:nvPicPr>
            <p:blipFill><a:blip r:embed="picture"/></p:blipFill>{GEOMETRY}</p:pic>
        </p:spTree></p:cSld></p:sld>"#
    );
    let mut zip = ZipWriter::new();
    let options = FileOptions::default();
    for (name, xml) in [
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId r:id="page"/></p:sldIdLst><p:sldSz cx="9000000" cy="6000000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="page" Target="slides/a.xml"/></Relationships>"#,
        ),
        ("ppt/slides/a.xml", slide.as_str()),
    ] {
        zip.add_file(name, xml.as_bytes(), &options).unwrap();
    }
    if include_image {
        zip.add_file("ppt/slides/_rels/a.xml.rels", br#"<Relationships><Relationship Id="picture" Target="../media/test.png"/></Relationships>"#, &options).unwrap();
        let png = pdfc_png::encode(
            &[255, 0, 0],
            1,
            1,
            &pdfc_png::EncodeOptions::new(pdfc_png::ColorType::Rgb),
        )
        .unwrap();
        zip.add_file("ppt/media/test.png", &png, &options).unwrap();
    }
    zip.finish().unwrap()
}

#[test]
fn hidden_objects_are_absent_and_visible_objects_survive() {
    for (flag, hidden) in [("1", true), ("true", true), ("0", false), ("false", false)] {
        let bytes = convert(&deck(flag, true)).unwrap();
        let pdf = doc::open_bounded(&bytes).unwrap();
        let page = pdf.page_ids()[0];
        let mut text = Vec::new();
        let mut images = 0;
        for id in doc::content_ids(&pdf, page) {
            let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
            for op in parse_content(&doc::decode_strict(stream, 4096).unwrap()).unwrap() {
                match op.operator.as_slice() {
                    b"Tj" => text.push(op.operands[0].as_str().unwrap().to_vec()),
                    b"Do" => images += 1,
                    _ => (),
                }
            }
        }
        let expected = if hidden {
            vec!["public"]
        } else {
            vec!["public", "private"]
        };
        assert_eq!(
            text,
            expected.iter().map(|s| s.as_bytes()).collect::<Vec<_>>()
        );
        assert_eq!(images, usize::from(!hidden));
        let embedded = pdf.objects.values().any(|object| {
            object.as_stream().is_ok_and(|stream| {
                stream
                    .dict
                    .get(b"Subtype")
                    .and_then(Object::as_name)
                    .is_ok_and(|name| name == b"Image")
            })
        });
        assert_eq!(embedded, !hidden);
    }
}

#[test]
fn hidden_pictures_do_not_require_relationships() {
    assert!(convert(&deck("true", false)).is_ok());
    assert!(convert(&deck("0", false)).is_err());
    assert!(convert(&deck("invalid", true)).is_err());
}

fn package(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = ZipWriter::new();
    for &(path, xml) in parts {
        zip.add_file(path, xml.as_bytes(), &FileOptions::default())
            .unwrap();
    }
    zip.finish().unwrap()
}

fn workbook(state: &str, row: &str, column: &str, zero: &str) -> Vec<u8> {
    let book = format!(
        r#"<workbook><sheets><sheet name="public" state=" visible " r:id="s"/><sheet name="private" state="{state}" r:id="t"/></sheets></workbook>"#
    );
    let sheet = format!(
        r#"<worksheet><sheetFormatPr zeroHeight="{zero}"/><cols><col hidden="{column}"/></cols><sheetData>
        <row hidden="{row}"><c r="A1" t="str"><v>private</v></c></row>
        <row hidden=" false "><c r="A2" t="str"><v>public</v></c></row>
        </sheetData></worksheet>"#
    );
    package(&[
        ("xl/workbook.xml", &book),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="s" Target="sheet.xml"/><Relationship Id="t" Target="private.xml"/></Relationships>"#,
        ),
        ("xl/sheet.xml", &sheet),
        ("xl/private.xml", "<worksheet><sheetData/></worksheet>"),
    ])
}

#[test]
fn sheet_and_row_visibility_are_independent() {
    let visible = convert(&workbook("visible", "1", "0", "0")).unwrap();
    assert_eq!(doc::open_bounded(&visible).unwrap().page_ids().len(), 2);
    for state in ["", "Hidden", "very Hidden", "unknown"] {
        assert!(convert(&workbook(state, "1", "0", "0")).is_err());
    }
    for state in [" hidden ", "&#9;veryHidden&#13;"] {
        let bytes = convert(&workbook(state, "&#10;true ", " 0 ", " false ")).unwrap();
        let pdf = doc::open_bounded(&bytes).unwrap();
        assert_eq!(pdf.page_ids().len(), 1);
        let mut values = Vec::new();
        for id in doc::content_ids(&pdf, pdf.page_ids()[0]) {
            let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
            for op in parse_content(&doc::decode_strict(stream, 4096).unwrap()).unwrap() {
                if op.operator == b"Tj" {
                    values.push(op.operands[0].as_str().unwrap().to_vec());
                }
            }
        }
        assert!(values.iter().any(|v| v == b"public"));
        assert!(!values.iter().any(|v| v == b"private"));
    }
    for flag in [" true ", "&#9;1 "] {
        assert!(convert(&workbook("hidden", "0", flag, "0")).is_err());
        assert!(convert(&workbook("hidden", "0", "0", flag)).is_err());
    }
}

fn slides(show: &str) -> Vec<u8> {
    let extra = format!(r#"<sld show="{show}"><cSld><spTree/></cSld></sld>"#);
    package(&[
        (
            "ppt/presentation.xml",
            r#"<presentation><sldIdLst><sldId r:id="s"/><sldId r:id="t"/></sldIdLst><sldSz cx="9000000" cy="6000000"/></presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="s" Target="a.xml"/><Relationship Id="t" Target="b.xml"/></Relationships>"#,
        ),
        (
            "ppt/a.xml",
            r#"<sld show=" true "><cSld><spTree/></cSld></sld>"#,
        ),
        ("ppt/b.xml", &extra),
    ])
}

#[test]
fn slide_visibility_normalizes_only_xml_whitespace() {
    for (flag, count) in [(" 0 ", 1), ("&#13;false&#9;", 1), (" 1 ", 2)] {
        let bytes = convert(&slides(flag)).unwrap();
        assert_eq!(doc::open_bounded(&bytes).unwrap().page_ids().len(), count);
    }
    assert!(convert(&deck("&#9;true&#10;", false)).is_ok());
}

#[test]
fn malformed_visibility_is_never_treated_as_visible() {
    for flag in ["", "TRUE", "2", "tr ue", "&#160;1"] {
        assert!(convert(&slides(flag)).is_err());
        assert!(convert(&deck(flag, true)).is_err());
        assert!(convert(&workbook("hidden", flag, "0", "0")).is_err());
        assert!(convert(&workbook("hidden", "0", flag, "0")).is_err());
        assert!(convert(&workbook("hidden", "0", "0", flag)).is_err());
    }
}

#[test]
fn hidden_spreadsheet_columns_are_excluded_from_pdf() {
    let sheet = r#"<worksheet>
      <cols>
        <col min="1" max="1" width="15"/>
        <col min="2" max="2" width="15" hidden="1"/>
        <col min="3" max="3" width="15"/>
      </cols>
      <sheetData>
        <row r="1">
          <c r="A1" t="str"><v>visible_left</v></c>
          <c r="B1" t="str"><v>secret_column</v></c>
          <c r="C1" t="str"><v>visible_right</v></c>
        </row>
      </sheetData>
    </worksheet>"#;
    let book = package(&[
        (
            "xl/workbook.xml",
            r#"<workbook><sheets><sheet name="Cols" r:id="s1"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="sheet.xml"/></Relationships>"#,
        ),
        ("xl/sheet.xml", sheet),
    ]);
    let bytes = convert(&book).unwrap();
    let pdf = doc::open_bounded(&bytes).unwrap();
    assert_eq!(pdf.page_ids().len(), 1);
    let mut values = Vec::new();
    for id in doc::content_ids(&pdf, pdf.page_ids()[0]) {
        let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
        for op in parse_content(&doc::decode_strict(stream, 8192).unwrap()).unwrap() {
            if op.operator == b"Tj" {
                values.push(String::from_utf8(op.operands[0].as_str().unwrap().to_vec()).unwrap());
            }
        }
    }
    assert!(values.contains(&"visible_left".to_owned()));
    assert!(values.contains(&"visible_right".to_owned()));
    assert!(!values.contains(&"secret_column".to_owned()));
}

#[test]
fn hidden_groups_and_graphic_frames_are_absent_from_slide_pdf() {
    let slide = format!(
        r#"<p:sld><p:cSld><p:spTree>
          <p:sp><p:nvSpPr><p:cNvPr id="1" name="Shown"/></p:nvSpPr>{GEOMETRY}
            <p:txBody><a:p><a:r><a:t>shown</a:t></a:r></a:p></p:txBody></p:sp>
          <p:grpSp>
            <p:nvGrpSpPr><p:cNvPr id="2" name="HiddenGrp" hidden="1"/></p:nvGrpSpPr>
            <p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="3000000" cy="1000000"/><a:chOff x="0" y="0"/><a:chExt cx="3000000" cy="1000000"/></a:xfrm></p:grpSpPr>
            <p:sp><p:nvSpPr><p:cNvPr id="3" name="Child"/></p:nvSpPr>{GEOMETRY}
              <p:txBody><a:p><a:r><a:t>hidden_group_child</a:t></a:r></a:p></p:txBody></p:sp>
          </p:grpSp>
          <p:graphicFrame>
            <p:nvGraphicFramePr><p:cNvPr id="4" name="HiddenChart" hidden="true"/></p:nvGraphicFramePr>
            <p:xfrm><a:off x="0" y="0"/><a:ext cx="3000000" cy="1000000"/></p:xfrm>
            <a:graphic><a:graphicData><c:chart r:id="missing_rel"/></a:graphicData></a:graphic>
          </p:graphicFrame>
        </p:spTree></p:cSld></p:sld>"#
    );
    let bytes = convert(&package(&[
        (
            "ppt/presentation.xml",
            r#"<p:presentation><p:sldIdLst><p:sldId r:id="s1"/></p:sldIdLst><p:sldSz cx="9000000" cy="6000000"/></p:presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="s1" Target="slides/a.xml"/></Relationships>"#,
        ),
        ("ppt/slides/a.xml", &slide),
    ]))
    .unwrap();
    let pdf = doc::open_bounded(&bytes).unwrap();
    let mut values = Vec::new();
    for id in doc::content_ids(&pdf, pdf.page_ids()[0]) {
        let stream = pdf.get_object(id).unwrap().as_stream().unwrap();
        for op in parse_content(&doc::decode_strict(stream, 8192).unwrap()).unwrap() {
            if op.operator == b"Tj" {
                values.push(String::from_utf8(op.operands[0].as_str().unwrap().to_vec()).unwrap());
            }
        }
    }
    assert_eq!(values, vec!["shown"]);
}
