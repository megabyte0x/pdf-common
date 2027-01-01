//! PDF/A: what to ask for, what a check finds, and the color profile that a
//! file for archives has to carry.

use std::sync::Arc;
use std::time::Duration;

use pdfc_compress::{PdfAProfile, PdfARule};
use pdfc_core::{Dictionary, Document, Object, Stream};
use pyo3::prelude::*;

use crate::failure::{Failure, Outcome};

/// The profile for a level named in Python.
pub(crate) fn profile(level: &str) -> Outcome<PdfAProfile> {
    match level {
        "1b" => Ok(PdfAProfile::PdfA1b),
        "2b" => Ok(PdfAProfile::PdfA2b),
        "3b" => Ok(PdfAProfile::PdfA3b),
        other => Err(Failure::Value(format!(
            "level is \"1b\", \"2b\" or \"3b\", not {other:?}"
        ))),
    }
}

/// One thing that keeps a file from being PDF/A.
#[pyclass(module = "pdfc", frozen, get_all)]
pub(crate) struct PdfaFinding {
    /// What kind of rule it breaks.
    rule: &'static str,
    /// What is wrong.
    detail: String,
    /// The number of the PDF object it is about, where there is one.
    object: Option<u32>,
}

#[pymethods]
impl PdfaFinding {
    fn __repr__(&self) -> String {
        format!("<pdfc.PdfaFinding {}: {}>", self.rule, self.detail)
    }
}

impl From<pdfc_compress::PdfAFinding> for PdfaFinding {
    fn from(finding: pdfc_compress::PdfAFinding) -> Self {
        let rule = match finding.rule {
            PdfARule::Header => "header",
            PdfARule::Encryption => "encryption",
            PdfARule::FileId => "file-id",
            PdfARule::Metadata => "metadata",
            PdfARule::OutputIntent => "output-intent",
            PdfARule::DisallowedConstruct => "disallowed-construct",
            PdfARule::Action => "action",
            PdfARule::ExternalOrEmbeddedFile => "external-or-embedded-file",
            PdfARule::Annotation => "annotation",
            PdfARule::StreamFilter => "stream-filter",
            PdfARule::ColorSpace => "color-space",
            PdfARule::Transparency => "transparency",
            PdfARule::Font => "font",
            PdfARule::Content => "content",
        };
        Self {
            rule,
            detail: finding.detail,
            object: finding.object.map(|(number, _)| number),
        }
    }
}

/// Largest picture of a page, and of all pages together, in pixels. These
/// are the limits of `pdfc-compress`, which decodes every picture again to
/// check the result; here they keep us from drawing in vain.
const PAGE_PIXELS_MAX: u64 = 16_000_000;
const DOCUMENT_PIXELS_MAX: u64 = 40_000_000;
/// Longest time to draw one page.
const PAGE_TIME_MAX: Duration = Duration::from_secs(60);

/// A PDF with a picture of every page, for documents whose pages can't be
/// PDF/A as they are. `pdfc_compress::archive_pages_as` does this too, but
/// draws only pages with embedded fonts.
pub(crate) fn picture_pdf(
    viewer: &Arc<pdfc_view::Document>,
    page_count: usize,
    dpi: u16,
) -> Outcome<Vec<u8>> {
    let scale = f64::from(dpi) / 72.0;
    let mut pages = Vec::with_capacity(page_count);
    let mut pixels_left = DOCUMENT_PIXELS_MAX;
    for number in 1..=page_count {
        let page = viewer.page(number)?;
        let (width_pt, height_pt) = page.size();
        let [width, height] =
            [width_pt, height_pt].map(|side| (side * scale).round().max(1.0) as u32);
        let pixels = u64::from(width) * u64::from(height);
        pixels_left = pixels_left
            .checked_sub(pixels)
            .filter(|_| pixels <= PAGE_PIXELS_MAX)
            .ok_or_else(|| {
                Failure::Limit(format!(
                    "{PAGE_PIXELS_MAX} pixels for a page and {DOCUMENT_PIXELS_MAX} for all; \
                     use a lower rasterize_dpi, or split the PDF first"
                ))
            })?;
        pages.push((page, width, height));
    }

    let options = pdfc_view::RenderOptions {
        time_limit: Some(PAGE_TIME_MAX),
        ..pdfc_view::RenderOptions::default()
    };
    let mut out = Document::with_version("1.4");
    let tree = out.new_object_id();
    let mut kids = Vec::with_capacity(pages.len());
    for (page, width, height) in pages {
        let mut bitmap = pdfc_view::Bitmap {
            width,
            height,
            rgb: Vec::new(),
        };
        if !viewer.render_in_time(&page, &mut bitmap, &options)? {
            return Err(Failure::Limit("time to draw a page".to_owned()));
        }
        let picture = out.add_object(Stream::new(
            Dictionary::from_iter([
                ("Type", Object::name("XObject")),
                ("Subtype", Object::name("Image")),
                ("Width", Object::from(width)),
                ("Height", Object::from(height)),
                ("ColorSpace", Object::name("DeviceRGB")),
                ("BitsPerComponent", Object::Integer(8)),
                ("Filter", Object::name("FlateDecode")),
            ]),
            pdfc_flate::zlib_compress(&bitmap.rgb, 6),
        ));
        let (width_pt, height_pt) = page.size();
        let paint = format!("q {width_pt:.4} 0 0 {height_pt:.4} 0 0 cm /Page Do Q\n");
        let contents = out.add_object(Stream::new(Dictionary::new(), paint.into_bytes()));
        let pictures = Dictionary::from_iter([("Page", Object::Reference(picture))]);
        let resources = Dictionary::from_iter([("XObject", Object::Dictionary(pictures))]);
        let sides = [0.0, 0.0, width_pt, height_pt].map(Object::Real);
        let page = out.add_object(Dictionary::from_iter([
            ("Type", Object::name("Page")),
            ("Parent", Object::Reference(tree)),
            ("MediaBox", Object::Array(sides.to_vec())),
            ("Resources", Object::Dictionary(resources)),
            ("Contents", Object::Reference(contents)),
        ]));
        kids.push(Object::Reference(page));
    }
    let root = Dictionary::from_iter([
        ("Type", Object::name("Pages")),
        ("Count", Object::from(kids.len())),
        ("Kids", Object::Array(kids)),
    ]);
    out.objects.insert(tree, Object::Dictionary(root));
    let catalog = out.add_object(Dictionary::from_iter([
        ("Type", Object::name("Catalog")),
        ("Pages", Object::Reference(tree)),
    ]));
    out.trailer.set("Root", Object::Reference(catalog));
    Ok(out.save())
}

