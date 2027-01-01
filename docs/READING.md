# Read and draw PDF pages

Pages are counted from 1 here.

## Text and bookmarks

This needs the `read` group: `cargo add pdfc --features read`.

```rust
use pdfc::{core::Document, text};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bytes = std::fs::read("report.pdf")?;
    let doc = Document::load(&bytes)?;
    println!("{}", text::extract_text(&doc, 1)?);
    for entry in text::outlines(&doc)? {
        println!("{}{}", "  ".repeat(entry.depth.into()), entry.title);
    }
    Ok(())
}
```

`extract_page` gives every letter with its place on the page. `text_content` gives pieces of text with their places, and carries on where a letter has no Unicode value.

For more than a page or two, make one `TextReader` and ask it for each page. It finds the pages and reads the fonts once, and a book takes about a third of the time:

```rust
let mut reader = text::TextReader::new(&doc);
for page in 1..=reader.page_count() {
    println!("{}", reader.extract_text(page)?);
}
```

## Draw pages

Two crates turn pages into images. Pick by what should happen when a file is damaged or uses something unusual.

| | `pdfc-view` | `pdfc-render` |
| --- | --- | --- |
| **Use it for** | Showing any PDF, like a viewer does | Files you know, where a wrong page is worse than an error |
| **When something can't be read** | Draws the rest of the page | Returns an error |
| **Fonts the file leaves out** | Uses installed fonts, then its own | Uses only the fonts you supply |
| **Threads** | All cores | One |
| **Install** | `cargo add pdfc-view` | In the `read` group |

This draws every page at 144 DPI and saves each as a PPM image:

```rust
use pdfc_view::{Document, RenderOptions};
use std::sync::Arc;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let doc = Arc::new(Document::open_file("report.pdf")?);
    let pages: Vec<usize> = (1..=doc.page_count()).collect();
    // 2 pixels per point is 144 DPI.
    doc.render_pages(&pages, 2.0, &RenderOptions::default(), |number, image| match image {
        Ok(image) => {
            let mut file = format!("P6 {} {} 255\n", image.width, image.height).into_bytes();
            file.extend(&image.rgb);
            if let Err(error) = std::fs::write(format!("page-{number}.ppm"), file) {
                eprintln!("page {number}: {error}");
            }
        }
        Err(error) => eprintln!("page {number}: {error}"),
    });
    Ok(())
}
```

- **One page:** `Document::render` draws a page at the width and height you give.
- **Files from strangers:** set `RenderOptions::time_limit`. Without it, a page made to be slow can take minutes. `render_in_time` tells you whether the limit cut a page short.
- **The same picture on every machine:** call `pdfc_view::allow_system_fonts(false)`, so that only the built-in fonts are used.
- **Passwords:** `pdfc-view` opens only files that need none. Decrypt others first with `pdfc_ops::doc::open_with_password`.

`pdfc-view` draws 1,757 pages of 613 real files in 7.4 s (one core, Linux).

With `pdfc-render`, you supply the fonts that a file leaves out:

```rust
use pdfc::{core::Document, raster::Color, render};

fn first_page(pdf: &[u8], arial: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let doc = Document::load(pdf)?;
    let image = render::render_with_fonts(&doc, 1, 2.0, &[(b"Helvetica", arial)], Color::WHITE)?;
    Ok(image.to_rgba8())
}
```

## What `pdfc-text` and `pdfc-render` cover

This list and the limits below are about the strict crates: `pdfc-content`, `pdfc-text` and `pdfc-render`. They look up no system fonts, use no network and start no other program. `pdfc-view` reads much more, such as every kind of JBIG2 and JPEG 2000 image.

