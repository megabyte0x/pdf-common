# PDF 2.0 in pdf-common

PDF 2.0 is ISO 32000-2. This page tracks how much of it pdf-common covers, how
that is measured, and the rule that keeps the work from costing speed.

## What "support" means here

The standard defines well-formed files, not a checklist for software, so the
yardstick is ours. For every object and key that PDF 2.0 adds or retires:

- **Read**: pdf-common understands the item, and acts on it where it changes
  pixels, text or security.
- **Keep**: the item survives save, merge, split and extract intact, or the
  operation refuses with a reason. Nothing is dropped silently.
- **Write**: an interface can create it. A file that declares 2.0 holds
  nothing that 2.0 retires and everything that 2.0 requires.

3D, rich media and geospatial data are treated as data to create, keep and
validate; nothing draws 3D. Scripts are never run. Halftones are accepted and
ignored, because output is RGB.

## Coverage

The list of items comes from the PDF Association's
[Arlington PDF Model](https://github.com/pdf-association/arlington-pdf-model)
(Apache-2.0), a machine-readable description of every PDF object and key with
the version that introduced or retired it. `docs/pdf20/items.tsv` holds every
object that is new in 2.0, every key added to an older object in 2.0 and every
key retired in 2.0, each filed under an area. `docs/pdf20/areas.tsv` says what
pdf-common does for each area. The table is generated:

```sh
python3 scripts/pdf20-coverage.py            # rewrite the table below
python3 scripts/pdf20-coverage.py --check    # fail if it is out of date
python3 scripts/pdf20-coverage.py --import <arlington>/tsv/latest   # refresh the item list
```

The model does not list everything PDF 2.0 changed. Rules that are not a new
key (UTF-8 text strings, the header version, a required trailer ID, the
transparency and font rules, AES-256 password preparation) are tracked in the
second table.

<!-- COVERAGE:BEGIN -->
572 items of the model: 53 objects new in 2.0, 140 keys added to older objects and 379 keys retired. Share covered, counting `part` as half: **read 97%, keep 91%, write 98%**.

| Area | What it covers | New objects | Keys added | Keys retired | Read | Keep | Write | Stage |
| --- | --- | ---: | ---: | ---: | --- | --- | --- | --- |
| extensions | The Extensions dictionary: developer prefixes, arrays of them, URL and revision | 1 | 4 | 0 | yes | yes | yes | 1, 3 |
| metadata | XMP metadata on more objects | 0 | 1 | 0 | yes | yes | yes | 1, 3 |
| info-dictionary | Info dictionary keys other than the two dates, retired in favour of XMP | 0 | 0 | 8 | yes | yes | yes | 1, 3 |
| procset-and-names | ProcSet and the Name key of fonts and XObjects, retired | 0 | 0 | 10 | n/a | yes | yes | 1 |
| font-sets-retired | CharSet and CIDSet in font descriptors, retired | 0 | 0 | 4 | n/a | yes | yes | 1 |
| file-names-retired | System-specific file names and Launch parameters, retired | 0 | 0 | 14 | n/a | yes | yes | 1 |
| external-streams | External stream data for cross-reference streams, retired | 0 | 0 | 3 | n/a | n/a | yes | 1 |
| encryption-retired | The Length key of crypt filters and encryption dictionaries, retired with RC4 and AES-128 | 0 | 0 | 5 | yes | n/a | part | 2 |
| encryption-wrapper | Unencrypted wrapper documents around an encrypted payload | 1 | 1 | 0 | yes | yes | yes | 2 |
| signatures | Seed values for signature policies; retired digest keys, usage rights and legal attestation counts | 0 | 4 | 33 | yes | part | yes | 6 |
| output-intents | Output intents per page and by reference, spectral data, mixing hints | 3 | 4 | 0 | yes | part | yes | 3, 5 |
| graphics-state | Black point compensation and halftone origin | 0 | 2 | 0 | yes | yes | yes | 5 |
| graphics-retired | Transfer functions and arrays of blend modes, retired | 0 | 0 | 3 | part | yes | yes | 5 |
| annotations | Blend mode, opacity, language and associated files on every annotation; real paths; stamp intent | 2 | 83 | 0 | yes | yes | yes | 5, 7 |
| tagged-pdf | Namespaces, pronunciation hints, references between tags, new attributes; Suspects and revision numbers retired | 4 | 13 | 7 | yes | yes | yes | 4 |
| structure-destinations | Links and destinations that point at a tag | 4 | 3 | 0 | yes | yes | yes | 4 |
| associated-files | Associated files and their file specifications | 2 | 0 | 4 | yes | part | yes | 3, 7 |
| document-parts | Document parts and the action that goes to one | 2 | 0 | 0 | yes | yes | yes | 3, 7 |
| collections | Portfolio colours, split view, folders; the Flash navigator, retired | 4 | 0 | 14 | yes | yes | yes | 3, 7 |
| requirements | The 24 new requirement types | 25 | 2 | 0 | yes | yes | yes | 3, 7 |
| geospatial | Geospatial measurement and point data | 1 | 2 | 0 | yes | yes | yes | 7 |
| 3d | 3D views, nodes, cross sections and measurements, as data | 2 | 7 | 1 | yes | yes | yes | 7 |
| rich-media | Projection and RichMedia annotations and the action that drives them | 2 | 0 | 13 | part | yes | part | 7 |
| forms | XFA, NeedAppearances, paper metadata and submit character sets, retired | 0 | 1 | 16 | yes | yes | yes | 7 |
| movie-sound | Movie and Sound annotations and actions, retired | 0 | 9 | 88 | n/a | yes | yes | 7 |
| alternate-presentations | Alternate presentations and NeedsRendering, retired | 0 | 0 | 6 | n/a | part | yes | 3 |
| opi | Open Prepress Interface dictionaries, retired | 0 | 0 | 39 | n/a | yes | yes | 9 |
| trapping | Trap network annotations and their appearance streams, retired | 0 | 4 | 63 | n/a | yes | yes | 9 |
| prepress-retired | Separation dictionaries and the prepress viewer preferences, retired | 0 | 0 | 7 | n/a | yes | yes | 3 |
| web-capture | Web Capture data, retired | 0 | 0 | 41 | n/a | part | yes | 3 |
<!-- COVERAGE:END -->

### Changes that are not a new key

| PDF 2.0 rule | Read | Keep | Write | Stage |
| --- | --- | --- | --- | --- |
| Version in the header or the catalog, whichever is later | yes | yes | yes | 1 |
| UTF-8 text strings | yes | yes | yes | 1 |
| Trailer ID required | n/a | yes | yes | 1 |
| A length key for inline images | yes | yes | no | 1 |
| Standard 14 fonts with widths and a descriptor | yes | yes | yes | 1 |
| AES-256 passwords prepared with SASLprep, permissions check value | yes | n/a | yes | 2 |
| Signature contents never encrypted, attachment-only encryption | yes | yes | part | 2 |
| Document-level data kept by merge, split and extract (a split drops forms, layers, attachments and, without tags, bookmarks) | n/a | part | n/a | 3 |
| The PDF 2.0 tag set, headings beyond H6, MathML | yes | yes | yes | 4 |
| Transparency rules of 2.0, blending colour space | part | yes | n/a | 5 |
| ICC version 2 and 4 profiles | part | yes | n/a | 5 |
| CAdES signatures, timestamps, long-term validation data | yes | part | yes | 6 |
| The Brotli stream filter (extension), with the `brotli` feature | yes | yes | yes | 8 |
| AES-GCM encryption (extension, ISO/TS 32003) | yes | n/a | yes | 8 |
| Integrity code over an encrypted file (extension, ISO/TS 32004) | part | n/a | yes | 8 |
| Viewer preferences that a reader must enforce | yes | yes | yes | 7 |

## Writing PDF 2.0

A document is PDF 2.0 when its header says so, or when its catalog names a
later version than the header. `pdfc_core::Document::effective_version` gives
the answer, `is_pdf20` tests it and `set_version` declares it. Every
operation keeps a 2.0 file at 2.0.

- **Create:** `pdfc_build::Builder::pdf20()` before the first page. Tagging as
  PDF/UA-2 declares 2.0 by itself.
- **Upgrade:** `pdfc_ops::pdf20::upgrade` declares 2.0 on an existing
  document, moves its Info dictionary to XMP, removes retired keys that carry
  no information, completes standard 14 fonts and writes the identity glyph
  map of embedded TrueType-based CID fonts, which 2.0 no longer assumes. Its
  report lists the retired features it left in place, such as movie
  annotations or XFA. `pdfc_ops::pdf20::remove_xfa` takes the XFA data out of
  a form and keeps its ordinary fields. What an upgraded file still breaks
  is [measured below](#what-the-check-says-about-an-upgrade).
- **What 2.0 output gets by itself:** a file identifier in the trailer, UTF-8
  text strings where ASCII is not enough, and standard fonts with widths and a
  descriptor. A file below 2.0 is written exactly as before.
- **Extensions:** `pdfc_ops::pdf20::read_extensions` and `add_extension` read
  and declare developer extensions, such as an ISO technical specification.

## Document-level objects

These describe the document as a whole. Each has a typed reader and writer
in `pdfc-ops` that works on a loaded document, so it also works on a file
made with `pdfc-build`. Readers never fail on a file that lacks the feature
and are bounded against hostile input. Writers that create something only
PDF 2.0 has refuse an older document and point at `pdf20::upgrade`.

| Feature | Module | Read | Write | Needs PDF 2.0 |
| --- | --- | --- | --- | --- |
| Associated files on the document, a page or any object | `associated` | `list_associated_files`, `associated_files_of` | `associate_file`, `associate_specification`, `remove_association` | no (PDF/A-3 uses them in 1.7) |
| Document parts | `parts` | `read_document_parts` | `write_document_parts`, `remove_document_parts` | yes |
| The action that goes to a part | `parts` | `part_action_target` | `go_to_part_action`, `set_open_action` | yes |
| Collections: columns, sort order, initial file | `collection` | `read_collection`, `read_items` | `write_collection`, `write_items`, `remove_collection` | no |
| Collection folders, colours and split view | `collection` | the same | the same | yes |
| Requirements and their penalties | `requirements` | `read_requirements`, `unmet_penalty` | `add_requirement`, `remove_requirements` | yes, except a bare `EnableJavaScripts` |
| Viewer preferences, with enforced print scaling | `viewer` | `read_viewer_preferences` | `write_viewer_preferences` | only for enforcement and the attachments page mode |
| XFA forms, retired | `pdf20` | `has_xfa` | `remove_xfa` | no |

```rust
use pdfc_ops::associated::{associate_file, AssociateOptions, Relationship, Target};
use pdfc_ops::parts::{write_document_parts, DocumentPart, DocumentParts};

# fn demo(doc: &mut pdfc_core::Document<'_>) -> Result<(), pdfc_ops::OpsError> {
// The spreadsheet behind the chart on page 3, tied to that page.
let options = AssociateOptions {
    relationship: Relationship::Data,
    mime_type: Some("text/csv".into()),
    ..AssociateOptions::default()
};
associate_file(doc, Target::Page(2), "chart.csv", b"q,sales\n1,40\n", &options)?;

// Two records of a print run: pages 1 to 2 and pages 3 to 4.
let parts = DocumentParts {
    root: DocumentPart::node(vec![DocumentPart::leaf(0, 1), DocumentPart::leaf(2, 3)]),
    level_names: vec!["Run".into(), "Record".into()],
    record_level: Some(1),
};
write_document_parts(doc, &parts)?;
# Ok(())
# }
```

What is checked and what is not:

- The files the tests write open in qpdf 12 and MuPDF 1.28, and a script that
  walks them with qpdf finds every link in place: the part tree with each
  page pointing back at its part, the folder chain of a collection, the
  shared file specification of two associations.
- No file from another producer with document parts, collection folders or
  requirements was at hand, so reading those has only been tried on our own
  output and on hand-built layouts (a flat part list, a single sort key, the
  hidden collection of an encrypted wrapper).
- Nothing here draws or plays anything. A custom collection navigator is read
  as such and never written. A requirement whose version is given as an
  extension dictionary is kept but not read. Collection thumbnails and the
  free-number list of folders are not modelled.
### Through merge, split and page edits

What a document declares about itself goes with its pages:

| Object | Merge | Split and extract | Select, reorder, delete, duplicate, insert in place |
| --- | --- | --- | --- |
| Developer extensions | every input's, each once | the source's | untouched |
| Requirements | every input's, each once | the source's | untouched |
| Document parts | one tree of all inputs | the parts of the pages taken | written again for the new order |
| Associated files of the document | carried | not carried | untouched |
| Document information, XMP metadata | of the first input with a title, or else the first that has any | the source's | untouched |
| Metadata of a page, font, image or other object | carried | carried | untouched |
| Viewer preferences, page mode and layout, language | where all inputs state the same | the source's | untouched |
| Page range offered for printing | put together from all inputs | follows its pages | follows its pages |
| Open action | the first input's | when it shows a page that was taken | untouched |
| Article threads | every input's | not carried | untouched |
| Collections (portfolios) | the only one as it is, several as one | not carried, like the attachments | untouched |

- Information and metadata come from one input, so that the author of one
  document never stands beside the title of another. A caller that wants
  something else sets it afterwards (`metadata::set_info`, `set_xmp`).
- A metadata packet is copied as it is spelled, without the claims that hold
  for its file only: conformance to PDF/A, PDF/UA, PDF/X, PDF/VT or PDF/E,
  the declarations of the PDF Association, and the identity and history of
  the file (`xmpMM`). A PDF/UA identifier that all tagged inputs share is
  kept in a merge. A packet that is not well-formed is left out. In a PDF 2.0
  result, `/Info` entries that 2.0 retires move into the metadata.
- Several collections become one with the look of the first: columns that
  mean the same are shared, another column with a key in use gets a new key
  in every file, and folders get new numbers beside those of the first.
  Behind an input that is no collection the list of files is hidden at
  first, so that the merged file opens with its pages. Collections that
  cannot be joined are reported (`MergeNoteKind::CollectionRemoved`); their
  files are kept.
- Checked: 20 tests, 600 damaged files, and 404 real files, of which 292 hold
  information, 139 metadata and 48 viewer preferences: all 388 merges and 380
  extracts that these files allow say the same as their source. The 768
  results open in qpdf 12 and MuPDF 1.28; every metadata packet is
  well-formed XML and no claim is left. Portfolios from another producer were
  not at hand.
- The two extensions that say how a file is encrypted and protected
  (ISO/TS 32003 and 32004) are not declared in a merged or extracted file,
  which is never encrypted. Below PDF 2.0 a prefix holds one extension, so
  the higher level of two stands. An extension declared without an address
  stays without one, also where the result is PDF 2.0 and the model asks for
  it: no address is made up.
- Document parts are kept by three steps in `part_pages`: every page of the
  source is marked with its part as the tree says (not as the page says),
  parts without a copied page stay behind, and the tree is written again
  from the marks of the pages as they stand. A part can come out shorter or
  in another place; a link that goes to a part (`GoToDp`) still goes there.
- The trees of merged inputs become one when they name their levels alike.
  The parts under each root follow one another under the first root, which
  keeps its metadata only when all roots carry equal metadata. Pages of an
  input without parts belong to no part.
- A tree that cannot be kept is removed whole, never left half right: a
  part whose pages no longer stand together, parts of one group separated
  by others, merged trees that name their levels differently, or a tree
  that is a single leaf meeting another tree. A merge says so with
  `MergeNoteKind::DocumentPartsRemoved`; split, extract and the page edits
  have no place to say it.
- Checked: 13 tests, each result read back, walked link by link and run
  through `pdfc-check`; the exported files open in qpdf 12 and MuPDF 1.28
  with every page mark in place. Of the 404 real files, 12 declare
  extensions and none has parts or requirements: all 12 keep their
  extensions through a merge, and the 7 that are not signed through an
  extract. Files with document parts from another producer were not at
  hand.

## Tags

`pdfc-build` and `pdfc-ua` make the tags of a document
([Accessibility](ACCESSIBILITY.md)). `pdfc_ops::elements` reads the tags of
any document and adds what PDF 2.0 brought to one that has them:

| Feature | Read | Write | Needs PDF 2.0 |
| --- | --- | --- | --- |
| Every element with its type, identifier, language and attributes, those of its classes included | `list_elements` | `set_kind`, `identify` | no |
| How a text is said, and pronunciation lexicons | `list_elements`, `pronunciation_lexicons` | `set_pronunciation`, `add_pronunciation_lexicon` | yes |
| References between elements | `list_elements` | `set_references` | yes |
| Namespaces, their role maps and attributes | `list_namespaces` | `add_namespace`, `set_attribute` | yes |
| Lists that go on, raised and lowered text, short header cells, kinds of artifact | `list_elements` | `set_attribute` | yes |
| Links to an element, here or in another file | `action_element` | `go_to_element_action`, `go_to_element_in_file_action` | yes |

- A link to an element also names the page that shows it, for readers that
  do not know structure destinations.
- Merges and extracts keep all of this. Identifiers that clash are renamed
  where they are used, also in lists that go on, and the lexicons of every
  input stand one after the other.
- Headings beyond H6 are written with `set_kind`, MathML with
  `associated::associate_file` on the formula's element.
- Checked: 5 tests, each result read back and run through `pdfc-check`.
  No file from another producer with pronunciations, lexicons or structure
  destinations was at hand. A lexicon's contents and a namespace's schema
  are not looked at.

## Forms

PDF 2.0 retires `/NeedAppearances`, the flag that told a reader to draw the
fields of a form itself, and requires every field to carry what it shows.
`pdfc_ops::forms` fills in fields and draws them:

| Function | What it does |
| --- | --- |
| `list_fields` | Every field with its full name, kind, value, choices, flags and where it is shown |
| `set_field` | Stores a value and redraws that field |
| `generate_appearances` | Redraws every field from its stored value and removes `/NeedAppearances` |

```rust
use pdfc_ops::forms::{generate_appearances, set_field, FieldValue};

# fn demo(doc: &mut pdfc_core::Document<'_>) -> Result<(), pdfc_ops::OpsError> {
set_field(doc, "person.name", &FieldValue::Text("Ada Lovelace".into()))?;
set_field(doc, "newsletter", &FieldValue::State("Yes".into()))?;
set_field(doc, "country", &FieldValue::Choices(vec!["fr".into()]))?;
let report = generate_appearances(doc)?;
assert!(report.characters_replaced == 0);
# Ok(())
# }
```

What is drawn: text fields on one line or several, comb fields, passwords as
asterisks, the chosen entry of a drop-down list, list boxes with the chosen
entries highlighted, and check boxes and radio buttons, which are switched to
the right one of their existing pictures or given a check mark or a dot when
they have none. Alignment, the colour and size of the field's default
appearance, automatic font size, background, border and quarter-turn
rotation are honoured. A push button or a signature field that has an
appearance keeps it. One that has none gets one, because PDF 2.0 wants an
appearance on every widget with an area: the button its frame and caption,
the unsigned signature field an empty one.

Limits, all reported or documented:

- Text is set in the field's own font when that is a standard 14 font with
  Windows encoding, and in Helvetica otherwise. A character outside
  Windows-1252 is drawn as `?` and counted in `characters_replaced`. The
  stored value always keeps the real text.
- Scripts that format, check or compute values are never run. The report
  counts the fields that carry one.
- Rich text is drawn as plain text, and a rich text value is dropped when the
  plain value changes.
- Checked on this machine: MuPDF 1.28 reads back every value we set, and its
  own redraw puts the text within a few pixels of ours. Over the 33 real PDFs
  with forms in the local collection (859 fields), 32 look the same in MuPDF
  before and after our redraw; the other is a list-box test file where ours
  highlights the chosen entries and the original did not. Acrobat was not
  available to compare with.

## 3D, rich media and map data

pdf-common draws no 3D model and plays no film. It treats these objects as
data: it lists what a document holds, hands out the embedded files, and
creates the annotations with a plain poster as their appearance.

| Feature | Module | Read | Write | Needs PDF 2.0 |
| --- | --- | --- | --- | --- |
| 3D annotations: the model (U3D, PRC, STEP), its named views and their measurements | `media` | `list_media`, `model_data` | `add_3d_annotation` (model and view names) | only for STEP |
| Views of a 3D model: camera, background, render mode, lighting, cross sections, parts, and measurements | `views3d` | `read_views` | `set_views` | measurements and a few entries |
| Commands to a rich media annotation | `views3d` | `rich_media_command` | `rich_media_command_action` | yes |
| Rich media annotations: assets, what is played, when | `media` | `list_media`, `asset_data` | `add_rich_media_annotation` | yes |
| Projection annotations | `media` | `list_media` | `add_projection_annotation` | yes |
| Viewports with a scale (a plan at 1:100) | `measure` | `read_viewports` | `write_viewports` | no |
| Viewports with geographic coordinates, and point data | `measure` | `read_viewports`, `read_measure` | `write_viewports`, `measure_dictionary` | yes |

A STEP model declares the ISO/TS 24064 extension in the document and a glTF
model the ISO/TS 32007 extension, each once.

What is checked and what is not:

- qpdf 12 finds no syntax problems in the files the tests write, and MuPDF
  1.28 names the annotations 3D, RichMedia and Projection where we put them.
- No reader that shows 3D or plays rich media was available, and no file from
  another producer with these objects was at hand. Reading has been tried on
  our own output and on hand-built layouts (a model behind a reference
  dictionary, a measurement on a view).
- Views, measurements and commands are read back as written and pass
  `pdfc-check`; whether a viewer shows them as meant could not be tried.
  Cameras given inside a U3D file, how a 3D animation plays, the windows and
  toolbars of rich media, and 2D overlays on a view are kept and not
  modelled.
- Nothing projects coordinates: a map's points are stored and returned as
  given.

## Annotations, graphics states and output intents

PDF 2.0 lets more objects say how they are painted. pdf-common reads and
writes these entries, and draws by those that change what is seen.

| Feature | Module | Read | Write | Needs PDF 2.0 |
| --- | --- | --- | --- | --- |
| Blend mode, stroke and fill opacity, language of an annotation | `annotations` | `annotations_of`, `read_look` | `write_look` | yes, except stroke opacity |
| Outlines with curves of polygons, polylines and ink | `annotations` | `read_path` | `set_path` | yes |
| What a stamp is (a stamp, an image, a snapshot) | `annotations` | `annotations_of` | `set_stamp_intent` | yes |
| Files associated with an annotation | `associated` | `associated_files_of` | `associate_file` with `Target::Object` | no |
| Black point compensation and halftone origin of a graphics state | `gstate` | `graphics_states_of` | `add_graphics_state` | yes |
| Output intents of the document | `intents` | `read_output_intents` | `add_output_intent`, `remove_output_intents` | no |
| Output intents of a page; a profile given by reference; mixing hints and spectral data of spot colours | `intents` | the same, `spectral_data` | the same | yes |

```rust
use pdfc_ops::annotations::{write_look, AnnotationLook, BlendMode};
use pdfc_ops::intents::{add_output_intent, IntentTarget, NewOutputIntent};

# fn demo(
#     doc: &mut pdfc_core::Document<'_>,
#     highlight: pdfc_core::ObjectId,
#     profile: &[u8],
# ) -> Result<(), pdfc_ops::OpsError> {
// A highlight that darkens what lies under it, half transparent.
let look = AnnotationLook {
    blend_mode: Some(BlendMode::Multiply),
    fill_opacity: Some(0.5),
    ..AnnotationLook::default()
};
write_look(doc, highlight, &look)?;

// The cover is printed on another press than the rest.
let cover = NewOutputIntent {
    subtype: "GTS_PDFX",
    identifier: "FOGRA51",
    profile: Some(profile),
    ..NewOutputIntent::default()
};
add_output_intent(doc, IntentTarget::Page(0), &cover)?;
# Ok(())
# }
```

What the renderers do with these entries:

- **Blend mode of an annotation.** `pdfc-render` and `pdfc-view` paint the
  appearance as one group with that mode. The two opacities and the language
  are for programs that draw a new appearance; an existing one is not
  changed by them, as the standard says.
- **Black point compensation.** Where a graphics state says `ON`,
  `pdfc-render` maps the darkest colour of an ICC profile to black (ISO
  18619). `Default` leaves the choice to the renderer, which does not
  compensate. `pdfc_color::IccTransform::parse_compensated` does the same
  outside a page.
- **Output intents.** `pdfc-render` converts device colours with the
  profiles of the page's or the document's output intents when asked to
  (`RenderOptions::output_intents`). By default it ignores them, so pages
  look as they did before.
- `pdfc-view` ignores black point compensation and output intents. Transfer
  functions, which PDF 2.0 retires, and the halftone origin are ignored by
  both.

What is checked and what is not:

- Nine tests write, save and read back each entry and run the saved file
  through `pdfc-check` with no error; qpdf 12 finds no syntax problem in the
  exported files, and a pikepdf script finds every key where we put it.
- Colours with and without compensation agree with LittleCMS 2.19 to one
  step in 255 for the two press profiles found in the real files, over 3,600
  colours and three intents. Where a profile's black has a tint, results in
  the dark differ by up to 4 steps, because the black point is taken as
  neutral here.
- 533 pages of the real files are drawn exactly as before. No real file at
  hand has an annotation with a blend mode, asks for compensation, or paints
  in device CMYK with an output intent, so these are tested on pages made
  for the purpose.
- A profile to embed is checked only as far as its header (it is an ICC
  profile for gray, RGB, Lab or CMYK). Spectral data is stored as given and
  checked only for being XML. Palettes keep their plain conversion when
  output intents are used.

## Brotli streams

"Brotli compression in PDF" (PDF Association) adds a stream filter to
PDF 2.0, `BrotliDecode`. It holds a bare Brotli stream (RFC 7932) and takes
the same parameters as `FlateDecode`, predictors included. Readers must
accept the large window form of RFC 9841; inline images may not use the
filter. A file that uses it declares the extension in its catalog.

Brotli is in its own crate, `pdfc-brotli`, which also serves WOFF2 fonts.
For PDF streams it is opt-in, because the format's built-in dictionary adds
about 120 KB to a binary: the `brotli` feature of `pdfc-core` and
`pdfc-ops`, or of `pdfc` beside `pdf` or `read`. The browser build leaves it
out.

- **Read:** with the feature, a `BrotliDecode` stream decodes like any
  other, under the same decoded-size limit. Without it, decoding such a
  stream fails with a reason that names the feature; the rest of the file
  still loads, and the stream is kept byte for byte on save, merge and
  split.
- **Write:** `pdfc_core::Stream::compress_brotli` compresses one stream when
  that makes it smaller. `pdfc_ops::pdf20::compress_streams_with_brotli`
  does it for a PDF 2.0 document: streams without a filter and streams with
  `FlateDecode` alone are recompressed where Brotli is smaller, and the
  extension is declared (`DeveloperExtension::brotli()`). XMP metadata stays
  uncompressed, and the cross-reference and object streams that
  `save_modern` writes keep `FlateDecode`, so every reader still finds the
  catalog and the declaration.
- **How small:** the encoder uses a 4 MiB window, hash chains and one prefix
  code per kind of symbol; it does not use the built-in dictionary or
  context modelling. On PDF page content it lands within a few percent of
  zlib level 6 and of the reference encoder at quality 5, smaller on long
  streams and on plain text. The reference encoder at quality 11 is
  smaller still, at many times the work.
- **How fast:** against the Rust port of the reference library, compressing
  is level with its quality 5 on plain text and about two thirds of its
  speed on page content; decompressing runs at about two thirds of its
  speed. Against this repository's own DEFLATE, a Brotli stream takes
  about 2.6 times the instructions to read and about as many to write
  (zlib level 6), for output of about the same size. So today the filter
  is for reading Brotli files and for writing them where a workflow asks
  for it, not a way to make files smaller or faster.
- **Who reads it:** readers without the extension cannot show such a file.
  Of the tools tried here, MuPDF 1.28 reads the output; qpdf 12 opens the
  file and keeps the streams but cannot decode them.

## Signed files

Every save in `pdfc-ops` rewrites the whole file, which breaks a digital
signature while the signature dictionary stays in the file. So every path
that rewrites a file refuses a signed document with `Unsupported("signed
PDF")`: `doc::open`, `pages::edit_bytes`, `PageSubsetter`, rotation and the
bounded opens. To rewrite one on purpose, remove its signatures first:
`doc::open_with_signatures(bytes, SignaturePolicy::Remove)`,
`rotate_pdf_right_angle_with(.., SignaturePolicy::Remove)` or
`doc::remove_signatures`. `doc::is_signed` tells whether a document carries a
signature.

To change a signed file and keep its signatures, append a revision:
`pdfc_core::Document::save_incremental(original)` returns the original
bytes followed by only the objects that differ, with a cross-reference
section that points back (a table after a table, a stream after a stream).
The signatures keep verifying because their bytes are untouched; what they
say about the change is for whoever verifies them, see
`Signature::later_changes` below. An encrypted file needs its password:
`save_incremental_with_password` encrypts what it appends with the key and
cipher the file already uses, and renews an integrity code (ISO/TS 32004).
Files with bytes before the header and files whose cross-reference data
had to be repaired are refused. qpdf, MuPDF and pypdf read the result
without complaint.

### Checking signatures: the mathematics

`pdfc-crypto` checks the signature algorithms that PDF 2.0 and its
extensions name. It only checks: there is no private-key code, and signing
goes through a signer the caller supplies.

| Algorithm | Where it comes from | Module |
|---|---|---|
| RSA with PKCS #1 v1.5 padding | ISO 32000-2 §12.8 | `rsa` |
| RSA with PSS padding (MGF1 or SHAKE256) | ISO 32000-2 §12.8 | `rsa` |
| ECDSA on P-256, P-384, P-521, brainpoolP256r1, P384r1, P512r1 | ISO/TS 32002 | `ec` |
| Ed25519 and Ed448 | ISO/TS 32002 | `eddsa` |
| SHA-256, SHA-384, SHA-512 | ISO 32000-2 | `sha2` |
| SHA3-256, SHA3-384, SHA3-512, SHAKE256 | ISO/TS 32001 | `sha3` |
| SHA-1, MD5 (reading old signatures only; `is_broken`) | PDF 1.x | `sha1`, `md5` |
| HMAC and HKDF | ISO/TS 32004 (integrity check) | `hash` |
| AES-GCM and AES key wrap | ISO/TS 32003 (encryption), ISO/TS 32004 | `aes` |

Evidence: every vector of Project Wycheproof for these schemes, 18,206
tests in 63 files, gives the expected answer; 5,340 of them are in
`crates/pdfc-crypto/tests/data` and run in CI, and
`PDFC_WYCHEPROOF_TSV=<folder>` runs a larger set converted with
`crates/pdfc-crypto/tools/gen_vectors.py`.

Speed, in instructions for one check of one signature (valgrind, x86-64;
lower is better). OpenSSL 3.0 is the target reference, the Rust crates are
context:

| Check | pdfc-crypto | OpenSSL | Rust crate |
|---|---:|---:|---:|
| RSA 2048, PKCS #1 v1.5, SHA-256 | 449 k | 332 k | 949 k (`rsa`) |
| RSA 2048, PSS, SHA-256 | 488 k | 382 k | 981 k (`rsa`) |
| ECDSA P-256 | 2.10 M | 0.87 M | 2.28 M (`p256`) |
| ECDSA P-384 | 6.07 M | 9.02 M | |
| Ed25519 | 1.46 M | 1.55 M | 0.33 M (`ed25519-dalek`) |
| Ed448 | 6.45 M | 2.78 M | |
| SHA-1, 4 MB | 92.7 M | 50.0 M | 89.7 M (`sha1`) |
| SHA3-256, 4 MB | 195 M | 151 M | 196 M (`sha3`) |

One check takes between 0.04 ms (RSA) and 0.5 ms (Ed448). The curves run
on one big-number arithmetic for every field, where OpenSSL and
`ed25519-dalek` have arithmetic written for one prime; that is the
distance on P-256, Ed448 and Ed25519. SHA-1 has no SHA-extension path yet.

### Verifying signatures

`pdfc-sign` finds the signatures and document timestamps of a PDF and
verifies each one. It reads the certificates (X.509), the signature
containers (CMS, as `adbe.pkcs7.detached` and `ETSI.CAdES.detached` use
it) and the timestamps (RFC 3161) with a reader of its own, and checks the
mathematics with `pdfc-crypto`.

```rust
use pdfc_sign::pdf::{VerifyOptions, signatures};
use pdfc_sign::x509::Certificate;

let file = std::fs::read("signed.pdf")?;
let root = std::fs::read("root.der")?;
let anchors = [Certificate::parse(&root)?];
let options = VerifyOptions { anchors: &anchors, now: Some(1_798_545_600), ..VerifyOptions::default() };
let document = pdfc_core::Document::load(&file)?;
for signature in signatures(&document) {
    let report = signature.verify(&file, &options);
    let changes = signature.later_changes(&file, &document);
    println!("{:?}: {:?} {:?} {:?} {changes:?}", signature.field_name, report.integrity, report.trust, report.revocation);
}
```

A report keeps apart the things a signature can show, because a single
"valid" hides which one failed:

| Question | Where | What it means |
|---|---|---|
| Are the signed bytes unchanged, and does the signature hold? | `integrity` | Says nothing about who signed |
| How much of the file was signed? | `coverage` | `whole_file` is false when bytes were added after signing |
| What do the bytes added later change? | `Signature::later_changes` | From nothing, through validation data, form filling and signing, annotations, to anything else |
| Does the signer lead to a certificate you trust? | `trust` | You pass the trusted certificates; the crate ships none |
| Was a certificate on that path revoked? | `revocation` | Good, revoked (with the time), or unknown |

Also reported: the signer's certificate, the hash and the signature
scheme, whether they are weak (MD5, SHA-1, RSA below 2048 bits), the
signing time the signer claims, and the signature timestamp or document
timestamp with its own path to a trusted certificate. Certificates are
judged at the timestamp's time when there is a verified one, and at the
caller's time otherwise.

The byte range is checked before anything else: two ranges from the start
of the file whose gap is exactly this signature's own `/Contents` string.
A gap that holds anything else is refused, since unsigned content could
hide there.

Formats: `ETSI.CAdES.detached`, `adbe.pkcs7.detached`, `ETSI.RFC3161`, and
for old files `adbe.pkcs7.sha1` and `adbe.x509.rsa_sha1` (both reported as
weak). Containers in BER with indefinite lengths are read.

**Revocation.** Revocation lists (CRLs) and OCSP responses are read from
three places: the document security store that PAdES adds (`/DSS`),
Adobe's revocation attribute inside the signature, and what the caller
passes in `VerifyOptions`. Nothing is fetched: a caller that wants fresh
information fetches it from the addresses the certificate names
(`Certificate::crl_urls`, `ocsp_urls`) and passes the bytes. A list counts
only when the certificate's issuer signed it, and a response only when the
issuer or a responder the issuer delegates to signed it. The answer for a
path is the worst of its certificates: revoked if any was revoked at or
before the time judged, good only if every certificate below the trusted
one has a list or response that covers that time, unknown otherwise. A
certificate revoked after a verified timestamp was good when it signed.

**What was changed after signing.** A signature that does not cover the
whole file still verifies, so `later_changes` loads the revision the
signature covers and compares it with the final file, object by object.
It names the widest kind of change in the terms of a certification
signature's permissions (ISO 32000-2, 12.8.2.2), and
`LaterChanges::allowed_by` says whether a permission of 1, 2 or 3 allows
it. A change it cannot attribute counts as the widest kind. The answers
agree with pyHanko's difference analysis on the test files, except that
pyHanko does not allow annotations at all.

Evidence: 31 files signed by pyHanko 0.38 and OpenSSL 3.0
(`crates/pdfc-sign/tools/gen_fixtures.py`) with RSA, RSA-PSS, ECDSA on
three curves, Ed25519, Ed448 and SHA-3, with a signature timestamp, a
document timestamp, two signers and a certification; four signers that
must be refused (unknown root, expired, issued by an end-entity
certificate, a path longer than its authority allows); revoked signers,
by list and by OCSP, a signer revoked after a timestamp, a forged
response, and lists and responses with one byte changed; a certified form
revised five ways after signing; changed bytes, changed signatures, 800
randomly damaged containers and 900 randomly damaged later revisions. The
two real signed files of the corpus get the same answers as from pyHanko.

### Signing

`pdfc-sign` holds no private keys and makes no signatures. It prepares
the file, builds the bytes to be signed, hands them to a signer the
caller supplies (software, a hardware token, a remote service), and wraps
what comes back in the container.

```rust
use pdfc_sign::algorithm::SignatureScheme;
use pdfc_sign::encode::SignerIdentity;
use pdfc_sign::signing::{SigningOptions, sign};
use pdfc_crypto::hash::HashAlgorithm;

let identity = SignerIdentity {
    certificate: &my_certificate,      // DER
    chain: &[&issuing_certificate],    // what a verifier needs to reach its root
    scheme: SignatureScheme::RsaPkcs1(HashAlgorithm::Sha256),
};
let options = SigningOptions { reason: Some("Approved"), ..SigningOptions::default() };
let signed = sign(&file, &options, &identity, &mut |to_be_signed| my_key.sign(to_be_signed), None)?;
```

| Step | Function | What it appends |
|---|---|---|
| Sign (PAdES B-B) | `signing::sign` | A revision with an `ETSI.CAdES.detached` signature |
| Sign with a timestamp (B-T) | `signing::sign` with a timestamper | The same, with a timestamp over the signature |
| Keep validation data (B-LT) | `signing::add_validation_data` | Certificates, revocation lists and OCSP responses in `/DSS` |
| Timestamp the document (B-LTA) | `signing::timestamp_document` | An `ETSI.RFC3161` document timestamp over everything before it |
| Certify | `SigningOptions::certification` | A first signature that limits later changes (DocMDP) |
| Show the signature on a page | `signing::sign_visible` | The same signature, with an appearance |

Every step appends one revision and leaves the earlier bytes as they are.
An empty signature field of the given name is filled in; otherwise an
invisible field is added to the first page. Each function takes the bytes
of the file, or a `PdfFile` with the password of an encrypted one. For a signer that answers
later, the steps are public: `signing::prepare`, `Prepared::digest`,
`encode::signed_attributes`, `encode::signed_data`, `Prepared::finish`.
`encode::timestamp_request` and `encode::timestamp_token` build the
request to a timestamp authority and take the token out of its response;
sending it is the caller's.

Schemes written: RSA with PKCS #1 v1.5 or PSS padding, ECDSA, Ed25519 and
Ed448, over SHA-2, SHA-3 or SHAKE256. MD5 and SHA-1 are refused. The
signed attributes carry the signer's certificate by its SHA-256 hash (ESS
signing certificate v2), as CAdES requires.

**Visible signatures** (`visible`). A signature shows lines of text
(`visible::description` makes them from the signer's name, the reason, the
place and the time), or a page of another PDF, such as a seal or a
handwritten signature. Text is set in Helvetica as large as fits, and
stays upright on a rotated page. In a tagged document the new field gets a
tag and a tooltip. The tags of a file that is already signed are left
alone, because pyHanko takes changed tags for tampering.

**Signature fields** (`field`). `signature_fields` lists the fields with
what they ask for, and `add_signature_field` makes an empty one.

- **Locks** (`FieldLock`): the fields that may not change once this one is
  signed. Signing applies the lock, and `Signature::broken_locks` names
  the locked fields that did change.
- **Seed values** (`SeedValues`): the certificates, digests, reasons,
  formats, timestamp and signature policy that a signer must keep to.
  `sign` refuses with `SignError::SeedValue` when it would not keep to
  them. Rules it cannot check (certificate policies, a signature policy)
  are refused too.

**Statements beside a signature** (`attest`). Usage rights, which PDF 2.0
retired, are read as data and never written. Legal attestations are read
and written; the counts in them are the caller's.

Evidence for these: pdfsig and pyHanko 0.38 accept visible signatures on
all four page rotations and a second signature over a tagged file. pyHanko
names the same broken locks as `broken_locks` in eight files, and accepts
two signatures and validation data in ten encrypted files (RC4 with 40
and 128 bits, AES-128, AES-256, AES-GCM) with either password. qpdf finds
no fault in the files whose ciphers it knows.

Evidence for the signature itself: eight files signed in the tests by a test-only RSA signer
verify in pyHanko 0.38 as intact, valid and trusted, with the same level
of later change as `later_changes` reports; a container verifies with
`openssl cms -verify`; pyHanko with revocation required accepts the
security store written here; qpdf and MuPDF read every file without
repair.

Not built:

- **Signing a file with an integrity code** (ISO/TS 32004). The code and
  the signature would each have to cover the other; the form that goes
  into the signature itself is not written.
- **Signature policies in the signature.** A field can ask for one, but
  the container has no policy attribute, so such a field is not signed.
- **Visible text outside Windows-1252**, as in forms. A page of another
  PDF can show any text.
- **Fetching.** The crate opens no network connection: reaching a
  timestamp authority, a revocation list or an OCSP responder is the
  caller's.

Not checked yet when verifying:

- **Delta lists and indirect lists.** A revocation list with a critical
  extension the crate does not process (a delta list, a list from an
  issuer other than the certificate's) is set aside, which leaves the
  answer unknown.
- **Locks on fields.** `later_changes` applies the document-wide
  permission levels. The narrower locks of fields are checked apart, by
  `Signature::broken_locks`. Changes to the tag tree count as the widest
  kind.
- **Name constraints, policy constraints and policy mappings.** A path
  through a certificate that marks one of them critical is refused.
- **Seed values.** Whether an existing signature kept to what its field
  asks is not judged.

## Encryption

PDF 2.0 keeps one way to encrypt with a password: AES-256 (revision 6).

- **Passwords.** The standard prepares an AES-256 password with SASLprep, so
  that the same password opens the file however a keyboard or system spells
  it (full-width letters, composed or decomposed accents, a stray soft
  hyphen). `pdfc_ops::doc::save_encrypted` prepares both passwords, and the
  password opens in pdfc-ops try the prepared form first and the bytes as
  typed second, for files from writers that skip the step.
  `pdfc_encoding::saslprep_stored` and `saslprep_query` are the preparation
  itself, on the Unicode 3.2 tables that RFC 3454 fixes. Characters newer
  than those tables, such as emoji, pass through unchanged; control and
  private-use characters are refused when saving. pdfc-core uses password
  bytes as given.
- **Owner password.** An AES-256 file with a user password and an empty owner
  password opened for anyone, since the empty password was the owner's. The
  user password now stands in for an empty owner password, as it always did
  for the older algorithms.
- **Permissions.** `Document::permissions_verified()` reports
  whether the encrypted copy of the permissions agrees with the readable
  one. A file whose readable permissions were edited still opens; the caller
  decides what to do. Bit 10 (extraction for accessibility) is always set
  for AES-256, as 2.0 requires.
- **What stays readable.** The contents of a signature dictionary are never
  encrypted or decrypted. A file that encrypts only its attachments (`/EFF`)
  is read correctly; writing always encrypts everything.
- **Wrappers.** An unencrypted wrapper is an ordinary PDF 2.0 file that
  carries the encrypted document as an attachment, with pages that tell the
  reader what to do. `pdfc_ops::attach::encrypted_payload` finds and returns
  the payload; `wrap_encrypted_payload` turns a cover document into a
  wrapper.
- **`/Length`** of the encryption dictionary and its crypt filters, which
  PDF 2.0 retires, is still written: readers made before 2.0 look at it,
  and it says nothing new.

### Encryption for certificates

A file can be encrypted for the holders of certificates in place of a
password (`Adobe.PubSec`). `doc::save_encrypted_for` writes one and
`doc::open_with_certificate` opens it; in `pdfc-core` they are
`Document::save_encrypted_for` and `decrypt_with_certificate`.

```rust
use pdfc_core::{CertificateEncryption, Permissions, Recipients};
use pdfc_ops::doc;

let mut settings = CertificateEncryption::aes256(&[&editor_certificate]); // DER
settings.recipients.push(Recipients {
    certificates: vec![reader_certificate.clone()],
    permissions: Some(Permissions { print: true, ..Permissions::NONE }),
});
let locked = doc::save_encrypted_for(&document, &settings)?;

let opened = doc::open_with_certificate(&locked, &reader_certificate, &mut |key| {
    my_key.decrypt(key.encrypted, key.transport) // your private key, wherever it is
})?;
```

- **Private keys stay with you.** The crate hands over one short encrypted
  key and gets it back decrypted, from software, a token or a service.
- **Written:** AES-128, AES-256 and AES-GCM; groups of recipients with
  permissions of their own; RSA keys with PKCS #1 v1.5 or OAEP; the
  integrity code. A certificate whose key may not encrypt keys is refused.
- **Read:** the same, RC4, and recipient lists whose own cipher is triple
  DES, DES, RC2 or RC4, which older programs chose.
- **Not built:** recipients with elliptic curve keys, attachments encrypted
  for other people than the rest of the file, recipient lists in BER with
  indefinite lengths, and appending a revision to (or signing) a file
  encrypted this way.
- Evidence: eleven files written by pyHanko 0.38 open here with the right
  permissions (three of them with an old cipher in the recipient list,
  put together by a script and read back by pyHanko's code), and eight
  files written here open in pyHanko with both recipients' keys. 600
  damaged recipient lists cause no panic. No file from another producer
  was at hand.

### AES-GCM and the integrity code

PDF's password encryption keeps a file secret but does not show whether it
was changed: AES in CBC mode can be altered without the password. Two
extensions to PDF 2.0 close that gap, and both are here.

- **AES-GCM (ISO/TS 32003).** `EncryptionAlgorithm::Aes256Gcm` writes
  `/V 6`, `/R 7` with the crypt filter method `/AESV4`: every string and
  stream is a 12-byte nonce, the ciphertext and a 16-byte tag, under the
  same key derivation as AES-256. A string or stream that was changed no
  longer decrypts; the load fails with a reason that names the tag. Nonces
  are random, which is sound for the number of strings and streams a file
  holds.
- **The integrity code (ISO/TS 32004).** `EncryptionSettings::integrity_check`
  adds a message authentication code over the whole file, with either
  AES-256 algorithm. The encryption dictionary gets a `/KDFSalt`, permission
  bit 13 is cleared (the encrypted copy of the permissions protects that
  bit), and the trailer gets `/AuthCode` with a byte range over everything
  but the code. The code is a CMS `AuthenticatedData`: a random MAC key
  wrapped under a key derived from the file key with HKDF-SHA-256, an
  HMAC-SHA-256 over attributes that hold the SHA-256 of the file.
  `Document::integrity(file)` checks it after decryption and answers
  `Valid`, `Invalid` with a reason, `Missing` when the file calls for a code
  and has none, `NotProtected`, or `AttachedToSignature`.
- **Through pdfc-ops.** `doc::save_encrypted` needs a PDF 2.0 document for
  either extension and declares it in the catalog
  (`DeveloperExtension::aes_gcm()`, `integrity_protection()`).
  `doc::open_with_password` and `open_bounded_with` check the code and
  refuse a file whose code does not match or is missing where it is called
  for; `OpenReport::integrity` carries the answer otherwise. pdfc-core
  loads such a file without refusing, for a caller that wants to look.
- **Who reads it.** pyHanko 0.38 opens the AES-GCM files written here and
  accepts their integrity codes, and the files it writes open and check
  here. qpdf 12 and MuPDF 1.28 do not have AES-GCM. A file with AES-256 in
  CBC mode and a code opens in both as before; they do not look at the
  code.
- **Limits.** Only the stand-alone code is built and checked; a code
  attached to a signature is reported and not checked. Codes are written
  with SHA-256; SHA-384, SHA-512 and the SHA-3 family are accepted when
  reading. Appending a revision renews the code. The writer puts the byte
  range into ten
  digits per number, which limits a file with a code to 10 GB.
- **Speed.** On x86-64 with AES-NI and the carry-less multiply
  instruction AES-GCM runs at about 2 GiB/s, about a fifth of OpenSSL's
  speed on the same machine. Without those instructions, and on ARM for
  now, a table-free portable multiplier does about 0.25 GiB/s.

## Checking a file against the model

`pdfc-check` checks a loaded document against the object model of PDF: the
[Arlington PDF Model](https://github.com/pdf-association/arlington-pdf-model)
of the PDF Association, which lists all 613 objects PDF defines and their
3,964 keys. It walks from the trailer through everything the model links to,
decides for each dictionary and array which definition it is, and reports
where file and model disagree.

```rust
use pdfc_check::{check, Options, Severity};

# fn demo(doc: &pdfc_core::Document<'_>) {
let report = check(doc, &Options::default()); // as the version the file declares
let as_20 = check(doc, &Options::pdf20());    // as PDF 2.0, whatever it declares
for finding in &report.findings {
    println!("{finding}");
}
assert_eq!(report.conforms(), report.count_of(Severity::Error) == 0);
# }
```

A finding names its kind, the way from the trailer, the object number, the
definition and the key:
`missing key: trailer/Root/Type (Catalog, object 5 0): Catalog requires the key Type`.

| Kind | Severity | Meaning |
| --- | --- | --- |
| missing key | error | A required key is not there (and is not inherited) |
| wrong type | error | A value has a type the key does not allow |
| value not allowed | error | A value outside the key's list or range, or a date that is not one |
| must be indirect, must be direct | error | A value written in place where a reference is required, or the reverse |
| rule broken | error | A rule the model states for the key does not hold, such as the bits of a flags word |
| no definition fits | warning | An object is none of the things its key allows, such as an annotation of an unknown kind |
| deprecated | warning | A key, type or value the file's version has retired |
| newer than the file | warning | A key, type or value that needs a later version than the file declares |
| from an extension | note | A key from an extension the file does not declare |
| not in the model | note | A key the model does not list; PDF allows private keys |

The example `cargo run --release -p pdfc-check --example check -- file.pdf`
prints a report, and with `--tally` the most frequent findings over many
files. The model is carried in the crate as one file of 386 KB, rebuilt from
the Arlington files with `scripts/pdf20-model.py`.

What a clean report means, and what it does not:

- It covers objects: dictionaries, arrays and the dictionaries of streams
  reached from the trailer. It does not read the bytes of the file (the
  cross-reference table, the syntax), the inside of streams (page content,
  fonts, images, metadata), or rules the standard states in words only.
  Objects nothing points to are not looked at.
- The model states some rules with functions. The ones about versions,
  extensions, presence, lengths, bit flags, rectangles and standard fonts are
  evaluated. A rule that uses another function, or that cannot be decided
  for the file at hand, is counted in `rules_undecided` and never reported as
  broken.
- A form field merged with its widget is checked as both. A name tree or
  number tree is walked to its values. Where the model says anything goes
  (private data), the checker does not descend.
- An encrypted document is checked after decryption. Before it, strings are
  skipped, part of the file is out of reach, and the report says
  `still_encrypted`. The model's rule for the length of the password strings
  does not know revision 7 (AES-GCM) and reports two broken rules on such a
  file while it is still encrypted.
- Not compared with another checker: neither the PDF Association's own
  checker for the model nor veraPDF was available here. The judges were 16
  tests with one planted fault of every kind, the files our own tests write,
  and real files, where the two most frequent findings were confirmed by hand
  in the files.

On the 403 real PDFs of the local collection that load, checked as the
version each declares: 12 need a password and are not judged; of the other
391, 280 have no error. All 403 take a little over a second. The most
frequent errors are destinations written with four entries where five are
required (one file, 999 times), structure elements without a parent, and
pages with private application data but no modification date.

The checker found faults in what this repository itself wrote. They are
fixed, and the tests of `pdfc-ops` now run every file they export through it:
3D views and rich media instances written in place of objects of their own,
collection items likewise, associated files without a MIME type or a
modification date, push buttons and signature fields without an appearance,
and two gaps in the upgrade (next section).

### What the check says about an upgrade

`crates/pdfc-ops/tests/pdf20_model.rs` upgrades each real file to PDF 2.0
and checks it before and after. Of 391 files that are not encrypted:

| | Files without errors |
| --- | --- |
| As the version they declare | 280 |
| Checked as PDF 2.0, unchanged | 160 |
| After `pdf20::upgrade`, as PDF 2.0 | 235 |

So the upgrade brings 75 files up to the 2.0 rules, and 47 that were sound
as an older version are not sound as 2.0 afterwards. What stands in their
way, by files:

- 31 files: standard 14 fonts without widths in an encoding the upgrade has
  no width tables for (the fonts' built-in encoding, Mac Roman, or a list of
  differences). The upgrade reports them as `fonts_left_incomplete`.
- Annotations without an appearance, which 2.0 requires: form widgets in 7
  files, and notes, highlights, ink and polygons in up to 9. The upgrade
  draws nothing. `forms::generate_appearances` draws the form fields when
  called; nothing here draws the other kinds.
- 8 files: an extension declared without the address 2.0 requires for it.

Two gaps the check showed are closed: `/ProcSet` was removed only from
resource dictionaries that are objects of their own, not from ones written
inside their page, and embedded TrueType-based CID fonts were left without
the glyph map 2.0 requires.

## The speed rule

No PDF 2.0 work may make an existing job slower. Every change is timed before
and after with the repository's own benchmarks:

```sh
python3 scripts/bench-compare.py --base origin/main --groups pdf,editing
```

The script builds both checkouts into separate target folders and runs each
bench target in alternating rounds on one machine, pdf-common's side only. It
reports, per race, two readings of `base time / new time`: the median over
rounds of the ratio within a round, and the ratio of the best time each side
reached. Other load on the machine only ever adds time, so the best times are
the steadier reading on a busy machine.

- **Pass line:** no race below 0.97 on both readings, and the geometric mean
  of the medians at 0.99 or above. 3% is the spread between two runs of the
  same code on the reference machine. A race below the line on one reading
  only is timed again at full length (`--full --filter <race>`).
- **When timing cannot tell.** On a machine that does other work the same
  race reads up to 25% apart between two rounds, and no number of rounds
  brings that under 3%. Then `scripts/bench-compare.py --instructions`
  counts the instructions one call of each race executes, for both builds,
  with valgrind. The count does not depend on the load, so it shows
  reliably whether a change made a code path longer; the same pass line
  applies to it. It does not see memory and cache effects, so a quiet
  machine is still the last word. `scripts/bench-instructions.py` reads a
  profile per function, to find where a difference comes from.
- **Same benchmark program on both sides.** A race that only one side has
  changes the allocator's state for the races after it, which reads as a
  slowdown the library does not have. New races are merged first, and the
  comparison runs against a base that has them.
- **New work races too.** A feature that had no race gets one, against the
  tool people use for that job, and is listed as new.
- **Where it runs:** on one quiet machine, not in CI, whose shared runners are
  too noisy for a 3% line. CI keeps the benchmarks compiling.

The races added for this work so far: `load-encrypted/*` (pdf),
`split-ranges-4x100/*` (editing), `render/images-icc-transparency` (reading),
`ua2-create/*` (accessibility), `text-string-decode/*`,
`text-string-encode/*` and `password-prepare/*` (encoding).

### The second round, before and after

Metadata through merge and split, visible signatures, encryption for
certificates, tags, 3D views and drawing by the entries of 2.0 were counted
together against main before them (`4789ac3`), in the eight groups whose
crates changed:

| Group | Races | Geometric mean, old / new | Lowest | Highest |
| --- | ---: | ---: | --- | --- |
| accessibility | 17 | 0.999 | 0.993 `ua-split/20p` | 1.002 `check-ua2/report-20p` |
| creation | 7 | 1.000 | 0.998 `office/docx` | 1.001 `office/xlsx` |
| crypto | 22 | 1.000 | 0.998 `signature-verify-pdf/prepare-and-wrap-signature` | 1.000 |
| editing | 10 | 0.999 | 0.991 `split-singles/text-400p` | 1.006 `append-revision/text-400p` |
| encoding | 18 | 1.000 | 1.000 | 1.000 |
| pdf | 23 | 0.999 | 0.995 `merge-2x/image-6MiB` | 1.002 `check-model/text-40p` |
| reading | 10 | 0.998 | 0.989 `render/images-icc-transparency` | 1.000 |
| sanitize | 3 | 1.000 | 1.000 | 1.000 |
| **all** | **110** | **0.999** | **0.989** | **1.006** |

- The lowest is a drawing race with ICC images, 1.1% more instructions; a
  split into single pages needs 0.9% more.
- `open-aes256-gcm-check-code` is left out. Its file gets new random values
  in every run, which change how much work the password check is: four counts
  gave 0.951 to 1.028 for the same two builds.
- The colour conversion races share a program with a library that valgrind
  cannot run, so they were timed: seven races, 0.993 on average, none below
  the line on both readings.
- After the work that merges files with little memory went in between, 40
  races of the pdf, editing and creation groups were counted again with that
  as the base: 0.995 at the lowest.

### The whole build, before and after

With all fifteen pull requests of this work merged, every race that existed
when the work began was counted again, old build against new
([the full table](benchmarks/PDF20-BEFORE-AFTER.md)):

| Group | Races | Geometric mean, old / new | Lowest | Highest |
| --- | ---: | ---: | --- | --- |
| accessibility | 15 | 0.995 | 0.976 `check-ua2/report-20p` | 1.006 `ua-merge/20x20p` |
| creation | 7 | 0.999 | 0.998 `office/docx` | 1.000 `build/text-20p` |
| crypto | 4 | 1.000 | 1.000 | 1.000 |
| editing | 7 | 0.996 | 0.987 `n-up-4/text-400p` | 1.013 `split-ranges-4x100/text-400p` |
| encoding | 16 | 1.121 | 0.999 `utf8-decode/mixed-malformed` | 2.282 `text-string-encode/latin` |
| flate | 14 | 1.000 | 1.000 | 1.000 |
| font | 8 | 1.000 | 1.000 | 1.000 |
| pdf | 19 | 1.011 | 0.997 `load-encrypted/aes128-text-400p` | 1.148 `load-encrypted/aes256-text-400p` |
| png | 13 | 1.000 | 1.000 | 1.000 |
| reading | 10 | 1.000 | 1.000 | 1.000 |
| zip | 2 | 1.000 | 1.000 | 1.000 |
| **all** | **115** | **1.017** | **0.976** | **2.282** |

- No race is below the 0.97 line. The two lowest, at 0.976, are creating and
  checking a PDF/UA-2 report of 20 pages, which execute 2.4% more
  instructions than before.
- Six races need markedly fewer instructions: writing and reading text
  strings (1.19 to 2.28 times fewer) and opening an AES-256 file (1.15 times
  fewer, from the cached key schedule).
- These are instruction counts, not times. Timing on the machine at hand
  swings by more than the 3% line between two runs of the same code, so it
  cannot show a difference this small; a quiet machine is still the last
  word, and Apple Silicon was not measured.
- The comparison covers the whole of main, so it includes what other work
  merged in the same days (merging real files, PDF/UA, the page viewer).
- Counted: the eleven groups whose crates changed. The others (jpeg,
  jpeg_decode, webp, raster, ocr, http, sanitize, pptx, engines) were not
  counted; their own crates did not change, though some build on crates
  that did.
- 34 races are new and have no "before". Against the tools people use for
  the same job, the new code is slower in three places: signature checks
  (up to 2.4 times OpenSSL's time, Ed25519 4.4 times behind the fastest Rust
  crate), AES-GCM (about 5 times OpenSSL's time, which uses processor
  instructions made for it) and Brotli (about two thirds of the reference
  crate's speed). The sections on each say more.

## Test files

`scripts/fetch-pdf20-corpus.sh` downloads the PDF Association's PDF 2.0
example files and rendering difference cases into `target/pdf20-corpus`
(they are not part of this repository; each keeps its own licence). The
test `pdf20_corpus` in `crates/pdfc-ops/tests` runs every file found there
through open, save, merge, extract and rotate, and is skipped when the
folder is absent.
