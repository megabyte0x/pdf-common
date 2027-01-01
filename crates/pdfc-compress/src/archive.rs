//! Closed-subset PDF/A-2b preflight, conversion and rasterized archival.
//!
//! This module implements a strict allowlist-based subset of ISO 19005-2
//! (PDF/A-2b) targeting self-contained RGB/Gray pages with embedded TrueType
//! or CFF glyph programs. It does **not** certify full ISO 19005-2 compliance
//! beyond the rules checked by [`preflight_pdfa`].

use pdfc_color::{IccRgb, MAX_PROFILE_BYTES};
use pdfc_content::{Event, Page, WalkBudget, WalkOptions};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream, StringFormat};
use pdfc_font::{CffProgram, Font, GlyphId, Limits as FontLimits, OutlineFormat, OutlineSink};
use pdfc_ops::{OpsError as Error, OpsResult as Result, doc, metadata};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

const MAX_INPUT_BYTES: usize = 64 << 20;
const MAX_XMP_BYTES: usize = 1 << 20;
const MAX_FONT_BYTES: usize = 16 << 20;
const MAX_TOTAL_FONT_BYTES: usize = 32 << 20;
const MAX_TOTAL_DECODE_BYTES: usize = 128 << 20;
const MAX_FINDINGS: usize = 256;
const MAX_ARCHIVE_DPI: u16 = 600;
const MAX_ARCHIVE_PAGES: usize = 256;
const MAX_IMAGE_PIXELS: u64 = 16_000_000;
const MAX_ARCHIVE_PIXELS: u64 = 40_000_000;
const MAX_ARCHIVE_BYTES: usize = 60 << 20;
const MAX_WALK_OPS: u32 = 2_000_000;
const MAX_GLYPH_CHECKS: u32 = 2_000_000;
const MAX_GRAPH_STEPS: usize = 2_000_000;

/// Most attachments per document (PDF/A-3b).
pub const ATTACHMENTS_MAX: usize = 64;
/// Largest total attachment payload, in bytes (PDF/A-3b).
pub const ATTACHMENT_BYTES_MAX: usize = 32 << 20;

/// Target PDF/A conformance profile.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PdfAProfile {
    /// Closed PDF/A-1b subset (ISO 19005-1 Level B): PDF 1.4, classic xref,
    /// ICC v2 profile, subset `CIDSet`, and ISO 19005-1 implementation limits.
    PdfA1b,
    /// Closed PDF/A-2b subset (ISO 19005-2 Level B): embedded-font RGB/Gray
    /// pages without encryption, actions, annotations, transparency or
    /// external references.
    PdfA2b,
    /// Closed PDF/A-3b subset (ISO 19005-3 Level B): PDF/A-2b plus
    /// associated embedded files.
    PdfA3b,
}

impl PdfAProfile {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::PdfA1b => "PDF/A-1b",
            Self::PdfA2b => "PDF/A-2b",
            Self::PdfA3b => "PDF/A-3b",
        }
    }

    const fn part(self) -> &'static str {
        match self {
            Self::PdfA1b => "1",
            Self::PdfA2b => "2",
            Self::PdfA3b => "3",
        }
    }

    const fn pdf_version(self) -> &'static str {
        match self {
            Self::PdfA1b => "1.4",
            Self::PdfA2b | Self::PdfA3b => "1.7",
        }
    }
}

/// Associated file relationship for PDF/A-3b attachments (ISO 19005-3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfRelationship {
    /// The embedded file is the original source of the PDF content.
    Source,
    /// The embedded file contains raw data represented in the PDF.
    Data,
    /// The embedded file is an alternative representation of the PDF.
    Alternative,
    /// The embedded file provides supplemental information.
    Supplement,
    /// The relationship is not known or does not fit the other categories.
    Unspecified,
}

impl AfRelationship {
    const fn as_name(self) -> &'static str {
        match self {
            Self::Source => "Source",
            Self::Data => "Data",
            Self::Alternative => "Alternative",
            Self::Supplement => "Supplement",
            Self::Unspecified => "Unspecified",
        }
    }

    fn is_valid_name(name: &[u8]) -> bool {
        matches!(
            name,
            b"Source" | b"Data" | b"Alternative" | b"Supplement" | b"Unspecified"
        )
    }
}

/// An embedded file attachment for [`convert_pdfa`] under [`PdfAProfile::PdfA3b`].
#[derive(Clone, Copy, Debug)]
pub struct Attachment<'a> {
    /// File name (1..=255 bytes, unique within the document).
    pub name: &'a str,
    /// MIME media type (`type/subtype`, ASCII, at most 127 bytes).
    pub mime: &'a str,
    /// Uncompressed attachment payload.
    pub data: &'a [u8],
    /// Associated file relationship (`/AFRelationship`).
    pub relationship: AfRelationship,
    /// Modification date in PDF date format (`D:YYYY...`).
    pub mod_date: &'a str,
    /// Optional human-readable description (`/Desc`).
    pub description: Option<&'a str>,
}

/// Rule category reported by [`preflight_pdfa`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PdfARule {
    /// File header version (must be 1.4 through 1.7), binary marker, or xref integrity.
    Header,
    /// Document encryption or password protection is forbidden.
    Encryption,
    /// Trailer must contain a two-element `/ID` array of non-empty byte strings.
    FileId,
    /// Catalog `/Metadata` must be an uncompressed XML XMP packet identifying PDF/A-2b
    /// and matching any `/Info` entries.
    Metadata,
    /// Catalog `/OutputIntents` must supply a valid RGB `/GTS_PDFA1` ICC profile.
    OutputIntent,
    /// Reachable object or dictionary entry outside the checked allowlist.
    DisallowedConstruct,
    /// Interactive actions (`/OpenAction`, `/AA`, `/Action`, `/JavaScript`, `/URI`, etc.).
    Action,
    /// External stream data (`/F`, `/FFilter`, `/FDecodeParms`), embedded files or OPI.
    ExternalOrEmbeddedFile,
    /// Annotations or interactive forms (`/Annots`, `/AcroForm`).
    Annotation,
    /// Disallowed or unsupported stream filter or filter parameters.
    StreamFilter,
    /// Color space outside `DeviceRGB`, `DeviceGray`, and validated RGB `ICCBased`.
    ColorSpace,
    /// Transparency constructs (`/SMask`, non-opaque alpha, non-Normal blend, `/Group`).
    Transparency,
    /// Unembedded font, malformed font program, missing glyph or invalid font metadata.
    Font,
    /// Content stream syntax, operator, or resource violation.
    Content,
}

/// A single finding reported by [`preflight_pdfa`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PdfAFinding {
    /// Rule category violated.
    pub rule: PdfARule,
    /// Associated indirect object, when applicable.
    pub object: Option<ObjectId>,
    /// Human-readable description of the violation.
    pub detail: String,
}

/// Result of checking a PDF against the closed subset of [`PdfAProfile`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PdfAReport {
    /// Profile that was checked.
    pub profile: PdfAProfile,
    /// Violations discovered; empty when every checked rule passed.
    pub findings: Vec<PdfAFinding>,
}

impl PdfAReport {
    /// Returns `true` when no violations were found in the checked subset.
    ///
    /// This only reflects the rules verified by [`preflight_pdfa`]; it is not
    /// a full ISO 19005-2 certification.
    #[must_use]
    pub fn is_compliant(&self) -> bool {
        self.findings.is_empty()
    }
}

/// Builds a minimal valid PDF/A XMP packet for `profile` with optional Dublin
/// Core title and creator tool fields.
#[must_use]
pub fn pdfa_xmp(profile: PdfAProfile, title: Option<&str>, creator: Option<&str>) -> Vec<u8> {
    let mut extras = String::new();
    if let Some(title) = title {
        extras.push_str("   <dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">");
        push_xml_escaped(&mut extras, title);
        extras.push_str("</rdf:li></rdf:Alt></dc:title>\n");
    }
    if let Some(creator) = creator {
        extras.push_str("   <xmp:CreatorTool>");
        push_xml_escaped(&mut extras, creator);
        extras.push_str("</xmp:CreatorTool>\n");
    }
    let part = profile.part();
    format!(
        "<?xpacket begin=\"\u{FEFF}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n\
 <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n\
  <rdf:Description rdf:about=\"\"\n\
    xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"\n\
    xmlns:dc=\"http://purl.org/dc/elements/1.1/\"\n\
    xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\">\n\
   <pdfaid:part>{part}</pdfaid:part>\n\
   <pdfaid:conformance>B</pdfaid:conformance>\n\
{extras}  </rdf:Description>\n\
 </rdf:RDF>\n\
</x:xmpmeta>\n\
<?xpacket end=\"w\"?>\n"
    )
    .into_bytes()
}

/// Builds a minimal valid PDF/A-2b XMP packet with optional Dublin Core title
/// and creator tool fields.
///
/// ```
/// let xmp = pdfc_compress::pdfa_2b_xmp(Some("Report"), Some("pdfc-compress"));
/// let text = std::str::from_utf8(&xmp).unwrap();
/// assert!(text.contains("<pdfaid:part>2</pdfaid:part>"));
/// assert!(text.contains("<pdfaid:conformance>B</pdfaid:conformance>"));
/// ```
#[must_use]
pub fn pdfa_2b_xmp(title: Option<&str>, creator: Option<&str>) -> Vec<u8> {
    pdfa_xmp(PdfAProfile::PdfA2b, title, creator)
}

/// Checks `bytes` against the closed PDF/A-2b subset for `profile`.
///
/// Checked rules include PDF 1.4–1.7 header with binary marker, absence of
/// encryption and xref recovery, trailer `/ID`, uncompressed PDF/A-2b XMP
/// `/Metadata` (matching any `/Info` entries), RGB `/GTS_PDFA1` `/OutputIntents`
/// validated with `pdfc-color`, an allowlist audit of every reachable object,
/// embedded TrueType/CFF font program parsing and glyph coverage, and content
/// stream operator/color-space validation.
///
/// # Errors
/// Rejects unreadable/malformed PDF syntax or inputs that exceed size, object,
/// or work limits.
pub fn preflight_pdfa(bytes: &[u8], profile: PdfAProfile) -> Result<PdfAReport> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(Error::Limit("PDF input"));
    }
    let pdf = Document::load_with(
        bytes,
        &pdfc_core::LoadOptions {
            max_objects: 100_000,
            max_nesting: 48,
            max_stream_decode: 16 << 20,
            max_total_decode: 64 << 20,
            max_xref_sections: 64,
            password: Vec::new(),
        },
    )?;
    let mut findings = Vec::new();
    if pdf.is_encrypted() || pdf.was_encrypted() || pdf.trailer.has(b"Encrypt") {
        push_finding(
            &mut findings,
            PdfARule::Encryption,
            None,
            "encrypted or password-protected PDF is forbidden",
        );
        return Ok(PdfAReport { profile, findings });
    }
    inspect_document(bytes, &pdf, profile, InspectMode::Full, &mut findings)?;
    Ok(PdfAReport { profile, findings })
}

/// Converts a document in the closed RGB/Gray embedded-font subset into a
/// verified PDF/A file for `profile` using the caller-supplied RGB ICC profile,
/// XMP metadata packet, and optional PDF/A-3b attachments.
///
/// The output is never replaced by a smaller original file. Existing `/Info`,
/// `/Metadata`, `/OutputIntents`, and unreachable objects are replaced cleanly,
/// then the serialized bytes are reopened and verified with [`preflight_pdfa`].
///
/// # Errors
/// Rejects protected, recovered, malformed, or out-of-subset inputs, invalid
/// ICC, XMP, or attachment data, and documents exceeding processing limits.
pub fn convert_pdfa(
    bytes: &[u8],
    profile: PdfAProfile,
    icc: &[u8],
    xmp: &[u8],
    attachments: &[Attachment<'_>],
) -> Result<Vec<u8>> {
    if !attachments.is_empty() && profile != PdfAProfile::PdfA3b {
        return Err(Error::Invalid("attachments require PDF/A-3".into()));
    }
    validate_attachments(attachments)?;
    validate_icc_bytes(icc, profile)?;
    let xmp_bytes = prepare_xmp(profile, xmp)?;
    let mut pdf = doc::open_bounded(bytes)?;
    doc::remove_unused_objects(&mut pdf);

    let mut findings = Vec::new();
    inspect_document(
        bytes,
        &pdf,
        profile,
        InspectMode::ConvertInput,
        &mut findings,
    )?;
    if let Some(first) = findings.first() {
        return Err(finding_to_error(first, profile));
    }

    profile.pdf_version().clone_into(&mut pdf.version);
    pdf.trailer.remove(b"Info");
    let catalog_id = pdf
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .map_err(|_| Error::Invalid("missing catalog".into()))?;
    if let Ok(catalog) = pdf.get_dictionary_mut(catalog_id) {
        catalog.remove(b"Version");
        catalog.remove(b"Metadata");
        catalog.remove(b"OutputIntents");
    }
    doc::remove_unused_objects(&mut pdf);

    if profile == PdfAProfile::PdfA1b {
        ensure_cidsets_for_1b(&mut pdf)?;
    }
    if profile == PdfAProfile::PdfA3b && !attachments.is_empty() {
        install_pdfa3_attachments(&mut pdf, catalog_id, attachments)?;
    }

    let compressed_icc = pdfc_flate::zlib_compress(icc, 6);
    install_pdfa_structures(&mut pdf, catalog_id, icc, compressed_icc, &xmp_bytes, bytes)?;
    doc::rewrite_cost(&pdf)?;
    let output = pdf.save();
    verify_emitted_pdfa(&output, profile)?;
    Ok(output)
}

/// Converts a document in the closed RGB/Gray embedded-font subset into a
/// verified PDF/A-2b file using the caller-supplied RGB ICC profile and XMP
/// metadata packet.
///
/// The output is never replaced by a smaller original file. Existing `/Info`,
/// `/Metadata`, `/OutputIntents`, and unreachable objects are replaced cleanly,
/// then the serialized bytes are reopened and verified with [`preflight_pdfa`].
///
/// # Errors
/// Rejects protected, recovered, malformed, or out-of-subset inputs, invalid
/// ICC or XMP data, and documents exceeding processing limits.
pub fn convert_pdfa_2b(bytes: &[u8], icc: &[u8], xmp: &[u8]) -> Result<Vec<u8>> {
    convert_pdfa(bytes, PdfAProfile::PdfA2b, icc, xmp, &[])
}

/// Rasterizes each page of `input` at `dpi` onto an opaque white background and
/// packages the pages into a self-contained PDF/A document for `profile` with
/// the caller-supplied RGB ICC profile and XMP metadata.
///
/// # Errors
/// Rejects protected, recovered, malformed, or unrenderable PDFs, invalid DPI
/// (outside `1..=600`), invalid ICC or XMP data, and inputs exceeding page,
/// pixel, or output byte budgets.
pub fn archive_pages_as(
    input: &[u8],
    profile: PdfAProfile,
    dpi: u16,
    icc: &[u8],
    xmp: &[u8],
) -> Result<Vec<u8>> {
    archive_pages_with_byte_cap(input, profile, dpi, icc, xmp, MAX_ARCHIVE_BYTES)
}

/// Rasterizes each page of `input` at `dpi` onto an opaque white background and
/// packages the pages into a self-contained PDF/A-2b document with the
/// caller-supplied RGB ICC profile and XMP metadata.
///
/// Rasterization removes complex interactive constructs, unembedded fonts, and
/// transparency by flattening every page into lossless Flate-compressed 8-bit
/// `DeviceRGB` images backed by the RGB `/GTS_PDFA1` `OutputIntent`. Text is not
/// preserved as searchable glyphs. The emitted PDF is reopened and verified
/// with [`preflight_pdfa`].
///
/// # Errors
/// Rejects protected, recovered, malformed, or unrenderable PDFs, invalid DPI
/// (outside `1..=600`), invalid ICC or XMP data, and inputs exceeding page,
/// pixel, or output byte budgets.
pub fn archive_pages(input: &[u8], dpi: u16, icc: &[u8], xmp: &[u8]) -> Result<Vec<u8>> {
    archive_pages_as(input, PdfAProfile::PdfA2b, dpi, icc, xmp)
}

fn archive_pages_with_byte_cap(
    input: &[u8],
    profile: PdfAProfile,
    dpi: u16,
    icc: &[u8],
    xmp: &[u8],
    max_archive_bytes: usize,
) -> Result<Vec<u8>> {
    if !(1..=MAX_ARCHIVE_DPI).contains(&dpi) {
        return Err(Error::Invalid("archive resolution".into()));
    }
    validate_icc_bytes(icc, profile)?;
    let xmp_bytes = prepare_xmp(profile, xmp)?;
    let compressed_icc = pdfc_flate::zlib_compress(icc, 6);
    let src = doc::open_bounded(input)?;
    let page_ids = src.page_ids();
    if page_ids.is_empty() {
        return Err(Error::Invalid("no pages".into()));
    }
    if page_ids.len() > MAX_ARCHIVE_PAGES {
        return Err(Error::Limit("archive pages"));
    }

    let scale = f32::from(dpi) / 72.0;
    let mut out = Document::with_version(profile.pdf_version());
    let pages_id = out.new_object_id();
    let mut kids = Vec::with_capacity(page_ids.len());
    let mut remaining_pixels = MAX_ARCHIVE_PIXELS;
    let mut remaining_bytes = max_archive_bytes
        .checked_sub(compressed_icc.len())
        .and_then(|rem| rem.checked_sub(xmp_bytes.len()))
        .ok_or(Error::Limit("archive output bytes"))?;

    for (&page_id, index) in page_ids.iter().zip(1_u32..) {
        let page = Page::from_id(&src, page_id)?;
        let [l, b, r, t] = page.bounds;
        let unit = f64::from(page.user_unit());
        let (pw, ph) = match page.rotation {
            90 | 270 => (f64::from(t - b) * unit, f64::from(r - l) * unit),
            _ => (f64::from(r - l) * unit, f64::from(t - b) * unit),
        };
        if !pw.is_finite() || !ph.is_finite() || pw <= 0.0 || ph <= 0.0 {
            return Err(Error::Invalid("archive page bounds".into()));
        }

        // Check expected raster dimensions against per-page and cumulative
        // pixel budgets before rendering allocates the pixmap.
        let effective_scale = scale * page.user_unit();
        let est_w = (r - l) * effective_scale;
        let est_h = (t - b) * effective_scale;
        if !effective_scale.is_finite()
            || effective_scale <= 0.0
            || !(0.0..=16384.0).contains(&est_w)
            || !(0.0..=16384.0).contains(&est_h)
            || est_w * est_h <= 0.0
        {
            return Err(Error::Limit("archive page dimensions"));
        }
        let expected_pixels = u64::from(est_w.ceil() as u32) * u64::from(est_h.ceil() as u32);
        if expected_pixels > MAX_IMAGE_PIXELS {
            return Err(Error::Limit("archive page pixels"));
        }
        if expected_pixels > remaining_pixels {
            return Err(Error::Limit("archive pixels"));
        }

        let pixmap = pdfc_render::render_page(&src, index, scale)?;
        let (w, h) = (pixmap.width(), pixmap.height());
        let pixels = u64::from(w) * u64::from(h);
        if pixels > MAX_IMAGE_PIXELS {
            return Err(Error::Limit("archive page pixels"));
        }
        remaining_pixels = remaining_pixels
            .checked_sub(pixels)
            .ok_or(Error::Limit("archive pixels"))?;

        let raw_len = usize::try_from(pixels)
            .ok()
            .and_then(|p| p.checked_mul(3))
            .ok_or(Error::Limit("archive pixels"))?;
        let mut rgb = Vec::new();
        rgb.try_reserve_exact(raw_len)
            .map_err(|_| Error::Limit("archive image allocation"))?;
        for rgba in pixmap.data().as_chunks::<4>().0 {
            rgb.extend_from_slice(&rgba[..3]);
        }
        debug_assert_eq!(rgb.len(), raw_len);

        let compressed = pdfc_flate::zlib_compress(&rgb, 6);
        remaining_bytes = remaining_bytes
            .checked_sub(compressed.len())
            .ok_or(Error::Limit("archive output bytes"))?;

        let image_id = out.add_object(Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("XObject")),
                ("Subtype", Object::name("Image")),
                ("Width", Object::from(w)),
                ("Height", Object::from(h)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerComponent", Object::Integer(8)),
                ("Filter", Object::name("FlateDecode")),
            ]),
            compressed,
        ));
        let ops = format!("q {pw:.4} 0 0 {ph:.4} 0 0 cm /Im1 Do Q\n");
        let content_id = out.add_object(Stream::new(Dictionary::new(), ops.into_bytes()));
        let resources = Dictionary::from_iter([(
            "XObject",
            Object::Dictionary(Dictionary::from_iter([(
                "Im1",
                Object::Reference(image_id),
            )])),
        )]);
        let page_id = out.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Real(pw),
                    Object::Real(ph),
                ]),
            ),
            ("Resources", Object::Dictionary(resources)),
            ("Contents", Object::Reference(content_id)),
        ]));
        kids.push(Object::Reference(page_id));
    }

    out.objects.insert(
        pages_id,
        Object::Dictionary(Dictionary::from_iter([
            ("Type", Object::name("Pages")),
            ("Count", Object::from(kids.len())),
            ("Kids", Object::Array(kids)),
        ])),
    );
    let catalog_id = out.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(pages_id)),
    ]));
    out.trailer.set("Root", Object::Reference(catalog_id));

    install_pdfa_structures(&mut out, catalog_id, icc, compressed_icc, &xmp_bytes, input)?;
    doc::rewrite_cost(&out)?;
    let output = out.save();
    verify_emitted_pdfa(&output, profile)?;
    Ok(output)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InspectMode {
    Full,
    ConvertInput,
}

fn verify_emitted_pdfa(output: &[u8], profile: PdfAProfile) -> Result<()> {
    let report = preflight_pdfa(output, profile)?;
    if let Some(first) = report.findings.first() {
        return Err(Error::Invalid(format!(
            "emitted PDF failed {} verification ({:?}): {}",
            profile.label(),
            first.rule,
            first.detail
        )));
    }
    Ok(())
}

