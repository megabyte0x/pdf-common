# Changelog

All crates share one version. Until 1.0 the API can change between versions; changes that can break a build are listed under each version.

## 0.2.1 (2027-01-02)

Nothing was removed or changed in the public Rust API since 0.2.0, so code that builds with 0.2.0 builds with this version.

### Added

- **`pdfc_png::encode_to_writer` writes a PNG straight to a file or another stream.** It needs about 1.2 MB of memory for a picture of 2000 by 2000 pixels, where `encode` needs 10 MB for a color one. Arguments are checked before the first byte is written, and the new `WriteError` tells a wrong argument from a failed write.
- **A Python package, `pdfc`,** on PyPI once it is published. Open, merge, split, turn, encrypt and decrypt PDFs, read text and its boxes, draw pages, OCR, compress, PDF/A, and Office files to PDF. One typed wheel for each system works on Python 3.10 and later, with no system libraries; long work runs without the GIL, and everything that can go wrong with a file is an exception. [Guide](docs/PYTHON.md).
- **A package for JavaScript and TypeScript**, `pdf-common` on npm once it is published: merge, split, extract, rotate, crop, scale, fill in forms, encrypt, decrypt, compress, read text, draw pages and sign, in browsers and Node.js. See [its README](npm/README.md) and [how it came about](docs/NPM.md).
- `pdfc-wasm` has exports for all of that, in five groups behind the features `pages` (on by default), `text`, `compress`, `render` and `sign`. They say in words what went wrong. The exports it had before are unchanged.
- `pdfc_ops::boxes::page_sizes` reads the size of every page at once.
- `pdfc_text::TextReader` reads the text of many pages of one document. It finds the pages and reads each font once, where the functions for one page do both at every call. Results and limits are the same.
- `pdfc-view` works in WebAssembly modules without threads and clock, where it used to panic.

### Changed

- Where a file writes full names such as `quiz.1.a` on its top-level fields, a merge now renames them at the beginning, to `quiz-2.1.a` instead of `quiz.1.a-2`, so that scripts still find `quiz.1`.
- `pdfc-view` draws some heavy pages more exactly when `RenderOptions::refine` is set. Small pattern tiles that are turned or lie inside other tiles are looked up at many more places, and pixels where several shapes meet are drawn again with 81 samples on pages that take over a second.
- With `RenderOptions::refine`, small curves no longer come out a little too small, thin lines that lie on themselves count once, faint colors on top of each other add up to the right color, and blend modes such as Difference are right at the edges of shapes. Pages whose drawing depends on such modes get more samples in the time there is.
- `pdfc-view` counts the rows of shapes with thousands of edges four times as finely across and twice as finely down, in the same time or a little more.
- On a Mac, `pdfc-view` draws Helvetica that is not embedded with Arial, as other viewers do. The euro sign of the Mac's own Helvetica is wider than its place in the text.
- `pdfc-view` stretches an upright image to the whole pixels it fills, as other viewers do. A rectangular clip lets whole pixels through, so what a page cuts in two at one place meets without a light line between the parts.
- `pdfc-view` converts colors with ICC profiles as other viewers do, with the darkest color of a printing profile as black. Dark CMYK pictures used to come out too light.
- With `RenderOptions::refine`, pages that depend on blend modes such as Difference are drawn up to 17 times instead of 9, each time moved a little. That comes closer in the same time than fewer drawings with more samples.

### Speed

Times on an x86-64 server core; other processors gain less or nothing where a line names instructions.

