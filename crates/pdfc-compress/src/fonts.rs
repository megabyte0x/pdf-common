//! Font program deduplication and subsetting for `pdfc-compress`.

use std::collections::{BTreeMap, BTreeSet};

use pdfc_content::{Context, Event};
use pdfc_core::{Dictionary, Document, Object, ObjectId, Stream};
use pdfc_encoding::pdf::{BuiltinEncoding, GlyphList, glyph_name_to_unicode};
use pdfc_font::{Font, GlyphId, Limits, SubsetFormat, SubsetOptions, pdf_flags};
use pdfc_ops::{OpsError as Error, OpsResult as Result, doc};
use pdfc_text::{Glyph, Sink, Source};

use crate::{MAX_PLACEMENT_OPS, exclude_unknown_uses};

/// Most embedded font programs examined per document.
pub const FONT_PROGRAMS_MAX: usize = 512;
/// Largest decoded font program examined, in bytes.
pub const FONT_PROGRAM_BYTES_MAX: usize = 16 << 20;
/// Largest total of decoded font programs, in bytes.
pub const FONT_TOTAL_BYTES_MAX: usize = 64 << 20;

/// Font handling for [`crate::compress_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontPolicy {
    /// Point duplicate embedded font programs at one stream.
    pub dedupe: bool,
    /// Subset embedded font programs to the glyphs the pages use.
    pub subset: bool,
}

/// Summary of font operations performed by [`crate::compress_with`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontReport {
    /// Font program streams removed as duplicates.
    pub deduplicated: usize,
    /// Font programs replaced by a smaller subset.
    pub subset: usize,
    /// Font programs left whole (unsupported kind, unknown use or no gain).
    pub kept: usize,
    /// Why subsetting was skipped for the whole document, if it was.
    pub skipped: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum FontFileKind {
    FontFile,
    FontFile2,
    FontFile3,
}

impl FontFileKind {
    fn key(self) -> &'static [u8] {
        match self {
            Self::FontFile => b"FontFile",
            Self::FontFile2 => b"FontFile2",
            Self::FontFile3 => b"FontFile3",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CidToGid {
    Identity,
    Stream(ObjectId),
}

#[derive(Clone, Debug)]
struct SimpleEncoding {
    base: BuiltinEncoding,
    differences: BTreeMap<u8, char>,
}

impl SimpleEncoding {
    fn resolve(&self, code: u8) -> Option<char> {
        if let Some(&ch) = self.differences.get(&code) {
            Some(ch)
        } else {
            self.base.to_char(code)
        }
    }
}

#[derive(Clone, Debug)]
enum FontUse {
    Type0Cid2 {
        font_id: ObjectId,
        descendant_id: ObjectId,
        descriptor_id: ObjectId,
        cid_to_gid: CidToGid,
    },
    SimpleTrueType {
        font_id: ObjectId,
        descriptor_id: ObjectId,
        encoding: SimpleEncoding,
    },
    Unsupported {
        font_id: ObjectId,
    },
}

impl FontUse {
    fn font_id(&self) -> ObjectId {
        match *self {
            Self::Type0Cid2 { font_id, .. }
            | Self::SimpleTrueType { font_id, .. }
            | Self::Unsupported { font_id } => font_id,
        }
    }
}

type DedupeKey = (
    [u8; 32],
    usize,
    Option<Vec<u8>>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
);

struct UsageCollector<'a> {
    stream_ids: &'a BTreeMap<*const Stream<'a>, ObjectId>,
    form_dict_ids: &'a BTreeMap<*const Dictionary<'a>, ObjectId>,
    walked_forms: BTreeSet<ObjectId>,
    used_gids: BTreeMap<ObjectId, BTreeSet<u16>>,
    used_simple_codes: BTreeMap<ObjectId, BTreeSet<u8>>,
    unresolvable_simple: BTreeSet<ObjectId>,
    remaining: u32,
}

impl Sink for UsageCollector<'_> {
    fn graphics(&mut self, _ctx: Context<'_>, event: Event<'_, '_>) -> pdfc_core::Result<()> {
        if let Event::Begin(form_dict) = event
            && let Some(&form_id) = self.form_dict_ids.get(&std::ptr::from_ref(form_dict))
        {
            self.walked_forms.insert(form_id);
        }
        Ok(())
    }

