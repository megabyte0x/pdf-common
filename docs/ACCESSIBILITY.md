# Accessible PDF: PDF/UA and PDF 2.0

An accessible PDF carries a second, hidden description of its pages: which text is a heading, which cells head a table, what a picture shows, and in which order to read it all. Screen readers, reflowing viewers and braille displays use that description, called *tags*. PDF/UA is the ISO standard for getting it right.

- **PDF/UA-1** (ISO 14289-1) builds on PDF 1.7. Most tools and laws mean this one.
- **PDF/UA-2** (ISO 14289-2:2024) builds on PDF 2.0.

pdf-common can create tagged files, tag files that have no tags, keep the tags through merging and page extraction, and check a file against either part.

**No software can declare a PDF accessible.** The Matterhorn Protocol, the PDF Association's checklist for PDF/UA-1, has 136 failure conditions. 87 can be tested by software and 47 need a person: does the description fit the picture, is the reading order right? (The other two have no specific test.) `pdfc_ua::HUMAN_CHECKS` lists what is left for a person.

## Create

```rust
use pdfc_build::{Artifact, Builder, Role, UaPart};

fn report(font: &[u8]) -> pdfc_build::Result<Vec<u8>> {
    let mut pdf = Builder::new();
    let document = pdf.start_tagging(UaPart::Ua1, "Yearly report", "en")?;
    let page = pdf.add_page(595., 842.)?;
    let face = pdf.embed_font(font, "Yearly report 1")?;

    let heading = pdf.tag(document, Role::Heading { level: 1, title: "Yearly report" })?;
    pdf.select_tag(heading)?;
    pdf.text(page, &face, 18., [60., 760.], [0.; 3], "Yearly report")?;

    pdf.select_artifact(Artifact::Footer)?;
    pdf.text(page, &face, 9., [60., 40.], [0.; 3], "1")?;
    pdf.save()
}
```

Everything drawn after `select_tag` belongs to that tag. Page numbers and decoration go to an artifact, which screen readers skip. Drawing without choosing one of the two is an error, so nothing is left untagged by accident. The standard 14 fonts are refused, because PDF/UA wants embedded fonts.

There are tags for parts, sections, headings, paragraphs, quotes, code, lists, tables, captions, links, footnotes, figures and formulas. Headings become bookmarks. Lists only take list items, table rows only cells, and figures must have a description. `html_to_tagged_pdf` does all this for the HTML that `html_to_pdf` accepts.

### Form fields and annotations

`Builder::field` puts a form field on a page and into the tag it belongs to:

```rust
use pdfc_build::{Builder, Field, FieldKind, Font, Result, Role, Tag};

fn ask_for_name(pdf: &mut Builder, document: Tag, page: usize, face: &Font) -> Result<()> {
    let tag = pdf.tag(document, Role::Form)?;
    let field = Field {
        name: "name",
        description: "Your full name",
        kind: FieldKind::Text { value: "", multiline: false, length_max: None },
        required: true,
        read_only: false,
    };
    pdf.field(page, tag, [60., 700., 200., 18.], (face, 11.), &field)
}
```

- **Fields:** text on one line or several, check boxes, radio buttons, menus and lists, and empty signature fields. Each needs a description, which screen readers say in place of the name.
- **Annotations:** `Builder::annotate` adds comments, highlights, underlines, strikeouts and attached files, each with a description.
- **Looks:** every field and annotation is drawn with the document's own embedded fonts, so viewers don't have to substitute any.