- `pdfc-crypto` checks signatures 1.7 to 4.5 times as fast. ECDSA and Ed25519 gained on every processor; RSA, P-256 and Ed448 gain more with the 52-bit integer instructions of AVX-512. Opening an RSA key takes a third of the time.
- SHA-1 uses the SHA instructions of x86-64 processors (4.6 times as fast), and SHA-3 uses AVX-512 (1.7 times).
- `pdfc-encoding` decodes short text strings, such as titles and field names, 1.4 to 3.4 times as fast, and up to 7 times with AVX-512.
- `pdfc-encoding` decodes UTF-16 in other scripts than Latin up to twice as fast with AVX-512.
- Files encrypted with RC4 or AES-128 open about twice as fast when they have many short streams. New in `pdfc-crypto` for this: `rc4::rc4_each` and `md5::digest_each` work on many messages at once.
- `pdfc-flate` unpacks streams of real PDF files 1.35 to 1.45 times as fast. One look-up now often gives a literal and the match after it, and the tables are built in a fifth of the time.
- `pdfc-flate` compresses at the default level up to 1.4 times as fast, and looks for the end of a block more often: streams of real PDF files come out 2 to 4% smaller, and an embedded font 14%. Text that repeats little else than words can be 3% larger than before at the same level.
- Reading the text of whole files with the new `TextReader` takes about half the time over 200 real files, and less than a third for books of many pages.
- Merging and splitting documents with many objects is up to 10% faster: looking up object ids and writing numbers cost less.
- `pdfc-png` compresses screenshots 1.3 times as fast with AVX2, with the same result.
- `pdfc-png` no longer keeps a second, filtered copy of a picture while it compresses it, at any level. That saves 12 MB for a color picture of 2000 by 2000 pixels.
- `pdfc-render` converts whole images at once: a page with pictures in several ICC color spaces renders six times as fast. In pictures with a table profile about 3 colors in 100,000 round one level the other way.
- `pdfc-raster` asks for the memory of large pictures ahead of time when it blends them. Overlay and Multiply on 2000 by 2000 pixels took up to four times as long whenever other programs used the processor's shared cache.
- `pdfc-color` converts pixels through ICC profiles with lookup tables 1.6 times as fast, and 8-bit Lab pixels too. The last rounding step now compares with the exact boundary between two sRGB levels.
- **On Apple chips** the gains are smaller: 8% on average over 234 jobs on an M2 Pro. A page with ICC pictures renders 5.9 times as fast there, Ed448 signatures are checked 3.9 times as fast and Ed25519 ones 2.8 times.
- **What got slower on Apple chips:** seven jobs run at 92 to 96% of their speed in 0.2.0. Five convert pixels through Lab and ICC lookup tables, one unpacks a stream of text, and one decodes short UTF-8 strings.

### Fixed

- **Merged forms: scripts follow renamed fields.** When two files have a field `Name`, a merge renames the later one to `Name-2`. The scripts, buttons and signature locks of that file now use the new name too, also where a script puts the name together while it runs. Functions that both files define get separate names, so each file's scripts keep working on its own fields. `MergeNoteKind::ScriptsNotFollowed` counts scripts that may still use an old name.
- A merge also sees that two fields have the same name when the files write it in different encodings.
- **Split pages no longer carry pictures they don't draw.** When the pages of a file share one list of pictures, fonts and other resources, every part used to get the whole list: a file of 14 MB with 153 pages became 2 GB, and is now 24 MB. A part keeps what its content names, and everything when some of the content can't be read. This holds for every way to split or extract pages, also in the packages for Python and JavaScript. Extracting all pages, merging and editing pages in place keep the lists as they are. Other files take 5 to 15% longer to split, and pages with large drawings more, because their content has to be read.
- `Dictionary::retain` in `pdfc-core` keeps the entries that a closure picks.
- `pdfc-view` no longer runs out of stack, which ended the whole program, on a page whose forms, groups or masks lie more than about 700 deep inside one another. It still leaves out what is over 1,000 deep.
- `pdfc-view` draws these like the standard says:
  - Letters of one text object that lie on each other in different colors, or that are turned both ways, no longer show through when they are half transparent.
  - A tiling or shading pattern stays where it was set when a form uses it.
  - A form that is used many times keeps the font size, spacing and text mode set around it.
  - An image with a soft mask of its own ignores the one in the graphics state.
  - The colors of a mesh in Lab are mixed in Lab.
  - A spot color whose function jumps from one color to another shows no shade in between.
  - A code that `/Differences` maps to `/.notdef` paints nothing and is as wide as a space.
  - The operator `v` after a closed path starts from the first point of that path.
  - CMYK without any ink is pure white, not one step darker.