    fn glyph(&mut self, glyph: Glyph, source: Source<'_>) -> pdfc_core::Result<()> {
        self.glyph_ref(glyph.as_ref(), source)
    }

    fn glyph_ref(&mut self, glyph: Glyph<&str>, source: Source<'_>) -> pdfc_core::Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(1)
            .ok_or(pdfc_core::Error::Limit("font glyph walk"))?;
        let Some(file) = source.file else {
            return Ok(());
        };
        let Some(&prog_id) = self.stream_ids.get(&std::ptr::from_ref(file)) else {
            return Ok(());
        };
        if let Some(gid) = source.gid {
            let set = self.used_gids.entry(prog_id).or_default();
            if set.len() < 65_536 {
                set.insert(gid);
            }
        } else if let Ok(code) = u8::try_from(glyph.code) {
            self.used_simple_codes
                .entry(prog_id)
                .or_default()
                .insert(code);
        } else {
            self.unresolvable_simple.insert(prog_id);
        }
        Ok(())
    }
}

fn find_font_file(dict: &Dictionary<'_>, pdf: &Document<'_>) -> Option<(FontFileKind, ObjectId)> {
    for (kind, key) in [
        (FontFileKind::FontFile2, b"FontFile2".as_slice()),
        (FontFileKind::FontFile3, b"FontFile3".as_slice()),
        (FontFileKind::FontFile, b"FontFile".as_slice()),
    ] {
        if let Ok(id) = dict.get(key).and_then(Object::as_reference)
            && pdf
                .objects
                .get(&id)
                .and_then(|o| o.as_stream().ok())
                .is_some()
        {
            return Some((kind, id));
        }
    }
    None
}

fn descriptor_font_file(
    font_dict: &Dictionary<'_>,
    pdf: &Document<'_>,
) -> Option<(Option<ObjectId>, FontFileKind, ObjectId)> {
    let desc_obj = font_dict.get(b"FontDescriptor").ok()?;
    match desc_obj {
        Object::Reference(desc_id) => {
            let dict = pdf.get_dictionary(*desc_id).ok()?;
            let (kind, prog_id) = find_font_file(dict, pdf)?;
            Some((Some(*desc_id), kind, prog_id))
        }
        Object::Dictionary(dict) => {
            let (kind, prog_id) = find_font_file(dict, pdf)?;
            Some((None, kind, prog_id))
        }
        _ => None,
    }
}

fn parse_simple_encoding(font_dict: &Dictionary<'_>, pdf: &Document<'_>) -> Option<SimpleEncoding> {
    let enc_obj = font_dict.get_deref(b"Encoding", pdf).ok()?;
    let builtin_from_name = |name: &[u8]| match name {
        b"WinAnsiEncoding" => Some(BuiltinEncoding::WinAnsi),
        b"MacRomanEncoding" => Some(BuiltinEncoding::MacRoman),
        _ => None,
    };
    match enc_obj {
        Object::Name(name) => Some(SimpleEncoding {
            base: builtin_from_name(name)?,
            differences: BTreeMap::new(),
        }),
        Object::Dictionary(dict) => {
            let base_name = dict.get_deref(b"BaseEncoding", pdf).ok()?.as_name().ok()?;
            let base = builtin_from_name(base_name)?;
            let mut differences = BTreeMap::new();
            if let Ok(diff_obj) = dict.get_deref(b"Differences", pdf) {
                let items = diff_obj.as_array().ok()?;
                if items.len() > 512 {
                    return None;
                }
                let mut code = 256i64;
                let mut buf = String::new();
                for item in items {
                    if let Ok(n) = item.as_i64() {
                        code = n;
                        continue;
                    }
                    let byte = u8::try_from(code).ok()?;
                    let name = std::str::from_utf8(item.as_name().ok()?).ok()?;
                    buf.clear();
                    glyph_name_to_unicode(name, GlyphList::Agl, &mut buf);
                    let mut chars = buf.chars();
                    let (Some(ch), None) = (chars.next(), chars.next()) else {
                        return None;
                    };
                    differences.insert(byte, ch);
                    code += 1;
                }
            }
            Some(SimpleEncoding { base, differences })
        }
        _ => None,
    }
}