Not available: embedded or copied pages, and tagging a file opened with `Builder::load` (use [`pdfc_ua::tagging`](#tag-a-file-that-has-no-tags) for that). A builder that never calls `start_tagging` writes the same bytes as before.

## Tag a file that has no tags

`pdfc_ua::tagging` reads a finished PDF, proposes tags for it, and writes them once you have gone over them. The pages look as before.

```rust
use pdfc_core::Document;
use pdfc_ua::Standard;
use pdfc_ua::tagging::{BlockKind, TagPlan, claim};

fn tag(pdf: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut document = Document::load(pdf)?;
    let mut plan = TagPlan::propose(&document)?;
    plan.title = "Yearly report".into();
    plan.language = "en".into();
    for block in &mut plan.blocks {
        if let BlockKind::Figure { alt } = &mut block.kind {
            *alt = "Sales rose from 3 to 5 million".into();
        }
    }
    assert!(plan.open_questions().is_empty());
    plan.apply(&mut document, Standard::Ua1)?;
    let report = claim(&mut document, Standard::Ua1)?;
    println!("{} rules are still broken", report.findings.len());
    Ok(document.save())
}
```

1. `TagPlan::propose` lists the parts of the document in reading order, each with its text, its place and what it was taken for. **It guesses, so a person has to look it over:** change a block's `kind`, reorder blocks, join two, or remove one to make it decoration.
2. `open_questions` names what software can't know: descriptions of figures and form fields, and the title and language when the document doesn't say.
3. `apply` writes the tags, and `claim` checks the result. Only when no rule is broken does the document say that it follows PDF/UA.

| Found by itself | How |
| --- | --- |
| Headings | Size, bold type, and the document's bookmarks |
| Paragraphs, columns, lists in lists | Distance, indentation, bullets and numbers |
| Tables | The lines between their cells, with merged cells. A table without lines comes out as paragraphs |
| Tables of contents | Page numbers at the end of the lines |
| Figures | Images, and drawings with curves or slanted lines |
| Decoration | Page numbers, running heads, rules, backgrounds, and logos on many pages |
| Links, form fields, comments | Their place, with the text they cover or stand beside |

Tagging doesn't add what was never there. Scans need text recognition first, and a file whose fonts are not embedded or give no Unicode values can't follow PDF/UA. Files that are signed, encrypted or already tagged are refused.

**Tried on 681 real files** from Python and Ubuntu packages, manuals, papers, forms and damaged samples among them:

- 571 were tagged. 76 had tags already, 26 were signed or encrypted, and 8 were too damaged to read.
- Every page of the 571 rendered pixel for pixel as before in MuPDF, except two files that MuPDF can't open and, for PDF/UA-2 only, one form whose fields are now drawn as the file has them.
- With placeholder answers to the open questions, 286 pass our PDF/UA-1 check and 301 the one for PDF/UA-2. veraPDF agrees on all but four each, most of which it can't open.
- The others lack things that tags can't add. The most frequent are fonts that are not embedded (151 files) and characters without a Unicode value (115 files).

A manual of 537 pages with 24,492 blocks takes 0.29 s to read, 0.23 s to tag and 0.18 s to check.

## Merge, split and extract

`pdfc-ops` keeps the tags, bookmarks, named destinations and languages of tagged files when it merges, splits or extracts pages. Nothing needs to be switched on. When only some of the pages are taken, elements without content left are dropped, bookmarks and named destinations to other pages go, and links to them lead nowhere.

- Merging tagged with untagged files keeps the tags, but the result doesn't pretend to be tagged throughout: `/Marked` is `false`, there is no PDF/UA claim, and `merge_pdfs_with` names the untagged inputs in its notes.
- A merged file claims PDF/UA only when every input does, for the same part. A part never claims it, because a part of a document can break rules that the whole keeps, such as the order of heading levels. Run `check` on it.
- Blank table cells and other elements without content stay with the content before them in the same row or element.
- A page taken more than once has tags in its first copy only, so the result has `/Marked false`.
- When the structure tree can't be followed, `PageExtractor`, `extract_pages` and `split_ranges` give an error. The other split functions leave the tags out.

## Check

```rust
use pdfc_core::Document;
use pdfc_ua::{Standard, check};

fn problems(pdf: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let document = Document::load(pdf)?;
    let report = check(&document, Standard::Ua1);
    for finding in &report.findings {
        let code = finding.rule.code(report.standard).unwrap_or("");
        println!("{code}: {} ({} times)", finding.rule.summary(), finding.count);
    }
    for skipped in &report.skipped {
        println!("not checked: {}", skipped.reason);
    }
    Ok(())
}
```

A code such as `7.1-3` is the clause of the standard and the number of the test in veraPDF, so results can be compared line by line. `Rule::checkpoint` gives the Matterhorn checkpoint.

| Area | Checked |
| --- | --- |
| Document | Version, title and its display, language, tagging flags, PDF/UA identifier, encryption permissions, bookmarks, dynamic forms, embedded files |
| Structure | Standard types and role maps, namespaces, nesting of elements, heading levels, tables with their headers and spans, lists, notes, figures and formulas with descriptions, languages |
| Content | Every piece tagged or an artifact, marks matching the structure tree, languages of marked text |
| Fonts | Embedded programs (TrueType, OpenType, CFF, Type 1), widths, glyphs that exist, encodings, CMaps, Unicode values. Also the fonts used in annotations, tiling patterns and Type 3 glyphs |
| Annotations | Tags, descriptions, tab order, links and where they lead, form fields, flags, rich text against plain text, attached files, media clips |

Reported as skipped, so the report doesn't pass: the few predefined Chinese, Japanese and Korean CMaps that `pdfc-text` has no table for, such as `GBpc-EUC-H`, and anything beyond a [resource limit](TIGERSTYLE.md).

Not checked and not reported, both for PDF/UA-2 only:

- private-use characters in text strings other than those of the structure, bookmarks and page content;
- whether a picture in the appearance of a signature has a description.

### Compared with veraPDF

[veraPDF](https://verapdf.org) is the open validator the PDF Association supports. It served as an independent reference and is not part of any crate.

- 756 small documents, most with one mistake, for both parts: the same rules are reported for 726. The other 30 differ on purpose, each with its reason, in `crates/pdfc-ua/tests/verapdf.rs`.
- 17 files made by Typst, WeasyPrint and LibreOffice, held against both parts: no difference.
- 571 real files after [tagging them](#tag-a-file-that-has-no-tags): both tools could read 555 of them in full, and the same rules are reported for all but 8.
- 76 real files that came with tags: both tools could read 71 in full, and the same rules are reported for 64 (PDF/UA-1) and 63 (PDF/UA-2).
- 1,615 parts split from those two groups: the same rules are reported for all but 17. Parts of files that pass break no new rule except the order of heading levels and, for PDF/UA-2, links that led to other pages.
- Files created by pdf-common, and merges of files that pass, pass veraPDF for the part they claim.

To repeat the comparison after changing the documents:

```sh
cd crates/pdfc-bench/helpers/accessibility
mvn dependency:copy-dependencies -DoutputDirectory=/tmp/ua-lib
mkdir /tmp/ua-cases
PDFC_UA_CASES=/tmp/ua-cases cargo test -p pdfc-ua --test verapdf
java -cp '/tmp/ua-lib/*' Verdicts.java /tmp/ua-cases > ../../../pdfc-ua/tests/verapdf-expected.txt
```

## PDF 2.0

| Feature | Today |
| --- | --- |
| Open files that say 2.0, in the header or the catalog | Yes |
| AES-256 encryption (revision 6) | Read and write, with passwords prepared (SASLprep) in `pdfc-ops` |
| UTF-8 text strings | Yes |
| Structure namespaces and structure destinations | Created, kept when merging, and checked |
| Containment rules for tags (ISO/TS 32005) | Checked |
| Black point compensation, page-level output intents | Used by `pdfc-render`, output intents on request |
| Spectral data | Read and write as data |
| Associated files, document parts, rich media, geospatial data | Read and write as data in `pdfc-ops`. Merging keeps associated files and document parts, and splitting keeps document parts. 3D models and media are not drawn or played |
| Digital signatures, AES-GCM and integrity protection (ISO/TS 32003 and 32004) | Yes; see [PDF 2.0 in pdf-common](PDF20.md) for what each covers |

New files are PDF 1.7 unless you ask for 2.0 with `Builder::pdf20` or write PDF/UA-2. `pdfc_ops::pdf20::upgrade` turns an existing document into PDF 2.0. Merging and splitting keep the version.

## Speed

Untagged files take the same path as before. The 46 existing jobs that touch the changed crates (loading, merging, splitting, creating, fonts, reading and drawing) ran in seven rounds, old and new code in turns: the average is unchanged (1.00×), and every job is within 3% either way.

| Job | pdf-common | Target | Speedup | For comparison |
| --- | ---: | ---: | ---: | --- |
| Create a tagged report, 1 page | 0.57 ms | krilla 0.79 ms | 1.4× | iText 4.36 ms (7.6×) |
| Create a tagged report, 20 pages | 3.99 ms | krilla 8.13 ms | 2.0× | iText 68.4 ms (17×) |
| Create a tagged report, 200 pages | 38.4 ms | krilla 78.3 ms | 2.0× | iText 800 ms (21×) |
| Merge 2 tagged files of 20 pages | 6.61 ms | PDFBox 16.7 ms | 2.5× | iText 9.39 ms (1.4×); qpdf, tags lost 3.51 ms (0.53×) |
| Merge 20 tagged files of 20 pages | 78.0 ms | PDFBox 182 ms | 2.3× | iText 109 ms (1.4×); qpdf, tags lost 40.8 ms (0.52×) |
| Extract 100 of 200 tagged pages | 28.1 ms | PDFBox 86.3 ms | 3.1× | iText 31.9 ms (1.1×) |
| Split 20 tagged pages into single files | 5.12 ms | PDFBox 12.5 ms | 2.4× | iText 5.7 and 9.9 ms in two runs |
| Split 200 tagged pages into single files | 64.2 ms | PDFBox 398 ms | 6.2× | iText 133 ms (2.1×) |
| Check for PDF/UA-1, 20 pages | 3.55 ms | veraPDF 127 ms | 35.7× | pdfua, 12 rules 39.7 ms (11×) |
| Check for PDF/UA-1, 200 pages | 34.7 ms | veraPDF 1,394 ms | 40.2× | pdfua, 12 rules 418 ms (12×) |
| Check krilla's file for PDF/UA-1, 20 pages | 3.98 ms | veraPDF 138 ms | 34.6× | pdfua, 12 rules 56.2 ms (14×) |
| Check for PDF/UA-2, 20 pages | 3.71 ms | veraPDF 154 ms | 41.4× |  |
| Open and read the structure tree, 200 pages | 11.0 ms | PDFBox 42.5 ms | 3.9× |  |

Speedup is the other tool's time divided by ours, and below 1× means it is faster than pdf-common.

- **Slower than qpdf:** qpdf merges the same files in about half the time, but its result has no tags left, so it isn't accessible any more.
- **Below the 1.5× goal:** the one-page report. About 0.4 of its 0.57 ms doesn't depend on the number of pages, such as embedding the font.
- **What tags cost:** the same report without tags takes 0.44, 1.7 and 12.9 ms, so tagging makes creation 1.3 to 3 times slower. The 200 pages hold 12,601 elements. The file grows from 127 KB to 381 KB; krilla's is 1.7 MB.
- **WebAssembly size:** `pdfc-wasm` merges tagged files too, so the module grew from 566 to 769 KB (183 to 239 KB with gzip) when this was added.
- **What a check compares:** pdfc-ua covers the rules [described above](#check), and veraPDF covers all rules of its profile. The files in the table pass both.

Method: Intel Xeon (AVX-512), 4 vCPUs in a cloud VM, 15 GB RAM, Ubuntu 24.04, Rust 1.100.1, OpenJDK 21.0.13, Python 3.13, on 2026-12-29. Times are the mean of two full runs' medians; the PDF/UA-2 row is one run. The runs agreed within 5%, except iText's extraction at 11% and PDFBox's splitting of 200 pages at 12%. Java and Python tools ran in warm processes that timed themselves, Java after eight seconds of warm-up. Reports made by pdf-common and krilla hold the same pages, structure and text, which `accessibility_parity.rs` tests. Every reference result had to keep the tags, except qpdf's. iText also lays out the text itself, so its creation times include more work.

```sh
mvn -f crates/pdfc-bench/helpers/accessibility/pom.xml dependency:copy-dependencies -DoutputDirectory=/tmp/ua-lib
python3 -m pip install -r crates/pdfc-bench/requirements.txt
PDFC_BENCH_JAVA_LIBS=/tmp/ua-lib cargo bench -p pdfc-bench --bench accessibility
```
