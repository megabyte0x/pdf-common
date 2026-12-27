//! Validity and parity checks for pdfc-pptx.
//!
//! * Every XML part of every generated deck (the three benchmark decks and
//!   a deck using every feature) must parse with a conforming XML parser.
//! * Every deck must convert to PDF with `LibreOffice`
//!   (`soffice --headless --convert-to pdf`); skipped when `soffice` is
//!   missing.
//! * The benchmark decks must match the same decks built by the library
//!   pdfc-pptx replaces (pptxgenjs, run under Node) in slide count and
//!   text content, speaker notes included; skipped when Node or the
//!   package is missing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

#[path = "../../pdfc-pptx/tests/common/mod.rs"]
mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use pdfc_bench::pptx_decks::{self, Assets, DECKS};

/// Every deck we generate, by name, as written bytes.
fn our_decks() -> Vec<(String, Vec<u8>)> {
    let assets = Assets::new();
    let mut decks: Vec<(String, Vec<u8>)> = DECKS
        .iter()
        .map(|name| {
            (
                (*name).to_string(),
                pptx_decks::build(name, &assets)
                    .expect("deck")
                    .write()
                    .expect("write deck"),
            )
        })
        .collect();
    decks.push((
        "kitchen_sink".into(),
        common::kitchen_sink().write().expect("write kitchen sink"),
    ));
    decks
}

fn is_xml_part(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("xml") || e.eq_ignore_ascii_case("rels"))
}

#[test]
fn every_xml_part_is_well_formed() {
    for (deck, bytes) in our_decks() {
        let parts = common::parts(&bytes);
        let mut checked = 0;
        for (name, data) in &parts {
            if !is_xml_part(name) {
                continue;
            }
            let text = std::str::from_utf8(data)
                .unwrap_or_else(|e| panic!("{deck}/{name}: not UTF-8: {e}"));
            if let Err(e) = roxmltree::Document::parse(text) {
                panic!("{deck}/{name}: {e}");
            }
            checked += 1;
        }
        assert!(checked > 10, "{deck}: only {checked} XML parts");
    }
}

// ---------------------------------------------------------------------------
// LibreOffice conversion
// ---------------------------------------------------------------------------