fn finding_to_error(finding: &PdfAFinding, profile: PdfAProfile) -> Error {
    match finding.rule {
        PdfARule::Encryption => Error::Unsupported("encrypted PDF"),
        PdfARule::Action => Error::Unsupported("PDF actions"),
        PdfARule::Annotation => Error::Unsupported("PDF annotations"),
        PdfARule::ExternalOrEmbeddedFile => Error::Unsupported("external or embedded files"),
        PdfARule::StreamFilter => match profile {
            PdfAProfile::PdfA1b => Error::Unsupported("stream filter outside PDF/A-1b subset"),
            PdfAProfile::PdfA2b => Error::Unsupported("stream filter outside PDF/A-2b subset"),
            PdfAProfile::PdfA3b => Error::Unsupported("stream filter outside PDF/A-3b subset"),
        },
        PdfARule::ColorSpace => match profile {
            PdfAProfile::PdfA1b => Error::Unsupported("color space outside PDF/A-1b RGB subset"),
            PdfAProfile::PdfA2b => Error::Unsupported("color space outside PDF/A-2b RGB subset"),
            PdfAProfile::PdfA3b => Error::Unsupported("color space outside PDF/A-3b RGB subset"),
        },
        PdfARule::Transparency => match profile {
            PdfAProfile::PdfA1b => Error::Unsupported("transparency outside PDF/A-1b subset"),
            PdfAProfile::PdfA2b => Error::Unsupported("transparency outside PDF/A-2b subset"),
            PdfAProfile::PdfA3b => Error::Unsupported("transparency outside PDF/A-3b subset"),
        },
        PdfARule::Font => match profile {
            PdfAProfile::PdfA1b => Error::Unsupported("font outside PDF/A-1b embedded subset"),
            PdfAProfile::PdfA2b => Error::Unsupported("font outside PDF/A-2b embedded subset"),
            PdfAProfile::PdfA3b => Error::Unsupported("font outside PDF/A-3b embedded subset"),
        },
        PdfARule::DisallowedConstruct => match profile {
            PdfAProfile::PdfA1b => Error::Unsupported("construct outside PDF/A-1b subset"),
            PdfAProfile::PdfA2b => Error::Unsupported("construct outside PDF/A-2b subset"),
            PdfAProfile::PdfA3b => Error::Unsupported("construct outside PDF/A-3b subset"),
        },
        PdfARule::Header
        | PdfARule::FileId
        | PdfARule::Metadata
        | PdfARule::OutputIntent
        | PdfARule::Content => Error::Invalid(finding.detail.clone()),
    }
}

fn install_pdfa_structures(
    pdf: &mut Document<'_>,
    catalog_id: ObjectId,
    icc: &[u8],
    compressed_icc: Vec<u8>,
    xmp: &[u8],
    seed_source: &[u8],
) -> Result<()> {
    let icc_id = pdf.add_object(Stream::new(
        Dictionary::from_iter([
            ("N", Object::Integer(3)),
            ("Filter", Object::name("FlateDecode")),
        ]),
        compressed_icc,
    ));
    let intent_id = pdf.add_object(Dictionary::from_iter([
        ("Type", Object::name("OutputIntent")),
        ("S", Object::name("GTS_PDFA1")),
        ("OutputConditionIdentifier", Object::string_literal("sRGB")),
        (
            "RegistryName",
            Object::string_literal("http://www.color.org"),
        ),
        ("Info", Object::string_literal("sRGB")),
        ("DestOutputProfile", Object::Reference(icc_id)),
    ]));
    let meta_id = pdf.add_object(Stream::new(
        Dictionary::from_iter([
            ("Type", Object::name("Metadata")),
            ("Subtype", Object::name("XML")),
        ]),
        xmp.to_vec(),
    ));
    let catalog = pdf
        .get_dictionary_mut(catalog_id)
        .map_err(|_| Error::Invalid("catalog is not a dictionary".into()))?;
    catalog.set(
        "OutputIntents",
        Object::Array(vec![Object::Reference(intent_id)]),
    );
    catalog.set("Metadata", Object::Reference(meta_id));

    let mut hash_input = Vec::with_capacity(
        seed_source
            .len()
            .min(65536)
            .saturating_add(icc.len().min(4096))
            .saturating_add(xmp.len().min(4096))
            .saturating_add(16),
    );
    hash_input.extend_from_slice(&(seed_source.len() as u64).to_le_bytes());
    hash_input.extend_from_slice(&seed_source[..seed_source.len().min(65536)]);
    hash_input.extend_from_slice(&icc[..icc.len().min(4096)]);
    hash_input.extend_from_slice(&xmp[..xmp.len().min(4096)]);
    let digest = pdfc_crypto::sha2::sha256(&hash_input);
    let file_id = digest[..16].to_vec();
    let id_obj = Object::String(file_id, StringFormat::Hexadecimal);
    pdf.trailer
        .set("ID", Object::Array(vec![id_obj.clone(), id_obj]));
    Ok(())
}

fn validate_icc_bytes(icc: &[u8], profile: PdfAProfile) -> Result<()> {
    if icc.is_empty() {
        return Err(Error::Invalid("empty ICC profile".into()));
    }
    IccRgb::parse(icc).map(|_| ()).map_err(|err| match err {
        pdfc_color::Error::Limit => Error::Limit("ICC profile"),
        pdfc_color::Error::Unsupported => Error::Unsupported("ICC profile"),
        pdfc_color::Error::Malformed => Error::Invalid("malformed RGB ICC profile".into()),
    })?;
    if profile == PdfAProfile::PdfA1b && icc.get(8).copied().unwrap_or(0) > 2 {
        return Err(Error::Invalid("PDF/A-1 requires an ICC v2 profile".into()));
    }
    Ok(())
}

fn has_subset_tag(name: &[u8]) -> bool {
    name.len() > 7 && name[6] == b'+' && name[..6].iter().all(u8::is_ascii_uppercase)
}

fn ensure_cidsets_for_1b(pdf: &mut Document<'_>) -> Result<()> {
    let mut needed: Vec<(ObjectId, ObjectId)> = Vec::new();
    for obj in pdf.objects.values() {
        let Some(dict) = as_plain_dict(obj) else {
            continue;
        };
        if !dict.has_type(b"Font")
            || dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"CIDFontType2")
        {
            continue;
        }
        let Ok(desc_id) = dict.get(b"FontDescriptor").and_then(Object::as_reference) else {
            continue;
        };
        let Some(desc) = pdf.get_object(desc_id).ok().and_then(as_plain_dict) else {
            continue;
        };
        if desc.has(b"CIDSet") {
            continue;
        }
        let font_name_ok = desc
            .get(b"FontName")
            .and_then(Object::as_name)
            .is_ok_and(has_subset_tag);
        if !font_name_ok {
            continue;
        }
        let Ok(ff2_id) = desc.get(b"FontFile2").and_then(Object::as_reference) else {
            continue;
        };
        needed.push((desc_id, ff2_id));
    }
    needed.sort_unstable();
    needed.dedup_by_key(|(desc_id, _)| *desc_id);

    for (desc_id, ff2_id) in needed {
        let Ok(stream) = pdf.get_object(ff2_id).and_then(Object::as_stream) else {
            continue;
        };
        let decoded = doc::decode_strict(stream, MAX_FONT_BYTES)?;
        let font = Font::parse(&decoded, FontLimits::DEFAULT)
            .map_err(|_| Error::Invalid("failed to parse FontFile2 for CIDSet".into()))?;
        let n = usize::from(font.num_glyphs());
        let len = n.div_ceil(8).max(1);
        let mut bitmap = vec![0u8; len];
        for cid in 0..n {
            bitmap[cid / 8] |= 0x80 >> (cid % 8);
        }
        let compressed = pdfc_flate::zlib_compress(&bitmap, 6);
        let cidset_id = pdf.add_object(Stream::new(
            Dictionary::from_iter([("Filter", Object::name("FlateDecode"))]),
            compressed,
        ));
        if let Ok(desc) = pdf.get_dictionary_mut(desc_id) {
            desc.set("CIDSet", Object::Reference(cidset_id));
        }
    }
    Ok(())
}

fn validate_mime_type(mime: &str) -> bool {
    if mime.is_empty() || mime.len() > 127 || !mime.is_ascii() {
        return false;
    }
    let Some((major, minor)) = mime.split_once('/') else {
        return false;
    };
    if major.is_empty() || minor.is_empty() || minor.contains('/') {
        return false;
    }
    mime.bytes().all(|b| (0x21..=0x7E).contains(&b))
}

fn validate_mod_date(date: &str) -> bool {
    let Some(rest) = date.strip_prefix("D:") else {
        return false;
    };
    rest.len() >= 4 && rest.as_bytes()[..4].iter().all(u8::is_ascii_digit)
}

fn validate_attachments(attachments: &[Attachment<'_>]) -> Result<()> {
    if attachments.len() > ATTACHMENTS_MAX {
        return Err(Error::Limit("attachments"));
    }
    let mut total_bytes = 0usize;
    let mut seen_names = BTreeSet::new();
    for att in attachments {
        if att.name.is_empty() || att.name.len() > 255 {
            return Err(Error::Invalid("attachment name length".into()));
        }
        if !seen_names.insert(att.name) {
            return Err(Error::Invalid("duplicate attachment name".into()));
        }
        if !validate_mime_type(att.mime) {
            return Err(Error::Invalid("invalid attachment MIME type".into()));
        }
        if !validate_mod_date(att.mod_date) {
            return Err(Error::Invalid("invalid attachment mod_date".into()));
        }
        total_bytes = total_bytes
            .checked_add(att.data.len())
            .filter(|&n| n <= ATTACHMENT_BYTES_MAX)
            .ok_or(Error::Limit("attachment bytes"))?;
    }
    Ok(())
}

type EmbeddedFileEntries = Vec<(Vec<u8>, ObjectId)>;

fn collect_existing_embedded_files(
    pdf: &Document<'_>,
    catalog_id: ObjectId,
) -> Result<(EmbeddedFileEntries, usize)> {
    let Ok(catalog) = pdf.get_dictionary(catalog_id) else {
        return Ok((Vec::new(), 0));
    };
    let Ok(names_obj) = catalog.get(b"Names") else {
        return Ok((Vec::new(), 0));
    };
    let Some(names_dict) = as_plain_dict(pdf.dereference(names_obj)) else {
        return Ok((Vec::new(), 0));
    };
    let Ok(ef_obj) = names_dict.get(b"EmbeddedFiles") else {
        return Ok((Vec::new(), 0));
    };
    let mut entries = Vec::new();
    let mut total_bytes = 0usize;
    let mut stack = vec![(pdf.dereference(ef_obj), 0u8)];
    while let Some((node, depth)) = stack.pop() {
        if depth > 8 {
            return Err(Error::Limit("embedded files name tree depth"));
        }
        let Some(dict) = as_plain_dict(node) else {
            continue;
        };
        if let Ok(kids_obj) = dict.get(b"Kids")
            && let Ok(kids) = pdf.dereference(kids_obj).as_array()
        {
            for kid in kids.iter().rev() {
                stack.push((pdf.dereference(kid), depth + 1));
            }
        }
        if let Ok(names_arr_obj) = dict.get(b"Names")
            && let Ok(items) = pdf.dereference(names_arr_obj).as_array()
        {
            for pair in items.as_chunks::<2>().0 {
                if let (Ok(k), Ok(spec_id)) = (pair[0].as_str(), pair[1].as_reference()) {
                    if let Some(spec) = pdf.get_object(spec_id).ok().and_then(as_plain_dict)
                        && let Ok(ef) = spec.get(b"EF")
                        && let Some(ef_dict) = as_plain_dict(pdf.dereference(ef))
                        && let Ok(stream_id) = ef_dict.get(b"F").and_then(Object::as_reference)
                        && let Ok(stream) = pdf.get_object(stream_id).and_then(Object::as_stream)
                    {
                        total_bytes = total_bytes.saturating_add(stream.content.len());
                    }
                    entries.push((k.to_vec(), spec_id));
                }
            }
        }
    }
    Ok((entries, total_bytes))
}

fn install_pdfa3_attachments(
    pdf: &mut Document<'_>,
    catalog_id: ObjectId,
    attachments: &[Attachment<'_>],
) -> Result<()> {
    let (mut entries, existing_bytes) = collect_existing_embedded_files(pdf, catalog_id)?;
    let total_count = entries
        .len()
        .checked_add(attachments.len())
        .filter(|&n| n <= ATTACHMENTS_MAX)
        .ok_or(Error::Limit("attachments"))?;
    let _ = total_count;

    let mut seen: BTreeSet<Vec<u8>> = entries.iter().map(|(k, _)| k.clone()).collect();
    let mut total_bytes = existing_bytes;
    for att in attachments {
        if !seen.insert(att.name.as_bytes().to_vec()) {
            return Err(Error::Invalid("duplicate attachment name".into()));
        }
        total_bytes = total_bytes
            .checked_add(att.data.len())
            .filter(|&n| n <= ATTACHMENT_BYTES_MAX)
            .ok_or(Error::Limit("attachment bytes"))?;
    }

    for att in attachments {
        let compressed = pdfc_flate::zlib_compress(att.data, 6);
        let params = Dictionary::from_iter([
            ("Size", Object::Integer(att.data.len() as i64)),
            ("ModDate", Object::string_literal(att.mod_date)),
        ]);
        let ef_stream_id = pdf.add_object(Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("EmbeddedFile")),
                ("Subtype", Object::name(att.mime)),
                ("Filter", Object::name("FlateDecode")),
                ("Params", Object::Dictionary(params)),
            ]),
            compressed,
        ));
        let mut spec = Dictionary::from_iter([
            ("Type", Object::name("Filespec")),
            ("F", Object::string_literal(att.name)),
            ("UF", Object::string_literal(att.name)),
            ("AFRelationship", Object::name(att.relationship.as_name())),
            (
                "EF",
                Object::Dictionary(Dictionary::from_iter([
                    ("F", Object::Reference(ef_stream_id)),
                    ("UF", Object::Reference(ef_stream_id)),
                ])),
            ),
        ]);
        if let Some(desc) = att.description {
            spec.set("Desc", Object::string_literal(desc));
        }
        let spec_id = pdf.add_object(spec);
        entries.push((att.name.as_bytes().to_vec(), spec_id));
    }

    entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    let mut name_array = Vec::with_capacity(entries.len() * 2);
    let mut af_array = Vec::with_capacity(entries.len());
    for (name, spec_id) in entries {
        name_array.push(Object::String(name, StringFormat::Literal));
        name_array.push(Object::Reference(spec_id));
        af_array.push(Object::Reference(spec_id));
    }

    let ef_tree_id = pdf.add_object(Dictionary::from_iter([(
        "Names",
        Object::Array(name_array),
    )]));
    let names_id = pdf.add_object(Dictionary::from_iter([(
        "EmbeddedFiles",
        Object::Reference(ef_tree_id),
    )]));
    let catalog = pdf
        .get_dictionary_mut(catalog_id)
        .map_err(|_| Error::Invalid("catalog is not a dictionary".into()))?;
    catalog.set("Names", Object::Reference(names_id));
    catalog.set("AF", Object::Array(af_array));
    Ok(())
}

fn push_finding(
    findings: &mut Vec<PdfAFinding>,
    rule: PdfARule,
    object: Option<ObjectId>,
    detail: impl Into<String>,
) {
    if findings.len() < MAX_FINDINGS {
        findings.push(PdfAFinding {
            rule,
            object,
            detail: detail.into(),
        });
    }
}

fn push_xml_escaped(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
}

fn xml_unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        if let Some(after) = rest.strip_prefix("&amp;") {
            out.push('&');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("&lt;") {
            out.push('<');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("&gt;") {
            out.push('>');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("&quot;") {
            out.push('"');
            rest = after;
        } else if let Some(after) = rest.strip_prefix("&apos;") {
            out.push('\'');
            rest = after;
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn extract_xml_element<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let start = xml.find(&open)?;
    let after_name = &xml[start + open.len()..];
    let first = after_name.as_bytes().first().copied()?;
    if first != b'>' && !first.is_ascii_whitespace() {
        return None;
    }
    let gt = after_name.find('>')?;
    if gt > 0 && after_name.as_bytes()[gt - 1] == b'/' {
        return None;
    }
    let body = &after_name[gt + 1..];
    let end = body.find(&close)?;
    Some(body[..end].trim())
}

fn extract_xml_attr<'a>(xml: &'a str, attr: &str) -> Option<&'a str> {
    for quote in ['"', '\''] {
        let needle = format!("{attr}={quote}");
        if let Some(pos) = xml.find(&needle) {
            let val_start = pos + needle.len();
            let rest = &xml[val_start..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].trim());
            }
        }
    }
    None
}

fn extract_xmp_value<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    extract_xml_element(xml, tag).or_else(|| extract_xml_attr(xml, tag))
}

fn validate_xmp_envelope(xmp: &[u8]) -> std::result::Result<&str, &'static str> {
    if xmp.is_empty() {
        return Err("empty XMP metadata");
    }
    if xmp.len() > MAX_XMP_BYTES {
        return Err("XMP metadata exceeds 1 MiB limit");
    }
    let text = std::str::from_utf8(xmp).map_err(|_| "XMP metadata is not valid UTF-8")?;
    if text
        .chars()
        .any(|c| (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err("XMP metadata contains disallowed control characters");
    }
    if text.contains("<!DOCTYPE") || text.contains("<!ENTITY") {
        return Err("XMP metadata must not contain DTD or entity declarations");
    }
    let trimmed = text.trim_start_matches('\u{FEFF}').trim();
    let Some(after_open) = trimmed.strip_prefix("<?xpacket ") else {
        return Err("XMP metadata must begin with an xpacket processing instruction");
    };
    let Some(pi_end) = after_open.find("?>") else {
        return Err("unterminated opening xpacket processing instruction");
    };
    let header_pi = &after_open[..pi_end];
    if !header_pi.contains("begin=") || !header_pi.contains("W5M0MpCehiHzreSzNTczkc9d") {
        return Err("xpacket header missing required begin or id attribute");
    }
    if header_pi.contains("bytes=") || header_pi.contains("encoding=") {
        return Err("xpacket header must not include bytes or encoding attributes");
    }
    let Some(close_pos) = trimmed.rfind("<?xpacket ") else {
        return Err("XMP metadata missing closing xpacket processing instruction");
    };
    if close_pos == 0 {
        return Err("XMP metadata missing closing xpacket processing instruction");
    }
    let trailer_pi = &trimmed[close_pos..];
    if trailer_pi != "<?xpacket end=\"w\"?>"
        && trailer_pi != "<?xpacket end=\"r\"?>"
        && trailer_pi != "<?xpacket end='w'?>"
        && trailer_pi != "<?xpacket end='r'?>"
    {
        return Err("invalid closing xpacket processing instruction");
    }
    let body = &trimmed[..close_pos];
    if !body.contains("<x:xmpmeta")
        || !body.contains("</x:xmpmeta>")
        || !body.contains("<rdf:RDF")
        || !body.contains("</rdf:RDF>")
        || !body.contains("<rdf:Description")
    {
        return Err("XMP metadata missing x:xmpmeta, rdf:RDF or rdf:Description");
    }
    Ok(text)
}

fn validate_xmp(profile: PdfAProfile, xmp: &[u8]) -> std::result::Result<&str, &'static str> {
    let text = validate_xmp_envelope(xmp)?;
    if !text.contains("http://www.aiim.org/pdfa/ns/id/") {
        return Err("XMP metadata missing PDF/A identification namespace");
    }
    if extract_xmp_value(text, "pdfaid:part") != Some(profile.part()) {
        return Err(match profile {
            PdfAProfile::PdfA1b => "XMP metadata pdfaid:part must equal 1",
            PdfAProfile::PdfA2b => "XMP metadata pdfaid:part must equal 2",
            PdfAProfile::PdfA3b => "XMP metadata pdfaid:part must equal 3",
        });
    }
    if extract_xmp_value(text, "pdfaid:conformance") != Some("B") {
        return Err("XMP metadata pdfaid:conformance must equal B");
    }
    Ok(text)
}

fn prepare_xmp(profile: PdfAProfile, xmp: &[u8]) -> Result<Vec<u8>> {
    let pdfa_block = match profile {
        PdfAProfile::PdfA1b => {
            "  <rdf:Description rdf:about=\"\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"><pdfaid:part>1</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance></rdf:Description>\n"
        }
        PdfAProfile::PdfA2b => {
            "  <rdf:Description rdf:about=\"\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"><pdfaid:part>2</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance></rdf:Description>\n"
        }
        PdfAProfile::PdfA3b => {
            "  <rdf:Description rdf:about=\"\" xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\"><pdfaid:part>3</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance></rdf:Description>\n"
        }
    };
    let text = validate_xmp_envelope(xmp).map_err(|msg| Error::Invalid(msg.into()))?;
    let has_ns = text.contains("http://www.aiim.org/pdfa/ns/id/");
    let part = extract_xmp_value(text, "pdfaid:part");
    let conformance = extract_xmp_value(text, "pdfaid:conformance");

    if has_ns || part.is_some() || conformance.is_some() {
        validate_xmp(profile, xmp).map_err(|msg| Error::Invalid(msg.into()))?;
        return Ok(xmp.to_vec());
    }

    let Some(rdf_end) = text.rfind("</rdf:RDF>") else {
        return Err(Error::Invalid("XMP metadata missing </rdf:RDF>".into()));
    };
    let mut out = String::with_capacity(text.len() + pdfa_block.len());
    out.push_str(&text[..rdf_end]);
    out.push_str(pdfa_block);
    out.push_str(&text[rdf_end..]);
    let bytes = out.into_bytes();
    validate_xmp(profile, &bytes).map_err(|msg| Error::Invalid(msg.into()))?;
    Ok(bytes)
}

