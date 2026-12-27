//! Bounded conversion of UTF-8 OOXML packages (DOCX, XLSX, PPTX) to searchable PDF.
//!
//! Use [`convert`] for standard-14 `WinAnsi` conversion with default [`Limits`], or
//! [`convert_with`] to supply custom TrueType/OpenType [`Fonts`] and explicit
//! resource [`Limits`].
//!
//! # Examples
//!
//! ```
//! use pdfc_office::{Fonts, Limits, convert_with};
//!
//! let limits = Limits {
//!     max_pages: 100,
//!     ..Limits::DEFAULT
//! };
//! // Invalid packages fail cleanly rather than panicking.
//! assert!(convert_with(b"not a zip", &Fonts::new(), limits).is_err());
//! ```
mod charts;
mod color;
mod image;
mod numfmt;
mod sheets;
mod slides;
mod text;
mod word;
mod xml;

pub use pdfc_build::{Error, Result};
pub use text::{FontEntry, Fonts};

use pdfc_zip::ZipArchive;
use std::collections::{BTreeMap, BTreeSet};
use text::Canvas;
use xml::Node;

const HARD_MAX_ZIP_ENTRIES: usize = 65_535;
const HARD_MAX_PAGES: usize = 10_000;
const HARD_MAX_XML_DEPTH: u8 = 64;

/// Resource and complexity limits enforced during OOXML conversion.
///
/// Every bound names its resource and unit. Exceeding a cap returns
/// [`Error::Limit`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Maximum input ZIP archive length in bytes.
    pub max_input_bytes: usize,
    /// Maximum number of ZIP central-directory entries.
    pub max_zip_entries: usize,
    /// Maximum number of part reads from the archive.
    pub max_parts: u16,
    /// Maximum uncompressed size of a single archive part in bytes.
    pub max_part_bytes: usize,
    /// Maximum cumulative uncompressed bytes read across all parts.
    pub max_expanded_bytes: usize,
    /// Maximum cumulative compressed bytes read across all parts.
    pub max_compressed_bytes: u64,
    /// Maximum cumulative XML elements parsed across all parts.
    pub max_xml_nodes: usize,
    /// Maximum XML element nesting depth.
    pub max_xml_depth: u8,
    /// Maximum attributes allowed on a single XML element.
    pub max_xml_attributes: usize,
    /// Maximum output PDF pages generated.
    pub max_pages: usize,
    /// Maximum spreadsheet cells parsed across a workbook.
    pub max_cells: usize,
    /// Maximum cumulative spreadsheet cell text bytes.
    pub max_cell_text_bytes: usize,
    /// Maximum DOCX/PPTX style or placeholder inheritance depth.
    pub max_style_depth: u8,
    /// Maximum PPTX nested group-shape transform depth.
    pub max_group_depth: u8,
    /// Maximum pixels per embedded or transformed image.
    pub max_image_pixels: u64,
}