fn classify_simple_truetype(
    font_id: ObjectId,
    font_dict: &Dictionary<'_>,
    pdf: &Document<'_>,
) -> Option<(ObjectId, FontUse)> {
    let (descriptor_opt, kind, prog_id) = descriptor_font_file(font_dict, pdf)?;
    let Some(descriptor_id) = descriptor_opt else {
        return Some((prog_id, FontUse::Unsupported { font_id }));
    };
    if kind != FontFileKind::FontFile2 {
        return Some((prog_id, FontUse::Unsupported { font_id }));
    }
    let desc_dict = pdf.get_dictionary(descriptor_id).ok()?;
    let flags = desc_dict
        .get(b"Flags")
        .and_then(Object::as_i64)
        .ok()
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    let nonsymbolic_ok =
        (flags & pdf_flags::NONSYMBOLIC) != 0 && (flags & pdf_flags::SYMBOLIC) == 0;
    if !nonsymbolic_ok {
        return Some((prog_id, FontUse::Unsupported { font_id }));
    }
    let Some(encoding) = parse_simple_encoding(font_dict, pdf) else {
        return Some((prog_id, FontUse::Unsupported { font_id }));
    };
    Some((
        prog_id,
        FontUse::SimpleTrueType {
            font_id,
            descriptor_id,
            encoding,
        },
    ))
}

fn classify_type0(
    font_id: ObjectId,
    font_dict: &Dictionary<'_>,
    pdf: &Document<'_>,
) -> Option<(ObjectId, FontUse)> {
    let descendants = font_dict
        .get_deref(b"DescendantFonts", pdf)
        .ok()?
        .as_array()
        .ok()?;
    let [first] = descendants.as_slice() else {
        return None;
    };
    let descendant_id = first.as_reference().ok()?;
    let desc_font = pdf.get_dictionary(descendant_id).ok()?;
    let (descriptor_opt, kind, prog_id) = descriptor_font_file(desc_font, pdf)?;

    let encoding_ok = font_dict
        .get_deref(b"Encoding", pdf)
        .and_then(Object::as_name)
        .is_ok_and(|name| matches!(name, b"Identity-H" | b"Identity-V"));
    let subtype_ok = desc_font
        .get(b"Subtype")
        .and_then(Object::as_name)
        .is_ok_and(|name| name == b"CIDFontType2");
    let cid_to_gid = match desc_font.get(b"CIDToGIDMap") {
        Err(_) => Some(CidToGid::Identity),
        Ok(Object::Name(n)) if n == b"Identity" => Some(CidToGid::Identity),
        Ok(Object::Reference(id)) => match pdf.objects.get(id) {
            Some(Object::Name(n)) if n == b"Identity" => Some(CidToGid::Identity),
            Some(Object::Stream(_)) => Some(CidToGid::Stream(*id)),
            _ => None,
        },
        _ => None,
    };

    if encoding_ok
        && subtype_ok
        && kind == FontFileKind::FontFile2
        && let (Some(descriptor_id), Some(cid_to_gid)) = (descriptor_opt, cid_to_gid)
    {
        Some((
            prog_id,
            FontUse::Type0Cid2 {
                font_id,
                descendant_id,
                descriptor_id,
                cid_to_gid,
            },
        ))
    } else {
        Some((prog_id, FontUse::Unsupported { font_id }))
    }
}