enum ParsedFont {
    Sfnt(Box<Font<'static>>),
    Cff(Box<CffProgram>),
}

#[derive(Clone, Copy)]
enum BaseEncoding {
    WinAnsi,
    MacRoman,
}

enum FontKind {
    Type0Cid2 {
        program: ParsedFont,
    },
    Type0Cid0 {
        program: ParsedFont,
    },
    SimpleTrueType {
        program: ParsedFont,
        encoding: SimpleEncoding,
    },
}

struct ValidatedFont {
    kind: FontKind,
    checked_glyphs: HashSet<u16>,
    failed_glyphs: HashMap<u16, &'static str>,
}

#[derive(Debug)]
enum GlyphCheckError {
    Invalid(&'static str),
    Limit(&'static str),
}

enum SimpleEncoding {
    WinAnsi,
    MacRoman,
    Custom {
        base: BaseEncoding,
        diffs: BTreeMap<u8, String>,
    },
}

impl ValidatedFont {
    fn new(kind: FontKind) -> Self {
        Self {
            kind,
            checked_glyphs: HashSet::new(),
            failed_glyphs: HashMap::new(),
        }
    }

    fn check_text_bytes(
        &mut self,
        bytes: &[u8],
        remaining_glyphs: &mut u32,
    ) -> std::result::Result<(), GlyphCheckError> {
        struct NullSink;
        impl OutlineSink for NullSink {
            fn move_to(&mut self, _x: f32, _y: f32) {}
            fn line_to(&mut self, _x: f32, _y: f32) {}
            fn quad_to(&mut self, _cx: f32, _cy: f32, _x: f32, _y: f32) {}
            fn curve_to(&mut self, _cx1: f32, _cy1: f32, _cx2: f32, _cy2: f32, _x: f32, _y: f32) {}
            fn close(&mut self) {}
        }
        let mut sink = NullSink;
        match &self.kind {
            FontKind::Type0Cid2 { program } => {
                if !bytes.len().is_multiple_of(2) {
                    return Err(GlyphCheckError::Invalid(
                        "odd byte count in Identity-H text string",
                    ));
                }
                let ParsedFont::Sfnt(font) = program else {
                    return Err(GlyphCheckError::Invalid(
                        "CIDFontType2 missing TrueType program",
                    ));
                };
                for pair in bytes.as_chunks::<2>().0 {
                    *remaining_glyphs = remaining_glyphs
                        .checked_sub(1)
                        .ok_or(GlyphCheckError::Limit("preflight glyph checks"))?;
                    let gid = u16::from_be_bytes(*pair);
                    if gid == 0 {
                        return Err(GlyphCheckError::Invalid(
                            "reference to .notdef glyph (GID 0) is forbidden in PDF/A-2b",
                        ));
                    }
                    if gid >= font.num_glyphs() {
                        return Err(GlyphCheckError::Invalid(
                            "glyph ID out of range in embedded TrueType font",
                        ));
                    }
                    if self.checked_glyphs.contains(&gid) {
                        continue;
                    }
                    if let Some(&reason) = self.failed_glyphs.get(&gid) {
                        return Err(GlyphCheckError::Invalid(reason));
                    }
                    if font.outline(GlyphId(gid), &mut sink).is_err() {
                        let reason = "embedded TrueType glyph outline failed";
                        self.failed_glyphs.insert(gid, reason);
                        return Err(GlyphCheckError::Invalid(reason));
                    }
                    self.checked_glyphs.insert(gid);
                }
            }
            FontKind::Type0Cid0 { program } => {
                if !bytes.len().is_multiple_of(2) {
                    return Err(GlyphCheckError::Invalid(
                        "odd byte count in Identity-H text string",
                    ));
                }
                let ParsedFont::Cff(cff) = program else {
                    return Err(GlyphCheckError::Invalid("CIDFontType0 missing CFF program"));
                };
                for pair in bytes.as_chunks::<2>().0 {
                    *remaining_glyphs = remaining_glyphs
                        .checked_sub(1)
                        .ok_or(GlyphCheckError::Limit("preflight glyph checks"))?;
                    let cid = u16::from_be_bytes(*pair);
                    if self.checked_glyphs.contains(&cid) {
                        continue;
                    }
                    if let Some(&reason) = self.failed_glyphs.get(&cid) {
                        return Err(GlyphCheckError::Invalid(reason));
                    }
                    let Ok(gid) = cff.glyph(Some(cid), None) else {
                        let reason = "missing CID glyph in embedded CFF font";
                        self.failed_glyphs.insert(cid, reason);
                        return Err(GlyphCheckError::Invalid(reason));
                    };
                    if gid.0 == 0 {
                        let reason = "reference to .notdef glyph (GID 0) is forbidden in PDF/A-2b";
                        self.failed_glyphs.insert(cid, reason);
                        return Err(GlyphCheckError::Invalid(reason));
                    }
                    if cff.outline(gid, &mut sink).is_err() {
                        let reason = "embedded CFF glyph outline failed";
                        self.failed_glyphs.insert(cid, reason);
                        return Err(GlyphCheckError::Invalid(reason));
                    }
                    self.checked_glyphs.insert(cid);
                }
            }
            FontKind::SimpleTrueType { program, encoding } => {
                let ParsedFont::Sfnt(font) = program else {
                    return Err(GlyphCheckError::Invalid(
                        "TrueType font missing sfnt program",
                    ));
                };
                for &code in bytes {
                    *remaining_glyphs = remaining_glyphs
                        .checked_sub(1)
                        .ok_or(GlyphCheckError::Limit("preflight glyph checks"))?;
                    let ch = match encoding {
                        SimpleEncoding::WinAnsi => winansi_char(code),
                        SimpleEncoding::MacRoman => macroman_char(code),
                        SimpleEncoding::Custom { base, diffs } => {
                            if let Some(name) = diffs.get(&code) {
                                glyph_name_to_char(name)
                            } else {
                                match base {
                                    BaseEncoding::WinAnsi => winansi_char(code),
                                    BaseEncoding::MacRoman => macroman_char(code),
                                }
                            }
                        }
                    };
                    let gid =
                        ch.and_then(|c| font.glyph_for_char(c))
                            .ok_or(GlyphCheckError::Invalid(
                                "missing glyph mapping in embedded TrueType font",
                            ))?;
                    if gid.0 == 0 {
                        return Err(GlyphCheckError::Invalid(
                            "reference to .notdef glyph (GID 0) is forbidden in PDF/A-2b",
                        ));
                    }
                    if self.checked_glyphs.contains(&gid.0) {
                        continue;
                    }
                    if let Some(&reason) = self.failed_glyphs.get(&gid.0) {
                        return Err(GlyphCheckError::Invalid(reason));
                    }
                    if font.outline(gid, &mut sink).is_err() {
                        let reason = "embedded TrueType glyph outline failed";
                        self.failed_glyphs.insert(gid.0, reason);
                        return Err(GlyphCheckError::Invalid(reason));
                    }
                    self.checked_glyphs.insert(gid.0);
                }
            }
        }
        Ok(())
    }
}

fn winansi_char(code: u8) -> Option<char> {
    match code {
        0x20..=0x7E | 0xA0..=0xFF => Some(char::from(code)),
        0x80 => Some('\u{20AC}'),
        0x82 => Some('\u{201A}'),
        0x83 => Some('\u{0192}'),
        0x84 => Some('\u{201E}'),
        0x85 => Some('\u{2026}'),
        0x86 => Some('\u{2020}'),
        0x87 => Some('\u{2021}'),
        0x88 => Some('\u{02C6}'),
        0x89 => Some('\u{2030}'),
        0x8A => Some('\u{0160}'),
        0x8B => Some('\u{2039}'),
        0x8C => Some('\u{0152}'),
        0x8E => Some('\u{017D}'),
        0x91 => Some('\u{2018}'),
        0x92 => Some('\u{2019}'),
        0x93 => Some('\u{201C}'),
        0x94 => Some('\u{201D}'),
        0x95 => Some('\u{2022}'),
        0x96 => Some('\u{2013}'),
        0x97 => Some('\u{2014}'),
        0x98 => Some('\u{02DC}'),
        0x99 => Some('\u{2122}'),
        0x9A => Some('\u{0161}'),
        0x9B => Some('\u{203A}'),
        0x9C => Some('\u{0153}'),
        0x9E => Some('\u{017E}'),
        0x9F => Some('\u{0178}'),
        _ => None,
    }
}

fn macroman_char(code: u8) -> Option<char> {
    // ISO 32000-1 Table D.2 (MacRomanEncoding): 0x20..=0x7E plus defined
    // high bytes (0x0000 marks codes outside ISO 32000 MacRomanEncoding).
    const HIGH: [u16; 128] = [
        0x00C4, 0x00C5, 0x00C7, 0x00C9, 0x00D1, 0x00D6, 0x00DC, 0x00E1, 0x00E0, 0x00E2, 0x00E4,
        0x00E3, 0x00E5, 0x00E7, 0x00E9, 0x00E8, 0x00EA, 0x00EB, 0x00ED, 0x00EC, 0x00EE, 0x00EF,
        0x00F1, 0x00F3, 0x00F2, 0x00F4, 0x00F6, 0x00F5, 0x00FA, 0x00F9, 0x00FB, 0x00FC, 0x2020,
        0x00B0, 0x00A2, 0x00A3, 0x00A7, 0x2022, 0x00B6, 0x00DF, 0x00AE, 0x00A9, 0x2122, 0x00B4,
        0x00A8, 0x0000, 0x00C6, 0x00D8, 0x0000, 0x00B1, 0x0000, 0x0000, 0x00A5, 0x00B5, 0x0000,
        0x0000, 0x0000, 0x0000, 0x0000, 0x00AA, 0x00BA, 0x0000, 0x00E6, 0x00F8, 0x00BF, 0x00A1,
        0x00AC, 0x0000, 0x0192, 0x0000, 0x0000, 0x00AB, 0x00BB, 0x2026, 0x0020, 0x00C0, 0x00C3,
        0x00D5, 0x0152, 0x0153, 0x2013, 0x2014, 0x201C, 0x201D, 0x2018, 0x2019, 0x00F7, 0x0000,
        0x00FF, 0x0178, 0x2044, 0x00A4, 0x2039, 0x203A, 0xFB01, 0xFB02, 0x2021, 0x00B7, 0x201A,
        0x201E, 0x2030, 0x00C2, 0x00CA, 0x00C1, 0x00CB, 0x00C8, 0x00CD, 0x00CE, 0x00CF, 0x00CC,
        0x00D3, 0x00D4, 0x0000, 0x00D2, 0x00DA, 0x00DB, 0x00D9, 0x0131, 0x02C6, 0x02DC, 0x00AF,
        0x02D8, 0x02D9, 0x02DA, 0x00B8, 0x02DD, 0x02DB, 0x02C7,
    ];
    match code {
        0x20..=0x7E => Some(char::from(code)),
        0x80..=0xFF => {
            let u = HIGH[usize::from(code - 0x80)];
            (u != 0).then(|| char::from_u32(u32::from(u))).flatten()
        }
        _ => None,
    }
}

fn glyph_name_to_char(name: &str) -> Option<char> {
    if name.len() == 1 {
        return name.chars().next();
    }
    match name {
        "space" => Some(' '),
        "period" => Some('.'),
        "comma" => Some(','),
        "hyphen" => Some('-'),
        "zero" => Some('0'),
        "one" => Some('1'),
        "two" => Some('2'),
        "three" => Some('3'),
        "four" => Some('4'),
        "five" => Some('5'),
        "six" => Some('6'),
        "seven" => Some('7'),
        "eight" => Some('8'),
        "nine" => Some('9'),
        _ => None,
    }
}

struct Inspector<'a> {
    pdf: &'a Document<'a>,
    profile: PdfAProfile,
    mode: InspectMode,
    findings: &'a mut Vec<PdfAFinding>,
    accounted: BTreeSet<ObjectId>,
    visited_fonts: BTreeSet<ObjectId>,
    visited_images: BTreeSet<ObjectId>,
    visited_extgstates: BTreeSet<ObjectId>,
    visited_iccs: BTreeSet<ObjectId>,
    validated_fonts: BTreeMap<ObjectId, ValidatedFont>,
    validated_forms: BTreeSet<ObjectId>,
    validated_images: BTreeSet<ObjectId>,
    validated_extgstates: BTreeSet<ObjectId>,
    validated_iccs: BTreeSet<ObjectId>,
    /// Decoded length of each checked stream, or `None` when decoding failed.
    decoded_streams: BTreeMap<ObjectId, Option<usize>>,
    /// Embedded font programs that failed to decode.
    failed_font_programs: BTreeSet<ObjectId>,
    font_bytes_left: usize,
    decode_bytes_left: usize,
    reported_xref_or_objstm: bool,
}

fn inspect_document(
    raw: &[u8],
    pdf: &Document<'_>,
    profile: PdfAProfile,
    mode: InspectMode,
    findings: &mut Vec<PdfAFinding>,
) -> Result<()> {
    let mut inspector = Inspector {
        pdf,
        profile,
        mode,
        findings,
        accounted: BTreeSet::new(),
        visited_fonts: BTreeSet::new(),
        visited_images: BTreeSet::new(),
        visited_extgstates: BTreeSet::new(),
        visited_iccs: BTreeSet::new(),
        validated_fonts: BTreeMap::new(),
        validated_forms: BTreeSet::new(),
        validated_images: BTreeSet::new(),
        validated_extgstates: BTreeSet::new(),
        validated_iccs: BTreeSet::new(),
        decoded_streams: BTreeMap::new(),
        failed_font_programs: BTreeSet::new(),
        font_bytes_left: MAX_TOTAL_FONT_BYTES,
        decode_bytes_left: MAX_TOTAL_DECODE_BYTES,
        reported_xref_or_objstm: false,
    };

    if mode == InspectMode::Full {
        inspector.check_header(raw);
        if pdf.xref_recovery.is_some() {
            inspector.record(
                PdfARule::Header,
                None,
                "cross-reference table required recovery",
            );
        }
    }

    let xmp_text = inspector.check_trailer_and_catalog()?;
    if mode == InspectMode::Full {
        inspector.check_info_consistency(xmp_text.as_deref());
    }
    inspector.check_pages_and_resources()?;
    inspector.check_all_reachable_objects()?;
    inspector.check_content_streams()?;
    Ok(())
}

impl Inspector<'_> {
    fn record(&mut self, rule: PdfARule, object: Option<ObjectId>, detail: impl Into<String>) {
        push_finding(self.findings, rule, object, detail);
    }

    fn debit_decode(&mut self, len: usize) -> Result<()> {
        self.decode_bytes_left = self
            .decode_bytes_left
            .checked_sub(len)
            .ok_or(Error::Limit("preflight decode budget"))?;
        Ok(())
    }

    fn debit_font(&mut self, len: usize) -> Result<()> {
        self.font_bytes_left = self
            .font_bytes_left
            .checked_sub(len)
            .ok_or(Error::Limit("preflight font budget"))?;
        Ok(())
    }

    /// Checks `value`, following one reference, with `valid`; a valid
    /// indirect value is accounted.
    fn check_value(&mut self, value: &Object<'_>, valid: impl FnOnce(&Object<'_>) -> bool) -> bool {
        let ok = valid(self.pdf.dereference(value));
        if ok && let Object::Reference(id) = value {
            self.accounted.insert(*id);
        }
        ok
    }

    /// Records a finding unless the stream's `/Length` (and `/Length1` when
    /// `length1`) is a non-negative integer.
    fn check_stream_lengths(&mut self, id: ObjectId, stream: &Stream<'_>, length1: bool) {
        for key in [b"Length".as_slice(), b"Length1"] {
            if key == b"Length1" && !length1 {
                continue;
            }
            if let Ok(v) = stream.dict.get(key)
                && !self.check_value(v, |o| is_int_in(o, 0..=i64::MAX))
            {
                self.record(
                    PdfARule::DisallowedConstruct,
                    Some(id),
                    format!(
                        "stream /{} must be a non-negative integer",
                        String::from_utf8_lossy(key)
                    ),
                );
            }
        }
    }

    fn record_invalid_value(
        &mut self,
        rule: PdfARule,
        owner: Option<ObjectId>,
        what: &str,
        key: &[u8],
    ) {
        self.record(
            rule,
            owner,
            format!("invalid {what} /{} value", String::from_utf8_lossy(key)),
        );
    }

    /// Decodes stream `id` at most once per inspection under `cap` bytes,
    /// charging the decode budget whether or not decoding succeeds, and
    /// records `failure` the first time it fails. Later calls replay the
    /// cached outcome.
    fn decode_once(
        &mut self,
        id: ObjectId,
        stream: &Stream<'_>,
        cap: usize,
        rule: PdfARule,
        failure: &'static str,
    ) -> Result<bool> {
        if let Some(&cached) = self.decoded_streams.get(&id) {
            return match cached {
                Some(len) if len > cap => Err(Error::Limit("decoded stream")),
                cached => Ok(cached.is_some()),
            };
        }
        let limit = cap.min(self.decode_bytes_left);
        let decoded = match doc::decode_strict(stream, limit) {
            Ok(bytes) => Some(bytes.len()),
            Err(Error::Limit(what)) => return Err(Error::Limit(what)),
            Err(_) => None,
        };
        self.decoded_streams.insert(id, decoded);
        self.debit_decode(decoded.unwrap_or_else(|| failed_flate_bytes(stream, limit)))?;
        if decoded.is_none() {
            self.record(rule, Some(id), failure);
        }
        Ok(decoded.is_some())
    }

    fn check_header(&mut self, raw: &[u8]) {
        let valid_version = match self.profile {
            PdfAProfile::PdfA1b => self.pdf.version == "1.4",
            PdfAProfile::PdfA2b | PdfAProfile::PdfA3b => {
                matches!(self.pdf.version.as_str(), "1.4" | "1.5" | "1.6" | "1.7")
            }
        };
        if !valid_version {
            self.record(
                PdfARule::Header,
                None,
                format!(
                    "unsupported PDF version {} for {}",
                    self.pdf.version,
                    self.profile.label()
                ),
            );
        }
        let header_ok = match self.profile {
            PdfAProfile::PdfA1b => raw.starts_with(b"%PDF-1.4"),
            PdfAProfile::PdfA2b | PdfAProfile::PdfA3b => {
                raw.starts_with(b"%PDF-1.4")
                    || raw.starts_with(b"%PDF-1.5")
                    || raw.starts_with(b"%PDF-1.6")
                    || raw.starts_with(b"%PDF-1.7")
            }
        };
        if !header_ok {
            let msg = match self.profile {
                PdfAProfile::PdfA1b => "file must begin with %PDF-1.4 at byte 0",
                PdfAProfile::PdfA2b | PdfAProfile::PdfA3b => {
                    "file must begin with %PDF-1.4 through %PDF-1.7 at byte 0"
                }
            };
            self.record(PdfARule::Header, None, msg);
            return;
        }
        if self.profile == PdfAProfile::PdfA1b {
            let has_modern_xref = self.pdf.trailer.has_type(b"XRef")
                || self.pdf.trailer.has(b"XRefStm")
                || self.pdf.objects.values().any(|o| {
                    o.as_stream()
                        .is_ok_and(|s| s.dict.has_type(b"XRef") || s.dict.has_type(b"ObjStm"))
                });
            if has_modern_xref {
                self.reported_xref_or_objstm = true;
                self.record(
                    PdfARule::Header,
                    None,
                    "object and cross-reference streams are forbidden in PDF/A-1",
                );
            }
        }
        let after_first = raw
            .iter()
            .position(|&b| b == b'\n' || b == b'\r')
            .map(|pos| {
                let mut next = pos + 1;
                if raw.get(pos) == Some(&b'\r') && raw.get(next) == Some(&b'\n') {
                    next += 1;
                }
                &raw[next..]
            });
        let binary_ok = after_first.is_some_and(|rest| {
            let Some(comment) = rest.strip_prefix(b"%") else {
                return false;
            };
            let line_end = comment
                .iter()
                .position(|&b| b == b'\n' || b == b'\r')
                .unwrap_or(comment.len());
            comment[..line_end].iter().filter(|&&b| b >= 0x80).count() >= 4
        });
        if !binary_ok {
            self.record(
                PdfARule::Header,
                None,
                "missing 4-byte binary marker comment after PDF header",
            );
        }
    }

