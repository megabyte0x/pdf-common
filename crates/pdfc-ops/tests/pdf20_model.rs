//! The upgrade to PDF 2.0, judged by the object model of PDF
//! (`pdfc-check`): what a file breaks before, and what is left after.
//!
//! The corpus test runs when `PDFC_MODEL_CORPUS` names a directory of PDFs
//! and writes its table to the file `PDFC_MODEL_REPORT` names.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use std::fmt::Write as _;

use pdfc_check::{Kind, Options, Report, Severity, check};
use pdfc_core::{Dictionary, Document, Object, Stream};
use pdfc_ops::pdf20::upgrade;

fn name(text: &str) -> Object<'static> {
    Object::name(text)
}

fn dict<const N: usize>(entries: [(&str, Object<'static>); N]) -> Dictionary<'static> {
    Dictionary::from_iter(entries)
}

/// A PDF 1.4 file as an older writer leaves it: a bare standard font, a
/// `/ProcSet`, an `/Info` dictionary.
fn old_style() -> Document<'static> {
    let mut doc = Document::with_version("1.4");
    let pages = doc.new_object_id();
    let font = doc.add_object(dict([
        ("Type", name("Font")),
        ("Subtype", name("Type1")),
        ("BaseFont", name("Helvetica")),
        ("Encoding", name("WinAnsiEncoding")),
    ]));
    let content = doc.add_object(Stream::new(
        Dictionary::new(),
        b"BT /F1 12 Tf (Hi) Tj ET".to_vec(),
    ));
    let resources = dict([
        (
            "Font",
            Object::Dictionary(dict([("F1", Object::Reference(font))])),
        ),
        ("ProcSet", Object::Array(vec![name("PDF"), name("Text")])),
    ]);
    let page = doc.add_object(dict([
        ("Type", name("Page")),
        ("Parent", Object::Reference(pages)),
        (
            "MediaBox",
            Object::Array(vec![0.into(), 0.into(), 300.into(), 200.into()]),
        ),
        ("Resources", Object::Dictionary(resources)),
        ("Contents", Object::Reference(content)),
    ]));
    doc.objects.insert(
        pages,
        Object::Dictionary(dict([
            ("Type", name("Pages")),
            ("Kids", Object::Array(vec![Object::Reference(page)])),
            ("Count", Object::Integer(1)),
        ])),
    );
    let catalog = doc.add_object(dict([
        ("Type", name("Catalog")),
        ("Pages", Object::Reference(pages)),
    ]));
    let info = doc.add_object(dict([
        ("Title", Object::string_literal("Old")),
        ("CreationDate", Object::string_literal("D:20010203040506Z")),
    ]));
    doc.trailer.set("Root", catalog);
    doc.trailer.set("Info", info);
    doc
}

fn reload(doc: &Document<'_>) -> Document<'static> {
    Document::load(&doc.save_modern()).unwrap().into_owned()
}

fn lines(report: &Report) -> Vec<String> {
    report.findings.iter().map(ToString::to_string).collect()
}

#[test]
fn an_upgraded_file_passes_the_model_as_pdf_20() {
    let doc = old_style();
    // As PDF 1.4 the file is sound.
    let classic = doc.save();
    let before = check(&Document::load(&classic).unwrap(), &Options::default());
    assert_eq!(before.version, (1, 4));
    assert_eq!(lines(&before), Vec::<String>::new());
    // Declared as PDF 2.0 without the upgrade, it is not: the font is bare,
    // and three things in it are deprecated.
    let as_20 = check(&reload(&doc), &Options::pdf20());
    assert_eq!(as_20.count(Kind::MissingKey), 5, "{:#?}", lines(&as_20));
    assert!(as_20.count(Kind::Deprecated) >= 3, "{:#?}", lines(&as_20));
    // After the upgrade nothing is left, not even a warning.
    let mut upgraded = doc;
    upgrade(&mut upgraded).unwrap();
    let after = check(&reload(&upgraded), &Options::default());
    assert_eq!(after.version, (2, 0));
    assert_eq!(lines(&after), Vec::<String>::new());
    assert!(after.conforms());
}

#[test]
fn real_files_before_and_after_the_upgrade() {
    let Ok(dir) = std::env::var("PDFC_MODEL_CORPUS") else {
        return;
    };
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "pdf"))
        .collect();
    paths.sort();
    let mut table = String::from(
        "file\terrors as declared\terrors as 2.0\terrors after upgrade\tdeprecated after upgrade\n",
    );
    let (mut files, mut clean_before, mut clean_as_20, mut clean_after, mut refused) =
        (0, 0, 0, 0, 0);
    let mut left = std::collections::BTreeMap::<(Kind, &'static str, String), usize>::new();
    // For the files that were sound as declared and are not after the
    // upgrade: in how many files each kind of error stands in the way.
    let mut lost = std::collections::BTreeMap::<(Kind, &'static str, String), usize>::new();
    for path in paths {
        let bytes = std::fs::read(&path).unwrap();
        let Ok(doc) = Document::load(&bytes) else {
            continue;
        };
        if doc.is_encrypted() {
            continue;
        }
        files += 1;
        let before = check(&doc, &Options::default());
        let as_20 = check(&doc, &Options::pdf20());
        let mut upgraded = doc.into_owned();
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        if let Err(error) = upgrade(&mut upgraded) {
            refused += 1;
            writeln!(
                table,
                "{file}\t{}\t{}\trefused: {error}\t",
                before.count_of(Severity::Error),
                as_20.count_of(Severity::Error)
            )
            .unwrap();
            continue;
        }
        let saved = upgraded.save_modern();
        let after = check(&Document::load(&saved).unwrap(), &Options::default());
        assert_eq!(after.version, (2, 0), "{file}");
        clean_before += usize::from(before.conforms());
        clean_as_20 += usize::from(as_20.conforms());
        clean_after += usize::from(after.conforms());
        for finding in after
            .findings
            .iter()
            .filter(|finding| finding.kind.severity() != Severity::Note)
        {
            let key = if finding.definition.starts_with("ArrayOf") {
                "*"
            } else {
                finding.key.as_str()
            };
            *left
                .entry((finding.kind, finding.definition, key.to_owned()))
                .or_default() += 1;
        }
        if before.conforms() && !after.conforms() {
            let causes: std::collections::BTreeSet<_> = after
                .findings
                .iter()
                .filter(|finding| finding.kind.severity() == Severity::Error)
                .map(|finding| {
                    let key = if finding.definition.starts_with("ArrayOf") {
                        "*"
                    } else {
                        finding.key.as_str()
                    };
                    (finding.kind, finding.definition, key.to_owned())
                })
                .collect();
            for cause in causes {
                *lost.entry(cause).or_default() += 1;
            }
        }
        writeln!(
            table,
            "{file}\t{}\t{}\t{}\t{}",
            before.count_of(Severity::Error),
            as_20.count_of(Severity::Error),
            after.count_of(Severity::Error),
            after.count(Kind::Deprecated)
        )
        .unwrap();
    }
    writeln!(table, "\n{files} files; without errors: {clean_before} as declared, {clean_as_20} as PDF 2.0 before the upgrade, {clean_after} after it; {refused} refused").unwrap();
    let mut rows: Vec<_> = left.into_iter().collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.1));
    for ((kind, definition, key), count) in rows.into_iter().take(50) {
        writeln!(table, "{count}\t{}\t{definition}/{key}", kind.label()).unwrap();
    }
    writeln!(
        table,
        "\nfiles sound as declared and not after the upgrade, by what stands in the way"
    )
    .unwrap();
    let mut rows: Vec<_> = lost.into_iter().collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.1));
    for ((kind, definition, key), count) in rows.into_iter().take(30) {
        writeln!(table, "{count}\t{}\t{definition}/{key}", kind.label()).unwrap();
    }
    if let Ok(report) = std::env::var("PDFC_MODEL_REPORT") {
        std::fs::write(report, table).unwrap();
    }
}
