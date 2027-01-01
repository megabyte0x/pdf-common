//! Loading a document: header, cross-reference chain, objects, object
//! streams, encryption, and recovery for damaged files
//! (ISO 32000-1 §7.5, §7.5.7, §7.5.8).

mod peek;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::dictionary::Dictionary;
use crate::document::{Document, EncryptionState, PendingCompressed};
use crate::encryption::SecurityHandler;
use crate::error::{Error, Result};
use crate::filters;
use crate::lexer::{find, has_keyword, is_regular, is_whitespace, read_unsigned, rfind};
use crate::object::{Object, ObjectId};
use crate::parser::{DEFAULT_MAX_NESTING, Parser, Scratch};
use crate::stream::{Decoded, Stream};
use crate::xref::{
    Section, Xref, XrefEntry, XrefRecovery, XrefType, parse_stream_entries, parse_table,
};

/// Limits and settings applied while loading a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadOptions {
    /// Maximum number of indirect objects (and cross-reference entries).
    pub max_objects: usize,
    /// Maximum array/dictionary nesting depth.
    /// Values above 256 are clamped to protect the parser stack.
    pub max_nesting: usize,
    /// Maximum decoded size of one object stream or cross-reference stream.
    pub max_stream_decode: usize,
    /// Maximum total bytes decompressed while loading (object streams and
    /// cross-reference streams combined). The same ceiling applies separately
    /// to object stream indexes and parsed nodes, charged at the size of a
    /// dictionary entry per node. String and name bytes fit their decoded slices.
    pub max_total_decode: usize,
    /// Maximum number of cross-reference sections followed through `/Prev`.
    pub max_xref_sections: usize,
    /// Password tried when the document is encrypted (empty by default).
    pub password: Vec<u8>,
}

impl Default for LoadOptions {
    fn default() -> Self {
        Self {
            max_objects: 4_000_000,
            max_nesting: DEFAULT_MAX_NESTING,
            max_stream_decode: 256 << 20,
            max_total_decode: 1 << 30,
            max_xref_sections: 1024,
            password: Vec::new(),
        }
    }
}

/// How far back from the end of the file `startxref` is searched for.
const TAIL_WINDOW: usize = 4096;
/// Keys that describe the cross-reference machinery rather than the document.
const XREF_ONLY_KEYS: [&[u8]; 11] = [
    b"Prev",
    b"XRefStm",
    b"W",
    b"Index",
    b"Filter",
    b"DecodeParms",
    b"Length",
    b"F",
    b"FFilter",
    b"FDecodeParms",
    b"DL",
];

/// The merged result of following the cross-reference chain.
struct Chain<'a> {
    entries: BTreeMap<u32, XrefEntry>,
    trailer: Dictionary<'a>,
    sections: usize,
    kind: XrefType,
    size: u32,
}

/// Which compressed objects to pull out of object streams.
enum Extraction {
    /// The entries named by the cross-reference data.
    Listed(Vec<PendingCompressed>),
    /// Every object of every object stream (recovery mode).
    All,
}

/// Validate headers and finish relocation before parsing any bodies. Each
/// ordinary object, including a length or container, owns one disjoint slice.
struct OrdinaryObjects<'a> {
    /// Sorted by object id, one window per id.
    windows: Vec<(ObjectId, &'a [u8])>,
    lengths: BTreeMap<ObjectId, Option<usize>>,
}

impl<'a> OrdinaryObjects<'a> {
    fn new(data: &'a [u8], entries: &BTreeMap<u32, XrefEntry>, shift: usize) -> (Self, usize) {
        let mut offsets: Vec<usize> = entries
            .values()
            .filter_map(|entry| match entry {
                XrefEntry::Normal { offset, .. } => {
                    usize::try_from(*offset).ok().filter(|&at| at < data.len())
                }
                _ => None,
            })
            .collect();
        offsets.sort_unstable();
        offsets.dedup();
        let mut physical = Vec::with_capacity(offsets.len());
        // Probe each distinct offset once per coordinate system, even if
        // many object numbers point at the same long comment or literal.
        for (index, &offset) in offsets.iter().enumerate() {
            let end = offsets.get(index + 1).copied().unwrap_or(data.len());
            for delta in [0, shift].into_iter().take(if shift == 0 { 1 } else { 2 }) {
                let start = offset + delta;
                let end = (end + delta).min(data.len());
                let Some(bytes) = data.get(start..end) else {
                    continue;
                };
                let mut parser = Parser::new(bytes, 0, 0);
                if let Ok(id) = parser.object_header()
                    && entries.get(&id.0)
                        == Some(&XrefEntry::Normal {
                            offset: offset as u64,
                            generation: id.1,
                        })
                {
                    physical.push((start, id, parser.position()));
                    break;
                }
            }
        }
        drop(offsets);
        let ordinary_count = entries
            .values()
            .filter(|entry| matches!(entry, XrefEntry::Normal { .. }))
            .count();
        let mut repaired = 0;
        if physical.len() < ordinary_count {
            let mut missing: BTreeMap<_, _> = entries
                .iter()
                .filter_map(|(&number, entry)| match entry {
                    XrefEntry::Normal { generation, .. } => Some(((number, *generation), None)),
                    _ => None,
                })
                .collect();
            for &(_, id, _) in &physical {
                missing.remove(&id);
            }
            locate_missing(data, &mut missing);
            for (id, start) in missing {
                if let Some(start) = start {
                    physical.push((start, id, 0));
                    repaired += 1;
                }
            }
        }
        physical.sort_unstable();
        let mut windows = Vec::with_capacity(physical.len());
        for (index, &(start, id, header)) in physical.iter().enumerate() {
            let end = physical.get(index + 1).map_or(data.len(), |pair| pair.0);
            let bytes = &data[start..end];
            // Relocation can shorten a window or expose a regular byte after
            // an apparent end-of-window keyword. Check the final boundary.
            let body = if header == 0 {
                let mut parser = Parser::new(bytes, 0, 0);
                if parser.object_header().ok() != Some(id) {
                    continue;
                }
                parser.position()
            } else if header > bytes.len() || bytes.get(header).is_some_and(|&b| is_regular(b)) {
                continue;
            } else {
                header
            };
            windows.push((id, &bytes[body..]));
        }
        // Physical order to id order. Each id was pushed by at most one
        // entry of `physical` (an id names one xref entry, matched once).
        windows.sort_unstable_by_key(|pair| pair.0);
        debug_assert!(windows.windows(2).all(|pair| pair[0].0 < pair[1].0));
        (
            Self {
                windows,
                lengths: BTreeMap::new(),
            },
            repaired,
        )
    }