const HEADER_BYTES: usize = 128;
/// Steps of the brightness curve.
const CURVE_STEPS: u16 = 1024;
/// White and the three primaries of sRGB, adapted to D50 as ICC profiles
/// want them, in 1/65536 (IEC 61966-2-1 with the Bradford adaptation).
const WHITE: [u32; 3] = [0xF6D6, 0x1_0000, 0xD32D];
const RED: [u32; 3] = [0x6FA2, 0x38F5, 0x0390];
const GREEN: [u32; 3] = [0x6299, 0xB785, 0x18DA];
const BLUE: [u32; 3] = [0x24A0, 0x0F84, 0xB6CF];

/// An sRGB profile, version 2.1, which PDF/A-1 to PDF/A-3 all take.
pub(crate) fn srgb_profile() -> Vec<u8> {
    let xyz = |value: [u32; 3]| {
        let mut data = b"XYZ \0\0\0\0".to_vec();
        for part in value {
            data.extend(part.to_be_bytes());
        }
        data
    };
    let mut text = b"text\0\0\0\0".to_vec();
    text.extend(b"No copyright, use freely\0");
    let name = b"sRGB\0";
    let mut description = b"desc\0\0\0\0".to_vec();
    description.extend((name.len() as u32).to_be_bytes());
    description.extend(name);
    // No Unicode name (two numbers) and no Macintosh name (a script code, a
    // length and 67 bytes).
    description.extend([0; 8 + 3 + 67]);
    let mut curve = b"curv\0\0\0\0".to_vec();
    curve.extend(u32::from(CURVE_STEPS).to_be_bytes());
    for step in 0..CURVE_STEPS {
        let value = f64::from(step) / f64::from(CURVE_STEPS - 1);
        let linear = if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        };
        curve.extend(((linear * 65535.0).round() as u16).to_be_bytes());
    }

    // The three curves are one and the same.
    let values = [
        description,
        text,
        xyz(WHITE),
        xyz(RED),
        xyz(GREEN),
        xyz(BLUE),
        curve,
    ];
    let names: [(&[u8; 4], usize); 9] = [
        (b"desc", 0),
        (b"cprt", 1),
        (b"wtpt", 2),
        (b"rXYZ", 3),
        (b"gXYZ", 4),
        (b"bXYZ", 5),
        (b"rTRC", 6),
        (b"gTRC", 6),
        (b"bTRC", 6),
    ];
    let mut places = Vec::with_capacity(values.len());
    let mut body = Vec::new();
    let start = HEADER_BYTES + 4 + names.len() * 12;
    for value in &values {
        places.push((start + body.len(), value.len()));
        body.extend(value);
        // Every value begins at a multiple of 4.
        body.resize(body.len().next_multiple_of(4), 0);
    }

    let mut profile = vec![0; HEADER_BYTES];
    profile[..4].copy_from_slice(&((start + body.len()) as u32).to_be_bytes());
    profile[8..12].copy_from_slice(&0x0210_0000_u32.to_be_bytes());
    profile[12..24].copy_from_slice(b"mntrRGB XYZ ");
    // The day the profile was made: year, month and day.
    for (at, part) in [(24, 2027_u16), (26, 1), (28, 1)] {
        profile[at..at + 2].copy_from_slice(&part.to_be_bytes());
    }
    profile[36..40].copy_from_slice(b"acsp");
    for (at, part) in [(68, WHITE[0]), (72, WHITE[1]), (76, WHITE[2])] {
        profile[at..at + 4].copy_from_slice(&part.to_be_bytes());
    }
    profile.extend((names.len() as u32).to_be_bytes());
    for (name, value) in names {
        let (offset, length) = places[value];
        profile.extend(name);
        profile.extend((offset as u32).to_be_bytes());
        profile.extend((length as u32).to_be_bytes());
    }
    assert_eq!(profile.len(), start);
    profile.extend(body);
    profile
}