pub(crate) fn optimise_fonts(
    pdf: &mut Document<'_>,
    policy: FontPolicy,
    budget: &mut usize,
) -> Result<FontReport> {
    let mut report = FontReport::default();

    // 1. Inventory.
    let mut descriptors: BTreeMap<ObjectId, (FontFileKind, ObjectId)> = BTreeMap::new();
    let mut program_ids: BTreeSet<ObjectId> = BTreeSet::new();
    let mut program_kinds: BTreeMap<ObjectId, BTreeSet<FontFileKind>> = BTreeMap::new();
    let mut top_level_font_ids: BTreeSet<ObjectId> = BTreeSet::new();
    let mut program_uses: BTreeMap<ObjectId, Vec<FontUse>> = BTreeMap::new();

    for (&id, object) in &pdf.objects {
        let Ok(dict) = object.as_dict() else {
            continue;
        };
        if dict.has_type(b"FontDescriptor")
            && let Some((kind, prog_id)) = find_font_file(dict, pdf)
        {
            descriptors.insert(id, (kind, prog_id));
            program_ids.insert(prog_id);
            program_kinds.entry(prog_id).or_default().insert(kind);
        }
        if dict.has_type(b"Font") {
            let subtype = dict.get(b"Subtype").and_then(Object::as_name).ok();
            if matches!(subtype, Some(b"CIDFontType0" | b"CIDFontType2")) {
                if let Some((None, kind, prog_id)) = descriptor_font_file(dict, pdf) {
                    program_ids.insert(prog_id);
                    program_kinds.entry(prog_id).or_default().insert(kind);
                }
                continue;
            }
            top_level_font_ids.insert(id);
            if subtype == Some(b"Type0") {
                if let Some((prog_id, font_use)) = classify_type0(id, dict, pdf) {
                    program_ids.insert(prog_id);
                    program_uses.entry(prog_id).or_default().push(font_use);
                }
            } else if subtype == Some(b"TrueType") {
                if let Some((prog_id, font_use)) = classify_simple_truetype(id, dict, pdf) {
                    program_ids.insert(prog_id);
                    program_uses.entry(prog_id).or_default().push(font_use);
                }
            } else if let Some((_, kind, prog_id)) = descriptor_font_file(dict, pdf) {
                program_ids.insert(prog_id);
                program_kinds.entry(prog_id).or_default().insert(kind);
                program_uses
                    .entry(prog_id)
                    .or_default()
                    .push(FontUse::Unsupported { font_id: id });
            }
        }
    }

    if program_ids.len() > FONT_PROGRAMS_MAX {
        return Err(Error::Limit("font programs"));
    }

    let mut decoded: BTreeMap<ObjectId, Vec<u8>> = BTreeMap::new();
    let mut total_font_bytes = 0usize;
    for &prog_id in &program_ids {
        let Some(stream) = pdf.objects.get(&prog_id).and_then(|o| o.as_stream().ok()) else {
            continue;
        };
        let remaining_total = FONT_TOTAL_BYTES_MAX.saturating_sub(total_font_bytes);
        let limit = FONT_PROGRAM_BYTES_MAX.min(*budget).min(remaining_total);
        match doc::decode_strict(stream, limit) {
            Ok(bytes) => {
                *budget = budget
                    .checked_sub(bytes.len())
                    .ok_or(Error::Limit("font bytes"))?;
                total_font_bytes = total_font_bytes
                    .checked_add(bytes.len())
                    .filter(|&n| n <= FONT_TOTAL_BYTES_MAX)
                    .ok_or(Error::Limit("font bytes"))?;
                decoded.insert(prog_id, bytes);
            }
            Err(Error::Limit(_)) => return Err(Error::Limit("font bytes")),
            Err(_) => {
                // Undecodable program is left alone and counted as kept.
            }
        }
    }

    // 2. Dedupe.
    let mut canonical_programs: BTreeSet<ObjectId> = program_ids.clone();
    if policy.dedupe {
        let mut groups: BTreeMap<DedupeKey, Vec<ObjectId>> = BTreeMap::new();
        let mut canonical_map: BTreeMap<ObjectId, ObjectId> = BTreeMap::new();

        for (&prog_id, bytes) in &decoded {
            let Some(stream) = pdf.objects.get(&prog_id).and_then(|o| o.as_stream().ok()) else {
                continue;
            };
            let key: DedupeKey = (
                pdfc_crypto::sha2::sha256(bytes),
                bytes.len(),
                stream
                    .dict
                    .get(b"Subtype")
                    .and_then(Object::as_name)
                    .ok()
                    .map(<[u8]>::to_vec),
                stream.dict.get(b"Length1").and_then(Object::as_i64).ok(),
                stream.dict.get(b"Length2").and_then(Object::as_i64).ok(),
                stream.dict.get(b"Length3").and_then(Object::as_i64).ok(),
            );
            let bucket = groups.entry(key).or_default();
            if let Some(&canon_id) = bucket
                .iter()
                .find(|&&cid| decoded.get(&cid).is_some_and(|c| c == bytes))
            {
                canonical_map.insert(prog_id, canon_id);
                report.deduplicated += 1;
            } else {
                bucket.push(prog_id);
            }
        }

        if !canonical_map.is_empty() {
            for (&desc_id, (kind, prog_id)) in &mut descriptors {
                if let Some(&canon_id) = canonical_map.get(prog_id) {
                    if let Some(Object::Dictionary(dict)) = pdf.objects.get_mut(&desc_id) {
                        dict.set(kind.key(), Object::Reference(canon_id));
                    }
                    *prog_id = canon_id;
                }
            }
            for (&dup_id, &canon_id) in &canonical_map {
                canonical_programs.remove(&dup_id);
                if let Some(uses) = program_uses.remove(&dup_id) {
                    program_uses.entry(canon_id).or_default().extend(uses);
                }
                if let Some(kinds) = program_kinds.remove(&dup_id) {
                    program_kinds.entry(canon_id).or_default().extend(kinds);
                }
            }
        }
    }

    if !policy.subset {
        report.kept = canonical_programs.len();
        doc::remove_unused_objects(pdf);
        return Ok(report);
    }

    // 3. Usage.
    let page_ids = pdf.page_ids();
    if page_ids.len() > 1024 {
        return Err(Error::Limit("font page traversal"));
    }

    let (walked_forms, used_gids, used_simple_codes, unresolvable_simple, skipped) = {
        let mut stream_ids = BTreeMap::<*const Stream<'_>, ObjectId>::new();
        let mut form_dict_ids = BTreeMap::<*const Dictionary<'_>, ObjectId>::new();
        for (&id, object) in &pdf.objects {
            if let Object::Stream(stream) = object {
                stream_ids.insert(std::ptr::from_ref(stream), id);
                if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Form") {
                    form_dict_ids.insert(std::ptr::from_ref(&stream.dict), id);
                }
            }
        }

        let mut collector = UsageCollector {
            stream_ids: &stream_ids,
            form_dict_ids: &form_dict_ids,
            walked_forms: BTreeSet::new(),
            used_gids: BTreeMap::new(),
            used_simple_codes: BTreeMap::new(),
            unresolvable_simple: BTreeSet::new(),
            remaining: MAX_PLACEMENT_OPS,
        };

        let mut skipped_reason = None;
        let mut reader = pdfc_text::TextReader::new(pdf);
        for number in 1..=reader.page_count() {
            let Ok(page) = reader.page(number) else {
                skipped_reason = Some("unsupported page content");
                break;
            };
            match reader.interpret(&page, &mut collector) {
                Ok(()) => {}
                Err(pdfc_core::Error::Limit("font glyph walk")) => {
                    return Err(Error::Limit("font glyph walk"));
                }
                Err(_) => {
                    skipped_reason = Some("unsupported page content");
                    break;
                }
            }
        }

        (
            collector.walked_forms,
            collector.used_gids,
            collector.used_simple_codes,
            collector.unresolvable_simple,
            skipped_reason,
        )
    };

    if let Some(reason) = skipped {
        report.skipped = Some(reason);
        report.kept = canonical_programs.len();
        doc::remove_unused_objects(pdf);
        return Ok(report);
    }

    // 4. Unknown uses.
    let mut excluded_fonts = BTreeSet::new();
    exclude_unknown_uses(
        pdf,
        &page_ids,
        &top_level_font_ids,
        b"Font",
        &walked_forms,
        &mut excluded_fonts,
    )?;

    let mut excluded_programs = BTreeSet::new();
    for (&prog_id, uses) in &program_uses {
        if uses.iter().any(|u| excluded_fonts.contains(&u.font_id())) {
            excluded_programs.insert(prog_id);
        }
    }

    // 5. Subset.
    for &prog_id in &canonical_programs {
        let Some(raw) = decoded.get(&prog_id) else {
            report.kept += 1;
            continue;
        };
        if excluded_programs.contains(&prog_id) || unresolvable_simple.contains(&prog_id) {
            report.kept += 1;
            continue;
        }
        let kind_ok = program_kinds
            .get(&prog_id)
            .is_some_and(|kinds| kinds.len() == 1 && kinds.contains(&FontFileKind::FontFile2));
        let Some(uses) = program_uses.get(&prog_id) else {
            report.kept += 1;
            continue;
        };
        if !kind_ok || uses.is_empty() {
            report.kept += 1;
            continue;
        }

        let all_type0 = uses.iter().all(|u| matches!(u, FontUse::Type0Cid2 { .. }));
        let all_simple = uses
            .iter()
            .all(|u| matches!(u, FontUse::SimpleTrueType { .. }));
        if !all_type0 && !all_simple {
            report.kept += 1;
            continue;
        }

        let Ok(font) = Font::parse(raw, Limits::DEFAULT) else {
            report.kept += 1;
            continue;
        };

        let mut kept_gids: BTreeSet<u16> = BTreeSet::new();
        if all_type0 {
            if used_simple_codes.contains_key(&prog_id) {
                report.kept += 1;
                continue;
            }
            let Some(used) = used_gids.get(&prog_id) else {
                report.kept += 1;
                continue;
            };
            if used.is_empty() {
                report.kept += 1;
                continue;
            }
            kept_gids.extend(used.iter().copied());
        } else {
            // Simple non-symbolic TrueType fonts.
            if used_gids.contains_key(&prog_id) {
                report.kept += 1;
                continue;
            }
            let Some(codes) = used_simple_codes.get(&prog_id) else {
                report.kept += 1;
                continue;
            };
            if codes.is_empty() {
                report.kept += 1;
                continue;
            }
            let mut resolved_all = true;
            for &code in codes {
                for font_use in uses {
                    if let FontUse::SimpleTrueType { encoding, .. } = font_use {
                        let Some(ch) = encoding.resolve(code) else {
                            resolved_all = false;
                            break;
                        };
                        let Some(gid) = font.glyph_for_char(ch) else {
                            resolved_all = false;
                            break;
                        };
                        if gid.0 == 0 {
                            resolved_all = false;
                            break;
                        }
                        kept_gids.insert(gid.0);
                    }
                }
                if !resolved_all {
                    break;
                }
            }
            if !resolved_all || kept_gids.is_empty() {
                report.kept += 1;
                continue;
            }
        }

        kept_gids.insert(0);
        let sorted_u16: Vec<u16> = kept_gids.iter().copied().collect();
        let gids: Vec<GlyphId> = sorted_u16.iter().copied().map(GlyphId).collect();

        let Ok(subset) = font.subset(
            &gids,
            &SubsetOptions {
                keep_glyph_ids: true,
                ..Default::default()
            },
        ) else {
            report.kept += 1;
            continue;
        };
        if subset.format != SubsetFormat::TrueType || subset.data.len() >= raw.len() {
            report.kept += 1;
            continue;
        }

        // Replace program stream content with uncompressed subset.
        let subset_len = subset.data.len() as i64;
        if let Some(Object::Stream(stream)) = pdf.objects.get_mut(&prog_id) {
            stream.dict.remove(b"Filter");
            stream.dict.remove(b"DecodeParms");
            stream.dict.remove(b"DL");
            stream.dict.set("Length1", subset_len);
            stream.set_content(subset.data);
        }

        // Apply 6-letter subset tag.
        let tag = subset_tag(&sorted_u16);
        let mut descriptor_maps: BTreeMap<ObjectId, Vec<CidToGid>> = BTreeMap::new();
        for font_use in uses {
            match *font_use {
                FontUse::Type0Cid2 {
                    font_id,
                    descendant_id,
                    descriptor_id,
                    cid_to_gid,
                } => {
                    tag_name_entry(pdf, font_id, b"BaseFont", tag);
                    tag_name_entry(pdf, descendant_id, b"BaseFont", tag);
                    tag_name_entry(pdf, descriptor_id, b"FontName", tag);
                    descriptor_maps
                        .entry(descriptor_id)
                        .or_default()
                        .push(cid_to_gid);
                }
                FontUse::SimpleTrueType {
                    font_id,
                    descriptor_id,
                    ..
                } => {
                    tag_name_entry(pdf, font_id, b"BaseFont", tag);
                    tag_name_entry(pdf, descriptor_id, b"FontName", tag);
                }
                FontUse::Unsupported { .. } => {}
            }
        }

        // Update /CIDSet if present on any descriptor.
        for (descriptor_id, cid_maps) in descriptor_maps {
            let cidset_id = pdf
                .get_dictionary(descriptor_id)
                .ok()
                .and_then(|d| d.get(b"CIDSet").ok())
                .and_then(|o| o.as_reference().ok());
            if let Some(cidset_id) = cidset_id {
                let bitmap = build_cidset_bitmap(pdf, &cid_maps, &kept_gids);
                if let Some(Object::Stream(stream)) = pdf.objects.get_mut(&cidset_id) {
                    stream.dict.remove(b"Filter");
                    stream.dict.remove(b"DecodeParms");
                    stream.dict.remove(b"DL");
                    stream.set_content(bitmap);
                }
            }
        }

        report.subset += 1;
    }

    doc::remove_unused_objects(pdf);
    Ok(report)
}

