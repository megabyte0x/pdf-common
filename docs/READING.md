# Reading PDF pages

Load or decrypt the document once with `pdfc_core::Document`. Page numbers start at one.
All APIs operate on the supplied document in memory. No system font lookup, network requests or external processes run in the libraries.

```rust
let page = pdfc_content::Page::new(&doc, 1)?;
let glyphs = pdfc_text::extract_page(&doc, 1)?;
let text = pdfc_text::extract_text(&doc, 1)?;
let bookmarks = pdfc_text::outlines(&doc)?;
let image = pdfc_render::render_with_fonts(
    &doc, 1, 2.0, &[(b"Helvetica", arial_bytes)], pdfc_raster::Color::WHITE,
)?;
let rgba = image.to_rgba8();
```

## Coverage

- `Page::walk` processes content arrays as one stream. It resolves inherited resources, scopes q/Q and cm, visits inline and external images, and executes nested Form XObjects with local resources and matrices. The renderer applies form bounding boxes. A visitor can receive events before a later error. Discard partial results on error.
- `pdfc_text::interpret` sends graphics events and glyphs to one sink. Glyph matrices map em coordinates to unrotated PDF user space, with the baseline origin in e and f. Advances include spacing. The interpreter handles text matrices, leading, rise, horizontal scaling, character and word spacing, both quote operators and TJ adjustments. Extraction includes invisible text and follows content order. Line breaks and spaces are geometric estimates. It does not perform layout analysis, bidi reordering, OCR, tagged reading order or ActualText replacement.
- Simple fonts use Annex D encodings, Differences, glyph names, explicit widths and standard 14 metrics. Horizontal Type 0 supports Identity-H, embedded code spaces, cidchar/cidrange, W/DW and CIDToGIDMap. ToUnicode supports bfchar and both bfrange forms, UTF-16 surrogate pairs and multiple characters. Unmapped codes fail extraction. Explicit U+FFFD is valid. Vertical text, predefined regional and inherited CMaps, arbitrary PostScript and Type 3 are unsupported.
- Outlines are flat preorder entries with depth and local targets. Explicit destination arrays, GoTo actions, legacy Dests and name trees retain the view mode and nullable arguments. Remote actions are never executed.
- `render_page` draws visible embedded text and graphics on white. Use `render_with_fonts` to supply a background and explicit substitutes keyed by exact BaseFont bytes for unembedded fonts, or `render_with_options`/`render_with_report` with `FallbackFonts` (class-based substitutes) and `MissingFonts::Skip` to skip uncovered unembedded glyphs instead of failing (`MissingFonts::Error` is the default). No font files are bundled. Substitutes can differ in glyph shapes and hinting. PDF widths control placement.
- Glyph outlines come from TrueType, OpenType, bare Type1C/CIDFontType0C or a limited binary eexec Type 1 reader. Type 1 requires conventional RD or -| strings, standard 1000-unit coordinates and supported relative path commands. Custom PostScript, ASCII-hex eexec, flex and seac in Type 1 are outside scope. Bare CFF assumes 1000 units per em. Simple sfnt uses a single Unicode scalar per glyph. Text modes 0–3 support fill, stroke, both and invisible. Text clipping is unsupported.
- The page viewport intersects MediaBox and CropBox and applies quarter-turn rotation. Output is premultiplied RGBA8. Painting includes lines, rectangles, cubic curves, both fill rules, clips, dashed strokes, device gray/RGB/CMYK, constant alpha, all sixteen blend modes and RGB transparency groups. Raw and core-filtered images support packed 1/2/4/8-bit components, stencils, uniform identity or reversed decode ranges, same-size grayscale soft masks, nearest and bilinear sampling. JPEG uses the workspace decoder.
- Image codecs must be the last filter. CCITT handles Group 3 and 4 streams. JBIG2 supports a single finite page of immediate MMR generic regions with OR or REPLACE. Arithmetic coding, globals and dependent segments are unsupported. JPEG 2000 accepts unsigned 8-bit grayscale, one tile, one layer, one code-block per subband and zero or one reversible 5/3 decomposition.
- Images and vector paint support Indexed over DeviceRGB, CalGray with a zero black point, and three-channel ICCBased matrix profiles with unit ranges and relative colorimetric intent. ICC images accept raw samples and ordinary stream filters. Terminal image codecs and other ICC intents are unsupported. Profiles are capped at 4 MiB each and 16 MiB per page. Only the first 256 profiles on a page can cache byte conversions (1.5 MiB total). Later profiles use scalar conversion.
- Page content excludes annotations and widget appearances. The renderer rejects unsupported painting operators, shadings, patterns, unsupported color spaces, graphics-state soft masks, optional content and non-default UserUnit. It does not simulate print overprint or select output intents. Parsing is scoped to these features and does not validate every PDF conformance rule.

## Resource limits

The document loader has its own limits. Each page walk allows 500,000 document objects, 128 parent levels, 4,096 content streams, 8 MiB page bytes, 32 MiB encoded and 16 MiB expanded content, 250,000 operators, 500,000 operand objects, 24 nested operand levels, 4,096 form calls and 20 nested forms. Each program allows 128 graphics saves. The shared text interpreter limits total saved state to 256 frames.

Each page allows 64 font resources, 131,072 combined CMap and CID width entries, 250,000 glyphs and 4 MiB mapped UTF-8 plus at most one separator per glyph. Navigation allows 100,000 pages, 65,536 tree steps, 64 outline levels, 32 name-tree levels and 2 MiB of encoded titles.

A renderer keeps up to 1,024 coverage masks of up to 4,096 pixels each per page. Eligible repeated fill-only glyphs reuse the coverage while charging the original drawing work. Other glyphs follow the path renderer.

Rendering limits each side to 16,384 pixels and each surface to 16,777,216 pixels. It charges a billion estimated work units across path complexity, pixel coverage, clipping, groups and images. Other caps include 128 MiB of image work, 128 Mi pixels of clip work, 32 million group pixels, 1.5 million path segments, 8,192 operations per path, 32 font programs sharing 32 MiB, 4,096 cached glyphs, 500,000 cached outline segments, 64 cached shadings, and per-mesh limits of 262,144 vertices, 16,384 patches, 32×32 patch subdivision and 16 MiB of decoded stream data. Work estimates are conservative and can reject complex valid documents. They are not wall-clock or resident memory guarantees.

## Comparisons

Run `cargo bench -p pdfc-bench --bench reading -- --quick`. The Rust references use lopdf and a fixture-specific lopdf + tiny-skia renderer. Optional Python helpers use PyMuPDF and pypdfium2. Node uses pdfjs-dist and its canvas backend. Set `PDFC_PYTHON` to the virtual environment interpreter and `NODE_PATH` to the module directory. `PDFC_FONT_DIR` defaults to the macOS supplemental font directory and expects Arial.ttf, Times New Roman.ttf and Courier New.ttf. Missing helpers or fonts are reported as skips.

All engines receive the same PDF bytes. Loading and startup are excluded. Each helper warms up three times and returns the median of five batches of four operations in quick mode or twenty otherwise. The external engines can cache page data. The Rust renderer builds its caches per call. The grid check covers all 595 × 842 RGB pixels. The text comparison checks all 45 lines and the first baseline origin within 0.1 point. The lopdf check ignores line breaks because it joins lines. Font rendering compares each line's ink extent (two pixels left, five right) and requires substantial ink within a factor of two across engines. This checks placement and missing lines, not exact glyph fidelity. A quick run is a smoke measurement. These candidates have not cleared the repository's performance gate.