    fn check_trailer_and_catalog(&mut self) -> Result<Option<String>> {
        for (key, value) in self.pdf.trailer.iter() {
            match key {
                b"Size" | b"Root" | b"ID" | b"Info" | b"Prev" | b"Type" | b"W" | b"Index"
                | b"Filter" | b"DecodeParms" | b"Length" => {}
                b"Encrypt" => {
                    self.record(PdfARule::Encryption, None, "trailer contains /Encrypt");
                }
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        None,
                        format!("disallowed trailer key /{}", String::from_utf8_lossy(key)),
                    );
                }
            }
            if key == b"Info" {
                if let Object::Reference(info_id) = value {
                    if self.mode == InspectMode::ConvertInput {
                        self.accounted.insert(*info_id);
                        if let Some(info) =
                            self.pdf.get_object(*info_id).ok().and_then(as_plain_dict)
                        {
                            for (_, info_val) in info.iter() {
                                self.account_subtree(info_val);
                            }
                        }
                    }
                } else if self.mode == InspectMode::Full {
                    self.record(
                        PdfARule::Metadata,
                        None,
                        "trailer /Info must be an indirect reference",
                    );
                }
            }
        }

        if self.mode == InspectMode::Full {
            match self.pdf.trailer.get(b"ID") {
                Ok(Object::Array(items))
                    if items.len() == 2
                        && items.iter().all(
                            |item| matches!(item, Object::String(bytes, _) if !bytes.is_empty()),
                        ) => {}
                _ => {
                    self.record(
                        PdfARule::FileId,
                        None,
                        "trailer must contain a two-element /ID array of non-empty strings",
                    );
                }
            }
        }

        let Ok(catalog_id) = self.pdf.trailer.get(b"Root").and_then(Object::as_reference) else {
            self.record(PdfARule::Header, None, "trailer missing /Root reference");
            return Ok(None);
        };
        self.accounted.insert(catalog_id);
        let Some(catalog) = self.pdf.get_object(catalog_id).ok().and_then(as_plain_dict) else {
            self.record(
                PdfARule::Header,
                Some(catalog_id),
                "catalog is not a dictionary",
            );
            return Ok(None);
        };
        if !catalog.has_type(b"Catalog") {
            self.record(
                PdfARule::DisallowedConstruct,
                Some(catalog_id),
                "root dictionary missing /Type /Catalog",
            );
        }

        for (key, value) in catalog.iter() {
            match key {
                b"Type" | b"Pages" | b"Metadata" | b"OutputIntents" | b"Version"
                | b"ViewerPreferences" | b"MarkInfo" => {}
                b"Lang" | b"PageLayout" | b"PageMode" => {
                    let ok = match key {
                        b"Lang" => self.check_value(value, |o| matches!(o, Object::String(..))),
                        b"PageLayout" => self.check_value(value, |o| {
                            is_name_in(
                                o,
                                &[
                                    b"SinglePage",
                                    b"OneColumn",
                                    b"TwoColumnLeft",
                                    b"TwoColumnRight",
                                    b"TwoPageLeft",
                                    b"TwoPageRight",
                                ],
                            )
                        }),
                        _ => self.check_value(value, |o| {
                            is_name_in(
                                o,
                                &[
                                    b"UseNone",
                                    b"UseOutlines",
                                    b"UseThumbs",
                                    b"FullScreen",
                                    b"UseOC",
                                    b"UseAttachments",
                                ],
                            )
                        }),
                    };
                    if !ok {
                        self.record_invalid_value(
                            PdfARule::DisallowedConstruct,
                            Some(catalog_id),
                            "catalog",
                            key,
                        );
                    }
                }
                b"OpenAction" | b"AA" | b"JavaScript" | b"URI" => {
                    self.record(
                        PdfARule::Action,
                        Some(catalog_id),
                        format!(
                            "disallowed action entry /{} in catalog",
                            String::from_utf8_lossy(key)
                        ),
                    );
                }
                b"AcroForm" => {
                    self.record(
                        PdfARule::Annotation,
                        Some(catalog_id),
                        format!(
                            "/AcroForm is outside the closed {} subset",
                            self.profile.label()
                        ),
                    );
                }
                b"Names" | b"AF" if self.profile == PdfAProfile::PdfA3b => {}
                b"Names" | b"Collection" => {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(catalog_id),
                        format!(
                            "catalog /{} is outside the closed {} subset",
                            String::from_utf8_lossy(key),
                            self.profile.label()
                        ),
                    );
                }
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(catalog_id),
                        format!("disallowed catalog key /{}", String::from_utf8_lossy(key)),
                    );
                }
            }
        }

        if self.profile == PdfAProfile::PdfA3b {
            self.check_pdfa3_embedded_files(catalog_id, catalog)?;
        }

        if let Ok(version) = catalog.get(b"Version") {
            let valid = version.as_name().is_ok_and(|v| match self.profile {
                PdfAProfile::PdfA1b => v == b"1.4",
                PdfAProfile::PdfA2b | PdfAProfile::PdfA3b => {
                    matches!(v, b"1.4" | b"1.5" | b"1.6" | b"1.7")
                }
            });
            if self.mode == InspectMode::Full && !valid {
                self.record(
                    PdfARule::Header,
                    Some(catalog_id),
                    format!("invalid catalog /Version for {}", self.profile.label()),
                );
            }
        }

        if let Ok(viewer_prefs) = catalog.get(b"ViewerPreferences") {
            if let Some(dict) = as_plain_dict(self.pdf.dereference(viewer_prefs)) {
                let mut ok = true;
                for (k, v) in dict.iter() {
                    let entry_ok = match k {
                        b"HideToolbar" | b"HideMenubar" | b"HideWindowUI" | b"FitWindow"
                        | b"CenterWindow" | b"DisplayDocTitle" => v.as_bool().is_ok(),
                        b"NonFullScreenPageMode" => v.as_name().is_ok_and(|n| {
                            matches!(n, b"UseNone" | b"UseOutlines" | b"UseThumbs" | b"UseOC")
                        }),
                        b"Direction" => v.as_name().is_ok_and(|n| matches!(n, b"L2R" | b"R2L")),
                        _ => false,
                    };
                    if !entry_ok {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            Some(catalog_id),
                            format!(
                                "disallowed or invalid ViewerPreferences entry /{}",
                                String::from_utf8_lossy(k)
                            ),
                        );
                        ok = false;
                    }
                }
                if ok && let Object::Reference(id) = viewer_prefs {
                    self.accounted.insert(*id);
                }
            } else {
                self.record(
                    PdfARule::DisallowedConstruct,
                    Some(catalog_id),
                    "catalog /ViewerPreferences must be a dictionary",
                );
            }
        }

        if let Ok(mark_info) = catalog.get(b"MarkInfo") {
            if let Some(dict) = as_plain_dict(self.pdf.dereference(mark_info)) {
                let mut ok = true;
                for (k, v) in dict.iter() {
                    let entry_ok = matches!(k, b"Marked" | b"UserProperties" | b"Suspects")
                        && v.as_bool().is_ok();
                    if !entry_ok {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            Some(catalog_id),
                            format!(
                                "disallowed or invalid MarkInfo entry /{}",
                                String::from_utf8_lossy(k)
                            ),
                        );
                        ok = false;
                    }
                }
                if ok && let Object::Reference(id) = mark_info {
                    self.accounted.insert(*id);
                }
            } else {
                self.record(
                    PdfARule::DisallowedConstruct,
                    Some(catalog_id),
                    "catalog /MarkInfo must be a dictionary",
                );
            }
        }

        let xmp = if self.mode == InspectMode::Full {
            self.check_catalog_metadata(catalog_id, catalog)?
        } else {
            if let Ok(Object::Reference(id)) = catalog.get(b"Metadata") {
                self.accounted.insert(*id);
            }
            None
        };

        if self.mode == InspectMode::Full {
            self.check_output_intents(catalog_id, catalog)?;
        } else if let Ok(intents) = catalog.get(b"OutputIntents") {
            self.account_subtree(intents);
        }

        Ok(xmp)
    }

    fn account_subtree(&mut self, root: &Object<'_>) {
        let mut stack = vec![root];
        let mut steps = 0usize;
        while let Some(node) = stack.pop() {
            steps += 1;
            if steps > 4096 {
                break;
            }
            match node {
                Object::Reference(id) => {
                    if self.accounted.insert(*id)
                        && let Ok(obj) = self.pdf.get_object(*id)
                    {
                        stack.push(obj);
                    }
                }
                Object::Array(items) => stack.extend(items.iter()),
                Object::Dictionary(dict) => stack.extend(dict.iter().map(|(_, v)| v)),
                Object::Stream(stream) => stack.extend(stream.dict.iter().map(|(_, v)| v)),
                _ => {}
            }
        }
    }

    fn check_catalog_metadata(
        &mut self,
        catalog_id: ObjectId,
        catalog: &Dictionary<'_>,
    ) -> Result<Option<String>> {
        let Ok(meta_id) = catalog.get(b"Metadata").and_then(Object::as_reference) else {
            self.record(
                PdfARule::Metadata,
                Some(catalog_id),
                "catalog missing indirect /Metadata stream",
            );
            return Ok(None);
        };
        self.accounted.insert(meta_id);
        let Ok(stream) = self.pdf.get_object(meta_id).and_then(Object::as_stream) else {
            self.record(
                PdfARule::Metadata,
                Some(meta_id),
                "catalog /Metadata must be a stream",
            );
            return Ok(None);
        };
        if !stream.dict.has_type(b"Metadata")
            || stream.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"XML")
        {
            self.record(
                PdfARule::Metadata,
                Some(meta_id),
                "/Metadata stream must have /Type /Metadata and /Subtype /XML",
            );
        }
        if stream.dict.has(b"Filter") || stream.dict.has(b"DecodeParms") {
            self.record(
                PdfARule::Metadata,
                Some(meta_id),
                "/Metadata stream must be uncompressed with no /Filter",
            );
            return Ok(None);
        }
        if stream.dict.has(b"F") || stream.dict.has(b"FFilter") || stream.dict.has(b"FDecodeParms")
        {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(meta_id),
                "/Metadata stream must not reference external files",
            );
            return Ok(None);
        }
        for (key, _) in stream.dict.iter() {
            if !matches!(key, b"Type" | b"Subtype" | b"Length") {
                self.record(
                    PdfARule::DisallowedConstruct,
                    Some(meta_id),
                    format!(
                        "disallowed /Metadata stream key /{}",
                        String::from_utf8_lossy(key)
                    ),
                );
            }
        }
        self.check_stream_lengths(meta_id, stream, false);
        self.debit_decode(stream.content.len())?;
        match validate_xmp(self.profile, &stream.content) {
            Ok(text) => Ok(Some(text.to_owned())),
            Err(reason) => {
                self.record(PdfARule::Metadata, Some(meta_id), reason);
                Ok(None)
            }
        }
    }

    fn check_pdfa3_embedded_files(
        &mut self,
        catalog_id: ObjectId,
        catalog: &Dictionary<'_>,
    ) -> Result<()> {
        let mut af_ids: BTreeSet<ObjectId> = BTreeSet::new();
        if let Ok(af_obj) = catalog.get(b"AF") {
            if let Object::Reference(id) = af_obj {
                self.accounted.insert(*id);
            }
            if let Ok(items) = self.pdf.dereference(af_obj).as_array() {
                for item in items {
                    if let Ok(spec_id) = item.as_reference() {
                        af_ids.insert(spec_id);
                    } else {
                        self.record(
                            PdfARule::ExternalOrEmbeddedFile,
                            Some(catalog_id),
                            "catalog /AF entries must be indirect Filespec references",
                        );
                    }
                }
            } else {
                self.record(
                    PdfARule::ExternalOrEmbeddedFile,
                    Some(catalog_id),
                    "catalog /AF must be an array",
                );
            }
        }

        let mut tree_specs: BTreeSet<ObjectId> = BTreeSet::new();
        if let Ok(names_obj) = catalog.get(b"Names") {
            if let Object::Reference(id) = names_obj {
                self.accounted.insert(*id);
            }
            let Some(names_dict) = as_plain_dict(self.pdf.dereference(names_obj)) else {
                self.record(
                    PdfARule::ExternalOrEmbeddedFile,
                    Some(catalog_id),
                    "catalog /Names must be a dictionary",
                );
                return Ok(());
            };
            for (k, _) in names_dict.iter() {
                if k != b"EmbeddedFiles" {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(catalog_id),
                        format!(
                            "catalog /Names /{} is outside the closed PDF/A-3b subset",
                            String::from_utf8_lossy(k)
                        ),
                    );
                }
            }
            if let Ok(ef_obj) = names_dict.get(b"EmbeddedFiles") {
                let mut leaf_count = 0usize;
                let mut total_bytes = 0usize;
                let mut stack = vec![(ef_obj, 0u8)];
                while let Some((node_obj, depth)) = stack.pop() {
                    if depth > 8 {
                        return Err(Error::Limit("embedded files name tree depth"));
                    }
                    if let Object::Reference(id) = node_obj {
                        self.accounted.insert(*id);
                    }
                    let Some(node) = as_plain_dict(self.pdf.dereference(node_obj)) else {
                        self.record(
                            PdfARule::ExternalOrEmbeddedFile,
                            Some(catalog_id),
                            "EmbeddedFiles name tree node must be a dictionary",
                        );
                        continue;
                    };
                    if let Ok(kids_obj) = node.get(b"Kids") {
                        if let Object::Reference(id) = kids_obj {
                            self.accounted.insert(*id);
                        }
                        if let Ok(kids) = self.pdf.dereference(kids_obj).as_array() {
                            for kid in kids.iter().rev() {
                                stack.push((kid, depth + 1));
                            }
                        } else {
                            self.record(
                                PdfARule::ExternalOrEmbeddedFile,
                                Some(catalog_id),
                                "EmbeddedFiles /Kids must be an array",
                            );
                        }
                    }
                    if let Ok(names_arr_obj) = node.get(b"Names") {
                        if let Object::Reference(id) = names_arr_obj {
                            self.accounted.insert(*id);
                        }
                        let Ok(items) = self.pdf.dereference(names_arr_obj).as_array() else {
                            self.record(
                                PdfARule::ExternalOrEmbeddedFile,
                                Some(catalog_id),
                                "EmbeddedFiles /Names must be an array",
                            );
                            continue;
                        };
                        if !items.len().is_multiple_of(2) {
                            self.record(
                                PdfARule::ExternalOrEmbeddedFile,
                                Some(catalog_id),
                                "EmbeddedFiles /Names array must have an even number of entries",
                            );
                            continue;
                        }
                        for pair in items.as_chunks::<2>().0 {
                            leaf_count += 1;
                            if leaf_count > ATTACHMENTS_MAX {
                                return Err(Error::Limit("attachments"));
                            }
                            if !self.check_value(&pair[0], |o| matches!(o, Object::String(..))) {
                                self.record(
                                    PdfARule::ExternalOrEmbeddedFile,
                                    Some(catalog_id),
                                    "EmbeddedFiles key must be a string",
                                );
                            }
                            let Ok(spec_id) = pair[1].as_reference() else {
                                self.record(
                                    PdfARule::ExternalOrEmbeddedFile,
                                    Some(catalog_id),
                                    "EmbeddedFiles value must be an indirect Filespec reference",
                                );
                                continue;
                            };
                            tree_specs.insert(spec_id);
                            self.check_pdfa3_filespec(spec_id, &af_ids, &mut total_bytes)?;
                        }
                    }
                }
            }
        }

        for af_id in &af_ids {
            if !tree_specs.contains(af_id) {
                self.record(
                    PdfARule::ExternalOrEmbeddedFile,
                    Some(*af_id),
                    "catalog /AF entry is not listed in /Names /EmbeddedFiles",
                );
            }
        }
        Ok(())
    }

    fn check_pdfa3_filespec(
        &mut self,
        spec_id: ObjectId,
        af_ids: &BTreeSet<ObjectId>,
        total_bytes: &mut usize,
    ) -> Result<()> {
        self.accounted.insert(spec_id);
        let Some(spec) = self.pdf.get_object(spec_id).ok().and_then(as_plain_dict) else {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec must be a dictionary",
            );
            return Ok(());
        };
        if !spec.has_type(b"Filespec") {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec missing /Type /Filespec",
            );
        }
        if !spec
            .get(b"F")
            .is_ok_and(|v| self.check_value(v, |o| matches!(o, Object::String(..))))
        {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec missing /F string",
            );
        }
        if !spec
            .get(b"UF")
            .is_ok_and(|v| self.check_value(v, |o| matches!(o, Object::String(..))))
        {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec missing /UF string",
            );
        }
        let rel_ok = spec
            .get(b"AFRelationship")
            .ok()
            .and_then(|v| self.pdf.dereference(v).as_name().ok())
            .is_some_and(AfRelationship::is_valid_name);
        if !rel_ok {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec missing valid /AFRelationship",
            );
        }
        if let Ok(desc) = spec.get(b"Desc")
            && !self.check_value(desc, |o| matches!(o, Object::String(..)))
        {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec /Desc must be a string",
            );
        }
        if !af_ids.contains(&spec_id) {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec is not referenced in catalog /AF",
            );
        }

        let Ok(ef_obj) = spec.get(b"EF") else {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec missing /EF dictionary",
            );
            return Ok(());
        };
        if let Object::Reference(id) = ef_obj {
            self.accounted.insert(*id);
        }
        let Some(ef_dict) = as_plain_dict(self.pdf.dereference(ef_obj)) else {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec /EF must be a dictionary",
            );
            return Ok(());
        };
        let Ok(stream_id) = ef_dict.get(b"F").and_then(Object::as_reference) else {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec /EF missing indirect /F stream reference",
            );
            return Ok(());
        };
        if let Ok(uf_ref) = ef_dict.get(b"UF").and_then(Object::as_reference)
            && uf_ref != stream_id
        {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(spec_id),
                "Filespec /EF /UF must reference the same stream as /F",
            );
        }
        self.accounted.insert(stream_id);
        let Ok(stream) = self.pdf.get_object(stream_id).and_then(Object::as_stream) else {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(stream_id),
                "EmbeddedFile /EF /F must be a stream",
            );
            return Ok(());
        };
        *total_bytes = total_bytes
            .checked_add(stream.content.len())
            .filter(|&n| n <= ATTACHMENT_BYTES_MAX)
            .ok_or(Error::Limit("attachment bytes"))?;

        if !stream.dict.has_type(b"EmbeddedFile") {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(stream_id),
                "EmbeddedFile stream missing /Type /EmbeddedFile",
            );
        }
        let subtype_ok = stream
            .dict
            .get(b"Subtype")
            .and_then(Object::as_name)
            .is_ok_and(|n| !n.is_empty());
        if !subtype_ok {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(stream_id),
                "EmbeddedFile stream missing /Subtype MIME name",
            );
        }
        if stream.dict.has(b"F") || stream.dict.has(b"FFilter") || stream.dict.has(b"FDecodeParms")
        {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(stream_id),
                "EmbeddedFile stream must not reference external files",
            );
        }
        if stream.dict.has(b"DecodeParms") {
            self.record(
                PdfARule::StreamFilter,
                Some(stream_id),
                "EmbeddedFile /DecodeParms is outside closed subset",
            );
        }
        let filter_ok = match stream.dict.get(b"Filter") {
            Err(_) => true,
            Ok(Object::Name(n)) if n == b"FlateDecode" => true,
            _ => false,
        };
        if !filter_ok {
            self.record(
                PdfARule::StreamFilter,
                Some(stream_id),
                "EmbeddedFile stream must use FlateDecode or no filter",
            );
        }
        self.check_stream_lengths(stream_id, stream, false);

        if let Ok(params_obj) = stream.dict.get(b"Params") {
            if let Object::Reference(id) = params_obj {
                self.accounted.insert(*id);
            }
            if let Some(params) = as_plain_dict(self.pdf.dereference(params_obj)) {
                let mod_ok = params
                    .get(b"ModDate")
                    .ok()
                    .and_then(|v| {
                        if let Object::Reference(id) = v {
                            self.accounted.insert(*id);
                        }
                        self.pdf.dereference(v).as_str().ok()
                    })
                    .and_then(|s| std::str::from_utf8(s).ok())
                    .is_some_and(validate_mod_date);
                if !mod_ok {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(stream_id),
                        "EmbeddedFile /Params missing valid /ModDate",
                    );
                }
                if let Ok(sz) = params.get(b"Size")
                    && !self.check_value(sz, |o| is_int_in(o, 0..=i64::MAX))
                {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(stream_id),
                        "EmbeddedFile /Params /Size must be a non-negative integer",
                    );
                }
            } else {
                self.record(
                    PdfARule::ExternalOrEmbeddedFile,
                    Some(stream_id),
                    "EmbeddedFile /Params must be a dictionary",
                );
            }
        } else {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(stream_id),
                "EmbeddedFile stream missing /Params dictionary with /ModDate",
            );
        }
        Ok(())
    }

    fn check_info_consistency(&mut self, xmp: Option<&str>) {
        let Ok(info_obj) = self.pdf.trailer.get(b"Info") else {
            return;
        };
        let Ok(info_id) = info_obj.as_reference() else {
            return;
        };
        self.accounted.insert(info_id);
        let Some(info) = self.pdf.get_object(info_id).ok().and_then(as_plain_dict) else {
            self.record(
                PdfARule::Metadata,
                Some(info_id),
                "/Info object is not a dictionary",
            );
            return;
        };
        for (key, value) in info.iter() {
            if !matches!(
                key,
                b"Title"
                    | b"Author"
                    | b"Subject"
                    | b"Keywords"
                    | b"Creator"
                    | b"Producer"
                    | b"CreationDate"
                    | b"ModDate"
            ) {
                self.record(
                    PdfARule::Metadata,
                    Some(info_id),
                    format!(
                        "unsupported /Info key /{} without XMP extension schema",
                        String::from_utf8_lossy(key)
                    ),
                );
                continue;
            }
            if self.pdf.dereference(value).as_str().is_err() {
                self.record(
                    PdfARule::Metadata,
                    Some(info_id),
                    format!(
                        "/Info key /{} must be a string",
                        String::from_utf8_lossy(key)
                    ),
                );
            } else if let Object::Reference(val_id) = value {
                self.accounted.insert(*val_id);
            }
        }
        let Some(xmp_text) = xmp else {
            return;
        };
        let entries = metadata::read_info(self.pdf);
        let simple_pairs = [
            ("Keywords", "pdf:Keywords"),
            ("Producer", "pdf:Producer"),
            ("Creator", "xmp:CreatorTool"),
        ];
        for (info_key, xmp_tag) in simple_pairs {
            if let Some(info_val) = entries.get(info_key) {
                let xmp_val = extract_xmp_value(xmp_text, xmp_tag).map(xml_unescape);
                if xmp_val.as_deref() != Some(info_val.as_str()) {
                    self.record(
                        PdfARule::Metadata,
                        Some(info_id),
                        format!("/Info /{info_key} does not match XMP {xmp_tag}"),
                    );
                }
            }
        }
        for (info_key, xmp_tag) in [
            ("Title", "dc:title"),
            ("Author", "dc:creator"),
            ("Subject", "dc:description"),
        ] {
            if let Some(info_val) = entries.get(info_key) {
                let block = extract_xml_element(xmp_text, xmp_tag);
                let li = block
                    .and_then(|b| extract_xml_element(b, "rdf:li"))
                    .map(xml_unescape);
                if li.as_deref() != Some(info_val.as_str()) {
                    self.record(
                        PdfARule::Metadata,
                        Some(info_id),
                        format!("/Info /{info_key} does not match XMP {xmp_tag}"),
                    );
                }
            }
        }
        for (info_key, xmp_tag) in [
            ("CreationDate", "xmp:CreateDate"),
            ("ModDate", "xmp:ModifyDate"),
        ] {
            if let Some(info_val) = entries.get(info_key) {
                let Some(expected) = metadata::pdf_date_to_iso(info_val) else {
                    self.record(
                        PdfARule::Metadata,
                        Some(info_id),
                        format!("/Info /{info_key} is not a valid PDF date"),
                    );
                    continue;
                };
                let actual = extract_xmp_value(xmp_text, xmp_tag);
                if actual != Some(expected.as_str()) {
                    self.record(
                        PdfARule::Metadata,
                        Some(info_id),
                        format!("/Info /{info_key} does not match XMP {xmp_tag}"),
                    );
                }
            }
        }
    }

    fn check_output_intents(
        &mut self,
        catalog_id: ObjectId,
        catalog: &Dictionary<'_>,
    ) -> Result<()> {
        let Ok(intents_obj) = catalog.get(b"OutputIntents") else {
            self.record(
                PdfARule::OutputIntent,
                Some(catalog_id),
                "catalog missing /OutputIntents",
            );
            return Ok(());
        };
        if let Object::Reference(id) = intents_obj {
            self.accounted.insert(*id);
        }
        let Ok(intents) = self.pdf.dereference(intents_obj).as_array() else {
            self.record(
                PdfARule::OutputIntent,
                Some(catalog_id),
                "/OutputIntents must be an array",
            );
            return Ok(());
        };
        if intents.is_empty() || intents.len() > 16 {
            self.record(
                PdfARule::OutputIntent,
                Some(catalog_id),
                "/OutputIntents must contain between 1 and 16 entries",
            );
            return Ok(());
        }
        let mut pdfa_intent_count = 0u32;
        for entry in intents {
            let entry_id = entry.as_reference().ok();
            if let Some(id) = entry_id {
                self.accounted.insert(id);
            }
            let Some(dict) = as_plain_dict(self.pdf.dereference(entry)) else {
                self.record(
                    PdfARule::OutputIntent,
                    entry_id,
                    "OutputIntent entry must be a dictionary",
                );
                continue;
            };
            for (k, _) in dict.iter() {
                if !matches!(
                    k,
                    b"Type"
                        | b"S"
                        | b"OutputCondition"
                        | b"OutputConditionIdentifier"
                        | b"RegistryName"
                        | b"Info"
                        | b"DestOutputProfile"
                ) {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        entry_id,
                        format!(
                            "disallowed OutputIntent key /{}",
                            String::from_utf8_lossy(k)
                        ),
                    );
                }
            }
            if dict.has(b"Type") && !dict.has_type(b"OutputIntent") {
                self.record(
                    PdfARule::OutputIntent,
                    entry_id,
                    "OutputIntent /Type must be /OutputIntent",
                );
            }
            if dict.get(b"S").and_then(Object::as_name).ok() != Some(b"GTS_PDFA1") {
                self.record(
                    PdfARule::OutputIntent,
                    entry_id,
                    "OutputIntent /S must be /GTS_PDFA1",
                );
                continue;
            }
            pdfa_intent_count += 1;
            let has_condition_id = dict.get(b"OutputConditionIdentifier").is_ok_and(|o| {
                let valid = self
                    .pdf
                    .dereference(o)
                    .as_str()
                    .is_ok_and(|s| !s.is_empty());
                if valid && let Object::Reference(id) = o {
                    self.accounted.insert(*id);
                }
                valid
            });
            if !has_condition_id {
                self.record(
                    PdfARule::OutputIntent,
                    entry_id,
                    "OutputIntent missing non-empty /OutputConditionIdentifier",
                );
            }
            for str_key in [b"OutputCondition".as_slice(), b"RegistryName", b"Info"] {
                if let Ok(val) = dict.get(str_key) {
                    if self.pdf.dereference(val).as_str().is_ok() {
                        if let Object::Reference(id) = val {
                            self.accounted.insert(*id);
                        }
                    } else {
                        self.record(
                            PdfARule::OutputIntent,
                            entry_id,
                            format!(
                                "OutputIntent /{} must be a string",
                                String::from_utf8_lossy(str_key)
                            ),
                        );
                    }
                }
            }
            match dict
                .get(b"DestOutputProfile")
                .and_then(Object::as_reference)
            {
                Ok(profile_id) => {
                    self.check_icc_stream(profile_id, PdfARule::OutputIntent)?;
                }
                Err(_) => {
                    self.record(
                        PdfARule::OutputIntent,
                        entry_id,
                        "OutputIntent missing indirect /DestOutputProfile ICC stream",
                    );
                }
            }
        }
        if pdfa_intent_count != 1 {
            self.record(
                PdfARule::OutputIntent,
                Some(catalog_id),
                format!(
                    "{} requires exactly one /GTS_PDFA1 OutputIntent",
                    self.profile.label()
                ),
            );
        }
        Ok(())
    }

    fn check_icc_stream(&mut self, id: ObjectId, rule: PdfARule) -> Result<bool> {
        self.accounted.insert(id);
        if !self.visited_iccs.insert(id) {
            return Ok(self.validated_iccs.contains(&id));
        }
        let Ok(stream) = self.pdf.get_object(id).and_then(Object::as_stream) else {
            self.record(rule, Some(id), "ICC profile must be an indirect stream");
            return Ok(false);
        };
        for (k, _) in stream.dict.iter() {
            if !matches!(k, b"N" | b"Filter" | b"Length" | b"Alternate" | b"Range") {
                if matches!(k, b"F" | b"FFilter" | b"FDecodeParms") {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(id),
                        "ICC stream must not reference external files",
                    );
                } else if k == b"DecodeParms" {
                    self.record(
                        PdfARule::StreamFilter,
                        Some(id),
                        "ICC stream /DecodeParms is outside closed subset",
                    );
                } else {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(id),
                        format!("disallowed ICC stream key /{}", String::from_utf8_lossy(k)),
                    );
                }
                return Ok(false);
            }
        }
        self.check_stream_lengths(id, stream, false);
        if stream.dict.get(b"N").and_then(Object::as_i64).ok() != Some(3) {
            self.record(
                rule,
                Some(id),
                format!(
                    "ICC profile /N must be 3 (RGB) in this closed {} subset",
                    self.profile.label()
                ),
            );
            return Ok(false);
        }
        if let Ok(alt) = stream.dict.get(b"Alternate") {
            if self.pdf.dereference(alt).as_name().ok() != Some(b"DeviceRGB") {
                self.record(
                    rule,
                    Some(id),
                    "ICC profile /Alternate must be /DeviceRGB for a 3-component profile",
                );
                return Ok(false);
            }
            if let Object::Reference(alt_id) = alt {
                self.accounted.insert(*alt_id);
            }
        }
        if let Ok(range) = stream.dict.get(b"Range") {
            let valid_range = self.pdf.dereference(range).as_array().is_ok_and(|items| {
                items.len() == 6
                    && items
                        .iter()
                        .all(|item| item.as_f64().is_ok_and(f64::is_finite))
            });
            if valid_range {
                if let Object::Reference(range_id) = range {
                    self.accounted.insert(*range_id);
                }
            } else {
                self.record(
                    rule,
                    Some(id),
                    "ICC profile /Range must be an array of 6 finite numbers",
                );
                return Ok(false);
            }
        }
        if !self.check_data_stream_filter(id, stream) {
            return Ok(false);
        }
        let limit = MAX_PROFILE_BYTES.min(self.decode_bytes_left);
        let bytes = match doc::decode_strict(stream, limit) {
            Ok(bytes) => bytes,
            Err(Error::Limit(what)) => return Err(Error::Limit(what)),
            Err(_) => {
                self.debit_decode(failed_flate_bytes(stream, limit))?;
                self.record(rule, Some(id), "failed to decode ICC profile stream");
                return Ok(false);
            }
        };
        self.debit_decode(bytes.len())?;
        if let Err(err) = IccRgb::parse(&bytes) {
            self.record(rule, Some(id), format!("invalid RGB ICC profile: {err}"));
            return Ok(false);
        }
        if self.profile == PdfAProfile::PdfA1b && bytes.get(8).copied().unwrap_or(0) > 2 {
            self.record(rule, Some(id), "PDF/A-1 requires an ICC v2 profile");
            return Ok(false);
        }
        self.validated_iccs.insert(id);
        Ok(true)
    }

    fn check_data_stream_filter(&mut self, id: ObjectId, stream: &Stream<'_>) -> bool {
        if stream.dict.has(b"F") || stream.dict.has(b"FFilter") || stream.dict.has(b"FDecodeParms")
        {
            self.record(
                PdfARule::ExternalOrEmbeddedFile,
                Some(id),
                "external stream file specification is forbidden",
            );
            return false;
        }
        if stream.dict.has(b"DecodeParms") {
            self.record(
                PdfARule::StreamFilter,
                Some(id),
                format!(
                    "stream /DecodeParms is outside closed {} subset",
                    self.profile.label()
                ),
            );
            return false;
        }
        match stream.dict.get(b"Filter") {
            Err(_) => true,
            Ok(Object::Name(name)) if name == b"FlateDecode" => true,
            Ok(Object::Name(name)) => {
                self.record(
                    PdfARule::StreamFilter,
                    Some(id),
                    format!(
                        "disallowed data stream filter /{}",
                        String::from_utf8_lossy(name)
                    ),
                );
                false
            }
            Ok(_) => {
                self.record(
                    PdfARule::StreamFilter,
                    Some(id),
                    format!(
                        "filter chains or indirect filters are outside closed {} subset",
                        self.profile.label()
                    ),
                );
                false
            }
        }
    }

    fn check_pages_and_resources(&mut self) -> Result<()> {
        let Ok(catalog) = self.pdf.catalog() else {
            return Ok(());
        };
        let Ok(root_pages_id) = catalog.get(b"Pages").and_then(Object::as_reference) else {
            self.record(PdfARule::Header, None, "catalog missing /Pages reference");
            return Ok(());
        };
        let page_ids = self.pdf.page_ids();
        if page_ids.is_empty() {
            self.record(PdfARule::Header, None, "document has no pages");
            return Ok(());
        }
        if page_ids.len() > 10_000 {
            return Err(Error::Limit("page count"));
        }

        // Walk the page tree explicitly to account for all intermediate /Pages nodes.
        let mut seen_nodes = BTreeSet::new();
        let mut stack = vec![(root_pages_id, 0u8)];
        let mut leaf_count = 0usize;
        while let Some((node_id, depth)) = stack.pop() {
            if depth > 64 {
                return Err(Error::Limit("page tree depth"));
            }
            if !seen_nodes.insert(node_id) {
                self.record(PdfARule::Header, Some(node_id), "cycle in page tree");
                continue;
            }
            self.accounted.insert(node_id);
            let Some(dict) = self.pdf.get_object(node_id).ok().and_then(as_plain_dict) else {
                self.record(
                    PdfARule::Header,
                    Some(node_id),
                    "page tree node is not a dictionary",
                );
                continue;
            };
            match dict.get(b"Type").and_then(Object::as_name).ok() {
                Some(b"Pages") => {
                    for (k, v) in dict.iter() {
                        let ok = match k {
                            b"Type" | b"Kids" | b"MediaBox" | b"CropBox" | b"Resources" => true,
                            b"Parent" => matches!(v, Object::Reference(_)),
                            b"Count" => self.check_value(v, |o| is_int_in(o, 0..=i64::MAX)),
                            b"Rotate" => self.check_value(v, is_rotation),
                            _ => {
                                self.record(
                                    PdfARule::DisallowedConstruct,
                                    Some(node_id),
                                    format!(
                                        "disallowed /Pages key /{}",
                                        String::from_utf8_lossy(k)
                                    ),
                                );
                                continue;
                            }
                        };
                        if !ok {
                            self.record_invalid_value(
                                PdfARule::DisallowedConstruct,
                                Some(node_id),
                                "/Pages",
                                k,
                            );
                        }
                    }
                    if let Ok(res) = dict.get(b"Resources") {
                        self.check_resources(node_id, res, 0)?;
                    }
                    for box_key in [b"MediaBox".as_slice(), b"CropBox"] {
                        if let Ok(box_obj) = dict.get(box_key) {
                            self.check_box_array(node_id, box_key, box_obj);
                        }
                    }
                    if let Ok(kids_obj) = dict.get(b"Kids")
                        && let Ok(kids) = self.pdf.dereference(kids_obj).as_array()
                    {
                        if let Object::Reference(kids_id) = kids_obj {
                            self.accounted.insert(*kids_id);
                        }
                        for kid in kids {
                            if let Ok(kid_id) = kid.as_reference() {
                                stack.push((kid_id, depth + 1));
                            } else {
                                self.record(
                                    PdfARule::Header,
                                    Some(node_id),
                                    "/Pages /Kids entry must be an indirect reference",
                                );
                            }
                        }
                    } else {
                        self.record(
                            PdfARule::Header,
                            Some(node_id),
                            "/Pages missing /Kids array",
                        );
                    }
                }
                Some(b"Page") => {
                    leaf_count += 1;
                    self.check_page_dict(node_id, dict)?;
                }
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(node_id),
                        "page tree node has invalid /Type",
                    );
                }
            }
        }
        if leaf_count != page_ids.len() {
            self.record(
                PdfARule::Header,
                Some(root_pages_id),
                "page tree leaf count mismatch",
            );
        }
        Ok(())
    }

    fn check_box_array(&mut self, owner: ObjectId, key: &[u8], obj: &Object<'_>) {
        let valid = self.pdf.dereference(obj).as_array().is_ok_and(|items| {
            items.len() == 4
                && items
                    .iter()
                    .all(|item| item.as_f64().is_ok_and(f64::is_finite))
        });
        if valid {
            if let Object::Reference(id) = obj {
                self.accounted.insert(*id);
            }
        } else {
            self.record(
                PdfARule::DisallowedConstruct,
                Some(owner),
                format!(
                    "/{} must be an array of 4 finite numbers",
                    String::from_utf8_lossy(key)
                ),
            );
        }
    }

    fn check_page_dict(&mut self, page_id: ObjectId, dict: &Dictionary<'_>) -> Result<()> {
        for (k, v) in dict.iter() {
            match k {
                b"Type" | b"Resources" | b"Contents" => {}
                b"Parent" | b"Rotate" => {
                    let ok = if k == b"Parent" {
                        matches!(v, Object::Reference(_))
                    } else {
                        self.check_value(v, is_rotation)
                    };
                    if !ok {
                        self.record_invalid_value(
                            PdfARule::DisallowedConstruct,
                            Some(page_id),
                            "/Page",
                            k,
                        );
                    }
                }
                b"MediaBox" | b"CropBox" | b"BleedBox" | b"TrimBox" | b"ArtBox" => {
                    self.check_box_array(page_id, k, v);
                }
                b"Annots" => {
                    let empty = matches!(
                        self.pdf.dereference(v),
                        Object::Array(items) if items.is_empty()
                    );
                    if !empty {
                        self.record(
                            PdfARule::Annotation,
                            Some(page_id),
                            format!(
                                "page /Annots is outside the closed {} subset",
                                self.profile.label()
                            ),
                        );
                    } else if let Object::Reference(id) = v {
                        self.accounted.insert(*id);
                    }
                }
                b"AA" => {
                    self.record(
                        PdfARule::Action,
                        Some(page_id),
                        "page /AA additional actions are forbidden",
                    );
                }
                b"Group" => {
                    self.record(
                        PdfARule::Transparency,
                        Some(page_id),
                        format!(
                            "page transparency /Group is outside the closed {} subset",
                            self.profile.label()
                        ),
                    );
                }
                b"UserUnit" => {
                    let unit_one = self
                        .pdf
                        .dereference(v)
                        .as_f64()
                        .is_ok_and(|u| u.to_bits() == 1.0_f64.to_bits());
                    if !unit_one {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            Some(page_id),
                            format!(
                                "non-unit /UserUnit is outside the closed {} subset",
                                self.profile.label()
                            ),
                        );
                    }
                }
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(page_id),
                        format!("disallowed /Page key /{}", String::from_utf8_lossy(k)),
                    );
                }
            }
        }
        if let Ok(res) = dict.get(b"Resources") {
            self.check_resources(page_id, res, 0)?;
        }
        if let Ok(contents) = dict.get(b"Contents") {
            if let Object::Reference(id) = contents {
                self.accounted.insert(*id);
            }
            match self.pdf.dereference(contents) {
                Object::Stream(stream) => {
                    let id = contents.as_reference().unwrap_or(page_id);
                    self.check_content_stream(id, stream)?;
                }
                Object::Array(items) => {
                    if items.len() > 1024 {
                        return Err(Error::Limit("page content streams"));
                    }
                    for item in items {
                        if let Ok(stream_id) = item.as_reference() {
                            self.accounted.insert(stream_id);
                            if let Ok(stream) =
                                self.pdf.get_object(stream_id).and_then(Object::as_stream)
                            {
                                self.check_content_stream(stream_id, stream)?;
                            } else {
                                self.record(
                                    PdfARule::Content,
                                    Some(stream_id),
                                    "page /Contents array entry is not a stream",
                                );
                            }
                        } else {
                            self.record(
                                PdfARule::Content,
                                Some(page_id),
                                "page /Contents array entry must be an indirect stream",
                            );
                        }
                    }
                }
                _ => {
                    self.record(
                        PdfARule::Content,
                        Some(page_id),
                        "page /Contents must be a stream or array of streams",
                    );
                }
            }
        }
        Ok(())
    }

    fn check_content_stream(&mut self, id: ObjectId, stream: &Stream<'_>) -> Result<()> {
        for (k, _) in stream.dict.iter() {
            if !matches!(k, b"Filter" | b"Length") {
                if matches!(k, b"F" | b"FFilter" | b"FDecodeParms") {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(id),
                        "content stream must not reference external files",
                    );
                } else if k == b"DecodeParms" {
                    self.record(
                        PdfARule::StreamFilter,
                        Some(id),
                        "content stream /DecodeParms is outside closed subset",
                    );
                } else {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(id),
                        format!(
                            "disallowed content stream key /{}",
                            String::from_utf8_lossy(k)
                        ),
                    );
                }
            }
        }
        self.check_stream_lengths(id, stream, false);
        if self.check_data_stream_filter(id, stream) {
            self.decode_once(
                id,
                stream,
                16 << 20,
                PdfARule::Content,
                "failed to decode content stream",
            )?;
        }
        Ok(())
    }

    fn check_resources(&mut self, owner: ObjectId, obj: &Object<'_>, depth: u8) -> Result<()> {
        if let Object::Reference(id) = obj {
            self.accounted.insert(*id);
        }
        let Some(res) = as_plain_dict(self.pdf.dereference(obj)) else {
            self.record(
                PdfARule::Content,
                Some(owner),
                "/Resources must be a dictionary",
            );
            return Ok(());
        };
        if res.len() > 64 {
            return Err(Error::Limit("resources dictionary"));
        }
        for (k, v) in res.iter() {
            match k {
                b"Font" => self.check_font_table(owner, v)?,
                b"XObject" => self.check_xobject_table(owner, v, depth)?,
                b"ExtGState" => self.check_extgstate_table(owner, v)?,
                b"ColorSpace" => self.check_colorspace_table(owner, v)?,
                b"ProcSet" => {
                    let valid = self.pdf.dereference(v).as_array().is_ok_and(|items| {
                        items.len() <= 16
                            && items.iter().all(|item| matches!(item, Object::Name(_)))
                    });
                    if valid {
                        if let Object::Reference(id) = v {
                            self.accounted.insert(*id);
                        }
                    } else {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            Some(owner),
                            "/ProcSet must be an array of up to 16 names",
                        );
                    }
                }
                b"Pattern" | b"Shading" | b"Properties" => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(owner),
                        format!(
                            "resource category /{} is outside the closed {} subset",
                            String::from_utf8_lossy(k),
                            self.profile.label()
                        ),
                    );
                }
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(owner),
                        format!("disallowed /Resources key /{}", String::from_utf8_lossy(k)),
                    );
                }
            }
        }
        Ok(())
    }

    fn check_colorspace_table(&mut self, owner: ObjectId, obj: &Object<'_>) -> Result<()> {
        if let Object::Reference(id) = obj {
            self.accounted.insert(*id);
        }
        let Some(table) = as_plain_dict(self.pdf.dereference(obj)) else {
            self.record(
                PdfARule::ColorSpace,
                Some(owner),
                "/ColorSpace resource must be a dictionary",
            );
            return Ok(());
        };
        if table.len() > 256 {
            return Err(Error::Limit("color space resources"));
        }
        for (_, cs) in table.iter() {
            self.check_color_space_obj(owner, cs)?;
        }
        Ok(())
    }

    fn check_color_space_obj(&mut self, owner: ObjectId, obj: &Object<'_>) -> Result<bool> {
        if let Object::Reference(id) = obj {
            self.accounted.insert(*id);
        }
        match self.pdf.dereference(obj) {
            Object::Name(name) if name == b"DeviceRGB" || name == b"DeviceGray" => Ok(true),
            Object::Name(name) => {
                self.record(
                    PdfARule::ColorSpace,
                    Some(owner),
                    format!(
                        "color space /{} is outside the closed RGB/Gray {} subset",
                        String::from_utf8_lossy(name),
                        self.profile.label()
                    ),
                );
                Ok(false)
            }
            Object::Array(items)
                if items.len() == 2 && items[0].as_name().ok() == Some(b"ICCBased") =>
            {
                if let Ok(profile_id) = items[1].as_reference() {
                    self.check_icc_stream(profile_id, PdfARule::ColorSpace)
                } else {
                    self.record(
                        PdfARule::ColorSpace,
                        Some(owner),
                        "/ICCBased profile must be an indirect stream",
                    );
                    Ok(false)
                }
            }
            _ => {
                self.record(
                    PdfARule::ColorSpace,
                    Some(owner),
                    format!(
                        "color space is outside the closed RGB/Gray/ICCBased {} subset",
                        self.profile.label()
                    ),
                );
                Ok(false)
            }
        }
    }

    fn check_extgstate_table(&mut self, owner: ObjectId, obj: &Object<'_>) -> Result<()> {
        if let Object::Reference(id) = obj {
            self.accounted.insert(*id);
        }
        let Some(table) = as_plain_dict(self.pdf.dereference(obj)) else {
            self.record(
                PdfARule::DisallowedConstruct,
                Some(owner),
                "/ExtGState resource must be a dictionary",
            );
            return Ok(());
        };
        if table.len() > 256 {
            return Err(Error::Limit("ExtGState resources"));
        }
        for (_, gs) in table.iter() {
            let gs_id = gs.as_reference().ok();
            if let Some(id) = gs_id {
                self.accounted.insert(id);
                if !self.visited_extgstates.insert(id) {
                    continue;
                }
            }
            let Some(dict) = as_plain_dict(self.pdf.dereference(gs)) else {
                self.record(
                    PdfARule::DisallowedConstruct,
                    gs_id.or(Some(owner)),
                    "ExtGState entry must be a dictionary",
                );
                continue;
            };
            let mut ok = true;
            for (k, v) in dict.iter() {
                match k {
                    b"Type" => {
                        if v.as_name().ok() != Some(b"ExtGState") {
                            self.record(
                                PdfARule::DisallowedConstruct,
                                gs_id,
                                "ExtGState /Type must be /ExtGState",
                            );
                            ok = false;
                        }
                    }
                    b"LW" | b"LC" | b"LJ" | b"ML" | b"D" | b"OP" | b"op" | b"OPM" | b"SA"
                    | b"FL" | b"SM" | b"AIS" => {
                        let valid = match k {
                            b"LW" | b"FL" | b"SM" => self.check_value(v, is_non_negative_number),
                            b"LC" | b"LJ" => self.check_value(v, |o| is_int_in(o, 0..=2)),
                            b"ML" => self.check_value(v, |o| {
                                o.as_f64().is_ok_and(|n| n.is_finite() && n > 0.0)
                            }),
                            b"D" => self.check_value(v, is_dash),
                            b"OPM" => self.check_value(v, |o| is_int_in(o, 0..=1)),
                            _ => self.check_value(v, |o| o.as_bool().is_ok()),
                        };
                        if !valid {
                            self.record_invalid_value(
                                PdfARule::DisallowedConstruct,
                                gs_id,
                                "ExtGState",
                                k,
                            );
                            ok = false;
                        }
                    }
                    b"RI" => {
                        if !is_valid_rendering_intent(v) {
                            self.record(
                                PdfARule::ColorSpace,
                                gs_id,
                                "invalid rendering intent in ExtGState /RI",
                            );
                            ok = false;
                        }
                    }
                    b"ca" | b"CA" => {
                        if v.as_f64().ok() != Some(1.0) {
                            self.record(
                                PdfARule::Transparency,
                                gs_id,
                                "non-opaque alpha in ExtGState is outside closed subset",
                            );
                            ok = false;
                        }
                    }
                    b"BM" => {
                        let normal = match v {
                            Object::Name(n) => n == b"Normal" || n == b"Compatible",
                            Object::Array(a) => {
                                a.len() == 1
                                    && a[0]
                                        .as_name()
                                        .is_ok_and(|n| n == b"Normal" || n == b"Compatible")
                            }
                            _ => false,
                        };
                        if !normal {
                            self.record(
                                PdfARule::Transparency,
                                gs_id,
                                "non-Normal blend mode in ExtGState is outside closed subset",
                            );
                            ok = false;
                        }
                    }
                    b"SMask" => {
                        if v.as_name().ok() != Some(b"None") {
                            self.record(
                                PdfARule::Transparency,
                                gs_id,
                                "ExtGState /SMask other than /None is outside closed subset",
                            );
                            ok = false;
                        }
                    }
                    b"TR2" => {
                        if v.as_name().ok() != Some(b"Default") {
                            self.record(
                                PdfARule::DisallowedConstruct,
                                gs_id,
                                "ExtGState /TR2 must be /Default",
                            );
                            ok = false;
                        }
                    }
                    _ => {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            gs_id,
                            format!("disallowed ExtGState key /{}", String::from_utf8_lossy(k)),
                        );
                        ok = false;
                    }
                }
            }
            if ok && let Some(id) = gs_id {
                self.validated_extgstates.insert(id);
            }
        }
        Ok(())
    }

    fn check_xobject_table(&mut self, owner: ObjectId, obj: &Object<'_>, depth: u8) -> Result<()> {
        if depth > 20 {
            return Err(Error::Limit("form XObject nesting"));
        }
        if let Object::Reference(id) = obj {
            self.accounted.insert(*id);
        }
        let Some(table) = as_plain_dict(self.pdf.dereference(obj)) else {
            self.record(
                PdfARule::Content,
                Some(owner),
                "/XObject resource must be a dictionary",
            );
            return Ok(());
        };
        if table.len() > 512 {
            return Err(Error::Limit("XObject resources"));
        }
        for (_, entry) in table.iter() {
            let Ok(xobj_id) = entry.as_reference() else {
                self.record(
                    PdfARule::DisallowedConstruct,
                    Some(owner),
                    "XObject entry must be an indirect stream",
                );
                continue;
            };
            self.accounted.insert(xobj_id);
            let Ok(stream) = self.pdf.get_object(xobj_id).and_then(Object::as_stream) else {
                self.record(
                    PdfARule::DisallowedConstruct,
                    Some(xobj_id),
                    "XObject is not a stream",
                );
                continue;
            };
            match stream.dict.get(b"Subtype").and_then(Object::as_name).ok() {
                Some(b"Image") => self.check_image_xobject(xobj_id, stream)?,
                Some(b"Form") => self.check_form_xobject(xobj_id, stream, depth)?,
                other => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(xobj_id),
                        format!(
                            "disallowed XObject subtype {:?}",
                            other.map(String::from_utf8_lossy)
                        ),
                    );
                }
            }
        }
        Ok(())
    }

    fn check_image_xobject(&mut self, id: ObjectId, stream: &Stream<'_>) -> Result<()> {
        if !self.visited_images.insert(id) {
            return Ok(());
        }
        let d = &stream.dict;
        let mut ok = true;
        for (k, v) in d.iter() {
            match k {
                b"Type" => {
                    if v.as_name().ok() != Some(b"XObject") {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            Some(id),
                            "Image /Type must be /XObject",
                        );
                        ok = false;
                    }
                }
                // /Decode is validated below once `channels` is known.
                b"Subtype" | b"Width" | b"Height" | b"BitsPerComponent" | b"ColorSpace"
                | b"Filter" | b"Length" | b"Decode" => {}
                b"Intent" => {
                    if !is_valid_rendering_intent(v) {
                        self.record(
                            PdfARule::ColorSpace,
                            Some(id),
                            "invalid rendering intent in Image /Intent",
                        );
                        ok = false;
                    }
                }
                b"Interpolate" => {
                    if v.as_bool().ok() != Some(false) {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            Some(id),
                            format!(
                                "Image /Interpolate must be false in {}",
                                self.profile.label()
                            ),
                        );
                        ok = false;
                    }
                }
                b"SMask" => {
                    self.record(
                        PdfARule::Transparency,
                        Some(id),
                        format!(
                            "Image /SMask transparency is outside closed {} subset",
                            self.profile.label()
                        ),
                    );
                    ok = false;
                }
                b"SMaskInData" => {
                    if v.as_i64().ok() != Some(0) {
                        self.record(
                            PdfARule::Transparency,
                            Some(id),
                            "Image /SMaskInData must be 0",
                        );
                        ok = false;
                    }
                }
                b"F" | b"FFilter" | b"FDecodeParms" | b"OPI" => {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(id),
                        format!(
                            "disallowed external/OPI key /{}",
                            String::from_utf8_lossy(k)
                        ),
                    );
                    ok = false;
                }
                b"DecodeParms" => {
                    self.record(
                        PdfARule::StreamFilter,
                        Some(id),
                        format!(
                            "Image /DecodeParms is outside closed {} subset",
                            self.profile.label()
                        ),
                    );
                    ok = false;
                }
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(id),
                        format!("disallowed Image key /{}", String::from_utf8_lossy(k)),
                    );
                    ok = false;
                }
            }
        }

        let w = d
            .get(b"Width")
            .and_then(Object::as_i64)
            .ok()
            .filter(|&n| (1..=32768).contains(&n));
        let h = d
            .get(b"Height")
            .and_then(Object::as_i64)
            .ok()
            .filter(|&n| (1..=32768).contains(&n));
        let bpc = d.get(b"BitsPerComponent").and_then(Object::as_i64).ok();
        if w.is_none() || h.is_none() || bpc != Some(8) {
            self.record(
                PdfARule::DisallowedConstruct,
                Some(id),
                "Image must have valid 1..=32768 dimensions and 8 BitsPerComponent",
            );
            ok = false;
        }
        let channels = if let Ok(cs) = d.get(b"ColorSpace") {
            if self.check_color_space_obj(id, cs)? {
                match self.pdf.dereference(cs) {
                    Object::Name(n) if n == b"DeviceGray" => Some(1usize),
                    Object::Name(n) if n == b"DeviceRGB" => Some(3usize),
                    Object::Array(_) => Some(3usize),
                    _ => None,
                }
            } else {
                ok = false;
                None
            }
        } else {
            self.record(PdfARule::ColorSpace, Some(id), "Image missing /ColorSpace");
            ok = false;
            None
        };

        if let (Ok(decode), Some(c)) = (d.get(b"Decode"), channels)
            && !self.check_value(decode, |o| is_number_array(o, 2 * c))
        {
            self.record_invalid_value(PdfARule::DisallowedConstruct, Some(id), "Image", b"Decode");
            ok = false;
        }
        self.check_stream_lengths(id, stream, false);

        let is_jpeg = match d.get(b"Filter") {
            Err(_) => false,
            Ok(Object::Name(n)) if n == b"FlateDecode" => false,
            Ok(Object::Name(n)) if n == b"DCTDecode" => true,
            Ok(Object::Name(other)) => {
                self.record(
                    PdfARule::StreamFilter,
                    Some(id),
                    format!(
                        "disallowed Image filter /{}",
                        String::from_utf8_lossy(other)
                    ),
                );
                ok = false;
                false
            }
            Ok(_) => {
                self.record(
                    PdfARule::StreamFilter,
                    Some(id),
                    format!(
                        "Image filter chain is outside closed {} subset",
                        self.profile.label()
                    ),
                );
                ok = false;
                false
            }
        };

        if ok && let (Some(w), Some(h), Some(c)) = (w, h, channels) {
            let pixels = (w as usize).saturating_mul(h as usize);
            if pixels > 16_000_000 {
                return Err(Error::Limit("image pixels"));
            }
            let expected = pixels.saturating_mul(c);
            self.debit_decode(expected)?;
            if is_jpeg {
                match pdfc_jpeg::read_info(&stream.content) {
                    Ok(info)
                        if i64::from(info.width) == w
                            && i64::from(info.height) == h
                            && usize::from(info.components) == c
                            && info.bits_per_component == 8 => {}
                    _ => {
                        self.record(
                            PdfARule::Content,
                            Some(id),
                            "JPEG stream header does not match Image dictionary",
                        );
                        ok = false;
                    }
                }
            } else {
                match doc::decode_strict(stream, expected.max(1)) {
                    Ok(raw) if raw.len() == expected => {}
                    Ok(_) => {
                        self.record(
                            PdfARule::Content,
                            Some(id),
                            "decoded Image sample count does not match dimensions",
                        );
                        ok = false;
                    }
                    Err(Error::Limit(what)) => return Err(Error::Limit(what)),
                    Err(_) => {
                        self.record(PdfARule::Content, Some(id), "failed to decode Image stream");
                        ok = false;
                    }
                }
            }
        }
        if ok {
            self.validated_images.insert(id);
        }
        Ok(())
    }

    fn check_form_xobject(&mut self, id: ObjectId, stream: &Stream<'_>, depth: u8) -> Result<()> {
        if !self.validated_forms.insert(id) {
            return Ok(());
        }
        for (k, v) in stream.dict.iter() {
            match k {
                b"Type" => {
                    if v.as_name().ok() != Some(b"XObject") {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            Some(id),
                            "Form /Type must be /XObject",
                        );
                    }
                }
                b"Subtype" | b"Resources" | b"Filter" | b"Length" => {}
                b"BBox" => self.check_box_array(id, k, v),
                b"Matrix" => {
                    if !self.check_value(v, |o| is_number_array(o, 6)) {
                        self.record_invalid_value(
                            PdfARule::DisallowedConstruct,
                            Some(id),
                            "Form",
                            k,
                        );
                    }
                }
                b"FormType" => {
                    if v.as_i64().ok() != Some(1) {
                        self.record(
                            PdfARule::DisallowedConstruct,
                            Some(id),
                            "Form /FormType must be 1",
                        );
                    }
                }
                b"Group" => {
                    self.record(
                        PdfARule::Transparency,
                        Some(id),
                        format!(
                            "Form transparency /Group is outside closed {} subset",
                            self.profile.label()
                        ),
                    );
                }
                b"F" | b"FFilter" | b"FDecodeParms" | b"Ref" | b"OPI" => {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(id),
                        format!("disallowed Form key /{}", String::from_utf8_lossy(k)),
                    );
                }
                b"DecodeParms" => {
                    self.record(
                        PdfARule::StreamFilter,
                        Some(id),
                        format!(
                            "Form /DecodeParms is outside closed {} subset",
                            self.profile.label()
                        ),
                    );
                }
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(id),
                        format!("disallowed Form key /{}", String::from_utf8_lossy(k)),
                    );
                }
            }
        }
        if !stream.dict.has(b"BBox") {
            self.record(PdfARule::Content, Some(id), "Form XObject missing /BBox");
        }
        self.check_stream_lengths(id, stream, false);
        if self.check_data_stream_filter(id, stream) {
            self.decode_once(
                id,
                stream,
                16 << 20,
                PdfARule::Content,
                "failed to decode Form XObject stream",
            )?;
        }
        if let Ok(res) = stream.dict.get(b"Resources") {
            self.check_resources(id, res, depth + 1)?;
        }
        Ok(())
    }

    fn check_font_table(&mut self, owner: ObjectId, obj: &Object<'_>) -> Result<()> {
        if let Object::Reference(id) = obj {
            self.accounted.insert(*id);
        }
        let Some(table) = as_plain_dict(self.pdf.dereference(obj)) else {
            self.record(
                PdfARule::Font,
                Some(owner),
                "/Font resource must be a dictionary",
            );
            return Ok(());
        };
        if table.len() > 256 {
            return Err(Error::Limit("font resources"));
        }
        for (_, entry) in table.iter() {
            let Ok(font_id) = entry.as_reference() else {
                self.record(
                    PdfARule::Font,
                    Some(owner),
                    "Font resource entry must be an indirect dictionary",
                );
                continue;
            };
            self.check_font(font_id)?;
        }
        Ok(())
    }

    fn check_font(&mut self, font_id: ObjectId) -> Result<()> {
        self.accounted.insert(font_id);
        if !self.visited_fonts.insert(font_id) {
            return Ok(());
        }
        let Some(dict) = self.pdf.get_object(font_id).ok().and_then(as_plain_dict) else {
            self.record(
                PdfARule::Font,
                Some(font_id),
                "Font object is not a dictionary",
            );
            return Ok(());
        };
        if !dict.has_type(b"Font") {
            self.record(
                PdfARule::Font,
                Some(font_id),
                "Font dictionary missing /Type /Font",
            );
            return Ok(());
        }
        match dict.get(b"Subtype").and_then(Object::as_name).ok() {
            Some(b"Type0") => self.check_type0_font(font_id, dict)?,
            Some(b"TrueType") => self.check_simple_truetype_font(font_id, dict)?,
            Some(other) => {
                self.record(
                    PdfARule::Font,
                    Some(font_id),
                    format!(
                        "font subtype /{} is outside the closed embedded TrueType/Type0 subset",
                        String::from_utf8_lossy(other)
                    ),
                );
            }
            None => {
                self.record(PdfARule::Font, Some(font_id), "Font missing /Subtype");
            }
        }
        Ok(())
    }

    fn check_type0_font(&mut self, font_id: ObjectId, dict: &Dictionary<'_>) -> Result<()> {
        for (k, v) in dict.iter() {
            if !matches!(
                k,
                b"Type"
                    | b"Subtype"
                    | b"BaseFont"
                    | b"Encoding"
                    | b"DescendantFonts"
                    | b"ToUnicode"
            ) {
                self.record(
                    PdfARule::DisallowedConstruct,
                    Some(font_id),
                    format!("disallowed Type0 font key /{}", String::from_utf8_lossy(k)),
                );
            } else if k == b"BaseFont" && !matches!(v, Object::Name(_)) {
                self.record_invalid_value(PdfARule::Font, Some(font_id), "Type0 font", k);
            }
        }
        if dict.get(b"Encoding").and_then(Object::as_name).ok() != Some(b"Identity-H") {
            self.record(
                PdfARule::Font,
                Some(font_id),
                "Type0 font /Encoding must be /Identity-H in this closed subset",
            );
            return Ok(());
        }
        if let Ok(tounicode) = dict.get(b"ToUnicode") {
            self.check_tounicode(font_id, tounicode)?;
        }
        let Ok(descendants) = dict
            .get_deref(b"DescendantFonts", self.pdf)
            .and_then(Object::as_array)
        else {
            self.record(
                PdfARule::Font,
                Some(font_id),
                "Type0 font missing /DescendantFonts array",
            );
            return Ok(());
        };
        if let Ok(Object::Reference(arr_id)) = dict.get(b"DescendantFonts") {
            self.accounted.insert(*arr_id);
        }
        if descendants.len() != 1 {
            self.record(
                PdfARule::Font,
                Some(font_id),
                "Type0 /DescendantFonts must contain exactly one CIDFont",
            );
            return Ok(());
        }
        let Ok(cid_id) = descendants[0].as_reference() else {
            self.record(
                PdfARule::Font,
                Some(font_id),
                "CIDFont entry must be an indirect reference",
            );
            return Ok(());
        };
        self.accounted.insert(cid_id);
        let Some(cid_dict) = self.pdf.get_object(cid_id).ok().and_then(as_plain_dict) else {
            self.record(PdfARule::Font, Some(cid_id), "CIDFont is not a dictionary");
            return Ok(());
        };
        for (k, v) in cid_dict.iter() {
            let ok = match k {
                b"Type" => v.as_name().ok() == Some(b"Font"),
                b"BaseFont" => matches!(v, Object::Name(_)),
                b"DW" => self.check_value(v, is_finite_number),
                b"CIDToGIDMap" => v.as_name().ok() == Some(b"Identity"),
                b"Subtype" | b"CIDSystemInfo" | b"FontDescriptor" | b"W" => true,
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(cid_id),
                        format!("disallowed CIDFont key /{}", String::from_utf8_lossy(k)),
                    );
                    continue;
                }
            };
            if !ok {
                self.record_invalid_value(PdfARule::Font, Some(cid_id), "CIDFont", k);
            }
        }
        if let Ok(w_obj) = cid_dict.get(b"W") {
            self.check_cid_widths(cid_id, w_obj);
        }
        let csi_ok = cid_dict.get(b"CIDSystemInfo").is_ok_and(|csi_obj| {
            let valid = as_plain_dict(self.pdf.dereference(csi_obj)).is_some_and(|csi| {
                csi.iter()
                    .all(|(k, _)| matches!(k, b"Registry" | b"Ordering" | b"Supplement"))
                    && csi.get(b"Registry").and_then(Object::as_str).is_ok()
                    && csi.get(b"Ordering").and_then(Object::as_str).is_ok()
                    && csi.get(b"Supplement").and_then(Object::as_i64).is_ok()
            });
            if valid && let Object::Reference(info_id) = csi_obj {
                self.accounted.insert(*info_id);
            }
            valid
        });
        if !csi_ok {
            self.record(
                PdfARule::Font,
                Some(cid_id),
                "CIDFont missing valid /CIDSystemInfo",
            );
            return Ok(());
        }
        let subtype = cid_dict.get(b"Subtype").and_then(Object::as_name).ok();
        let base_font = cid_dict.get(b"BaseFont").and_then(Object::as_name).ok();
        match subtype {
            Some(b"CIDFontType2") => {
                if cid_dict.get(b"CIDToGIDMap").and_then(Object::as_name).ok() != Some(b"Identity")
                {
                    self.record(
                        PdfARule::Font,
                        Some(cid_id),
                        "CIDFontType2 must specify /CIDToGIDMap /Identity",
                    );
                    return Ok(());
                }
                if let Some(program) =
                    self.check_font_descriptor(cid_id, cid_dict, base_font, true, true)?
                {
                    self.validated_fonts
                        .insert(font_id, ValidatedFont::new(FontKind::Type0Cid2 { program }));
                }
            }
            Some(b"CIDFontType0") => {
                if let Some(program) =
                    self.check_font_descriptor(cid_id, cid_dict, base_font, false, false)?
                {
                    self.validated_fonts
                        .insert(font_id, ValidatedFont::new(FontKind::Type0Cid0 { program }));
                }
            }
            _ => {
                self.record(
                    PdfARule::Font,
                    Some(cid_id),
                    "CIDFont /Subtype must be /CIDFontType2 or /CIDFontType0",
                );
            }
        }
        Ok(())
    }

    fn check_tounicode(&mut self, font_id: ObjectId, tounicode: &Object<'_>) -> Result<()> {
        let Ok(cmap_id) = tounicode.as_reference() else {
            self.record(
                PdfARule::Font,
                Some(font_id),
                "/ToUnicode must be an indirect stream",
            );
            return Ok(());
        };
        let Ok(stream) = self.pdf.get_object(cmap_id).and_then(Object::as_stream) else {
            self.record(PdfARule::Font, Some(cmap_id), "/ToUnicode must be a stream");
            return Ok(());
        };
        self.accounted.insert(cmap_id);
        let mut keys_ok = true;
        for (k, _) in stream.dict.iter() {
            if !matches!(k, b"Filter" | b"Length") {
                if matches!(k, b"F" | b"FFilter" | b"FDecodeParms") {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(cmap_id),
                        "/ToUnicode stream must not reference external files",
                    );
                } else if k == b"DecodeParms" {
                    self.record(
                        PdfARule::StreamFilter,
                        Some(cmap_id),
                        "/ToUnicode /DecodeParms is outside closed subset",
                    );
                } else {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(cmap_id),
                        format!(
                            "disallowed /ToUnicode stream key /{}",
                            String::from_utf8_lossy(k)
                        ),
                    );
                }
                keys_ok = false;
            }
        }
        self.check_stream_lengths(cmap_id, stream, false);
        if keys_ok && self.check_data_stream_filter(cmap_id, stream) {
            self.decode_once(
                cmap_id,
                stream,
                4 << 20,
                PdfARule::Font,
                "failed to decode /ToUnicode stream",
            )?;
        }
        Ok(())
    }

    fn check_cid_widths(&mut self, cid_id: ObjectId, w_obj: &Object<'_>) {
        let Ok(items) = self.pdf.dereference(w_obj).as_array() else {
            self.record(PdfARule::Font, Some(cid_id), "CIDFont /W must be an array");
            return;
        };
        if items.len() > 65_536 {
            self.record(
                PdfARule::Font,
                Some(cid_id),
                "CIDFont /W array exceeds bounded size",
            );
            return;
        }
        let mut sub_ids = Vec::new();
        let mut total = 0usize;
        for item in items {
            total += 1;
            if total > 65_536 {
                self.record(
                    PdfARule::Font,
                    Some(cid_id),
                    "CIDFont /W array exceeds bounded size",
                );
                return;
            }
            if item.as_f64().is_ok_and(f64::is_finite) {
                continue;
            }
            if let Ok(sub) = self.pdf.dereference(item).as_array() {
                total = total.saturating_add(sub.len());
                if total > 65_536 || !sub.iter().all(|n| n.as_f64().is_ok_and(f64::is_finite)) {
                    self.record(
                        PdfARule::Font,
                        Some(cid_id),
                        "CIDFont /W sub-array must contain only finite numbers",
                    );
                    return;
                }
                if let Object::Reference(sub_id) = item {
                    sub_ids.push(*sub_id);
                }
                continue;
            }
            self.record(
                PdfARule::Font,
                Some(cid_id),
                "CIDFont /W contains invalid entry",
            );
            return;
        }
        if let Object::Reference(w_id) = w_obj {
            self.accounted.insert(*w_id);
        }
        for sub_id in sub_ids {
            self.accounted.insert(sub_id);
        }
    }

    fn check_simple_truetype_font(
        &mut self,
        font_id: ObjectId,
        dict: &Dictionary<'_>,
    ) -> Result<()> {
        for (k, v) in dict.iter() {
            let ok = match k {
                b"BaseFont" => matches!(v, Object::Name(_)),
                b"FirstChar" | b"LastChar" => self.check_value(v, |o| is_int_in(o, 0..=255)),
                b"Type" | b"Subtype" | b"Widths" | b"FontDescriptor" | b"Encoding"
                | b"ToUnicode" => true,
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(font_id),
                        format!(
                            "disallowed TrueType font key /{}",
                            String::from_utf8_lossy(k)
                        ),
                    );
                    continue;
                }
            };
            if !ok {
                self.record_invalid_value(PdfARule::Font, Some(font_id), "TrueType font", k);
            }
        }
        if let Ok(widths_obj) = dict.get(b"Widths") {
            let valid_widths = self
                .pdf
                .dereference(widths_obj)
                .as_array()
                .is_ok_and(|items| {
                    items.len() <= 256
                        && items
                            .iter()
                            .all(|item| item.as_f64().is_ok_and(f64::is_finite))
                });
            if valid_widths {
                if let Object::Reference(widths_id) = widths_obj {
                    self.accounted.insert(*widths_id);
                }
            } else {
                self.record(
                    PdfARule::Font,
                    Some(font_id),
                    "TrueType /Widths must be an array of at most 256 finite numbers",
                );
            }
        }
        let encoding = match dict.get(b"Encoding") {
            Err(_) => SimpleEncoding::WinAnsi,
            Ok(Object::Name(n)) if n == b"WinAnsiEncoding" => SimpleEncoding::WinAnsi,
            Ok(Object::Name(n)) if n == b"MacRomanEncoding" => SimpleEncoding::MacRoman,
            Ok(enc_obj) => {
                let Some(enc_dict) = as_plain_dict(self.pdf.dereference(enc_obj)) else {
                    self.record(
                        PdfARule::Font,
                        Some(font_id),
                        "unsupported TrueType /Encoding",
                    );
                    return Ok(());
                };
                let mut enc_ok = true;
                for (k, v) in enc_dict.iter() {
                    match k {
                        b"Type" => {
                            if v.as_name().ok() != Some(b"Encoding") {
                                self.record(
                                    PdfARule::Font,
                                    Some(font_id),
                                    "Encoding /Type must be /Encoding",
                                );
                                enc_ok = false;
                            }
                        }
                        b"BaseEncoding" | b"Differences" => {}
                        _ => {
                            self.record(
                                PdfARule::DisallowedConstruct,
                                Some(font_id),
                                format!("disallowed Encoding key /{}", String::from_utf8_lossy(k)),
                            );
                            enc_ok = false;
                        }
                    }
                }
                let base = match enc_dict.get(b"BaseEncoding") {
                    Err(_) => BaseEncoding::WinAnsi,
                    Ok(Object::Name(n)) if n == b"WinAnsiEncoding" => BaseEncoding::WinAnsi,
                    Ok(Object::Name(n)) if n == b"MacRomanEncoding" => BaseEncoding::MacRoman,
                    Ok(_) => {
                        self.record(
                            PdfARule::Font,
                            Some(font_id),
                            "unsupported TrueType /BaseEncoding",
                        );
                        return Ok(());
                    }
                };
                let mut diffs = BTreeMap::new();
                if let Ok(diffs_obj) = enc_dict.get(b"Differences") {
                    let Ok(items) = self.pdf.dereference(diffs_obj).as_array() else {
                        self.record(
                            PdfARule::Font,
                            Some(font_id),
                            "malformed /Encoding /Differences array",
                        );
                        return Ok(());
                    };
                    let mut code = 0u16;
                    for item in items {
                        match item {
                            Object::Integer(n) if (0..=255).contains(n) => code = *n as u16,
                            Object::Name(name) if code <= 255 => {
                                diffs
                                    .insert(code as u8, String::from_utf8_lossy(name).into_owned());
                                code += 1;
                            }
                            _ => {
                                self.record(
                                    PdfARule::Font,
                                    Some(font_id),
                                    "malformed /Encoding /Differences array",
                                );
                                return Ok(());
                            }
                        }
                    }
                    if let Object::Reference(diffs_id) = diffs_obj {
                        self.accounted.insert(*diffs_id);
                    }
                }
                if enc_ok && let Object::Reference(enc_id) = enc_obj {
                    self.accounted.insert(*enc_id);
                }
                SimpleEncoding::Custom { base, diffs }
            }
        };
        if let Ok(tounicode) = dict.get(b"ToUnicode") {
            self.check_tounicode(font_id, tounicode)?;
        }
        let base_font = dict.get(b"BaseFont").and_then(Object::as_name).ok();
        if let Some(program) = self.check_font_descriptor(font_id, dict, base_font, true, false)? {
            self.validated_fonts.insert(
                font_id,
                ValidatedFont::new(FontKind::SimpleTrueType { program, encoding }),
            );
        }
        Ok(())
    }

    fn check_font_descriptor(
        &mut self,
        owner: ObjectId,
        font_dict: &Dictionary<'_>,
        expected_base: Option<&[u8]>,
        expect_truetype: bool,
        is_type0_cid2: bool,
    ) -> Result<Option<ParsedFont>> {
        let Ok(desc_id) = font_dict
            .get(b"FontDescriptor")
            .and_then(Object::as_reference)
        else {
            self.record(
                PdfARule::Font,
                Some(owner),
                "font missing indirect /FontDescriptor (font is not embedded)",
            );
            return Ok(None);
        };
        self.accounted.insert(desc_id);
        let Some(desc) = self.pdf.get_object(desc_id).ok().and_then(as_plain_dict) else {
            self.record(
                PdfARule::Font,
                Some(desc_id),
                "/FontDescriptor is not a dictionary",
            );
            return Ok(None);
        };
        for (k, v) in desc.iter() {
            let ok = match k {
                b"Type" => v.as_name().ok() == Some(b"FontDescriptor"),
                b"FontName" => matches!(v, Object::Name(_)),
                b"Flags" => self.check_value(v, |o| is_int_in(o, 0..=i64::from(u32::MAX))),
                b"FontBBox" => {
                    self.check_box_array(desc_id, k, v);
                    true
                }
                b"ItalicAngle" | b"Ascent" | b"Descent" | b"CapHeight" | b"StemV" | b"StemH"
                | b"XHeight" | b"Leading" | b"AvgWidth" | b"MaxWidth" | b"MissingWidth"
                | b"FontWeight" => self.check_value(v, is_finite_number),
                b"FontFamily" => self.check_value(v, |o| matches!(o, Object::String(..))),
                b"FontStretch" => self.check_value(v, |o| {
                    is_name_in(
                        o,
                        &[
                            b"UltraCondensed",
                            b"ExtraCondensed",
                            b"Condensed",
                            b"SemiCondensed",
                            b"Normal",
                            b"SemiExpanded",
                            b"Expanded",
                            b"ExtraExpanded",
                            b"UltraExpanded",
                        ],
                    )
                }),
                b"FontFile2" => expect_truetype,
                b"FontFile3" => !expect_truetype,
                b"CIDSet" => true,
                _ => {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(desc_id),
                        format!(
                            "disallowed FontDescriptor key /{}",
                            String::from_utf8_lossy(k)
                        ),
                    );
                    continue;
                }
            };
            if !ok {
                self.record_invalid_value(PdfARule::Font, Some(desc_id), "FontDescriptor", k);
            }
        }
        if let Ok(cidset_obj) = desc.get(b"CIDSet") {
            if let Ok(cidset_id) = cidset_obj.as_reference() {
                if let Ok(stream) = self.pdf.get_object(cidset_id).and_then(Object::as_stream) {
                    self.accounted.insert(cidset_id);
                    let mut keys_ok = true;
                    for (k, _) in stream.dict.iter() {
                        if !matches!(k, b"Filter" | b"Length") {
                            if matches!(k, b"F" | b"FFilter" | b"FDecodeParms") {
                                self.record(
                                    PdfARule::ExternalOrEmbeddedFile,
                                    Some(cidset_id),
                                    "/CIDSet stream must not reference external files",
                                );
                            } else if k == b"DecodeParms" {
                                self.record(
                                    PdfARule::StreamFilter,
                                    Some(cidset_id),
                                    "/CIDSet /DecodeParms is outside closed subset",
                                );
                            } else {
                                self.record(
                                    PdfARule::DisallowedConstruct,
                                    Some(cidset_id),
                                    format!(
                                        "disallowed /CIDSet stream key /{}",
                                        String::from_utf8_lossy(k)
                                    ),
                                );
                            }
                            keys_ok = false;
                        }
                    }
                    self.check_stream_lengths(cidset_id, stream, false);
                    if keys_ok && self.check_data_stream_filter(cidset_id, stream) {
                        self.decode_once(
                            cidset_id,
                            stream,
                            1 << 20,
                            PdfARule::Font,
                            "failed to decode /CIDSet stream",
                        )?;
                    }
                } else {
                    self.record(
                        PdfARule::Font,
                        Some(cidset_id),
                        "FontDescriptor /CIDSet must be a stream",
                    );
                }
            } else {
                self.record(
                    PdfARule::Font,
                    Some(desc_id),
                    "FontDescriptor /CIDSet must be an indirect stream",
                );
            }
        } else if self.profile == PdfAProfile::PdfA1b
            && self.mode == InspectMode::Full
            && is_type0_cid2
            && desc
                .get(b"FontName")
                .and_then(Object::as_name)
                .is_ok_and(has_subset_tag)
        {
            self.record(
                PdfARule::Font,
                Some(desc_id),
                "PDF/A-1 subset CID fonts require CIDSet",
            );
        }
        if let (Some(base), Ok(font_name)) = (
            expected_base,
            desc.get(b"FontName").and_then(Object::as_name),
        ) && base != font_name
        {
            self.record(
                PdfARule::Font,
                Some(desc_id),
                "FontDescriptor /FontName does not match /BaseFont",
            );
        }

        let file_key = if expect_truetype {
            b"FontFile2".as_slice()
        } else {
            b"FontFile3".as_slice()
        };
        let Ok(file_id) = desc.get(file_key).and_then(Object::as_reference) else {
            self.record(
                PdfARule::Font,
                Some(desc_id),
                if expect_truetype {
                    "FontDescriptor missing embedded /FontFile2 program"
                } else {
                    "FontDescriptor missing embedded /FontFile3 program"
                },
            );
            return Ok(None);
        };
        self.accounted.insert(file_id);
        let Ok(stream) = self.pdf.get_object(file_id).and_then(Object::as_stream) else {
            self.record(
                PdfARule::Font,
                Some(file_id),
                "embedded font program must be a stream",
            );
            return Ok(None);
        };
        for (k, _) in stream.dict.iter() {
            if !matches!(k, b"Filter" | b"Length" | b"Length1" | b"Subtype") {
                if matches!(k, b"F" | b"FFilter" | b"FDecodeParms") {
                    self.record(
                        PdfARule::ExternalOrEmbeddedFile,
                        Some(file_id),
                        "font program stream must not reference external files",
                    );
                } else if k == b"DecodeParms" {
                    self.record(
                        PdfARule::StreamFilter,
                        Some(file_id),
                        "font stream /DecodeParms is outside closed subset",
                    );
                } else {
                    self.record(
                        PdfARule::DisallowedConstruct,
                        Some(file_id),
                        format!("disallowed font stream key /{}", String::from_utf8_lossy(k)),
                    );
                }
                return Ok(None);
            }
        }
        self.check_stream_lengths(file_id, stream, true);
        if !self.check_data_stream_filter(file_id, stream) {
            return Ok(None);
        }
        if !expect_truetype
            && stream.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"CIDFontType0C")
        {
            self.record(
                PdfARule::Font,
                Some(file_id),
                "CIDFontType0 /FontFile3 must have /Subtype /CIDFontType0C",
            );
            return Ok(None);
        }

        if self.failed_font_programs.contains(&file_id) {
            return Ok(None);
        }
        let limit = MAX_FONT_BYTES.min(self.font_bytes_left);
        let bytes = match doc::decode_strict(stream, limit) {
            Ok(bytes) => bytes,
            Err(Error::Limit(what)) => return Err(Error::Limit(what)),
            Err(_) => {
                self.failed_font_programs.insert(file_id);
                self.debit_font(failed_flate_bytes(stream, limit))?;
                self.record(
                    PdfARule::Font,
                    Some(file_id),
                    "failed to decode embedded font program stream",
                );
                return Ok(None);
            }
        };
        self.debit_font(bytes.len())?;
        if bytes.starts_with(b"wOF") {
            self.record(
                PdfARule::Font,
                Some(file_id),
                format!(
                    "WOFF/WOFF2 container is not valid in {}",
                    self.profile.label()
                ),
            );
            return Ok(None);
        }
        let limits = FontLimits {
            max_input_bytes: MAX_FONT_BYTES,
            max_decompressed_bytes: MAX_FONT_BYTES,
            max_glyph_points: 8192,
            max_charstring_ops: 8192,
            max_composite_components: 256,
            ..FontLimits::default()
        };
        if expect_truetype {
            match Font::parse(&bytes, limits) {
                Ok(font) if font.outline_format() == OutlineFormat::TrueType => {
                    Ok(Some(ParsedFont::Sfnt(Box::new(font.into_owned()))))
                }
                Ok(_) => {
                    self.record(
                        PdfARule::Font,
                        Some(file_id),
                        "embedded TrueType /FontFile2 lacks valid TrueType glyf outlines",
                    );
                    Ok(None)
                }
                Err(_) => {
                    self.record(
                        PdfARule::Font,
                        Some(file_id),
                        "embedded TrueType font program failed to parse",
                    );
                    Ok(None)
                }
            }
        } else if let Ok(cff) = CffProgram::parse(bytes, limits) {
            Ok(Some(ParsedFont::Cff(Box::new(cff))))
        } else {
            self.record(
                PdfARule::Font,
                Some(file_id),
                "embedded CFF font program failed to parse",
            );
            Ok(None)
        }
    }

    /// Queues `children` for the reachable walk, flagging forbidden direct dictionaries.
    fn push_children<'o>(
        &mut self,
        owner: Option<ObjectId>,
        children: impl Iterator<Item = &'o Object<'o>>,
        pending: &mut Vec<(Option<ObjectId>, &'o Object<'o>)>,
    ) {
        for child in children {
            if let Object::Dictionary(d) = child
                && let Some((rule, detail)) = forbidden_direct_dict(d)
            {
                self.record(rule, owner, detail);
            }
            pending.push((owner, child));
        }
    }

    fn check_1b_object_limits(
        &mut self,
        owner: Option<ObjectId>,
        node: &Object<'_>,
        rule: PdfARule,
        reported: &mut BTreeSet<(Option<ObjectId>, u8)>,
    ) {
        let mut emit = |this: &mut Self, kind: u8, msg: &'static str| {
            if reported.insert((owner, kind)) {
                this.record(rule, owner, msg);
            }
        };
        match node {
            Object::Integer(n) => {
                if !(i64::from(i32::MIN)..=i64::from(i32::MAX)).contains(n) {
                    emit(self, 1, "PDF/A-1 integer exceeds 32-bit range");
                }
            }
            Object::Real(v) => {
                if !v.is_finite() || v.abs() > 32_767.0 {
                    emit(self, 2, "PDF/A-1 real number exceeds 32767");
                }
            }
            Object::String(bytes, _) => {
                if bytes.len() > 65_535 {
                    emit(self, 3, "PDF/A-1 string exceeds 65535 bytes");
                }
            }
            Object::Name(bytes) => {
                if bytes.len() > 127 {
                    emit(self, 4, "PDF/A-1 name exceeds 127 bytes");
                }
            }
            Object::Array(items) => {
                if items.len() > 8_191 {
                    emit(self, 5, "PDF/A-1 array exceeds 8191 entries");
                }
            }
            Object::Dictionary(dict) => {
                if dict.len() > 4_095 {
                    emit(self, 6, "PDF/A-1 dictionary exceeds 4095 entries");
                }
                if dict.iter().any(|(k, _)| k.len() > 127) {
                    emit(self, 4, "PDF/A-1 name exceeds 127 bytes");
                }
            }
            Object::Stream(stream) => {
                if stream.dict.len() > 4_095 {
                    emit(self, 6, "PDF/A-1 dictionary exceeds 4095 entries");
                }
                if stream.dict.iter().any(|(k, _)| k.len() > 127) {
                    emit(self, 4, "PDF/A-1 name exceeds 127 bytes");
                }
            }
            _ => {}
        }
    }

    fn check_1b_operand_tree(
        &mut self,
        owner: Option<ObjectId>,
        root: &Object<'_>,
        reported: &mut BTreeSet<(Option<ObjectId>, u8)>,
    ) {
        let mut stack = vec![root];
        let mut steps = 0usize;
        while let Some(node) = stack.pop() {
            steps += 1;
            if steps > 65_536 {
                break;
            }
            self.check_1b_object_limits(owner, node, PdfARule::Content, reported);
            match node {
                Object::Array(items) => stack.extend(items.iter()),
                Object::Dictionary(dict) => stack.extend(dict.iter().map(|(_, v)| v)),
                _ => {}
            }
        }
    }

    fn check_all_reachable_objects(&mut self) -> Result<()> {
        let mut reachable = BTreeSet::new();
        let mut pending: Vec<(Option<ObjectId>, &Object<'_>)> = Vec::new();
        let check_1b_limits = self.profile == PdfAProfile::PdfA1b && self.mode == InspectMode::Full;
        let mut reported_1b: BTreeSet<(Option<ObjectId>, u8)> = BTreeSet::new();
        for (key, value) in self.pdf.trailer.iter() {
            if !matches!(key, b"Prev" | b"XRefStm" | b"Size") {
                pending.push((None, value));
            }
        }
        let mut steps = 0usize;
        while let Some((owner, node)) = pending.pop() {
            steps += 1;
            if steps > MAX_GRAPH_STEPS {
                return Err(Error::Limit("reachable object walk"));
            }
            if check_1b_limits {
                self.check_1b_object_limits(
                    owner,
                    node,
                    PdfARule::DisallowedConstruct,
                    &mut reported_1b,
                );
            }
            match node {
                Object::Reference(id) => {
                    if reachable.insert(*id) {
                        if let Ok(target) = self.pdf.get_object(*id) {
                            pending.push((Some(*id), target));
                        } else {
                            self.record(
                                PdfARule::DisallowedConstruct,
                                Some(*id),
                                "dangling indirect reference",
                            );
                        }
                    }
                }
                Object::Array(items) => self.push_children(owner, items.iter(), &mut pending),
                Object::Dictionary(dict) => {
                    self.push_children(owner, dict.iter().map(|(_, v)| v), &mut pending);
                }
                Object::Stream(stream) => {
                    self.push_children(owner, stream.dict.iter().map(|(_, v)| v), &mut pending);
                }
                _ => {}
            }
        }

        for id in reachable {
            if self.accounted.contains(&id) {
                continue;
            }
            if let Ok(obj) = self.pdf.get_object(id) {
                if let Ok(stream) = obj.as_stream()
                    && (stream.dict.has_type(b"XRef") || stream.dict.has_type(b"ObjStm"))
                {
                    if self.profile == PdfAProfile::PdfA1b
                        && self.mode == InspectMode::Full
                        && !self.reported_xref_or_objstm
                    {
                        self.reported_xref_or_objstm = true;
                        self.record(
                            PdfARule::Header,
                            Some(id),
                            "object and cross-reference streams are forbidden in PDF/A-1",
                        );
                    }
                    continue;
                }
                let (rule, desc) = classify_unaccounted(obj, self.profile);
                self.record(rule, Some(id), desc);
            }
        }
        Ok(())
    }

    /// Whether a content stream of `page_id` already failed to decode.
    fn page_content_failed(&self, page_id: ObjectId) -> bool {
        let Some(contents) = self
            .pdf
            .get_object(page_id)
            .ok()
            .and_then(as_plain_dict)
            .and_then(|p| p.get(b"Contents").ok())
        else {
            return false;
        };
        let streams = match self.pdf.dereference(contents) {
            Object::Array(items) => items.as_slice(),
            _ => std::slice::from_ref(contents),
        };
        streams.iter().any(|s| {
            s.as_reference()
                .is_ok_and(|id| self.decoded_streams.get(&id) == Some(&None))
        })
    }

    fn check_content_streams(&mut self) -> Result<()> {
        let page_ids = self.pdf.page_ids();
        let page_count = page_ids.len();
        let mut font_ptr_to_id = BTreeMap::new();
        for (id, obj) in &self.pdf.objects {
            if let Object::Dictionary(dict) = obj
                && self.validated_fonts.contains_key(id)
            {
                font_ptr_to_id.insert(std::ptr::from_ref(dict), *id);
            }
        }

        let walk_budget = WalkBudget::default();
        let mut remaining_ops = MAX_WALK_OPS;
        let mut remaining_glyphs = MAX_GLYPH_CHECKS;
        for page_num in 1..=page_count {
            if page_ids
                .get(page_num - 1)
                .is_some_and(|&id| self.page_content_failed(id))
            {
                continue;
            }
            let page = match Page::from_id(self.pdf, page_ids[page_num - 1]) {
                Ok(p) => p,
                Err(pdfc_core::Error::Limit(what)) => return Err(Error::Limit(what)),
                Err(err) => {
                    self.record(
                        PdfARule::Content,
                        page_ids.get(page_num - 1).copied(),
                        format!("page {page_num} structure invalid: {err}"),
                    );
                    continue;
                }
            };

            let mut font_stack: Vec<Option<ObjectId>> = Vec::with_capacity(16);
            let mut current_font: Option<ObjectId> = None;
            let mut cs_stack: Vec<[bool; 2]> = Vec::with_capacity(16);
            let mut cs_valid = [true, true]; // [fill, stroke]
            let page_id = page_ids.get(page_num - 1).copied();
            let check_1b_content =
                self.profile == PdfAProfile::PdfA1b && self.mode == InspectMode::Full;
            let mut q_depth = 0usize;
            let mut reported_1b_content: BTreeSet<(Option<ObjectId>, u8)> = BTreeSet::new();

            let mut allow = |_: &Object<'_>| Ok(true);
            let walk_res = page.walk_with(
                &walk_budget,
                WalkOptions::default(),
                &mut allow,
                &mut |ctx, event| {
                    remaining_ops = remaining_ops
                        .checked_sub(1)
                        .ok_or(pdfc_core::Error::Limit("preflight operations"))?;
                    match event {
                        Event::Save => {
                            font_stack.push(current_font);
                            cs_stack.push(cs_valid);
                            q_depth += 1;
                            if check_1b_content
                                && q_depth > 28
                                && reported_1b_content.insert((page_id, 7))
                            {
                                self.record(
                                    PdfARule::Content,
                                    page_id,
                                    "PDF/A-1 graphics state nesting exceeds 28",
                                );
                            }
                        }
                        Event::Begin(_) => {
                            font_stack.push(current_font);
                            cs_stack.push(cs_valid);
                        }
                        Event::Restore => {
                            q_depth = q_depth.saturating_sub(1);
                            current_font = font_stack.pop().flatten();
                            cs_valid = cs_stack.pop().unwrap_or([true, true]);
                        }
                        Event::End => {
                            current_font = font_stack.pop().flatten();
                            cs_valid = cs_stack.pop().unwrap_or([true, true]);
                        }
                        Event::Image(_) => {}
                        Event::Op(op) => {
                            let k = op.operator.as_slice();
                            let a = op.operands.as_slice();
                            if check_1b_content {
                                for operand in a {
                                    self.check_1b_operand_tree(
                                        page_id,
                                        operand,
                                        &mut reported_1b_content,
                                    );
                                }
                            }
                            match k {
                                b"k" | b"K" => {
                                    self.record(
                                    PdfARule::ColorSpace,
                                    None,
                                    "DeviceCMYK operator k/K is forbidden with RGB OutputIntent",
                                );
                                }
                                b"cs" | b"CS" => {
                                    let slot = usize::from(k == b"CS");
                                    let ok = a.first().and_then(|o| o.as_name().ok()).is_some_and(
                                        |name| match name {
                                            b"DeviceRGB" | b"DeviceGray" => true,
                                            b"DeviceCMYK" | b"Pattern" => false,
                                            other => ctx
                                                .resource(b"ColorSpace", other)
                                                .is_some_and(|cs| match cs {
                                                    Object::Name(n) => {
                                                        n == b"DeviceRGB" || n == b"DeviceGray"
                                                    }
                                                    Object::Array(items) => {
                                                        items.len() == 2
                                                            && items[0].as_name().ok()
                                                                == Some(b"ICCBased")
                                                            && items[1].as_reference().is_ok_and(
                                                                |id| {
                                                                    self.validated_iccs
                                                                        .contains(&id)
                                                                },
                                                            )
                                                    }
                                                    _ => false,
                                                }),
                                        },
                                    );
                                    cs_valid[slot] = ok;
                                    if !ok {
                                        self.record(
                                            PdfARule::ColorSpace,
                                            None,
                                            "content selects disallowed color space",
                                        );
                                    }
                                }
                                b"g" | b"rg" => cs_valid[0] = true,
                                b"G" | b"RG" => cs_valid[1] = true,
                                b"sc" | b"scn" => {
                                    if !cs_valid[0]
                                        || a.iter().any(|o| matches!(o, Object::Name(_)))
                                    {
                                        self.record(
                                            PdfARule::ColorSpace,
                                            None,
                                            "invalid fill color operand or pattern color",
                                        );
                                    }
                                }
                                b"SC" | b"SCN" => {
                                    if !cs_valid[1]
                                        || a.iter().any(|o| matches!(o, Object::Name(_)))
                                    {
                                        self.record(
                                            PdfARule::ColorSpace,
                                            None,
                                            "invalid stroke color operand or pattern color",
                                        );
                                    }
                                }
                                b"sh" => {
                                    self.record(
                                        PdfARule::DisallowedConstruct,
                                        None,
                                        format!(
                                            "shading operator sh is outside closed {} subset",
                                            self.profile.label()
                                        ),
                                    );
                                }
                                b"ri" => {
                                    if !a.first().is_some_and(is_valid_rendering_intent) {
                                        self.record(
                                            PdfARule::ColorSpace,
                                            None,
                                            "invalid rendering intent in ri operator",
                                        );
                                    }
                                }
                                b"BX" | b"EX" => {
                                    self.record(
                                    PdfARule::Content,
                                    None,
                                    format!(
                                        "compatibility section BX/EX is outside closed {} subset",
                                        self.profile.label()
                                    ),
                                );
                                }
                                b"BDC" => {
                                    if a.first().and_then(|o| o.as_name().ok()) == Some(b"OC") {
                                        self.record(
                                            PdfARule::DisallowedConstruct,
                                            None,
                                            "optional content BDC /OC is outside closed subset",
                                        );
                                    }
                                }
                                b"gs" => {
                                    let exists = a
                                        .first()
                                        .and_then(|o| o.as_name().ok())
                                        .and_then(|name| ctx.resource(b"ExtGState", name))
                                        .is_some();
                                    if !exists {
                                        self.record(
                                            PdfARule::Content,
                                            None,
                                            "gs references missing ExtGState resource",
                                        );
                                    }
                                }
                                b"BI" => {
                                    self.check_inline_image(a);
                                }
                                b"Tf" => {
                                    current_font = a
                                        .first()
                                        .and_then(|o| o.as_name().ok())
                                        .and_then(|name| ctx.resource(b"Font", name))
                                        .and_then(as_plain_dict)
                                        .and_then(|dict| {
                                            font_ptr_to_id.get(&std::ptr::from_ref(dict)).copied()
                                        });
                                    if current_font.is_none() {
                                        self.record(
                                            PdfARule::Font,
                                            None,
                                            "Tf references missing or non-embedded font",
                                        );
                                    }
                                }
                                b"Tj" | b"'" => {
                                    if let Some(Ok(text_bytes)) = a.first().map(Object::as_str) {
                                        self.check_rendered_text(
                                            current_font,
                                            text_bytes,
                                            &mut remaining_glyphs,
                                        )?;
                                    }
                                }
                                b"\"" => {
                                    if let Some(Ok(text_bytes)) = a.get(2).map(Object::as_str) {
                                        self.check_rendered_text(
                                            current_font,
                                            text_bytes,
                                            &mut remaining_glyphs,
                                        )?;
                                    }
                                }
                                b"TJ" => {
                                    if let Some(Ok(items)) = a.first().map(Object::as_array) {
                                        for item in items {
                                            if let Ok(text_bytes) = item.as_str() {
                                                self.check_rendered_text(
                                                    current_font,
                                                    text_bytes,
                                                    &mut remaining_glyphs,
                                                )?;
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    Ok(())
                },
            );
            match walk_res {
                Ok(()) => {}
                Err(pdfc_core::Error::Limit(what)) => return Err(Error::Limit(what)),
                Err(err) => self.record(
                    PdfARule::Content,
                    page_ids.get(page_num - 1).copied(),
                    format!("page {page_num} content stream error: {err}"),
                ),
            }
        }
        Ok(())
    }

    fn check_rendered_text(
        &mut self,
        font_id: Option<ObjectId>,
        text_bytes: &[u8],
        remaining_glyphs: &mut u32,
    ) -> pdfc_core::Result<()> {
        let Some(id) = font_id else {
            self.record(
                PdfARule::Font,
                None,
                "text rendered without an active embedded font",
            );
            return Ok(());
        };
        let check = {
            let Some(font) = self.validated_fonts.get_mut(&id) else {
                self.record(
                    PdfARule::Font,
                    Some(id),
                    "text rendered with unvalidated font",
                );
                return Ok(());
            };
            font.check_text_bytes(text_bytes, remaining_glyphs)
        };
        match check {
            Ok(()) => Ok(()),
            Err(GlyphCheckError::Invalid(reason)) => {
                self.record(PdfARule::Font, Some(id), reason);
                Ok(())
            }
            Err(GlyphCheckError::Limit(what)) => Err(pdfc_core::Error::Limit(what)),
        }
    }

    fn check_inline_image(&mut self, operands: &[Object<'_>]) {
        let Some(dict) = operands.first().and_then(as_plain_dict) else {
            self.record(PdfARule::Content, None, "malformed inline image");
            return;
        };
        for key in [b"ColorSpace".as_slice(), b"CS"] {
            if let Ok(cs) = dict.get(key) {
                let allowed = cs
                    .as_name()
                    .is_ok_and(|n| matches!(n, b"DeviceGray" | b"G" | b"DeviceRGB" | b"RGB"));
                if !allowed {
                    self.record(
                        PdfARule::ColorSpace,
                        None,
                        "inline image color space outside RGB/Gray subset",
                    );
                }
            }
        }
        for key in [b"Filter".as_slice(), b"F"] {
            if let Ok(f) = dict.get(key) {
                let allowed = f
                    .as_name()
                    .is_ok_and(|n| matches!(n, b"FlateDecode" | b"Fl" | b"DCTDecode" | b"DCT"));
                if !allowed {
                    self.record(
                        PdfARule::StreamFilter,
                        None,
                        format!(
                            "inline image filter outside closed {} subset",
                            self.profile.label()
                        ),
                    );
                }
            }
        }
        for key in [b"Interpolate".as_slice(), b"I"] {
            if dict.has(key) && dict.get(key).and_then(Object::as_bool).ok() != Some(false) {
                self.record(
                    PdfARule::DisallowedConstruct,
                    None,
                    "inline image /Interpolate must be false",
                );
            }
        }
        if dict.has(b"DecodeParms") || dict.has(b"DP") {
            self.record(
                PdfARule::StreamFilter,
                None,
                "inline image /DecodeParms is outside closed subset",
            );
        }
        if let Ok(intent) = dict.get(b"Intent")
            && !is_valid_rendering_intent(intent)
        {
            self.record(
                PdfARule::ColorSpace,
                None,
                "invalid rendering intent in inline image /Intent",
            );
        }
    }
}

/// DEFLATE emits at most 258 bytes per two input bits.
const MAX_FLATE_EXPANSION: usize = 1032;

/// Most bytes a failed `decode_strict` of `stream` under `limit` can have produced.
fn failed_flate_bytes(stream: &Stream<'_>, limit: usize) -> usize {
    stream
        .content
        .len()
        .saturating_mul(MAX_FLATE_EXPANSION)
        .min(limit)
}

/// The dictionary `obj` holds, if it is a dictionary and not a stream.
fn as_plain_dict<'s, 'a>(obj: &'s Object<'a>) -> Option<&'s Dictionary<'a>> {
    match obj {
        Object::Dictionary(dict) => Some(dict),
        _ => None,
    }
}

/// Most entries in an `ExtGState` `/D` dash array.
const MAX_DASH_ITEMS: usize = 256;

fn is_finite_number(o: &Object<'_>) -> bool {
    o.as_f64().is_ok_and(f64::is_finite)
}

fn is_non_negative_number(o: &Object<'_>) -> bool {
    o.as_f64().is_ok_and(|n| n.is_finite() && n >= 0.0)
}

fn is_int_in(o: &Object<'_>, range: std::ops::RangeInclusive<i64>) -> bool {
    o.as_i64().is_ok_and(|n| range.contains(&n))
}

fn is_name_in(o: &Object<'_>, names: &[&[u8]]) -> bool {
    o.as_name().is_ok_and(|n| names.contains(&n))
}

fn is_number_array(o: &Object<'_>, len: usize) -> bool {
    o.as_array()
        .is_ok_and(|items| items.len() == len && items.iter().all(is_finite_number))
}

fn is_rotation(o: &Object<'_>) -> bool {
    o.as_i64().is_ok_and(|n| n % 90 == 0)
}

fn is_dash(o: &Object<'_>) -> bool {
    o.as_array().is_ok_and(|d| {
        d.len() == 2
            && is_finite_number(&d[1])
            && d[0]
                .as_array()
                .is_ok_and(|a| a.len() <= MAX_DASH_ITEMS && a.iter().all(is_non_negative_number))
    })
}

/// Rule for a direct dictionary that is never valid inside the closed subset.
fn forbidden_direct_dict(d: &Dictionary<'_>) -> Option<(PdfARule, &'static str)> {
    const ACTIONS: &[&[u8]] = &[
        b"JavaScript",
        b"Launch",
        b"URI",
        b"SubmitForm",
        b"ImportData",
        b"ResetForm",
        b"GoTo",
        b"GoToR",
        b"GoToE",
        b"Hide",
        b"Named",
        b"Rendition",
        b"Sound",
        b"Movie",
        b"SetOCGState",
        b"Trans",
        b"GoTo3DView",
        b"Thread",
    ];
    if d.has_type(b"Action") || d.get(b"S").is_ok_and(|s| is_name_in(s, ACTIONS)) {
        Some((PdfARule::Action, "direct action dictionary is forbidden"))
    } else if d.has_type(b"Annot") {
        Some((
            PdfARule::Annotation,
            "direct annotation dictionary is outside closed subset",
        ))
    } else if d.has_type(b"Filespec") || d.has_type(b"EmbeddedFile") {
        Some((
            PdfARule::ExternalOrEmbeddedFile,
            "direct file specification is outside closed subset",
        ))
    } else {
        None
    }
}

fn is_valid_rendering_intent(obj: &Object<'_>) -> bool {
    obj.as_name().is_ok_and(|name| {
        matches!(
            name,
            b"AbsoluteColorimetric" | b"RelativeColorimetric" | b"Saturation" | b"Perceptual"
        )
    })
}

fn classify_unaccounted(obj: &Object<'_>, profile: PdfAProfile) -> (PdfARule, String) {
    let label = profile.label();
    let dict = match obj {
        Object::Dictionary(d) => Some(d),
        Object::Stream(s) => Some(&s.dict),
        _ => None,
    };
    if let Some(d) = dict {
        if d.has_type(b"Action") || d.has(b"JS") || d.has(b"URI") || d.has(b"Launch") {
            return (
                PdfARule::Action,
                "reachable action object is forbidden".into(),
            );
        }
        if d.has_type(b"Annot") {
            return (
                PdfARule::Annotation,
                "reachable annotation object is outside closed subset".into(),
            );
        }
        if d.has_type(b"Filespec") || d.has_type(b"EmbeddedFile") || d.has(b"EF") || d.has(b"F") {
            return (
                PdfARule::ExternalOrEmbeddedFile,
                "reachable file specification or embedded file is outside closed subset".into(),
            );
        }
        if d.has_type(b"Group") || d.has(b"SMask") {
            return (
                PdfARule::Transparency,
                "reachable transparency object is outside closed subset".into(),
            );
        }
        if let Ok(t) = d.get(b"Type").and_then(Object::as_name) {
            return (
                PdfARule::DisallowedConstruct,
                format!(
                    "reachable object of type /{} is outside closed {label} allowlist",
                    String::from_utf8_lossy(t)
                ),
            );
        }
    }
    (
        PdfARule::DisallowedConstruct,
        format!("reachable object is outside closed {label} allowlist"),
    )
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Build a minimal CID-keyed CFF 1.0 font with a format-0 charset mapping
    /// each non-.notdef glyph to the corresponding CID in `cids`.
    fn minimal_cff(charstrings: &[&[u8]], cids: &[u16]) -> Vec<u8> {
        fn index(items: &[&[u8]]) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&(items.len() as u16).to_be_bytes());
            if items.is_empty() {
                return out;
            }
            out.push(4); // offSize = 4
            let mut off = 1u32;
            out.extend_from_slice(&off.to_be_bytes());
            for item in items {
                off += item.len() as u32;
                out.extend_from_slice(&off.to_be_bytes());
            }
            for item in items {
                out.extend_from_slice(item);
            }
            out
        }
        fn dict_int5(out: &mut Vec<u8>, v: i32) {
            out.push(29);
            out.extend_from_slice(&v.to_be_bytes());
        }

        let header = [1u8, 0, 4, 4];
        let names = index(&[b"Test"]);
        let strings = index(&[b"Adobe", b"Identity"]);
        let gsubrs = index(&[]);
        // Top DICT: ROS (391 392 0 12 30), charset (15), CharStrings (17),
        // FDArray (12 36), FDSelect (12 37).
        let top_len = (5 * 3 + 2) + (5 + 1) * 2 + (5 + 2) * 2;
        let top_index_len = 2 + 1 + 8 + top_len;
        let charset_at = header.len() + names.len() + top_index_len + strings.len() + gsubrs.len();
        let mut charset = vec![0u8]; // format 0
        for &cid in cids {
            charset.extend_from_slice(&cid.to_be_bytes());
        }
        let charstrings_at = charset_at + charset.len();
        let cs_index = index(charstrings);
        let fdselect_at = charstrings_at + cs_index.len();
        // Format 3 FDSelect: format(3), nRanges(1), first(0), fd(0), sentinel(num_glyphs)
        let mut fdselect = vec![3u8, 0, 1, 0, 0, 0];
        fdselect.extend_from_slice(&(charstrings.len() as u16).to_be_bytes());
        let fdarray_at = fdselect_at + fdselect.len();
        // One Font DICT pointing to a 0-length Private DICT.
        let mut fd = Vec::new();
        dict_int5(&mut fd, 0);
        dict_int5(&mut fd, 0);
        fd.push(18);
        let fdarray = index(&[&fd]);

        let mut top = Vec::new();
        dict_int5(&mut top, 391);
        dict_int5(&mut top, 392);
        dict_int5(&mut top, 0);
        top.extend_from_slice(&[12, 30]); // ROS
        dict_int5(&mut top, charset_at as i32);
        top.push(15); // charset
        dict_int5(&mut top, charstrings_at as i32);
        top.push(17); // CharStrings
        dict_int5(&mut top, fdarray_at as i32);
        top.extend_from_slice(&[12, 36]); // FDArray
        dict_int5(&mut top, fdselect_at as i32);
        top.extend_from_slice(&[12, 37]); // FDSelect
        assert_eq!(top.len(), top_len);

        let mut out = Vec::new();
        out.extend_from_slice(&header);
        out.extend_from_slice(&names);
        out.extend_from_slice(&index(&[&top]));
        out.extend_from_slice(&strings);
        out.extend_from_slice(&gsubrs);
        assert_eq!(out.len(), charset_at);
        out.extend_from_slice(&charset);
        out.extend_from_slice(&cs_index);
        assert_eq!(out.len(), fdselect_at);
        out.extend_from_slice(&fdselect);
        assert_eq!(out.len(), fdarray_at);
        out.extend_from_slice(&fdarray);
        out
    }

    #[test]
    fn meg_121_type0_cid0_checks_cid_cache_before_cff_charset_scan() {
        // GID 0 = .notdef (endchar), GID 1 = CID 500 (endchar).
        let cff_bytes = minimal_cff(&[&[14], &[14]], &[500]);
        let cff = CffProgram::parse(cff_bytes, FontLimits::default()).unwrap();
        let mut font = ValidatedFont::new(FontKind::Type0Cid0 {
            program: ParsedFont::Cff(Box::new(cff)),
        });

        let mut remaining = 100;
        let cid_500 = 500u16.to_be_bytes();
        font.check_text_bytes(&cid_500, &mut remaining).unwrap();
        assert!(
            font.checked_glyphs.contains(&500),
            "Type0Cid0 cache must be keyed by CID (500), not GID (1)"
        );

        // Pre-populating an unmapped CID in checked_glyphs must short-circuit
        // before calling cff.glyph() (which scans the charset).
        font.checked_glyphs.insert(0xFFFE);
        let unmapped = 0xFFFEu16.to_be_bytes();
        assert!(
            font.check_text_bytes(&unmapped, &mut remaining).is_ok(),
            "cached CID must bypass cff.glyph() charset scan"
        );
    }

    #[test]
    fn meg_122_failed_glyph_outlines_are_cached() {
        // GID 0 = .notdef (endchar), GID 1 = CID 500 (valid endchar),
        // GID 2 = CID 501 (invalid charstring: truncated 5-byte int / bad op).
        let cff_bytes = minimal_cff(&[&[14], &[14], &[255]], &[500, 501]);
        let cff = CffProgram::parse(cff_bytes, FontLimits::default()).unwrap();
        let mut font = ValidatedFont::new(FontKind::Type0Cid0 {
            program: ParsedFont::Cff(Box::new(cff)),
        });

        let mut remaining = 100;
        // 1. Failing outline is cached in failed_glyphs.
        let bad_cid = 501u16.to_be_bytes();
        let err = font.check_text_bytes(&bad_cid, &mut remaining).unwrap_err();
        assert!(matches!(
            err,
            GlyphCheckError::Invalid("embedded CFF glyph outline failed")
        ));
        assert_eq!(
            font.failed_glyphs.get(&501),
            Some(&"embedded CFF glyph outline failed")
        );
        // Repeated check returns the cached error.
        let err2 = font.check_text_bytes(&bad_cid, &mut remaining).unwrap_err();
        assert!(matches!(
            err2,
            GlyphCheckError::Invalid("embedded CFF glyph outline failed")
        ));

        // 2. Missing CID is also cached in failed_glyphs so charset scan is not repeated.
        let missing_cid = 0xFFFEu16.to_be_bytes();
        let err = font
            .check_text_bytes(&missing_cid, &mut remaining)
            .unwrap_err();
        assert!(matches!(
            err,
            GlyphCheckError::Invalid("missing CID glyph in embedded CFF font")
        ));
        assert_eq!(
            font.failed_glyphs.get(&0xFFFE),
            Some(&"missing CID glyph in embedded CFF font")
        );

        // 3. Pre-populating failed_glyphs for a valid CID short-circuits before outlining.
        font.failed_glyphs.insert(500, "cached failure");
        let valid_cid = 500u16.to_be_bytes();
        let err = font
            .check_text_bytes(&valid_cid, &mut remaining)
            .unwrap_err();
        assert!(matches!(err, GlyphCheckError::Invalid("cached failure")));
    }

    #[test]
    fn meg_137_archive_pages_debits_icc_and_xmp_bytes() {
        const ICC_V2: &[u8] = include_bytes!("../../pdfc-color/tests/data/v2.icc");
        let xmp = pdfa_2b_xmp(Some("ByteCap"), None);
        let xmp_bytes = prepare_xmp(PdfAProfile::PdfA2b, &xmp).unwrap();
        let compressed_icc = pdfc_flate::zlib_compress(ICC_V2, 6);

        // Minimal 1-page 10x10 blank PDF.
        let mut pdf = Document::with_version("1.4");
        let pages_id = pdf.new_object_id();
        let page_id = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(pages_id)),
            (
                "MediaBox",
                Object::Array(vec![0.into(), 0.into(), 10.into(), 10.into()]),
            ),
        ]));
        pdf.objects.insert(
            pages_id,
            Object::Dictionary(Dictionary::from_iter([
                ("Type", Object::name("Pages")),
                ("Count", Object::Integer(1)),
                ("Kids", Object::Array(vec![Object::Reference(page_id)])),
            ])),
        );
        let catalog_id = pdf.add_object(Dictionary::from_iter([
            ("Type", Object::name("Catalog")),
            ("Pages", Object::Reference(pages_id)),
        ]));
        pdf.trailer.set("Root", Object::Reference(catalog_id));
        let input = pdf.save();

        // Measure the exact compressed image byte length for this 10x10 page at 72 DPI.
        let compressed_img = pdfc_flate::zlib_compress(&vec![255u8; 10 * 10 * 3], 6);
        let exact_cap = compressed_icc.len() + xmp_bytes.len() + compressed_img.len();

        // Exact cap passes.
        assert!(
            archive_pages_with_byte_cap(&input, PdfAProfile::PdfA2b, 72, ICC_V2, &xmp, exact_cap)
                .is_ok()
        );

        // One byte below exact cap fails because ICC + XMP are debited from remaining_bytes.
        assert!(matches!(
            archive_pages_with_byte_cap(
                &input,
                PdfAProfile::PdfA2b,
                72,
                ICC_V2,
                &xmp,
                exact_cap - 1
            ),
            Err(Error::Limit("archive output bytes"))
        ));

        // Cap smaller than ICC + XMP alone fails up front.
        assert!(matches!(
            archive_pages_with_byte_cap(
                &input,
                PdfAProfile::PdfA2b,
                72,
                ICC_V2,
                &xmp,
                compressed_icc.len() + xmp_bytes.len() - 1
            ),
            Err(Error::Limit("archive output bytes"))
        ));
    }
}