## 0.2.0

### Added

- **Merging with little memory.** `merge_files` reads the inputs one at a time and writes the result as it is made; `merge_fetched` does the same for inputs from anywhere, and `merge_pdfs_to` for inputs in memory. One merge of 589 files (290 MB) peaks at 72 MB instead of 1.2 GB, with the same result as `merge_pdfs`.
- In `pdfc-core`: `ObjectWriter` writes a PDF one object at a time, `Document::load_catalog` reads the catalog of a file without the rest, and `Object::parse` reads one object.
- **Merging and splitting keep what a document says about itself.** Title, author and other document information, XMP metadata, viewer preferences, page mode and layout, and language. A merge takes information and metadata from the first input with a title, and preferences where all inputs agree. Claims that hold for one file only, such as a PDF/A identifier, are left out.
- **Merging keeps portfolios.** Several collections become one, with the columns and folders of all.
- **Merging keeps the open action** of the first input, and every article thread.
- **Visible signatures.** `signing::sign_visible` in `pdfc-sign` shows a signature on a page, as text or as a page of another PDF.
- **Encrypted files can be signed.** The functions of `pdfc_sign::signing` take a `PdfFile` with a password as well as plain bytes. `Document::save_incremental_with_password` in `pdfc-core` appends a revision to an encrypted file.
- **Encryption for certificates.** `doc::save_encrypted_for` and `doc::open_with_certificate` in `pdfc-ops` write and open files that open with the private key of a certificate instead of a password. The key stays with the caller.
- `pdfc-crypto` encrypts short keys with RSA (PKCS #1 v1.5 and OAEP) and decrypts triple DES and RC2, for old files only.
- **Signature fields.** `pdfc_sign::field` reads and writes locks and seed values, adds empty signature fields, and `Signature::broken_locks` names locked fields that were changed after signing.
- **Tags.** `pdfc_ops::elements` lists the tags of a document and writes what PDF 2.0 added: pronunciation, namespaces, references between elements, new attributes, and links that lead to an element. Merging and splitting keep pronunciation lexicons.
- **Drawing by the entries of PDF 2.0.** `pdfc-render` and `pdfc-view` paint an annotation with its blend mode. `pdfc-render` applies black point compensation where a page asks for it, and converts device colors with the output intents when `RenderOptions::output_intents` says so.
- `pdfc_color::IccTransform::parse_compensated` converts with black point compensation (ISO 18619).
- **3D views.** `pdfc_ops::views3d` reads and writes cameras, lighting, render modes, cross sections, parts and measurements, and the action that sends a command to rich media.
- `annotations::read_path` and `set_path` for outlines with curves, and mixing hints and spectral data in `intents`.
- `pdfc_sign::attest` reads usage rights and reads and writes legal attestations.
- `metadata::read_object_xmp` and `set_object_xmp` read and write the metadata of a single page, font, image or other object.
- **Pairing two files page by page.** `overlay_pages` in `pdfc-ops` draws page 1 of one document over or under page 1 of another, and so on; `overlay_pairs` takes any pairs you list. When the overlay runs out of pages the rest stay as they are, or get its last page, or start again from its first. Fonts and pictures that several pages share are copied once. Links, notes and form fields of the overlaid pages are not carried over.
- **Turning chosen pages.** `rotate_pages` in `pdfc-ops` turns some or all pages of an opened document, by an angle or to one. It takes password-protected and repaired files, which `rotate_pdf_right_angle` refuses.
- `pdfc_view::Document::render_pages` draws many pages with one on every thread, which is quicker than one page after another. `RenderOptions::scale` draws a page at an exact scale from its upper left corner. `render_in_time` tells whether the time limit cut a page short.
- `pdfc_flate::zlib_decompress_split` unpacks one large stream on several threads, and `zlib_decompress_buffers` hands over the buffers it unpacks into, without a copy. Both are for streams of many megabytes that others wait for.

### Speed, memory and size

- **Drawing pages.** On one core of a Linux machine, `pdfc-view` draws 1,757 pages of 613 real files in 7.4 s, where 0.1.1 took 17.8 s; a typical file takes 21% less. With four threads in each page the total falls by 44%. The most is gained on scans, on pictures with soft edges or many pixels, and on pages with many transparency groups.
- **Heavy pages use every core.** `pdfc-view` unpacks and reads the contents of large pages, decodes large JPEG and JPEG 2000 pictures, and works out small shapes on all threads. A plan with millions of shapes that took 1.7 seconds to show on an M2 Pro Mac takes 0.4. On a Mac it also opens fewer font files to find the fonts of a page.
- **Opening files.** Loading a document takes 12 to 16% fewer instructions, and a parsed `Document` takes about 30% less memory.
- **Merging.** `merge_pdfs` holds the parsed objects of one input at a time instead of all inputs, which halves its peak memory on a merge of 589 files. `merge_files` needs a seventeenth.
- **What got slower.** 43 of the 613 files draw no faster than before on one core. One small file takes 29% longer, 9.6 ms instead of 7.5, and another 10%. A very heavy page can take longer because `pdfc-view` now uses the time it has for a finer drawing: the `fractal` page of PDF Arena went from 13 s to 31 s when that came in, and came out closer to the right answer. No benchmark of the repository does more than 1.2% extra work.
- **What grew.** The browser module (`pdfc-wasm`) is 24% larger, 22% compressed, mostly from keeping metadata and portfolios through a merge and from merging with little memory.

### Changes that can break a build or change a result

- **Merged and split files now carry the title, author and other information of their source**, which 0.1.1 left out. That can be personal data. Call `metadata::clear_info` and `metadata::remove_xmp` where it should not travel on.
- `pdfc_ops::intents::OutputIntent` has two new public fields, `mixing_hints` and `spectral_colorants`, and is no longer `Eq`; it is still `PartialEq`. `intents::NewOutputIntent` has two new public fields, `mixing_hints` and `spectral_data`.
- `pdfc_render::RenderOptions` has a new public field, `output_intents`, and `pdfc_view::RenderOptions` a new one, `scale`. Code that names every field of these structs has to add them, or end with `..Default::default()`.
- In `pdfc-sign`, `signing::prepare`, `sign`, `timestamp_document`, `add_validation_data` and `Signature::later_changes` take `impl Into<PdfFile>` instead of `&[u8]`. `&[u8]`, `&Vec<u8>` and `&[u8; N]` compile as before; other types that turned into a slice by themselves, such as `&Box<[u8]>`, need `&file[..]`.
- `pdfc_sign::signing::sign` refuses to fill a signature field whose seed values it would not keep to, and applies the field's lock. `pdfc-sign` now depends on `pdfc-ops`.
- `pdfc-render` and `pdfc-view` paint an annotation that names a blend mode with that mode, and `pdfc-render` applies black point compensation where a page asks for it.
- `pdfc-view` chooses other stand-ins for fonts that a file leaves out, and no longer stretches their letters to wider widths. Such text keeps its place but can look different, with more room between letters.
- `pdfc-jpeg` averages the samples of a picture decoded at 1/2, 1/4 or 1/8 size. It used to pick single samples, so thin strokes in scans could vanish. Pictures decoded at these sizes come out a little different than before.
- The objects of a merged file come in another order than before.
- `n_up`, `booklet` and page stamps keep the transparency group of a page, so pages with blend modes can look different than before, closer to the original.

### Fixed

- `pdfc-view` paints no form or Type 3 glyph inside itself. Damaged files that do this could take half a minute.
- `pdfc-view` opens AES-256 files whose owner password is empty, as other viewers do: such a file is open to anyone. Version 0.1.0 wrote files like that; see 0.1.1.
- A stream that names its own crypt filter is encrypted the way a reader decrypts it. Before, its content came back unreadable from `save_encrypted`.
- ICC profiles whose tables do not start at a multiple of four bytes are read. Twelve profiles in our real files are like that.
- `viewer::read_viewer_preferences` reads preferences that are stored as references.
- An entry whose name is empty keeps its value when a document is saved. Some checkboxes use such a name for one of their states.
- `pdfc-view` draws pictures thinner than a pixel, such as rules in tables, and no longer takes a CMYK profile for the standard one when only its shadows differ.
- **Text and layers in `pdfc-view` come out as in other viewers.** See-through letters that overlap in one text object no longer darken each other. `DefaultGray`, `DefaultRGB` and `DefaultCMYK` replace the device colors. Annotations in a hidden layer stay hidden, and a Type 3 glyph shows whatever the text mode is, unless the text is invisible. Codes for which a CMap names a character for undefined ones get it.
- `pdfc-view` leaves no seam where a picture was cut into parts that touch, nor lets paper show through a surface made of tiny squares, reads inline pictures to their real end when their data holds an `EI`, and draws shading meshes in spot colors with the right colors in between.
- **Fonts that a file leaves out.** `pdfc-view` uses an installed font of the same name before its bundled ones, takes the regular weight where a family has ten, prefers a serif for Japanese and Korean fonts that are one, and no longer stretches letters to widths that are larger than theirs. It also passes over an embedded TrueType program whose head table is damaged.
- `pdfc-view` ends in time on pages made to take forever: patterns inside patterns, clips of millions of points, very long strings and arrays. With a time limit it now hands over what is drawn when the limit is reached.
- `pdfc-ccitt` reads one-dimensional rows that hold an empty run in the middle.
- **See-through stamps.** A page stamped with an opacity below 1 fades as one picture. Before, things that overlap on the stamped page showed through one another: with 606 real files as the stamp, 127 came out wrong at half opacity.
- **Pages can be read after a stamp or page numbers.** On pages whose content ends without white space, `pdfc-text` and the PDF/UA check failed on 66 of 588 real files after `stamp_text`, `stamp_page` or `add_page_numbers`. The stamp now starts on a line of its own, and content that comes in several streams is read, and turned into a form, with white space between its parts where two operators would run together.
- **Stamps in accessible files.** In a tagged document, a stamp, an overlaid page and page numbers are marked as decoration, which PDF/UA asks for. Eight accessible files that failed the check after a page was stamped or overlaid on them now pass. Text stamps still fail it, because the standard fonts they use are not embedded.
- **Layers of a stamped page keep their state.** Content that its own document hides stays hidden, and the layers are listed in the result.
- `stamp_page` refuses a stamp from a document that is still encrypted. Before, it drew nothing readable.
- `xobject::page_to_form`, and with it `stamp_page` and `impose`, takes a page in several streams whatever filters they use, and keeps the transparency group of a page.

## 0.1.1

### Security

**Update if you encrypt PDFs with AES-256.** In 0.1.0, a PDF saved with AES-256, a user password and an empty owner password could be opened with no password at all, because the empty string counted as the owner password. The code is in `pdfc-core`; `pdfc-ops` and the `pdf` group of `pdfc` reach it through `save_encrypted`.

- 0.1.1 uses the user password in place of an empty owner password.
- Files that 0.1.0 wrote this way stay open to anyone. Encrypt them again with 0.1.1.
- Files saved with RC4 or AES-128, and files saved with an owner password of their own, were not affected.

### New crates

- **`pdfc-ua`**: reads a PDF's tags, checks a file against PDF/UA-1 and PDF/UA-2, and tags a file that has none.
- **`pdfc-sign`**: verifies the digital signatures and timestamps of a PDF, including revoked certificates and what was changed after a signature, and signs through a signer you supply. It holds no keys.
- **`pdfc-check`**: checks every object of a PDF against the object model of PDF 2.0 (the Arlington PDF Model).
- **`pdfc-view`**: draws any page the way a viewer does, including damaged files and very heavy pages, on all cores. `pdfc-render` stays as it is.
- **`pdfc-brotli`**: Brotli compression and decompression, taken out of `pdfc-font` and given an encoder.

`pdfc` has four new groups, all off by default like the rest: `accessibility`, `signatures`, `check` and `brotli`.

### Added

- **Accessible PDFs.** `pdfc-build` creates tagged PDF/UA-1 and PDF/UA-2 documents, with form fields, comments and other annotations. Merging, splitting and page extraction keep tags, bookmarks and named destinations. See `docs/ACCESSIBILITY.md`.
- **Merging real-world files.** `merge_pdfs` keeps bookmarks, links, form fields, attachments and layers, and accepts files that need repair and files that were saved more than once.
- **Writing PDF 2.0.** Any document can be declared and saved as PDF 2.0, and every operation keeps the version it was given.
- **Encryption.** AES-256 passwords are prepared the way PDF 2.0 asks (SASLprep), so the same password works across keyboards and systems. AES-GCM encryption and an integrity code over the whole encrypted file are new, both extensions to PDF 2.0.
- **Signed files.** `Document::save_incremental` in `pdfc-core` adds a revision and leaves the original bytes as they are, so existing signatures stay valid. `pdfc-crypto` checks RSA, ECDSA and EdDSA signatures.
- **Forms.** `pdfc_ops::forms` lists the fields of a form, sets their values and draws what each field shows.
- **The document-level objects of PDF 2.0.** Associated files, document parts, collections with folders, requirements and viewer preferences can be read and written. Document parts, requirements and developer extensions stay with their pages through merge, split and page edits. Merge and split do not carry collections or viewer preferences yet, and a split does not carry files associated with the whole document. XFA data can be removed from a form.
- **3D models, rich media and map data** can be listed, taken out and created as data. Nothing is drawn or played.
- **How annotations and graphics states are painted in PDF 2.0**, and output intents of a document or a single page, can be read and written as data: blend mode and opacities of an annotation, black point compensation, what a stamp is. Nothing draws with them yet.
- **Brotli streams** in PDFs can be read and written with the `brotli` feature.
- **Images.** `pdfc-jbig2` and `pdfc-jpx` decode every kind of JBIG2 and JPEG 2000 image that PDFs hold.

`docs/PDF20.md` says how much of PDF 2.0 is covered and what is left.

### Changes that can break a build or change a result

- `pdfc_core::EncryptionSettings` has a new public field, `integrity_check`. Code that writes the struct out field by field needs to add it; the constructors, such as `EncryptionSettings::aes256`, are unchanged.
- `pdfc_core::EncryptionAlgorithm` has a new variant, `Aes256Gcm`. A `match` over every variant needs a new arm.
- `pdfc_ops::doc::OpenReport` has a new public field, `integrity`.
- `pdfc_ops::doc::open`, `doc::open_with_password` and `rotate_pdf_right_angle` now refuse a signed PDF with `Unsupported("signed PDF")`, because rewriting it breaks its signatures. 0.1.0 accepted it and left a broken signature behind. To rewrite one anyway, pass `SignaturePolicy::Remove` to `open_with_signatures` or `rotate_pdf_right_angle_with`.
- `pdfc-ops` refuses an encrypted file whose integrity code does not match, or is missing where the file calls for one.
- A file saved with AES-256 always allows extraction for accessibility, as PDF 2.0 requires.

### Known limits

- The new signature, AES-GCM and Brotli code is correct against the reference tools but slower than them. `docs/PDF20.md` has the figures.
- Form filling draws letters outside Western European languages as a question mark for now.
- Signing draws no visible signature and cannot sign an encrypted file.
- Tagging an existing PDF proposes tags. A person still has to check them and describe the pictures.

## 0.1.0

First public release: 27 library crates and `pdfc`, which installs them in groups. They read, write, render and convert PDFs, and handle the image, font and archive formats PDFs depend on. The library crates use no third-party code.