- `Page::walk` processes content arrays as one stream. It resolves inherited resources, scopes q/Q and cm, visits inline and external images, and executes nested Form XObjects with local resources and matrices. The renderer applies form bounding boxes. A visitor can receive events before a later error. Discard partial results on error.
- `pdfc_text::interpret` sends graphics events and glyphs to one sink. Glyph matrices map em coordinates to unrotated PDF user space, with the baseline origin in e and f. Advances include spacing. The interpreter handles text matrices, leading, rise, horizontal scaling, character and word spacing, both quote operators and TJ adjustments. Extraction includes invisible text and follows content order by default. Line breaks and spaces are geometric estimates. `extract_text_with` and `text_content` can apply ActualText replacements. `text_content` returns positioned items and can order upright lines from top to bottom. Extraction does not perform column analysis, bidi reordering, OCR or tagged reading order. It rejects optional content.
- Simple fonts use Annex D encodings, Differences, glyph names, explicit widths and standard 14 metrics. Horizontal Type 0 supports Identity-H, embedded code spaces, cidchar/cidrange, W/DW and CIDToGIDMap. ToUnicode supports bfchar and both bfrange forms, UTF-16 surrogate pairs and multiple characters. Unmapped codes fail `extract_page` and `extract_text`. By default `text_content` replaces them with U+FFFD and reports the count. Explicit U+FFFD is valid. Extraction also supports 18 predefined horizontal CJK CMaps and maps Adobe GB1, CNS1, Japan1 and Korea1 CIDs to Unicode. The renderer does not support predefined CMaps other than Identity-H. The renderer draws Type 3 glyphs, but extraction rejects Type 3 fonts. Vertical text, inherited CMaps and arbitrary PostScript are unsupported.
- Outlines are flat preorder entries with depth and local targets. Explicit destination arrays, GoTo actions, legacy Dests and name trees retain the view mode and nullable arguments. Remote actions are never executed.
- `render_page` draws visible embedded text and graphics on white. Use `render_with_fonts` to supply a background and explicit substitutes keyed by exact BaseFont bytes for unembedded fonts, or `render_with_options`/`render_with_report` with `FallbackFonts` (class-based substitutes) and `MissingFonts::Skip` to skip uncovered unembedded glyphs instead of failing (`MissingFonts::Error` is the default). No font files are bundled. Substitutes can differ in glyph shapes and hinting. PDF widths control placement.
- Glyph outlines come from TrueType, OpenType, bare Type1C/CIDFontType0C or a limited binary eexec Type 1 reader. Type 1 requires conventional RD or -| strings, standard 1000-unit coordinates and supported relative path commands, including flex and seac. Custom PostScript and ASCII-hex eexec in Type 1 are outside scope. Bare CFF assumes 1000 units per em. Simple sfnt uses a single Unicode scalar per glyph. Text modes 0–7 support fill, stroke, both, invisible and clipping. Type 3 glyphs do not add to the clip.
- The page viewport intersects MediaBox and CropBox and applies quarter-turn rotation. Output is premultiplied RGBA8. Painting includes lines, rectangles, cubic curves, both fill rules, clips, dashed strokes, device gray/RGB/CMYK, constant alpha, all sixteen blend modes, RGB transparency groups, and alpha and luminosity soft masks. It also covers shading types 1–7, shading patterns, and colored and uncolored tiling patterns. Raw and core-filtered images support packed 1/2/4/8-bit components, stencils, finite Decode ranges, same-size grayscale soft masks with optional Matte, nearest and bilinear sampling. JPEG uses the workspace decoder.
- Image codecs must be the last filter. CCITT handles Group 3 and 4 streams. JBIG2 supports a single finite page of immediate generic and text regions with OR or REPLACE, symbol dictionaries and JBIG2Globals. Generic regions use MMR or arithmetic coding. Text regions use arithmetic coding or a subset of the standard Huffman tables. Stripes, custom Huffman tables, pattern dictionaries, halftones and standalone refinement regions are unsupported. JPEG 2000 accepts unsigned 8-bit grayscale or full-resolution RGB, one tile, one layer, LRCP order, default precincts and up to seven reversible 5/3 or irreversible 9/7 decompositions. JPEG 2000 alpha is unsupported.
- Images and vector paint support Indexed over DeviceRGB, CalGray with a zero black point, Lab, Separation, DeviceN with up to 16 components, and ICCBased gray, RGB and CMYK profiles. ICC profiles can use matrix/TRC or lookup-table transforms with all four rendering intents. ICC images accept raw samples, ordinary stream filters and terminal image codecs with a matching component count. CalRGB and Indexed over other base spaces are unsupported. Profiles are capped at 4 MiB each and 16 MiB per page. Only the first 256 profiles on a page can cache byte conversions. Later profiles use scalar conversion.
- By default, rendering excludes annotations and widget appearances and rejects optional content. With `render_with_options`, `Annotations::NormalAppearance` draws static normal appearances, and `OptionalContent::DefaultView` or `ShowAll` handles layers. UserUnit scales the page. The renderer rejects unsupported painting operators, unsupported color spaces, and explicit or color-key image masks. `OutputIntents::Convert` converts device colors with the profiles of the output intents. It does not simulate print overprint. Parsing is scoped to these features and does not validate every PDF conformance rule.

