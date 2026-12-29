# Roadmap

## Available in Rust

The [library map](LIBRARY_MAP.md) tracks each upstream dependency and the API it covers. The original PDF, compression, cryptography, archive, JPEG and WASM crates now sit alongside text encoding, font, PNG, WebP, raster, HTML sanitization, HTTP, presentation and OCR libraries.

The document engines share a content interpreter for positioned text and rendering. Readers can supply font substitutions for unembedded fonts. [Creation, compression and Office conversion](MEG-117.md) have separate entry points and explicit limits. The WASM module in this repository still exports size analysis, merge and right-angle rotation.

## Image, color and shaping plan

| Crate | First implementation | Next milestone |
| --- | --- | --- |
| `pdfc-ccitt` | Fax rows, PDF polarity and byte alignment | Uncompressed mode and damaged-row recovery |
| `pdfc-jbig2` | Compose MMR generic regions | Arithmetic generic regions, then shared symbol dictionaries and text |
| `pdfc-jpx` | Reversible grayscale, one code-block per subband | Multiple blocks, RGB and more resolutions, then irreversible 9/7 |
| `pdfc-color` | Indexed RGB, CalGray and RGB ICC matrix profiles | Lab, LUT profiles, CMYK profiles and spot colors |
| `pdfc-shape` | Latin clusters, selected Arabic forms and Devanagari reordering | Marks, ligatures, bidi runs and remaining Indic scripts |

Require exact lossless samples, reference color patches and glyph-position checks before widening each profile. See [benchmarks for all five engines](benchmarks/engines.md), [rendering limits](READING.md) and [text creation](MEG-117.md).

## App integration

Local PDF already uses the shared Rust implementations for size analysis, merge, rotation, MD5, ZIP and JPEG. The next replacement is PowerPoint export for editable text and page images. Keep existing fallbacks for workloads without equivalent output and speed evidence. Compare against the exact app dependency and include allocation, transfer and packaging costs.

## Remaining work

- Improve the slow rows in the [benchmark report](benchmarks/RESULTS-x86.md). Recheck accuracy, file size and peak memory alongside throughput.
- Extend font shaping and PDF graphics coverage before replacing a full viewer. Expand reference comparisons beyond synthetic pages.
- Accessible PDF: tag form fields and other annotations, tag files that already exist, keep tags in the remaining split functions, and cover the checks [listed as missing](ACCESSIBILITY.md#check).
- Extend Office layout fidelity, document styling and non-Latin coverage. Keep a full Office renderer for complex documents.
- Evaluate placement-aware downsampling, PDF/A and additional OCR languages separately.

Whisper, browser page capture through html2canvas, unused lamejs and browser polyfills are outside this library's scope.
