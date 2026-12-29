//! Each document of `cases` breaks something. The rules found broken must
//! be the ones veraPDF, an independent validator, found.
//!
//! `verapdf-expected.txt` holds what veraPDF said. To make it again, run
//! this test with `PDFC_UA_CASES` set to a directory, which writes the
//! documents there, and give them to veraPDF (docs/ACCESSIBILITY.md).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod cases;

use std::collections::BTreeSet;

use pdfc_build::UaPart;
use pdfc_core::Document;
use pdfc_ua::{Standard, check};

/// Where our answer differs on purpose: the case, our codes, and why.
const DIFFERENCES: &[(&str, &str, &str)] = &[
    (
        "ua1-content-outside-tree",
        "7.18.5-1",
        "no reader finds a link whose element the tree does not list",
    ),
    (
        "ua2-standard-mapped-to-a-circle",
        "8.2.4-2, Table 5",
        "a quote stays a quote, whatever it is mapped to; veraPDF drops its type",
    ),
    (
        "ua2-standard-mapped-to-own-circle",
        "8.2.4-2, 8.2.4-4, Table 5",
        "as above",
    ),
    (
        "ua1-artifact-in-content",
        "7.1-1",
        "one artifact inside content is one mistake; veraPDF also reports content inside an artifact",
    ),
    (
        "ua1-headers-unknown-without-scope",
        "7.5-1, 7.5-2",
        "the header cells lack a scope as well; veraPDF stops at the first cell",
    ),
    (
        "ua1-scope-unknown-value",
        "7.5-1",
        "a scope with a value that does not exist says nothing; veraPDF accepts it",
    ),
    (
        "ua1-no-parent-entry",
        "7.1-12",
        "veraPDF also takes the content of the element for untagged",
    ),
    ("ua2-no-parent-entry", "8.2.1-2", "as in PDF/UA-1"),
    (
        "ua1-encoding-unknown",
        "7.21.3.3-1",
        "veraPDF also reports that the unknown CMap has another collection",
    ),
    ("ua2-encoding-unknown", "8.4.5.4-1", "as in PDF/UA-1"),
    (
        "ua1-encoding-embedded-vertical",
        "7.21.3.1-1, 7.21.3.3-2, 7.21.3.3-3",
        "the CMap builds on another one in its text; veraPDF looks at its dictionary only",
    ),
    (
        "ua2-encoding-embedded-vertical",
        "8.4.5.3.1-1, 8.4.5.4-2, 8.4.5.4-3",
        "as in PDF/UA-1",
    ),
    (
        "ua1-glyph-beyond-font",
        "7.21.4.1-2, 7.21.7-1, 7.21.8-1",
        "veraPDF gives a glyph that does not exist a width of 0",
    ),
    (
        "ua2-glyph-beyond-font",
        "8.4.5.5.1-2, 8.4.5.8-1, 8.4.5.9-1",
        "as in PDF/UA-1",
    ),
    (
        "ua1-pattern-text",
        "7.21.5-1, 7.21.7-1, 7.21.8-1",
        "text in a pattern or a drawn glyph is painted too, so its widths count",
    ),
    (
        "ua2-pattern-text",
        "8.4.5.6-1, 8.4.5.8-1, 8.4.5.9-1",
        "as in PDF/UA-1",
    ),
    (
        "ua1-pattern-in-type-3",
        "7.21.5-1, 7.21.7-1, 7.21.8-1",
        "as in a pattern",
    ),
    (
        "ua2-pattern-in-type-3",
        "8.4.5.6-1, 8.4.5.8-1, 8.4.5.9-1",
        "as in PDF/UA-1",
    ),
    (
        "ua1-type-3-glyph-text",
        "7.21.5-1, 7.21.7-1, 7.21.8-1",
        "as in a pattern",
    ),
    (
        "ua2-type-3-glyph-text",
        "8.4.5.6-1, 8.4.5.8-1, 8.4.5.9-1",
        "as in PDF/UA-1",
    ),
    (
        "ua1-type-1-glyph-missing",
        "7.21.4.1-2",
        "veraPDF gives a glyph that does not exist a width of 0",
    ),
    ("ua2-type-1-glyph-missing", "8.4.5.5.1-2", "as in PDF/UA-1"),
    (
        "ua1-type-1-hex",
        "",
        "veraPDF does not read a program whose encrypted part is written as digits",
    ),
    ("ua2-type-1-hex", "", "as in PDF/UA-1"),
    (
        "ua1-span-covers-row",
        "",
        "merged cells fill the row; veraPDF asks for a cell in it all the same",
    ),
    ("ua2-span-covers-row", "", "as in PDF/UA-1"),
    (
        "ua2-link-element-destination",
        "8.2.5.20-2",
        "one link leads to a page and one to an address; veraPDF compares places inside the document only",
    ),
    (
        "ua2-link-element-other-targets",
        "8.2.5.20-2",
        "two addresses are two places as well",
    ),
    (
        "ua2-rich-contents-broken",
        "",
        "the text is the same although the markup is damaged",
    ),
    (
        "ua2-rich-contents-spaces",
        "",
        "white space around paragraphs does not change the text",
    ),
];

#[test]
fn findings_match_verapdf() {
    let target = std::env::var_os("PDFC_UA_CASES").map(std::path::PathBuf::from);
    let mut expected = include_str!("verapdf-expected.txt")
        .lines()
        .filter(|line| !line.starts_with('#'));
    let mut wrong = Vec::new();
    let mut names = Vec::new();
    for (part, standard, prefix) in [
        (UaPart::Ua1, Standard::Ua1, "ua1"),
        (UaPart::Ua2, Standard::Ua2, "ua2"),
    ] {
        for (name, bytes) in cases::all(part) {
            if let Some(target) = &target {
                std::fs::write(target.join(format!("{prefix}-{name}.pdf")), &bytes).unwrap();
                names.push(format!("{prefix}-{name}"));
                continue;
            }
            let report = check(&Document::load(&bytes).unwrap(), standard);
            let found: BTreeSet<&str> = report
                .findings
                .iter()
                .map(|finding| finding.rule.code(standard).unwrap())
                .collect();
            let line = format!(
                "{prefix}-{name}: {}",
                found.into_iter().collect::<Vec<_>>().join(", ")
            );
            let theirs = expected.next().unwrap_or("nothing");
            let known = DIFFERENCES
                .iter()
                .find(|known| theirs.split(':').next() == Some(known.0));
            let agreed = match known {
                Some((name, codes, _)) => {
                    assert_ne!(theirs, line, "no longer a difference");
                    line == format!("{name}: {codes}")
                }
                None => theirs == line.trim_end(),
            };
            if !agreed {
                wrong.push(format!("  theirs: {theirs}\n  ours:   {line}"));
            }
        }
    }
    if let Some(target) = target {
        std::fs::write(target.join("names.txt"), names.join("\n")).unwrap();
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