    /// The body bytes of object `id`, after its `N G obj` header.
    fn window(&self, id: ObjectId) -> Option<&'a [u8]> {
        let index = self.windows.binary_search_by_key(&id, |pair| pair.0).ok()?;
        Some(self.windows[index].1)
    }

    fn length(&mut self, id: ObjectId) -> Option<usize> {
        let bytes = self.window(id)?;
        *self.lengths.entry(id).or_insert_with(|| {
            let (length, after) = integer_token(bytes, 0)?;
            has_keyword(bytes, after, b"endobj").then_some(length)
        })
    }
}

/// Locate only missing IDs. Never allocate a body while discovering its end.
fn locate_missing(data: &[u8], missing: &mut BTreeMap<ObjectId, Option<usize>>) {
    let mut pos = 0;
    while let Some(keyword) = find(data, b"obj", pos) {
        pos = keyword + 3;
        if data.get(pos).is_some_and(|&b| is_regular(b)) {
            continue;
        }
        if let Some(start) = header_start(data, keyword)
            && let Ok(id) = Parser::new(&data[start..pos], 0, 0).object_header()
            && let Some(slot) = missing.get_mut(&id)
        {
            *slot = Some(start);
        }
    }
}

/// Cache only integer candidates for indirect lengths. A malformed reference
/// to a large string or array must never cause repeated object parsing.
type LengthContainer = Option<Vec<(u32, usize)>>;

struct ObjectStream {
    data: Vec<u8>,
    starts: Vec<(u32, usize)>,
}

impl ObjectStream {
    fn member(&self, index: usize) -> (u32, &[u8]) {
        let (number, start) = self.starts[index];
        let end = self
            .starts
            .get(index + 1)
            .map_or(self.data.len(), |pair| pair.1);
        (number, &self.data[start..end])
    }

    /// Compact integer values into the already charged header allocation.
    /// Writes only touch entries whose start and end have both been read.
    fn into_lengths(mut self) -> Vec<(u32, usize)> {
        let mut kept = 0;
        for index in 0..self.starts.len() {
            let (number, bytes) = self.member(index);
            if let Some(length) = integer_length(bytes) {
                self.starts[kept] = (number, length);
                kept += 1;
            }
        }
        self.starts.truncate(kept);
        self.starts.sort_unstable_by_key(|pair| pair.0);
        self.starts
    }
}

pub(crate) struct Loader<'a, 'o> {
    data: &'a [u8],
    options: &'o LoadOptions,
    header_offset: usize,
    /// Bytes decompressed so far; a `Cell` so that `/Length` resolution,
    /// which runs behind a shared borrow, is counted too.
    decoded_total: Cell<usize>,
    parse_bytes_left: Cell<usize>,
    /// The length resolver returns Option, so report limit failures after loading.
    length_limit: Cell<Option<&'static str>>,
    /// Set once the trailer is known to name `/Encrypt`: object streams are
    /// then encrypted and cannot be read before decryption.
    encrypted: bool,
    /// Object streams decoded while resolving compressed `/Length` values.
    length_containers: RefCell<BTreeMap<u32, LengthContainer>>,
}

impl<'a, 'o> Loader<'a, 'o> {
    fn new(data: &'a [u8], options: &'o LoadOptions, header_offset: usize) -> Self {
        Loader {
            data,
            options,
            header_offset,
            decoded_total: Cell::new(0),
            parse_bytes_left: Cell::new(options.max_total_decode),
            length_limit: Cell::new(None),
            encrypted: false,
            length_containers: RefCell::new(BTreeMap::new()),
        }
    }