fn soffice_available() -> bool {
    Command::new("soffice")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Number of page objects in a PDF (`/Type /Page`, not `/Pages`).
fn pdf_page_count(pdf: &[u8]) -> usize {
    let mut count = 0;
    for needle in [&b"/Type/Page"[..], &b"/Type /Page"[..]] {
        for (i, w) in pdf.windows(needle.len()).enumerate() {
            if w == needle && pdf.get(i + needle.len()) != Some(&b's') {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn every_deck_converts_with_libreoffice() {
    if !soffice_available() {
        eprintln!("skipped: soffice not found");
        return;
    }
    let dir = pptx_decks::scratch_dir("soffice");
    let decks = our_decks();
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut expected_pages = BTreeMap::new();
    for (name, bytes) in &decks {
        let path = dir.join(format!("{name}.pptx"));
        std::fs::write(&path, bytes).unwrap();
        inputs.push(path);
        let slides = slide_texts(bytes).len();
        // LibreOffice leaves hidden slides out of the PDF.
        let hidden = common::parts(bytes)
            .iter()
            .filter(|(n, d)| n.starts_with("ppt/slides/slide") && contains(d, b"show=\"0\""))
            .count();
        expected_pages.insert(name.clone(), slides - hidden);
    }
    let profile = dir.join("profile");
    let status = Command::new("soffice")
        .arg(format!(
            "-env:UserInstallation=file://{}",
            profile.display()
        ))
        .args(["--headless", "--convert-to", "pdf", "--outdir"])
        .arg(&dir)
        .args(&inputs)
        .output()
        .expect("run soffice");
    assert!(
        status.status.success(),
        "soffice failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    for (name, pages) in expected_pages {
        let pdf = std::fs::read(dir.join(format!("{name}.pdf")))
            .unwrap_or_else(|e| panic!("{name}.pdf: {e}"));
        assert!(pdf.starts_with(b"%PDF-"), "{name}: not a PDF");
        assert_eq!(pdf_page_count(&pdf), pages, "{name}: page count");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

// ---------------------------------------------------------------------------
// Text content
// ---------------------------------------------------------------------------

const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const NS_P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";

/// The non-empty paragraphs of an XML part, each the concatenated text of
/// its runs and line breaks. Field text (slide numbers) is left out: the
/// two libraries write different placeholder text for it.
fn paragraphs(xml: &str) -> Vec<String> {
    let doc = roxmltree::Document::parse(xml).expect("parse");
    let mut out = Vec::new();
    for p in doc.descendants().filter(|n| n.has_tag_name((NS_A, "p"))) {
        let mut text = String::new();
        for child in p.children() {
            if child.has_tag_name((NS_A, "r")) {
                for t in child.children().filter(|n| n.has_tag_name((NS_A, "t"))) {
                    text.push_str(t.text().unwrap_or(""));
                }
            } else if child.has_tag_name((NS_A, "br")) {
                text.push('\n');
            }
        }
        let text = text.trim().to_string();
        if !text.is_empty() {
            out.push(text);
        }
    }
    out
}

/// Slide number from a part name such as `ppt/slides/slide12.xml`.
fn part_number(name: &str, prefix: &str) -> Option<u32> {
    name.strip_prefix(prefix)?
        .strip_suffix(".xml")?
        .parse()
        .ok()
}

/// Per slide, in order: its paragraphs and its speaker-note paragraphs.
fn slide_texts(bytes: &[u8]) -> Vec<(Vec<String>, Vec<String>)> {
    let parts = common::parts(bytes);
    let text = |name: &str| String::from_utf8(parts[name].clone()).expect("utf-8");
    let mut slides: Vec<(u32, String)> = parts
        .keys()
        .filter_map(|n| part_number(n, "ppt/slides/slide").map(|k| (k, n.clone())))
        .collect();
    slides.sort_unstable();
    slides
        .into_iter()
        .map(|(k, name)| {
            let body = paragraphs(&text(&name));
            let notes = notes_part(&parts, k)
                .map(|n| notes_paragraphs(&text(&n)))
                .unwrap_or_default();
            (body, notes)
        })
        .collect()
}

/// The notes slide that slide `k` refers to, if any.
fn notes_part(parts: &BTreeMap<String, Vec<u8>>, k: u32) -> Option<String> {
    let rels =
        std::str::from_utf8(parts.get(&format!("ppt/slides/_rels/slide{k}.xml.rels"))?).ok()?;
    let doc = roxmltree::Document::parse(rels).ok()?;
    let target = doc
        .descendants()
        .find(|n| {
            n.attribute("Type")
                .is_some_and(|t| t.ends_with("/notesSlide"))
        })?
        .attribute("Target")?;
    let file = target.rsplit('/').next()?;
    let name = format!("ppt/notesSlides/{file}");
    parts.contains_key(&name).then_some(name)
}

/// Notes text: only the body placeholder (the notes page also holds the
/// slide image and, in some writers, a slide number).
fn notes_paragraphs(xml: &str) -> Vec<String> {
    let doc = roxmltree::Document::parse(xml).expect("parse notes");
    let mut out = Vec::new();
    for sp in doc.descendants().filter(|n| n.has_tag_name((NS_P, "sp"))) {
        let is_body = sp
            .descendants()
            .any(|n| n.has_tag_name((NS_P, "ph")) && n.attribute("type") == Some("body"));
        if is_body {
            let mut s = String::new();
            for t in sp.descendants().filter(|n| n.has_tag_name((NS_A, "t"))) {
                s.push_str(t.text().unwrap_or(""));
            }
            if !s.trim().is_empty() {
                out.push(s.trim().to_string());
            }
        }
    }
    out
}

fn reference_deck(deck: &str, assets_dir: &Path, out_dir: &Path) -> Option<Vec<u8>> {
    let out = out_dir.join(format!("{deck}-reference.pptx"));
    pptx_decks::run_pptxgenjs(deck, 1, assets_dir, Some(&out))?;
    std::fs::read(&out).ok()
}

#[test]
fn text_content_matches_the_reference() {
    if pptx_decks::pptxgenjs_dir().is_none() || !pptx_decks::node_available() {
        eprintln!("skipped: node or pptxgenjs not found");
        return;
    }
    let dir = pptx_decks::scratch_dir("parity");
    Assets::write_to(&dir).unwrap();
    let assets = Assets::new();
    for deck in DECKS {
        let ours = slide_texts(
            &pptx_decks::build(deck, &assets)
                .expect("deck")
                .write()
                .unwrap(),
        );
        let theirs = slide_texts(&reference_deck(deck, &dir, &dir).expect("reference deck"));
        assert_eq!(ours.len(), theirs.len(), "{deck}: slide count");
        if deck == "table" {
            // Both libraries page the table, but split rows at slightly
            // different heights: compare the whole deck's text as a multiset.
            let flat = |s: &[(Vec<String>, Vec<String>)]| {
                let mut all: Vec<String> = s
                    .iter()
                    .flat_map(|(b, n)| b.iter().chain(n))
                    .cloned()
                    .collect();
                all.sort_unstable();
                all
            };
            assert_eq!(flat(&ours), flat(&theirs), "{deck}: text");
        } else {
            for (i, (a, b)) in ours.iter().zip(&theirs).enumerate() {
                assert_eq!(a.0, b.0, "{deck}: slide {} text", i + 1);
                assert_eq!(a.1, b.1, "{deck}: slide {} notes", i + 1);
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