## Resource limits

The document loader has its own limits. Each page walk allows 500,000 document objects, 128 parent levels, 4,096 content streams, 8 MiB page bytes, 32 MiB encoded and 16 MiB expanded content, 250,000 operators, 500,000 operand objects, 24 nested operand levels, 4,096 form calls and 20 nested forms. Each program allows 128 graphics saves. The shared text interpreter limits total saved state to 256 frames.

Each page allows 64 font resources, 131,072 combined CMap and CID width entries, 250,000 glyphs and 4 MiB mapped UTF-8 plus at most one separator per glyph. Navigation allows 100,000 pages, 65,536 tree steps, 64 outline levels, 32 name-tree levels and 2 MiB of encoded titles.

A renderer keeps up to 1,024 coverage masks of up to 4,096 pixels each per page. Eligible repeated fill-only glyphs reuse the coverage while charging the original drawing work. Other glyphs follow the path renderer.

Rendering limits each side to 16,384 pixels and each surface to 16,777,216 pixels. It charges a billion estimated work units across path complexity, pixel coverage, clipping, groups and images. Other caps include 128 MiB of image work, 128 Mi pixels of clip work, 32 million group pixels, 1.5 million path segments, 8,192 operations per path, 32 font programs sharing 32 MiB, 4,096 cached glyphs, 500,000 cached outline segments, 64 cached shadings, and per-mesh limits of 262,144 vertices, 16,384 patches, 32×32 patch subdivision and 16 MiB of decoded stream data. Work estimates are conservative and can reject complex valid documents. They are not wall-clock or resident memory guarantees.

## Comparisons

Run `cargo bench -p pdfc-bench --bench reading -- --quick`. The Rust references use lopdf and a fixture-specific lopdf + tiny-skia renderer. Optional Python helpers use PyMuPDF and pypdfium2. Node uses pdfjs-dist and its canvas backend. Set `PDFC_PYTHON` to the virtual environment interpreter. Node modules load from `crates/pdfc-bench/node_modules`. `PDFC_FONT_DIR` defaults to the macOS supplemental font directory and expects Arial.ttf, Times New Roman.ttf and Courier New.ttf. Missing helpers or fonts are reported as skips.

All engines receive the same PDF bytes. Loading and startup are excluded. Each helper warms up three times and returns the median of five batches of four operations in quick mode or twenty otherwise. The external engines can cache page data. The Rust renderer builds its caches per call. The grid check covers all 595 × 842 RGB pixels. The text comparison checks all 45 lines and the first baseline origin within 0.1 point. The lopdf check ignores line breaks because it joins lines. Font rendering compares each line's ink extent (two pixels left, five right) and requires substantial ink within a factor of two across engines. This checks placement and missing lines, not exact glyph fidelity. A quick run is a smoke measurement. These candidates have not cleared the repository's performance gate.