    pub(crate) fn load(data: &'a [u8], options: &'o LoadOptions) -> Result<Document<'a>> {
        Self::load_with(data, options, false)
    }

    /// As [`Loader::load`]. With `hold`, an encrypted document stays
    /// encrypted, even when the password of the options opens it.
    pub(crate) fn load_with(
        data: &'a [u8],
        options: &'o LoadOptions,
        hold: bool,
    ) -> Result<Document<'a>> {
        let (header_offset, version) = find_header(data)?;
        let mut loader = Loader::new(data, options, header_offset);
        let mut document = Document::with_version(version);
        let chain = match loader.read_chain() {
            Ok(chain) => Some(chain),
            // A limit is the caller's bound, not damage: never rebuild past it.
            Err(error @ Error::Limit(_)) => return Err(error),
            Err(_) => None,
        };
        let (objects, reference_table, trailer, extraction, sections, recovery) =
            if let Some(chain) = chain {
                loader.encrypted = chain.trailer.has(b"Encrypt");
                let (objects, listed, repaired) = loader.load_listed(&chain.entries);
                if let Some(reason) = loader.length_limit.get() {
                    return Err(Error::Limit(reason));
                }
                loader.length_containers.get_mut().clear();
                let recovery = (repaired > 0).then_some(XrefRecovery::RepairedEntries { repaired });
                let mut table = Xref::new(chain.size, chain.kind);
                table.entries = chain.entries;
                let extraction = Extraction::Listed(listed);
                (
                    objects,
                    table,
                    chain.trailer,
                    extraction,
                    chain.sections,
                    recovery,
                )
            } else {
                let (objects, table, trailer) = loader.rebuild()?;
                let objects_found = objects.len();
                let recovery = Some(XrefRecovery::Rebuilt { objects_found });
                (objects, table, trailer, Extraction::All, 0, recovery)
            };
        document.objects = objects;
        document.reference_table = reference_table;
        document.trailer = trailer;
        document.xref_section_count = sections;
        document.xref_recovery = recovery;

        if document.trailer.has(b"Encrypt") {
            loader.handle_encryption(&mut document, extraction, hold)?;
        } else {
            loader.extract(&mut document, extraction)?;
        }
        document.recompute_max_id();
        Ok(document)
    }

    // ----- cross-reference chain -------------------------------------------------

    fn read_chain(&mut self) -> Result<Chain<'a>> {
        let start = locate_startxref(self.data).ok_or(Error::Xref("startxref not found"))?;
        let mut chain = Chain {
            entries: BTreeMap::new(),
            trailer: Dictionary::new(),
            sections: 0,
            kind: XrefType::Table,
            size: 0,
        };
        let sections_max = self.options.max_xref_sections;
        let mut visited = HashSet::new();
        let mut next = Some(start);
        // One more pass than the limit, so that a chain longer than the
        // limit reaches the limit error below.
        for _ in 0..=sections_max {
            let Some(offset) = next else {
                break;
            };
            if !visited.insert(offset) {
                return Err(Error::Xref("/Prev loop"));
            }
            if chain.sections >= sections_max {
                return Err(Error::Limit("cross-reference sections"));
            }
            let (section, kind) = self.read_section(offset)?;
            if chain.sections == 0 {
                chain.kind = kind;
                chain.size = section
                    .trailer
                    .get(b"Size")
                    .and_then(Object::as_i64)
                    .ok()
                    .and_then(|s| u32::try_from(s).ok())
                    .unwrap_or(0);
            }
            chain.sections += 1;
            next = section
                .trailer
                .get(b"Prev")
                .and_then(Object::as_i64)
                .ok()
                .and_then(|p| usize::try_from(p).ok());
            self.merge_section(&mut chain, section)?;
        }
        assert!(chain.sections <= sections_max);
        assert!(chain.entries.len() <= self.options.max_objects);
        clean_trailer(&mut chain.trailer);
        // A missing /Root is repaired after loading by locating the catalog.
        Ok(chain)
    }

    /// Adds the entries and trailer keys of an older `section` that the
    /// newer sections already in `chain` do not define.
    fn merge_section(&mut self, chain: &mut Chain<'a>, section: Section<'a>) -> Result<()> {
        let mut section_entries: BTreeMap<u32, XrefEntry> = section.entries.into_iter().collect();
        if let Some(stream_offset) = section
            .trailer
            .get(b"XRefStm")
            .and_then(Object::as_i64)
            .ok()
            .and_then(|p| usize::try_from(p).ok())
        {
            // Hybrid file: the stream supplies objects the table marks free.
            if let Ok((stream_section, _)) = self.read_section(stream_offset) {
                for (number, entry) in stream_section.entries {
                    let slot = section_entries.entry(number).or_insert(entry);
                    if !slot.is_in_use() {
                        *slot = entry;
                    }
                }
            }
        }
        if chain.entries.len() + section_entries.len() > self.options.max_objects {
            return Err(Error::Limit("cross-reference entry count"));
        }
        if chain.entries.is_empty() {
            // The newest section: nothing to merge with.
            chain.entries = section_entries;
        } else {
            for (number, entry) in section_entries {
                chain.entries.entry(number).or_insert(entry);
            }
        }
        for (key, value) in section.trailer {
            if !chain.trailer.has(&key) {
                chain.trailer.set(key, value);
            }
        }
        debug_assert!(chain.entries.len() <= self.options.max_objects);
        Ok(())
    }

    /// Reads the section at `offset`: a table or a cross-reference stream.
    fn read_section(&mut self, offset: usize) -> Result<(Section<'a>, XrefType)> {
        match self.read_section_exact(offset) {
            Ok(found) => Ok(found),
            Err(error) if self.header_offset > 0 => offset
                .checked_add(self.header_offset)
                .map_or(Err(error), |shifted| self.read_section_exact(shifted)),
            Err(error) => Err(error),
        }
    }

    fn read_section_exact(&mut self, offset: usize) -> Result<(Section<'a>, XrefType)> {
        let pos = crate::lexer::skip_whitespace(self.data, offset);
        if has_keyword(self.data, pos, b"xref") {
            let section = parse_table(
                self.data,
                pos,
                self.options.max_objects,
                self.options.max_nesting,
            )?;
            return Ok((section, XrefType::Table));
        }
        let mut parser = Parser::new(self.data, offset, self.options.max_nesting);
        let (_, object) = parser.indirect_object(&mut direct_length)?;
        let Object::Stream(stream) = object else {
            return Err(Error::Xref(
                "startxref does not point at an xref table or stream",
            ));
        };
        if !stream.dict.has(b"W") {
            return Err(Error::Xref("xref stream without /W"));
        }
        let data = match filters::decode_stream(&stream, self.options.max_stream_decode)? {
            Decoded::Data(data) => data,
            Decoded::Image { .. } => return Err(Error::Xref("xref stream uses an image filter")),
        };
        self.account_decoded(data.len())?;
        let entries = parse_stream_entries(&stream.dict, &data, self.options.max_objects)?;
        Ok((
            Section {
                entries,
                trailer: stream.dict,
            },
            XrefType::Stream,
        ))
    }

    fn account_decoded(&self, bytes: usize) -> Result<()> {
        let total = self.decoded_total.get().saturating_add(bytes);
        self.decoded_total.set(total);
        if total > self.options.max_total_decode {
            Err(Error::Limit("total decompressed bytes"))
        } else {
            Ok(())
        }
    }

    // ----- objects -------------------------------------------------------------

    /// Loads every uncompressed in-use object; relocates broken entries by
    /// scanning. Returns the objects, the compressed entries still to load,
    /// and how many entries had to be relocated.
    fn load_listed(
        &self,
        entries: &BTreeMap<u32, XrefEntry>,
    ) -> (
        BTreeMap<ObjectId, Object<'a>>,
        Vec<PendingCompressed>,
        usize,
    ) {
        // Collected in ascending id order (the entries are visited by object
        // number, one generation each), so the map is bulk-built at the end
        // instead of searched on every insertion.
        let mut parsed = Vec::with_capacity(entries.len());
        let mut pending = Vec::new();
        let mut scratch = Scratch::default();
        let (mut ordinary, repaired) = OrdinaryObjects::new(self.data, entries, self.header_offset);
        for (&number, entry) in entries {
            match *entry {
                XrefEntry::Normal { generation, .. } => {
                    let id = (number, generation);
                    let Some(bytes) = ordinary.window(id) else {
                        continue;
                    };
                    let mut resolve =
                        |length: &Object<'_>| self.resolve_length(length, entries, &mut ordinary);
                    let mut parser = Parser::new(bytes, 0, self.options.max_nesting);
                    if let Ok(object) = parser.indirect_body_with(&mut resolve, &mut scratch) {
                        parsed.push((id, object));
                    }
                }
                XrefEntry::Compressed { container, index } => pending.push(PendingCompressed {
                    number,
                    container,
                    index,
                }),
                XrefEntry::Free | XrefEntry::UnusableFree => {}
            }
        }
        debug_assert!(parsed.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let objects: BTreeMap<ObjectId, Object<'a>> = parsed.into_iter().collect();
        (objects, pending, repaired)
    }

    fn resolve_length(
        &self,
        length: &Object<'_>,
        entries: &BTreeMap<u32, XrefEntry>,
        ordinary: &mut OrdinaryObjects<'_>,
    ) -> Option<usize> {
        match length {
            Object::Integer(value) => usize::try_from(*value).ok(),
            Object::Reference(id) => match *entries.get(&id.0)? {
                XrefEntry::Normal { .. } => ordinary.length(*id),
                XrefEntry::Compressed { container, .. } if id.1 == 0 && !self.encrypted => {
                    self.compressed_length(container, id.0, ordinary)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// The integer object `number`, stored in object stream
    /// `container`, used as a stream `/Length`. Each container is decoded
    /// once; its own `/Length` must be direct, so this does not recurse.
    fn compressed_length(
        &self,
        container: u32,
        number: u32,
        ordinary: &OrdinaryObjects<'_>,
    ) -> Option<usize> {
        if self.length_limit.get().is_some() {
            return None;
        }
        let mut containers = self.length_containers.borrow_mut();
        let lengths = containers
            .entry(container)
            .or_insert_with(|| self.length_container(container, ordinary))
            .as_ref()?;
        let index = lengths.binary_search_by_key(&number, |pair| pair.0).ok()?;
        Some(lengths[index].1)
    }

    /// Parses and decodes object stream `container` for
    /// [`Loader::compressed_length`].
    fn length_container(&self, container: u32, ordinary: &OrdinaryObjects<'_>) -> LengthContainer {
        let bytes = ordinary.window((container, 0))?;
        let mut parser = Parser::new(bytes, 0, self.options.max_nesting);
        let Object::Stream(stream) = parser.indirect_body(&mut direct_length).ok()? else {
            return None;
        };
        if !stream.dict.has_type(b"ObjStm") {
            return None;
        }
        let members = match self.object_stream_data(&stream) {
            Ok(decoded) => decoded?,
            Err(Error::Limit(reason)) => {
                self.length_limit.set(Some(reason));
                return None;
            }
            Err(_) => return None,
        };
        Some(members.into_lengths())
    }

    // ----- recovery ------------------------------------------------------------

    /// Calls `visit` for every parseable indirect object, in file order,
    /// until it returns `false`.
    fn scan(&self, mut visit: impl FnMut(ObjectId, usize, Object<'a>) -> bool) {
        let data = self.data;
        let mut pos = 0;
        // `pos` moves past every keyword found, so the loop ends within
        // `data.len()` passes.
        while let Some(keyword) = find(data, b"obj", pos) {
            debug_assert!(keyword >= pos);
            pos = keyword + 3;
            if data.get(keyword + 3).is_some_and(|&b| is_regular(b)) {
                continue;
            }
            let Some(start) = header_start(data, keyword) else {
                continue;
            };
            let mut parser = Parser::new(data, start, self.options.max_nesting);
            if let Ok((id, object)) = parser.indirect_object(&mut direct_length) {
                pos = parser.position().max(pos);
                if !visit(id, start, object) {
                    break;
                }
            }
        }
    }

    /// Rebuilds objects, cross-reference table and trailer by scanning.
    fn rebuild(&self) -> Result<(BTreeMap<ObjectId, Object<'a>>, Xref, Dictionary<'a>)> {
        let mut objects: BTreeMap<ObjectId, Object<'a>> = BTreeMap::new();
        let mut table = Xref::new(0, XrefType::Table);
        let mut trailer = Dictionary::new();
        let mut over_limit = false;
        self.scan(|id, offset, object| {
            if let Object::Stream(stream) = &object
                && stream.dict.has_type(b"XRef")
            {
                for key in [b"Root".as_slice(), b"Info", b"ID", b"Encrypt"] {
                    if let Ok(value) = stream.dict.get(key) {
                        trailer.set(key, value.clone());
                    }
                }
            }
            // A newer definition of the same object number replaces older ones.
            if let Some(XrefEntry::Normal { generation, .. }) = table.entries.get(&id.0)
                && *generation != id.1
            {
                objects.remove(&(id.0, *generation));
            }
            table.insert(
                id.0,
                XrefEntry::Normal {
                    offset: offset as u64,
                    generation: id.1,
                },
            );
            objects.insert(id, object);
            over_limit = objects.len() > self.options.max_objects;
            !over_limit
        });
        if over_limit {
            return Err(Error::Limit("object count"));
        }
        let mut pos = 0;
        // `pos` moves past every keyword found, so the loop ends within
        // `data.len()` passes.
        while let Some(keyword) = find(self.data, b"trailer", pos) {
            debug_assert!(keyword >= pos);
            pos = keyword + b"trailer".len();
            let mut parser = Parser::new(self.data, pos, self.options.max_nesting);
            if let Ok(Object::Dictionary(dict)) = parser.object() {
                for (key, value) in dict {
                    trailer.set(key, value);
                }
            }
        }
        clean_trailer(&mut trailer);
        if objects.is_empty() {
            return Err(Error::Xref("no usable cross-reference data or objects"));
        }
        table.size = table
            .entries
            .keys()
            .next_back()
            .map_or(0, |n| n.saturating_add(1));
        Ok((objects, table, trailer))
    }

    // ----- encryption and object streams ----------------------------------------

    fn handle_encryption(
        &mut self,
        document: &mut Document<'_>,
        extraction: Extraction,
        hold: bool,
    ) -> Result<()> {
        let (encrypt_id, encrypt_dict) = match document.trailer.get(b"Encrypt") {
            Ok(Object::Reference(id)) => match document.objects.get(id).map(Object::as_dict) {
                Some(Ok(dict)) => (Some(*id), dict.clone()),
                _ => (Some(*id), Dictionary::new()),
            },
            Ok(Object::Dictionary(dict)) => (None, dict.clone()),
            _ => (None, Dictionary::new()),
        };
        let first_id = document
            .trailer
            .get(b"ID")
            .and_then(Object::as_array)
            .ok()
            .and_then(|ids| ids.first())
            .and_then(|id| id.as_str().ok())
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        let pending = match extraction {
            Extraction::Listed(listed) => Some(listed),
            Extraction::All => None,
        };
        let state = EncryptionState {
            dict: encrypt_dict,
            object_id: encrypt_id,
            first_id,
            pending,
        };
        if !hold
            && let Ok(handler) =
                SecurityHandler::new(&state.dict, &state.first_id, &self.options.password)
        {
            self.finish_decryption(document, &handler, state)
        } else {
            document.encryption = Some(state);
            Ok(())
        }
    }

    /// Decrypts all loaded objects, then loads compressed objects.
    pub(crate) fn finish_decryption(
        &mut self,
        document: &mut Document<'_>,
        handler: &SecurityHandler,
        state: EncryptionState<'_>,
    ) -> Result<()> {
        let is_plain = |id, object: &Object<'_>| {
            Some(id) == state.object_id
                || matches!(object, Object::Stream(stream) if stream.dict.has_type(b"XRef"))
        };
        let encrypted = document
            .objects
            .iter_mut()
            .map(|(&id, object)| (id, object));
        handler.decrypt_objects(encrypted.filter(|(id, object)| !is_plain(*id, object)))?;
        if let Some(id) = state.object_id {
            document.objects.remove(&id);
            document
                .reference_table
                .entries
                .insert(id.0, XrefEntry::Free);
        }
        document.trailer.remove(b"Encrypt");
        document.was_encrypted = true;
        document.decryption = Some(handler.info());
        document.permissions_verified = handler.permissions_verified();
        document.integrity = Some(handler.integrity());
        document.encryption = None;
        let extraction = state.pending.map_or(Extraction::All, Extraction::Listed);
        self.extract(document, extraction)
    }

    fn extract(&mut self, document: &mut Document<'_>, extraction: Extraction) -> Result<()> {
        match extraction {
            Extraction::Listed(listed) => {
                let containers: BTreeSet<_> =
                    listed.into_iter().map(|item| item.container).collect();
                for container in containers {
                    self.extract_container(document, container, false)?;
                }
            }
            Extraction::All => {
                let containers: Vec<u32> = document
                    .objects
                    .iter()
                    .filter(|(_, o)| o.as_stream().is_ok_and(|s| s.dict.has_type(b"ObjStm")))
                    .map(|(id, _)| id.0)
                    .collect();
                for container in containers {
                    self.extract_container(document, container, true)?;
                }
            }
        }
        repair_root(document);
        Ok(())
    }

    /// Walk the header once. Matching by object number also tolerates stale
    /// xref indexes without a linear fallback search for every entry.
    fn extract_container(
        &self,
        document: &mut Document<'_>,
        container: u32,
        recovering: bool,
    ) -> Result<()> {
        let Some(Object::Stream(stream)) = document.objects.get(&(container, 0)) else {
            return Ok(());
        };
        let Some(decoded) = self.object_stream_data(stream)? else {
            return Ok(());
        };
        let mut scratch = Scratch::default();
        for index in 0..decoded.starts.len() {
            let (number, bytes) = decoded.member(index);
            let entry = document.reference_table.get(number);
            if recovering {
                if entry.is_some() {
                    continue;
                }
                if document.reference_table.len() >= self.options.max_objects {
                    return Err(Error::Limit("object count"));
                }
            } else if !matches!(entry, Some(XrefEntry::Compressed {container: owner, ..}) if *owner == container)
            {
                continue;
            }
            if document.objects.contains_key(&(number, 0)) {
                continue;
            }
            if let Some(object) = self.parse_member(bytes, &mut scratch)? {
                document.objects.insert((number, 0), object);
                if recovering {
                    document.reference_table.insert(
                        number,
                        XrefEntry::Compressed {
                            container,
                            index: u32::try_from(index)
                                .map_err(|_| Error::Limit("object stream index"))?,
                        },
                    );
                }
            }
        }
        Ok(())
    }

    fn parse_member<'object>(
        &self,
        bytes: &[u8],
        scratch: &mut Scratch<'object>,
    ) -> Result<Option<Object<'object>>> {
        // The parser charges before descending, including nodes in objects
        // that later fail. A dense array must not allocate past the budget.
        const NODE_BYTES: usize = size_of::<(Vec<u8>, Object<'static>)>();
        let remaining = self.parse_bytes_left.get();
        let allowance = u32::try_from(remaining / NODE_BYTES).unwrap_or(u32::MAX);
        let mut parser = Parser::new(bytes, 0, self.options.max_nesting);
        parser.objects_left = allowance;
        let parsed = parser.object_with(scratch);
        let used = (allowance - parser.objects_left) as usize;
        self.parse_bytes_left.set(remaining - used * NODE_BYTES);
        match parsed {
            Err(Error::Limit(_)) if parser.objects_left == 0 => {
                Err(Error::Limit("object stream allocation"))
            }
            // Bytes left between the end of the object and the start of the
            // next member are ignored, as other readers do: some writers
            // leave a stale object there.
            Ok(object) => Ok(Some(object)),
            _ => Ok(None),
        }
    }

    /// Unusable streams are skipped. Resource limits always fail the load.
    fn object_stream_data(&self, stream: &Stream<'_>) -> Result<Option<ObjectStream>> {
        let count = stream.dict.get(b"N").and_then(Object::as_i64).unwrap_or(0);
        let first = stream
            .dict
            .get(b"First")
            .and_then(Object::as_i64)
            .unwrap_or(-1);
        let (Ok(count), Ok(first)) = (usize::try_from(count), usize::try_from(first)) else {
            return Ok(None);
        };
        let remaining = self
            .options
            .max_total_decode
            .saturating_sub(self.decoded_total.get());
        let data =
            match filters::decode_stream(stream, self.options.max_stream_decode.min(remaining)) {
                Ok(Decoded::Data(data)) => data,
                Ok(Decoded::Image { .. }) | Err(Error::Filter { .. } | Error::Unsupported(_)) => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
        self.account_decoded(data.len())?;
        let Some(header) = data.get(..first) else {
            return Ok(None);
        };
        if count > header.len().div_ceil(4) || count > self.options.max_objects {
            return Ok(None);
        }
        let left = self.parse_bytes_left.get();
        let after_index = count
            .checked_mul(size_of::<(u32, usize)>())
            .and_then(|size| left.checked_sub(size))
            .ok_or(Error::Limit("object stream index"))?;
        self.parse_bytes_left.set(after_index);
        let Some(starts) = object_stream_header(header, count, data.len()) else {
            return Ok(None);
        };
        Ok(Some(ObjectStream { data, starts }))
    }

    /// Continues a load that stopped at encryption, with the security
    /// handler that `unlock` makes.
    pub(crate) fn resume(
        document: &mut Document<'_>,
        unlock: impl FnOnce(&EncryptionState<'_>) -> Result<SecurityHandler>,
        options: &'o LoadOptions,
    ) -> Result<()> {
        let Some(state) = document.encryption.take() else {
            return Ok(());
        };
        let handler = match unlock(&state) {
            Ok(handler) => handler,
            Err(error) => {
                document.encryption = Some(state);
                return Err(error);
            }
        };
        let mut loader = Loader::new(&[], options, 0);
        loader.finish_decryption(document, &handler, state)?;
        document.recompute_max_id();
        Ok(())
    }
}

/// Validate every start before parsing any body. A partial header would
/// leave the final known member free to consume the rest of the container.
fn object_stream_header(header: &[u8], count: usize, data_len: usize) -> Option<Vec<(u32, usize)>> {
    const INITIAL_PAIRS: usize = 256;
    let mut starts = Vec::with_capacity(count.min(INITIAL_PAIRS));
    let mut pos = 0;
    for _ in 0..count {
        let (number, after) = read_unsigned(header, crate::lexer::skip_whitespace(header, pos))?;
        let (offset, after) = read_unsigned(header, crate::lexer::skip_whitespace(header, after))?;
        let start = header.len().checked_add(usize::try_from(offset).ok()?)?;
        if start >= data_len
            || starts
                .last()
                .is_some_and(|&(_, previous)| previous >= start)
        {
            return None;
        }
        starts.push((u32::try_from(number).ok()?, start));
        pos = after;
    }
    if crate::lexer::skip_whitespace(header, pos) != header.len() {
        return None;
    }
    // Use the existing index as scratch, restoring physical order before
    // deriving any slices. The common ascending case requires no sorting.
    if !starts.windows(2).all(|pair| pair[0].0 < pair[1].0) {
        starts.sort_unstable_by_key(|pair| pair.0);
        if starts.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return None;
        }
        starts.sort_unstable_by_key(|pair| pair.1);
    }
    Some(starts)
}

/// Read only a nonnegative integer and its surrounding whitespace. The
/// caller checks the terminator (end of a member or the endobj keyword).
fn integer_token(bytes: &[u8], pos: usize) -> Option<(usize, usize)> {
    let start = crate::lexer::skip_whitespace(bytes, pos);
    let start = start + usize::from(bytes.get(start) == Some(&b'+'));
    let (value, end) = read_unsigned(bytes, start)?;
    if bytes.get(end).is_some_and(|&byte| is_regular(byte)) {
        return None;
    }
    Some((
        usize::try_from(value).ok()?,
        crate::lexer::skip_whitespace(bytes, end),
    ))
}

fn integer_length(bytes: &[u8]) -> Option<usize> {
    let (length, end) = integer_token(bytes, 0)?;
    (end == bytes.len()).then_some(length)
}

/// A length resolver that accepts only direct integers.
fn direct_length(length: &Object<'_>) -> Option<usize> {
    length.as_i64().ok().and_then(|v| usize::try_from(v).ok())
}

/// Finds `%PDF-` in the first 1024 bytes; returns its offset and version.
fn find_header(data: &[u8]) -> Result<(usize, String)> {
    let window = &data[..data.len().min(1024 + 8)];
    let offset = find(window, b"%PDF-", 0)
        .filter(|&offset| offset <= 1024)
        .ok_or(Error::Header)?;
    let version: String = data[offset + 5..]
        .iter()
        .take(8)
        .take_while(|b| b.is_ascii_digit() || **b == b'.')
        .map(|&b| char::from(b))
        .collect();
    let version = if version.is_empty() {
        "1.4".to_owned()
    } else {
        version
    };
    debug_assert!(offset <= 1024 && version.len() <= 8);
    Ok((offset, version))
}

/// Finds the offset named by the last `startxref` keyword. The keyword
/// must be followed by an offset and, after it, an `%%EOF` marker.
fn locate_startxref(data: &[u8]) -> Option<usize> {
    let tail_start = data.len().saturating_sub(TAIL_WINDOW);
    let keyword = rfind(data, b"startxref", data.len())
        .filter(|&k| k >= tail_start)
        .or_else(|| rfind(data, b"startxref", data.len()))?;
    let pos = crate::lexer::skip_whitespace(data, keyword + b"startxref".len());
    let (offset, after) = read_unsigned(data, pos)?;
    find(data, b"%%EOF", after)?;
    usize::try_from(offset).ok()
}

/// Finds the start of `N G` before the `obj` keyword at `keyword`.
fn header_start(data: &[u8], keyword: usize) -> Option<usize> {
    assert!(keyword <= data.len());
    let mut pos = keyword;
    let skip_back_ws = |mut p: usize| {
        while p > 0 && is_whitespace(data[p - 1]) {
            p -= 1;
        }
        p
    };
    let skip_back_digits = |mut p: usize| {
        let end = p;
        while p > 0 && data[p - 1].is_ascii_digit() {
            p -= 1;
        }
        (p < end).then_some(p)
    };
    let ws_end = pos;
    pos = skip_back_ws(pos);
    if pos == ws_end {
        return None;
    }
    pos = skip_back_digits(pos)?;
    let ws_end = pos;
    pos = skip_back_ws(pos);
    if pos == ws_end {
        return None;
    }
    pos = skip_back_digits(pos)?;
    if pos > 0 && is_regular(data[pos - 1]) {
        return None;
    }
    debug_assert!(pos < keyword);
    Some(pos)
}

fn clean_trailer(trailer: &mut Dictionary<'_>) {
    for key in XREF_ONLY_KEYS {
        trailer.remove(key);
    }
    if trailer.has_type(b"XRef") {
        trailer.remove(b"Type");
    }
}

/// Whether the trailer's `/Root` names a loaded dictionary.
fn has_valid_root(document: &Document<'_>) -> bool {
    document
        .trailer
        .get(b"Root")
        .and_then(Object::as_reference)
        .is_ok_and(|id| {
            document
                .objects
                .get(&id)
                .is_some_and(|o| o.as_dict().is_ok())
        })
}

/// Points a missing or dangling trailer `/Root` at the catalog with the
/// highest object number, when one exists.
fn repair_root(document: &mut Document<'_>) {
    if has_valid_root(document) {
        return;
    }
    let catalog = document
        .objects
        .iter()
        .rev()
        .find(|(_, object)| object.as_dict().is_ok_and(|d| d.has_type(b"Catalog")))
        .map(|(id, _)| *id);
    if let Some(id) = catalog {
        document.trailer.set("Root", Object::Reference(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_lengths_cache_hits_and_misses_by_physical_offset() {
        let mut data = b"1 0 obj 42 endobj\n".to_vec();
        let invalid = data.len();
        data.extend_from_slice(b"2 0 obj %");
        data.extend(std::iter::repeat_n(b'x', 65536));
        data.extend_from_slice(b"\n[42] endobj");
        let entry = |offset: usize| XrefEntry::Normal {
            offset: offset as u64,
            generation: 0,
        };
        let entries = BTreeMap::from([
            (1, entry(0)),
            (2, entry(invalid)),
            (3, entry(invalid)),
            (4, entry(0)),
        ]);
        let (mut ordinary, _) = OrdinaryObjects::new(&data, &entries, 0);
        for _ in 0..64 {
            assert_eq!(ordinary.length((4, 0)), None);
            assert_eq!(ordinary.length((1, 0)), Some(42));
            assert_eq!(ordinary.length((2, 0)), None);
            assert_eq!(ordinary.length((3, 0)), None);
        }
        assert_eq!(ordinary.windows.len(), 2);
        assert!(ordinary.window((3, 0)).is_none());
        assert_eq!(ordinary.lengths.get(&(1, 0)), Some(&Some(42)));
        assert_eq!(ordinary.lengths.get(&(2, 0)), Some(&None));
    }
}