fn subset_tag(sorted_gids: &[u16]) -> [u8; 6] {
    let mut buf = Vec::with_capacity(sorted_gids.len() * 2);
    for &gid in sorted_gids {
        buf.extend_from_slice(&gid.to_be_bytes());
    }
    let hash = pdfc_crypto::sha2::sha256(&buf);
    std::array::from_fn(|i| b'A' + (hash[i] % 26))
}

fn strip_subset_tag(name: &[u8]) -> &[u8] {
    if name.len() > 7 && name[6] == b'+' && name[..6].iter().all(u8::is_ascii_uppercase) {
        &name[7..]
    } else {
        name
    }
}

fn tag_name_entry(pdf: &mut Document<'_>, dict_id: ObjectId, key: &[u8], tag: [u8; 6]) {
    if let Some(Object::Dictionary(dict)) = pdf.objects.get_mut(&dict_id)
        && let Ok(name) = dict.get(key).and_then(Object::as_name)
    {
        let base = strip_subset_tag(name);
        let mut tagged = Vec::with_capacity(7 + base.len());
        tagged.extend_from_slice(&tag);
        tagged.push(b'+');
        tagged.extend_from_slice(base);
        dict.set(key, Object::Name(tagged));
    }
}

fn build_cidset_bitmap(
    pdf: &Document<'_>,
    cid_maps: &[CidToGid],
    kept_gids: &BTreeSet<u16>,
) -> Vec<u8> {
    let mut kept_cids: BTreeSet<u16> = BTreeSet::new();
    kept_cids.insert(0);
    for &map in cid_maps {
        match map {
            CidToGid::Identity => {
                kept_cids.extend(kept_gids.iter().copied());
            }
            CidToGid::Stream(map_id) => {
                if let Some(stream) = pdf.objects.get(&map_id).and_then(|o| o.as_stream().ok())
                    && let Ok(data) = doc::decode_strict(stream, 131_072)
                {
                    for (cid, pair) in data.as_chunks::<2>().0.iter().enumerate() {
                        if cid > usize::from(u16::MAX) {
                            break;
                        }
                        let gid = u16::from_be_bytes([pair[0], pair[1]]);
                        if kept_gids.contains(&gid) {
                            kept_cids.insert(cid as u16);
                        }
                    }
                }
            }
        }
    }
    let max_cid = kept_cids.iter().next_back().copied().unwrap_or(0) as usize;
    let mut bitmap = vec![0u8; max_cid / 8 + 1];
    for cid in kept_cids {
        let idx = usize::from(cid);
        bitmap[idx / 8] |= 0x80 >> (idx % 8);
    }
    bitmap
}