impl Limits {
    /// Default conversion limits matching `docs/MEG-117.md`.
    pub const DEFAULT: Self = Self {
        max_input_bytes: 32 << 20,
        max_zip_entries: 4096,
        max_parts: 1024,
        max_part_bytes: 8 << 20,
        max_expanded_bytes: 32 << 20,
        max_compressed_bytes: 64 << 20,
        max_xml_nodes: 150_000,
        max_xml_depth: 32,
        max_xml_attributes: 64,
        max_pages: 500,
        max_cells: 100_000,
        max_cell_text_bytes: 8 << 20,
        max_style_depth: 32,
        max_group_depth: 16,
        max_image_pixels: 16_000_000,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}

pub(crate) fn invalid() -> Error {
    Error::Invalid("invalid Office package or XML".into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum XmlPolicy {
    Word,
    Sheet,
    Slide,
    Chart,
    Plain,
}

#[derive(Clone, Debug)]
pub(crate) struct Relation {
    pub rel_type: String,
    pub target: String,
    pub external: bool,
}

pub(crate) struct Relations {
    by_id: BTreeMap<String, Relation>,
}

impl Relations {
    pub(crate) fn empty() -> Self {
        Self {
            by_id: BTreeMap::new(),
        }
    }

    /// Resolves an internal relationship target by ID, rejecting external targets.
    pub(crate) fn target(&self, id: &str) -> Result<&str> {
        let rel = self.by_id.get(id).ok_or_else(invalid)?;
        if rel.external {
            return Err(Error::Unsupported("external relationship"));
        }
        Ok(&rel.target)
    }

    /// Returns the first internal relationship whose `Type` ends with `suffix`.
    pub(crate) fn first_by_type_suffix(&self, suffix: &str) -> Result<Option<&str>> {
        for rel in self.by_id.values() {
            if rel.rel_type.ends_with(suffix) {
                if rel.external {
                    return Err(Error::Unsupported("external relationship"));
                }
                return Ok(Some(&rel.target));
            }
        }
        Ok(None)
    }
}

pub(crate) struct Package<'a> {
    pub zip: ZipArchive<'a>,
    pub limits: Limits,
    bytes: usize,
    compressed: u64,
    nodes: usize,
    parts: u16,
}

impl Package<'_> {
    pub(crate) fn has(&self, path: &str) -> bool {
        self.zip.by_name(path).is_some()
    }

    pub(crate) fn read(&mut self, path: &str) -> Result<Vec<u8>> {
        self.parts = self
            .parts
            .checked_sub(1)
            .ok_or(Error::Limit("Office parts"))?;
        let entry = self.zip.by_name(path).ok_or_else(invalid)?;
        self.compressed = self
            .compressed
            .checked_sub(entry.compressed_size)
            .ok_or(Error::Limit("compressed package work"))?;
        let uncompressed =
            usize::try_from(entry.uncompressed_size).map_err(|_| Error::Limit("Office part"))?;
        if uncompressed > self.limits.max_part_bytes {
            return Err(Error::Limit("Office part"));
        }
        self.bytes = self
            .bytes
            .checked_sub(uncompressed)
            .ok_or(Error::Limit("expanded package"))?;
        self.zip
            .read_with_limit(entry, self.limits.max_part_bytes)
            .map_err(|e| match e {
                pdfc_zip::ZipError::SizeLimitExceeded { .. } => Error::Limit("Office part"),
                _ => invalid(),
            })
    }

    pub(crate) fn xml_with_policy(
        &mut self,
        path: &str,
        root: &str,
        policy: XmlPolicy,
    ) -> Result<Node> {
        let data = self.read(path)?;
        let tree = xml::parse_with(
            &data,
            &mut self.nodes,
            self.limits.max_xml_depth,
            self.limits.max_xml_attributes,
        )?;
        if tree.name != root {
            return Err(invalid());
        }
        tree.visit(&mut |node| match node.name.as_str() {
            "AlternateContent" | "altChunk" | "object" | "oleObj" | "pict" | "sym" | "oMath"
            | "oMathPara" | "footnoteReference" | "endnoteReference" | "hyperlinkExternal"
            | "vanish" | "webHidden" | "rPh" => {
                Err(Error::Unsupported("Office object or revision"))
            }
            "del" | "ins" | "moveFrom" | "moveTo" | "drawing" | "headerReference"
            | "footerReference"
                if policy != XmlPolicy::Word =>
            {
                Err(Error::Unsupported("Office object or revision"))
            }
            "graphicFrame" if policy != XmlPolicy::Slide => {
                Err(Error::Unsupported("Office object or revision"))
            }
            "chart" if !matches!(policy, XmlPolicy::Slide | XmlPolicy::Chart) => {
                Err(Error::Unsupported("Office object or revision"))
            }
            _ => Ok(()),
        })?;
        Ok(tree)
    }

    pub(crate) fn relations(&mut self, path: &str) -> Result<Relations> {
        let rels_path = rels_path_for(path)?;
        self.parse_relations(&rels_path)
    }

    pub(crate) fn relations_optional(&mut self, path: &str) -> Result<Relations> {
        let rels_path = rels_path_for(path)?;
        if !self.has(&rels_path) {
            return Ok(Relations::empty());
        }
        self.parse_relations(&rels_path)
    }

    fn parse_relations(&mut self, rels_path: &str) -> Result<Relations> {
        let dir = rels_path
            .strip_suffix(".rels")
            .and_then(|p| p.rsplit_once("/_rels/"))
            .map_or("", |(d, _)| d);
        let root = self.xml_with_policy(rels_path, "Relationships", XmlPolicy::Plain)?;
        let mut by_id = BTreeMap::new();
        for rel in root.named("Relationship") {
            let id = rel.required("Id")?;
            if id.len() > 128 {
                return Err(invalid());
            }
            let rel_type = rel.attr("Type").unwrap_or("").to_owned();
            let external = match rel.attr("TargetMode") {
                Some("External") => true,
                None | Some("Internal") => false,
                Some(_) => return Err(invalid()),
            };
            let target = if external {
                rel.attr("Target").unwrap_or("").to_owned()
            } else {
                let raw = rel.required("Target")?;
                resolve_part_path(dir, raw)?
            };
            if by_id
                .insert(
                    id.to_owned(),
                    Relation {
                        rel_type,
                        target,
                        external,
                    },
                )
                .is_some()
            {
                return Err(invalid());
            }
        }
        Ok(Relations { by_id })
    }
}

fn rels_path_for(path: &str) -> Result<String> {
    if let Some((dir, file)) = path.rsplit_once('/') {
        Ok(format!("{dir}/_rels/{file}.rels"))
    } else if !path.is_empty() {
        Ok(format!("_rels/{path}.rels"))
    } else {
        Err(invalid())
    }
}

fn resolve_part_path(base_dir: &str, target: &str) -> Result<String> {
    if target.len() > 512 || target.contains([':', '\\', '#', '?', '%']) {
        return Err(invalid());
    }
    let mut parts: Vec<&str> = if target.starts_with('/') || base_dir.is_empty() {
        Vec::new()
    } else {
        base_dir.split('/').collect()
    };
    for segment in target.split('/') {
        match segment {
            "" | "." => (),
            ".." => {
                parts.pop().ok_or_else(invalid)?;
            }
            _ => parts.push(segment),
        }
    }
    if parts.is_empty() {
        return Err(invalid());
    }
    Ok(parts.join("/"))
}

/// Converts a DOCX, XLSX or PPTX package using its conventional main part,
/// default [`Limits`], and PDF standard-14 `WinAnsi` fonts.
///
/// # Errors
/// Rejects malformed packages, unsupported content, missing glyphs and
/// documents exceeding the input, expansion, layout or output limits.
pub fn convert(bytes: &[u8]) -> Result<Vec<u8>> {
    convert_with(bytes, &Fonts::new(), Limits::DEFAULT)
}

/// Converts a DOCX, XLSX or PPTX package with caller-supplied [`Fonts`] and
/// explicit resource [`Limits`].
///
/// # Errors
/// Rejects malformed packages, inheritance cycles, external embedded content,
/// missing cached formula/chart values, unresolved overflow, unsupported
/// content, missing glyphs, and inputs exceeding any bound in `limits`.
pub fn convert_with(bytes: &[u8], fonts: &Fonts<'_>, limits: Limits) -> Result<Vec<u8>> {
    if bytes.len() > limits.max_input_bytes {
        return Err(Error::Limit("Office input"));
    }
    if limits.max_pages == 0
        || limits.max_xml_depth == 0
        || limits.max_xml_nodes == 0
        || limits.max_part_bytes == 0
        || limits.max_expanded_bytes == 0
    {
        return Err(Error::Limit("Office limits"));
    }
    let effective = Limits {
        max_zip_entries: limits.max_zip_entries.min(HARD_MAX_ZIP_ENTRIES),
        max_pages: limits.max_pages.min(HARD_MAX_PAGES),
        max_xml_depth: limits.max_xml_depth.min(HARD_MAX_XML_DEPTH),
        ..limits
    };
    let zip = ZipArchive::with_entry_limit(bytes, effective.max_zip_entries as u64).map_err(
        |e| match e {
            pdfc_zip::ZipError::InvalidArchive("entry count limit") => Error::Limit("ZIP entries"),
            _ => invalid(),
        },
    )?;
    debug_assert!(zip.len() <= effective.max_zip_entries);
    let mut names = BTreeSet::new();
    for e in zip.entries() {
        if e.name.len() > 512
            || !pdfc_zip::is_safe_path(&e.name)
            || e.is_encrypted()
            || !names.insert(&e.name)
        {
            return Err(invalid());
        }
        if e.name.ends_with("vbaProject.bin") {
            return Err(Error::Unsupported("macros"));
        }
    }
    let mut pkg = Package {
        zip,
        limits: effective,
        bytes: effective.max_expanded_bytes,
        compressed: effective.max_compressed_bytes,
        nodes: effective.max_xml_nodes,
        parts: effective.max_parts,
    };
    let mut canvas = Canvas::new(fonts, effective.max_pages, effective.max_image_pixels)?;
    let present = [
        "word/document.xml",
        "xl/workbook.xml",
        "ppt/presentation.xml",
    ]
    .map(|p| pkg.has(p));
    match present {
        [true, false, false] => word::render(&mut canvas, &mut pkg)?,
        [false, true, false] => sheets::render(&mut canvas, &mut pkg)?,
        [false, false, true] => slides::render(&mut canvas, &mut pkg)?,
        _ => return Err(Error::Unsupported("Office main part")),
    }
    canvas.finish()
}
