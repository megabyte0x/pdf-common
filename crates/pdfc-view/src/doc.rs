//! Opening a file: cross-references, repair, objects on demand and pages.
use crate::crypt::Crypt;
use crate::filter;
use crate::lex::{Lexer, Tok, is_regular, is_space, number};
use crate::obj::{Data, Dict, Name, Obj, Stream};
use crate::sync::lock;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::ThreadId;

/// Object numbers below this live in a flat table.
const DENSE_OBJECTS_MAX: usize = 16_777_216;
/// Cross-reference sections followed through `/Prev`.
const XREF_SECTIONS_MAX: usize = 1_000_000;
/// References followed before giving up on a chain.
const REFERENCE_CHAIN_MAX: usize = 64;
/// Decoded bytes accepted from one object stream.
const OBJECT_STREAM_BYTES_MAX: usize = 256 << 20;
/// Bytes of decoded object streams kept at once.
const OBJECT_STREAM_CACHE_BYTES_MAX: u64 = 3 << 30;
/// Objects kept once read.
const CACHED_OBJECTS_MAX: u64 = 4_000_000;
/// Streams nested through their own `/Length` or object streams.
const LOAD_DEPTH_MAX: u32 = 6;
const SHARDS: usize = 64;

/// Why a document or a page cannot be shown.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The file cannot be read.
    File(std::io::ErrorKind),
    /// The bytes hold no readable PDF.
    NotPdf,
    /// The document needs a password.
    Password,
    /// There is no such page.
    NoPage,
    /// The page has no usable size.
    PageSize,
    /// A page needs more memory or work than allowed.
    Limit(&'static str),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::File(kind) => write!(f, "cannot read the file: {kind}"),
            Self::NotPdf => f.write_str("not a readable PDF"),
            Self::Password => f.write_str("the document needs a password"),
            Self::NoPage => f.write_str("no such page"),
            Self::PageSize => f.write_str("the page has no usable size"),
            Self::Limit(what) => write!(f, "limit exceeded: {what}"),
        }
    }
}
impl std::error::Error for Error {}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Entry {
    None,
    Free,
    At(u64),
    In(u32, u32),
}

/// The cross-reference table: one packed word per object.
#[derive(Default)]
struct Xref {
    dense: Vec<u64>,
    sparse: HashMap<u32, u64>,
}

const KIND_FREE: u64 = 1 << 62;
const KIND_AT: u64 = 2 << 62;
const KIND_IN: u64 = 3 << 62;

impl Xref {
    fn get(&self, n: u32) -> Entry {
        let w = match self.dense.get(n as usize) {
            Some(w) => *w,
            None => self.sparse.get(&n).copied().unwrap_or(0),
        };
        match w >> 62 {
            1 => Entry::Free,
            2 => Entry::At(w & (KIND_FREE - 1)),
            3 => Entry::In((w >> 30) as u32, (w & 0x3fff_ffff) as u32),
            _ => Entry::None,
        }
    }
    fn set(&mut self, n: u32, e: Entry, replace: bool) {
        let w = match e {
            Entry::None => 0,
            Entry::Free => KIND_FREE,
            Entry::At(o) => KIND_AT | (o & (KIND_FREE - 1)),
            Entry::In(s, i) => KIND_IN | u64::from(s) << 30 | u64::from(i & 0x3fff_ffff),
        };
        let i = n as usize;
        // Grow in step with the entries really seen, not with one far number.
        if i >= self.dense.len() && i < DENSE_OBJECTS_MAX && i <= self.dense.len() * 2 + 65_536 {
            self.dense.resize(i + 1, 0);
        }
        if let Some(slot) = self.dense.get_mut(i) {
            if replace || *slot == 0 {
                *slot = w;
            }
        } else if replace {
            self.sparse.insert(n, w);
        } else {
            self.sparse.entry(n).or_insert(w);
        }
    }
    // An entry moved into the dense range later would hide a sparse one.
    fn settle(&mut self) {
        let len = self.dense.len();
        let moved: Vec<(u32, u64)> = self
            .sparse
            .iter()
            .filter(|(n, _)| (**n as usize) < len)
            .map(|(n, w)| (*n, *w))
            .collect();
        for (n, w) in moved {
            self.sparse.remove(&n);
            if self.dense[n as usize] == 0 {
                self.dense[n as usize] = w;
            }
        }
    }
    fn is_empty(&self) -> bool {
        self.dense.iter().all(|w| *w == 0) && self.sparse.is_empty()
    }
}

struct ObjStm {
    data: Vec<u8>,
    // Object number and offset of each object.
    index: Vec<(u32, u32)>,
}

// A table put together from the objects themselves, and what it found for
// the trailer.
type Repaired = (Xref, Vec<(Name, Obj)>);

/// An open document.
pub struct Document {
    pub(crate) data: Vec<u8>,
    xref: Xref,
    repaired: OnceLock<Option<Repaired>>,
    use_repaired: AtomicBool,
    pub(crate) trailer: Arc<Dict>,
    pub(crate) crypt: Option<Crypt>,
    shift: usize,
    cache: Vec<Mutex<HashMap<u32, Obj>>>,
    cached: AtomicU64,
    objstms: Mutex<HashMap<u32, Option<Arc<ObjStm>>>>,
    objstm_bytes: AtomicU64,
    // Object streams being opened, and by which thread: one can ask for an
    // object it holds itself.
    opening: Mutex<Vec<(ThreadId, u32)>>,
    // Glyphs as they were drawn on earlier pages.
    pub(crate) glyphs: Arc<crate::glyphs::Book>,
    /// Painters that have nothing to do, with their buffers.
    pub(crate) painters: Mutex<Vec<Box<crate::paint::Painter>>>,
    // The thread that is repairing the table, which reads objects as it goes.
    repairing: Mutex<Option<ThreadId>>,
    // From here on there is no `endstream` in the file.
    no_endstream: AtomicUsize,
    root: Obj,
    pages: OnceLock<usize>,
    pub(crate) fonts: crate::font::FontCache,
    pub(crate) stores: crate::store::Stores,
}

impl std::fmt::Debug for Document {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Document")
            .field("bytes", &self.data.len())
            .finish_non_exhaustive()
    }
}

/// What a page is made of, with inherited attributes resolved.
#[derive(Clone, Debug)]
pub struct Page {
    /// The page dictionary.
    pub(crate) dict: Arc<Dict>,
    /// Its resources, possibly inherited.
    pub(crate) resources: Obj,
    /// The visible box in user space: left, bottom, right, top.
    pub bounds: [f64; 4],
    /// Clockwise rotation: 0, 90, 180 or 270.
    pub rotate: u16,
    /// Size of a user space unit in 1/72 inch.
    pub user_unit: f64,
}

impl Page {
    /// Width and height in points, as shown.
    #[must_use]
    pub fn size(&self) -> (f64, f64) {
        let w = (self.bounds[2] - self.bounds[0]) * self.user_unit;
        let h = (self.bounds[3] - self.bounds[1]) * self.user_unit;
        if self.rotate % 180 == 90 {
            (h, w)
        } else {
            (w, h)
        }
    }
}

pub(crate) fn find(hay: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let first = *needle.first()?;
    let mut p = from;
    while p + needle.len() <= hay.len() {
        let end = hay.len() - needle.len() + 1;
        // `position` over bytes vectorizes poorly; go by 16-byte steps.
        let mut q = p;
        while q + 16 <= end {
            let chunk = &hay[q..q + 16];
            let mut any = 0u8;
            for &b in chunk {
                any |= u8::from(b == first);
            }
            if any != 0 {
                break;
            }
            q += 16;
        }
        while q < end && hay[q] != first {
            q += 1;
        }
        if q >= end {
            return None;
        }
        if &hay[q..q + needle.len()] == needle {
            return Some(q);
        }
        p = q + 1;
    }
    None
}

fn rfind(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).rposition(|w| w == needle)
}

impl Document {
    /// Opens a file, which is read whole.
    ///
    /// # Errors
    /// [`Error::File`] when it cannot be read, and those of [`Self::open`].
    pub fn open_file(path: impl AsRef<std::path::Path>) -> Result<Self, Error> {
        let data = crate::files::read(path.as_ref()).map_err(|e| Error::File(e.kind()))?;
        Self::open(data)
    }

    /// Opens a document. Objects are read when they are needed, so this is
    /// quick even for very large files.
    ///
    /// # Errors
    /// [`Error::NotPdf`] when no object can be found, [`Error::Password`]
    /// when the empty password does not open it.
    pub fn open(data: Vec<u8>) -> Result<Self, Error> {
        let head = &data[..data.len().min(1024)];
        let shift = find(head, b"%PDF-", 0).unwrap_or(0);
        let mut doc = Self {
            data,
            xref: Xref::default(),
            repaired: OnceLock::new(),
            use_repaired: AtomicBool::new(false),
            trailer: Arc::default(),
            crypt: None,
            shift: 0,
            cache: (0..SHARDS).map(|_| Mutex::default()).collect(),
            cached: AtomicU64::new(0),
            objstms: Mutex::default(),
            objstm_bytes: AtomicU64::new(0),
            opening: Mutex::default(),
            glyphs: Arc::default(),
            painters: Mutex::default(),
            repairing: Mutex::default(),
            no_endstream: AtomicUsize::new(usize::MAX),
            root: Obj::Null,
            pages: OnceLock::new(),
            fonts: crate::font::FontCache::default(),
            stores: crate::store::Stores::default(),
        };
        let mut found = false;
        for s in if shift == 0 { [0, 0] } else { [0, shift] } {
            if let Some((mut xref, trailer)) = doc.read_xrefs(s) {
                xref.settle();
                doc.xref = xref;
                doc.trailer = Arc::new(Dict::new(trailer));
                doc.shift = s;
                doc.setup();
                if doc.has_pages() {
                    found = true;
                    break;
                }
                doc.forget();
            }
            if shift == 0 {
                break;
            }
        }
        if !found {
            doc.shift = 0;
            let Some(Some((_, trailer))) = Some(doc.repair()) else {
                return Err(Error::NotPdf);
            };
            let trailer = trailer.clone();
            doc.use_repaired.store(true, Ordering::Relaxed);
            doc.trailer = Arc::new(Dict::new(trailer));
            doc.setup();
            if !doc.has_pages() {
                return Err(if doc.crypt.as_ref().is_some_and(Crypt::locked) {
                    Error::Password
                } else {
                    Error::NotPdf
                });
            }
        }
        if doc.crypt.as_ref().is_some_and(Crypt::locked) {
            return Err(Error::Password);
        }
        Ok(doc)
    }

    fn forget(&mut self) {
        for c in &self.cache {
            lock(c).clear();
        }
        lock(&self.objstms).clear();
        self.crypt = None;
        self.root = Obj::Null;
    }

    fn setup(&mut self) {
        self.crypt = None;
        let enc = self.get(&self.trailer, b"Encrypt");
        if let Some(d) = enc.dict() {
            let id = match self.get(&self.trailer, b"ID") {
                Obj::Arr(a) => match a.first().map(|o| self.resolve(o)) {
                    Some(Obj::Str(s)) => s.to_vec(),
                    _ => Vec::new(),
                },
                _ => Vec::new(),
            };
            let skip = match self.trailer.raw(b"Encrypt") {
                Some(Obj::Ref(n)) => *n,
                _ => 0,
            };
            let crypt = Some(Crypt::new(self, d, &id, skip));
            // Strings read so far were not decrypted.
            for c in &self.cache {
                lock(c).clear();
            }
            lock(&self.objstms).clear();
            self.crypt = crypt;
        }
        self.root = self.get(&self.trailer, b"Root");
    }

    fn has_pages(&self) -> bool {
        let Some(root) = self.root.dict() else {
            return false;
        };
        self.get(root, b"Pages").dict().is_some()
    }

    pub(crate) fn root(&self) -> Option<&Arc<Dict>> {
        self.root.dict()
    }

    // ------------------------------------------------------------- xref

    fn read_xrefs(&self, shift: usize) -> Option<(Xref, Vec<(Name, Obj)>)> {
        let d = &self.data;
        let tail = d.len().saturating_sub(2048);
        let at = tail + rfind(&d[tail..], b"startxref")?;
        let mut lex = Lexer::new(d, at + 9);
        let Tok::Int(start) = lex.token() else {
            return None;
        };
        let mut xref = Xref::default();
        let mut trailer: Option<Vec<(Name, Obj)>> = None;
        let mut seen = HashSet::new();
        let mut next = Some(usize::try_from(start).ok()?);
        while let Some(at) = next.take() {
            if !seen.insert(at) || seen.len() > XREF_SECTIONS_MAX {
                break;
            }
            let Some(dict) = self.read_section(at.checked_add(shift)?, &mut xref, &mut seen, shift)
            else {
                trailer.as_ref()?;
                break;
            };
            next = dict
                .raw(b"Prev")
                .and_then(Obj::int)
                .and_then(|v| usize::try_from(v).ok());
            if trailer.is_none() {
                trailer = Some(dict.entries().to_vec());
            }
        }
        if xref.is_empty() {
            return None;
        }
        Some((xref, trailer?))
    }

    fn read_section(
        &self,
        at: usize,
        xref: &mut Xref,
        seen: &mut HashSet<usize>,
        shift: usize,
    ) -> Option<Arc<Dict>> {
        let d = &self.data;
        let mut lex = Lexer::new(d, at);
        lex.skip_space();
        if d.get(lex.pos..)?.starts_with(b"xref") {
            lex.pos += 4;
            let dict = self.read_table(&mut lex, xref)?;
            if let Some(x) = dict.raw(b"XRefStm").and_then(Obj::int)
                && let Ok(x) = usize::try_from(x)
                && seen.insert(x)
            {
                self.read_xref_stream(x.saturating_add(shift), xref);
            }
            Some(dict)
        } else {
            self.read_xref_stream(lex.pos, xref)
        }
    }

    #[allow(clippy::unused_self)]
    fn read_table(&self, lex: &mut Lexer<'_>, xref: &mut Xref) -> Option<Arc<Dict>> {
        let d = lex.buf;
        loop {
            let first = match lex.token() {
                Tok::Int(v) => v,
                Tok::Word(b"trailer") => {
                    return lex.object(true)?.dict().cloned();
                }
                _ => return None,
            };
            let Tok::Int(count) = lex.token() else {
                return None;
            };
            let mut first = first;
            let mut i = 0i64;
            while i < count {
                lex.skip_space();
                let line = &d[lex.pos.min(d.len())..];
                if line.first().is_none_or(|b| !b.is_ascii_digit()) {
                    break;
                }
                let (_, off, _, n) = number(line)?;
                let mut p = lex.pos + n;
                while d.get(p).is_some_and(|&b| is_space(b)) {
                    p += 1;
                }
                let (_, generation, _, n) = number(d.get(p..)?)?;
                p += n;
                while d.get(p).is_some_and(|&b| is_space(b)) {
                    p += 1;
                }
                let kind = *d.get(p)?;
                if kind != b'n' && kind != b'f' {
                    break;
                }
                lex.pos = p + 1;
                // Tables that start at 1 with the free head entry are off by one.
                if i == 0 && first == 1 && kind == b'f' && off == 0 && generation == 65_535 {
                    first = 0;
                }
                if let Ok(num) = u32::try_from(first.saturating_add(i)) {
                    let e = if kind == b'n' && off > 0 {
                        Entry::At(off as u64)
                    } else {
                        Entry::Free
                    };
                    xref.set(num, e, false);
                }
                i += 1;
            }
        }
    }

    fn read_xref_stream(&self, at: usize, xref: &mut Xref) -> Option<Arc<Dict>> {
        let (_, obj) = self.parse_at(at, None, 0)?;
        let s = obj.stream()?.clone();
        if s.dict.raw(b"Type").and_then(Obj::name) != Some(b"XRef") {
            return None;
        }
        let data = filter::decode_plain(self, &s, 1 << 30);
        let w: Vec<usize> = s
            .dict
            .raw(b"W")?
            .arr()?
            .iter()
            .map(|o| usize::try_from(o.int().unwrap_or(0)).unwrap_or(0))
            .collect();
        if w.len() < 3 || w.iter().any(|&n| n > 16) {
            return None;
        }
        let row = w[0] + w[1] + w[2];
        if row == 0 {
            return Some(s.dict.clone());
        }
        let size = s.dict.raw(b"Size").and_then(Obj::int).unwrap_or(0);
        let index: Vec<i64> = match s.dict.raw(b"Index").and_then(Obj::arr) {
            Some(a) => a.iter().map(|o| o.int().unwrap_or(0)).collect(),
            None => vec![0, size],
        };
        let mut rows = data.chunks_exact(row);
        let field = |b: &[u8]| b.iter().fold(0u64, |v, &x| v << 8 | u64::from(x));
        'all: for pair in index.chunks_exact(2) {
            let mut k = 0i64;
            while k < pair[1] {
                let Some(r) = rows.next() else {
                    break 'all;
                };
                if let Ok(num) = u32::try_from(pair[0].saturating_add(k)) {
                    let kind = if w[0] == 0 { 1 } else { field(&r[..w[0]]) };
                    let a = field(&r[w[0]..w[0] + w[1]]);
                    let b = field(&r[w[0] + w[1]..row]);
                    let e = match kind {
                        1 => Entry::At(a),
                        2 => Entry::In(a as u32, b as u32),
                        _ => Entry::Free,
                    };
                    xref.set(num, e, false);
                }
                k += 1;
            }
        }
        Some(s.dict.clone())
    }

    /// Rebuilds the table by looking for objects in the whole file.
    fn repair(&self) -> Option<&(Xref, Vec<(Name, Obj)>)> {
        let me = std::thread::current().id();
        if self.repaired.get().is_none() && *lock(&self.repairing) == Some(me) {
            return None;
        }
        self.repaired
            .get_or_init(|| {
                *lock(&self.repairing) = Some(me);
                let d = &self.data;
                let mut xref = Xref::default();
                let mut trailer: Vec<(Name, Obj)> = Vec::new();
                let mut objstms = Vec::new();
                let mut catalog = None;
                let mut trailer_budget = d.len() as u64 * 4 + (1 << 20);
                let mut p = 0;
                while let Some(at) = find(d, b"obj", p) {
                    p = at + 3;
                    // Trailers since the last object.
                    if at >= 3 && &d[at - 3..at] == b"end" {
                        continue;
                    }
                    let Some((num, start)) = object_header_before(d, at) else {
                        continue;
                    };
                    xref.set(num, Entry::At(start as u64), true);
                    // What kind of object it is shows in its first bytes.
                    let head = &d[p..d.len().min(p + 400)];
                    let head = &head[..find(head, b"stream", 0).unwrap_or(head.len())];
                    if find(head, b"/ObjStm", 0).is_some() {
                        objstms.push(num);
                    }
                    if let Some(c) = find(head, b"/Catalog", 0)
                        && find(&head[..c], b"endobj", 0).is_none()
                    {
                        catalog = Some(num);
                    }
                    if find(head, b"/XRef", 0).is_some()
                        && let Some(Obj::Dict(x)) = Lexer::new(d, p).object(true)
                    {
                        merge_trailer(&mut trailer, &x);
                    }
                }
                let mut p = 0;
                while let Some(at) = find(d, b"trailer", p) {
                    p = at + 7;
                    let mut lex = Lexer::new(d, p);
                    lex.skip_space();
                    if d.get(lex.pos..).is_some_and(|r| r.starts_with(b"<<")) {
                        let end = d.len().min(lex.pos + (1 << 16));
                        let mut lex = Lexer::new(&d[..end], lex.pos);
                        if let Some(Obj::Dict(x)) = lex.object(true) {
                            merge_trailer(&mut trailer, &x);
                        }
                        let used = (lex.pos - p) as u64;
                        if used > trailer_budget {
                            break;
                        }
                        trailer_budget -= used;
                    }
                }
                // Objects inside object streams.
                for n in objstms.iter().copied() {
                    let Entry::At(off) = xref.get(n) else {
                        continue;
                    };
                    let Some((_, Obj::Stream(s))) = self.parse_at(off as usize, None, 1) else {
                        continue;
                    };
                    if self.trailer_encrypts(&trailer) {
                        break;
                    }
                    if let Some(os) = self.parse_objstm(&s) {
                        for (i, (num, off)) in os.index.iter().enumerate() {
                            if xref.get(*num) == Entry::None {
                                xref.set(*num, Entry::In(n, i as u32), true);
                            }
                            let body = &os.data[(*off as usize).min(os.data.len())..];
                            let body = &body[..body.len().min(200)];
                            if catalog.is_none() && find(body, b"/Catalog", 0).is_some() {
                                catalog = Some(*num);
                            }
                        }
                    }
                }
                xref.settle();
                if xref.is_empty() {
                    return None;
                }
                let has_root = trailer.iter().any(|(k, v)| {
                    k.bytes() == b"Root" && matches!(v, Obj::Ref(n) if xref.get(*n) != Entry::None)
                });
                if !has_root && let Some(c) = catalog {
                    trailer.push((Name::new(b"Root"), Obj::Ref(c)));
                }
                Some((xref, trailer))
            })
            .as_ref()
    }

    #[allow(clippy::unused_self)]
    fn trailer_encrypts(&self, t: &[(Name, Obj)]) -> bool {
        t.iter().any(|(k, _)| k.bytes() == b"Encrypt")
    }

    // ---------------------------------------------------------- objects

    // Reads "N G obj ..." at an offset.
    fn parse_at(&self, at: usize, want: Option<u32>, depth: u32) -> Option<(u32, Obj)> {
        let d = &self.data;
        if at >= d.len() {
            return None;
        }
        let mut lex = Lexer::new(d, at);
        let Tok::Int(num) = lex.token() else {
            return None;
        };
        let num = u32::try_from(num).ok()?;
        if want.is_some_and(|w| w != num) {
            return None;
        }
        let Tok::Int(generation) = lex.token() else {
            return None;
        };
        lex.skip_space();
        if !d[lex.pos..].starts_with(b"obj") {
            return None;
        }
        lex.pos += 3;
        let obj = lex.object(true).unwrap_or(Obj::Null);
        let id = (num, generation as u16);
        if let Obj::Dict(dict) = &obj {
            lex.skip_space();
            if d[lex.pos.min(d.len())..].starts_with(b"stream") {
                let mut start = lex.pos + 6;
                // Spaces before the line end are not allowed, but seen.
                let mut q = start;
                while matches!(d.get(q), Some(b' ' | b'\t')) {
                    q += 1;
                }
                if matches!(d.get(q), Some(b'\r' | b'\n')) {
                    start = q;
                }
                if d.get(start) == Some(&b'\r') {
                    start += 1;
                }
                if d.get(start) == Some(&b'\n') {
                    start += 1;
                }
                let start = start.min(d.len());
                let end = self.stream_end(dict, start, depth);
                let dict = self.decrypt_dict(dict, id);
                return Some((
                    num,
                    Obj::Stream(Arc::new(Stream {
                        dict,
                        data: Data::File(start, end),
                        id,
                    })),
                ));
            }
        }
        let obj = match &self.crypt {
            Some(c) if !c.skips(num) => c.decrypt_strings(&obj, id),
            _ => obj,
        };
        Some((num, obj))
    }

    fn decrypt_dict(&self, dict: &Arc<Dict>, id: (u32, u16)) -> Arc<Dict> {
        match &self.crypt {
            Some(c) => match c.decrypt_strings(&Obj::Dict(dict.clone()), id) {
                Obj::Dict(d) => d,
                _ => dict.clone(),
            },
            None => dict.clone(),
        }
    }

    fn stream_end(&self, dict: &Dict, start: usize, depth: u32) -> usize {
        let d = &self.data;
        let len = match dict.raw(b"Length") {
            Some(Obj::Ref(n)) => self.peek_int(*n, depth + 1),
            Some(o) => o.int(),
            None => None,
        };
        if let Some(end) = len
            .and_then(|l| usize::try_from(l).ok())
            .and_then(|l| start.checked_add(l))
            .filter(|&e| e <= d.len())
        {
            let mut q = end;
            while q < d.len() && q < end + 4 && is_space(d[q]) {
                q += 1;
            }
            if d[q..].starts_with(b"endstream") || d[q..].starts_with(b"endobj") {
                return end;
            }
        }
        // The length is wrong: look for the end.
        let none_from = self.no_endstream.load(Ordering::Relaxed);
        if start >= none_from {
            return end_by_endobj(d, start);
        }
        match find(d, b"endstream", start) {
            Some(e) => {
                // A later object's `endstream` must not be taken for this one's.
                let mut e = e;
                if e - start > 4096
                    && let Some(o) = find(&d[..e], b"endobj", start)
                    && find(&d[o..e], b" obj", 0).is_some()
                {
                    e = o;
                }
                if e > start && d[e - 1] == b'\n' {
                    e -= 1;
                }
                if e > start && d[e - 1] == b'\r' {
                    e -= 1;
                }
                e
            }
            None => {
                self.no_endstream.fetch_min(start, Ordering::Relaxed);
                end_by_endobj(d, start)
            }
        }
    }

    // The value of an integer object, read without loading streams.
    fn peek_int(&self, n: u32, depth: u32) -> Option<i64> {
        if depth > LOAD_DEPTH_MAX {
            return None;
        }
        match self.entry(n) {
            Entry::At(off) => {
                let at = usize::try_from(off).ok()?.checked_add(self.shift)?;
                if at >= self.data.len() {
                    return None;
                }
                let mut lex = Lexer::new(&self.data, at);
                let Tok::Int(num) = lex.token() else {
                    return None;
                };
                if num != i64::from(n) || !matches!(lex.token(), Tok::Int(_)) {
                    return None;
                }
                lex.skip_space();
                if !self.data[lex.pos..].starts_with(b"obj") {
                    return None;
                }
                lex.pos += 3;
                match lex.token() {
                    Tok::Int(v) => Some(v),
                    _ => None,
                }
            }
            Entry::In(s, i) => self.from_objstm(s, i, n, depth)?.int(),
            _ => None,
        }
    }

    fn entry(&self, n: u32) -> Entry {
        if self.use_repaired.load(Ordering::Relaxed)
            && let Some(Some((x, _))) = self.repaired.get()
        {
            return x.get(n);
        }
        self.xref.get(n)
    }

    /// Reads an object without keeping it.
    pub(crate) fn load_uncached(&self, n: u32, depth: u32) -> Obj {
        if depth > LOAD_DEPTH_MAX {
            return Obj::Null;
        }
        let got = match self.entry(n) {
            Entry::At(off) => usize::try_from(off)
                .ok()
                .and_then(|o| o.checked_add(self.shift))
                .and_then(|at| self.parse_at(at, Some(n), depth))
                .map(|(_, o)| o),
            Entry::In(s, i) => self.from_objstm(s, i, n, depth),
            Entry::Free => return Obj::Null,
            Entry::None => {
                // A table that lacks the object: maybe a damaged file.
                if self.use_repaired.load(Ordering::Relaxed) || self.repaired.get().is_none() {
                    return Obj::Null;
                }
                None
            }
        };
        if let Some(o) = got {
            return o;
        }
        // The table is wrong about this one: ask the repaired table.
        if !self.use_repaired.load(Ordering::Relaxed)
            && let Some((x, _)) = self.repair()
        {
            return match x.get(n) {
                Entry::At(off) => self
                    .parse_at(off as usize, Some(n), depth)
                    .map_or(Obj::Null, |(_, o)| o),
                Entry::In(s, i) if self.entry(n) != Entry::In(s, i) => {
                    self.from_objstm(s, i, n, depth).unwrap_or(Obj::Null)
                }
                _ => Obj::Null,
            };
        }
        Obj::Null
    }

    /// Reads an object and keeps it.
    pub(crate) fn load(&self, n: u32) -> Obj {
        let shard = &self.cache[n as usize % SHARDS];
        if let Some(o) = lock(shard).get(&n) {
            return o.clone();
        }
        let o = self.load_uncached(n, 0);
        // Long ones count as several.
        let size = 1 + match &o {
            Obj::Arr(a) => a.len() as u64 / 4,
            _ => 0,
        };
        if self.cached.fetch_add(size, Ordering::Relaxed) < CACHED_OBJECTS_MAX {
            return lock(shard).entry(n).or_insert(o).clone();
        }
        o
    }

    #[allow(clippy::wrong_self_convention)]
    fn from_objstm(&self, s: u32, i: u32, n: u32, depth: u32) -> Option<Obj> {
        let os = self.objstm(s, depth)?;
        let at = match os.index.get(i as usize) {
            Some((num, off)) if *num == n => *off,
            _ => os.index.iter().find(|(num, _)| *num == n)?.1,
        };
        Lexer::new(&os.data, (at as usize).min(os.data.len())).object(true)
    }

    fn objstm(&self, s: u32, depth: u32) -> Option<Arc<ObjStm>> {
        if let Some(o) = lock(&self.objstms).get(&s) {
            return o.clone();
        }
        if depth >= LOAD_DEPTH_MAX {
            return None;
        }
        let me = (std::thread::current().id(), s);
        {
            let mut opening = lock(&self.opening);
            if opening.contains(&me) {
                return None;
            }
            opening.push(me);
        }
        let got = self.open_objstm(s, depth).map(Arc::new);
        lock(&self.opening).retain(|o| *o != me);
        let bytes = got.as_ref().map_or(0, |o| o.data.len() + o.index.len() * 8) as u64;
        let mut map = lock(&self.objstms);
        if self.objstm_bytes.fetch_add(bytes, Ordering::Relaxed) + bytes
            > OBJECT_STREAM_CACHE_BYTES_MAX
        {
            map.clear();
            self.objstm_bytes.store(bytes, Ordering::Relaxed);
        }
        map.insert(s, got.clone());
        got
    }

    fn open_objstm(&self, s: u32, depth: u32) -> Option<ObjStm> {
        // Only a stream of the file itself can hold objects.
        match self.entry(s) {
            Entry::At(off) => self
                .parse_at((off as usize).checked_add(self.shift)?, Some(s), depth + 1)
                .or_else(|| match self.repair()?.0.get(s) {
                    Entry::At(off) => self.parse_at(off as usize, Some(s), depth + 1),
                    _ => None,
                })
                .and_then(|(_, o)| o.stream().and_then(|s| self.parse_objstm(s))),
            _ => None,
        }
    }

    fn parse_objstm(&self, s: &Arc<Stream>) -> Option<ObjStm> {
        // Without a count, everything that looks like an index is one.
        let count = self
            .int(&s.dict, b"N")
            .map_or(usize::MAX, |n| n.max(0) as usize);
        let first = usize::try_from(self.int(&s.dict, b"First")?).ok()?;
        let data = filter::decode_plain(self, s, OBJECT_STREAM_BYTES_MAX);
        let head = &data[..first.min(data.len())];
        let mut index = Vec::with_capacity(count.min(head.len() / 4 + 1));
        let mut lex = Lexer::new(head, 0);
        for _ in 0..count {
            let (Tok::Int(num), Tok::Int(off)) = (lex.token(), lex.token()) else {
                break;
            };
            if let (Ok(num), Some(off)) = (
                u32::try_from(num),
                usize::try_from(off)
                    .ok()
                    .and_then(|o| o.checked_add(first))
                    .and_then(|o| u32::try_from(o).ok()),
            ) {
                index.push((num, off));
            } else {
                index.push((u32::MAX, u32::MAX));
            }
        }
        Some(ObjStm { data, index })
    }

    /// Follows references until a direct object.
    pub(crate) fn resolve(&self, o: &Obj) -> Obj {
        let mut cur = o.clone();
        for _ in 0..REFERENCE_CHAIN_MAX {
            match cur {
                Obj::Ref(n) => cur = self.load(n),
                _ => return cur,
            }
        }
        Obj::Null
    }

    /// The resolved value of a key, or null.
    pub(crate) fn get(&self, d: &Dict, key: &[u8]) -> Obj {
        match d.raw(key) {
            Some(o) => self.resolve(o),
            None => Obj::Null,
        }
    }
    /// The first of two keys that is there (long and abbreviated).
    pub(crate) fn get2(&self, d: &Dict, key: &[u8], short: &[u8]) -> Obj {
        match d.raw(key).or_else(|| d.raw(short)) {
            Some(o) => self.resolve(o),
            None => Obj::Null,
        }
    }
    pub(crate) fn int(&self, d: &Dict, key: &[u8]) -> Option<i64> {
        self.get(d, key).int()
    }
    pub(crate) fn num(&self, d: &Dict, key: &[u8]) -> Option<f64> {
        self.get(d, key).num()
    }
    /// The numbers of an array, up to `max` of them.
    pub(crate) fn nums(&self, o: &Obj, max: usize) -> Option<Vec<f64>> {
        let a = match o {
            Obj::Ref(_) => self.resolve(o),
            _ => o.clone(),
        };
        let a = a.arr()?;
        Some(
            a.iter()
                .take(max)
                .map(|v| match v {
                    Obj::Ref(_) => self.resolve(v).num().unwrap_or(0.0),
                    _ => v.num().unwrap_or(0.0),
                })
                .collect(),
        )
    }

    // ------------------------------------------------------------ pages

    /// Number of pages, as the document says it.
    pub fn page_count(&self) -> usize {
        *self.pages.get_or_init(|| {
            let Some(pages) = self.root().map(|r| self.get(r, b"Pages")) else {
                return 0;
            };
            let Some(d) = pages.dict() else {
                return 0;
            };
            match self.int(d, b"Count") {
                Some(c) if c > 0 && d.raw(b"Kids").is_some() => {
                    let c = c as usize;
                    // A small document's count is checked by walking it.
                    if c <= 64 { self.count_pages(c) } else { c }
                }
                _ => self.count_pages(usize::MAX),
            }
        })
    }

    fn count_pages(&self, said: usize) -> usize {
        let mut n = 0;
        while n < 100_000 && n <= said.saturating_mul(2) {
            if self.walk_pages(n + 1, true).is_none() {
                break;
            }
            n += 1;
            if n == said && self.walk_pages(n + 1, false).is_none() {
                break;
            }
        }
        n
    }

    /// Finds a page by its number, from 1.
    ///
    /// # Errors
    /// [`Error::NoPage`] or [`Error::PageSize`].
    pub fn page(&self, number: usize) -> Result<Page, Error> {
        if number == 0 {
            return Err(Error::NoPage);
        }
        self.walk_pages(number, true)
            .or_else(|| self.walk_pages(number, false))
            .or_else(|| self.stray_page(number))
            .ok_or(Error::NoPage)
            .and_then(|p| self.finish_page(p))
    }

    // A document whose page tree is lost: take the page objects in order.
    fn stray_page(&self, number: usize) -> Option<Inherited> {
        if number > 4096 {
            return None;
        }
        let (x, _) = self.repair()?;
        let mut seen = 0;
        for n in 0..x.dense.len().min(1 << 20) as u32 {
            if x.get(n) == Entry::None {
                continue;
            }
            let o = self.load(n);
            if let Obj::Dict(d) = &o
                && self.get(d, b"Type").name() == Some(b"Page")
            {
                seen += 1;
                if seen == number {
                    let mut inh = Inherited::default();
                    inh.take(d);
                    inh.page = Some(d.clone());
                    return Some(inh);
                }
            }
        }
        None
    }

    // Descends the page tree. With `trust`, /Count decides which kid to
    // enter; without it, every page is counted.
    fn walk_pages(&self, number: usize, trust: bool) -> Option<Inherited> {
        struct Level {
            kids: Arc<Vec<Obj>>,
            next: usize,
            inherited: Inherited,
        }
        let root = self.get(self.root()?, b"Pages");
        let mut left = number;
        let mut seen: HashSet<u32> = HashSet::new();
        let mut stack: Vec<Level> = Vec::new();
        let mut node = Some((root, Inherited::default()));
        let mut steps = 0u64;
        loop {
            steps += 1;
            if steps > 20_000_000 {
                return None;
            }
            if let Some((o, mut inh)) = node.take() {
                let Some(d) = o.dict() else {
                    continue;
                };
                inh.take(d);
                let kids = match d.raw(b"Kids") {
                    Some(k) => self.resolve(k).arr().cloned(),
                    None => None,
                };
                let is_page = kids.is_none()
                    || (self.get(d, b"Type").name() == Some(b"Page")
                        && d.raw(b"Contents").is_some());
                if is_page {
                    left -= 1;
                    if left == 0 {
                        inh.page = Some(d.clone());
                        return Some(inh);
                    }
                    continue;
                }
                let kids = kids?;
                let mut next = 0;
                // When every kid is a page, go straight to the right one.
                if trust
                    && self.int(d, b"Count") == Some(kids.len() as i64)
                    && kids.len() > 8
                    && left <= kids.len()
                    && let k = self.resolve(&kids[left - 1])
                    && k.dict().is_some_and(|k| k.raw(b"Kids").is_none())
                {
                    next = left - 1;
                    left = 1;
                }
                stack.push(Level {
                    kids,
                    next,
                    inherited: inh,
                });
                continue;
            }
            let level = stack.last_mut()?;
            let Some(kid) = level.kids.get(level.next) else {
                stack.pop();
                continue;
            };
            level.next += 1;
            let o = match kid {
                Obj::Ref(n) => {
                    let n = *n;
                    if trust && level.kids.len() > 1 {
                        // Look before entering, to skip whole subtrees.
                        let o = self.load_uncached(n, 0);
                        if let Some(d) = o.dict()
                            && d.raw(b"Kids").is_some()
                            && let Some(c) = self.int(d, b"Count")
                            && c >= 0
                            && (c as usize) < left
                        {
                            left -= c as usize;
                            continue;
                        }
                        if !seen.insert(n) {
                            continue;
                        }
                        o
                    } else {
                        if !seen.insert(n) {
                            continue;
                        }
                        self.load_uncached(n, 0)
                    }
                }
                other => other.clone(),
            };
            // The last kid of a chain needs no way back: a tree a million
            // levels deep stays flat in memory.
            let inh = level.inherited.clone();
            if level.next >= level.kids.len() {
                stack.pop();
            }
            node = Some((self.resolve(&o), inh));
        }
    }

    fn finish_page(&self, inh: Inherited) -> Result<Page, Error> {
        let dict = inh.page.ok_or(Error::NoPage)?;
        let rect = |o: &Option<Obj>| -> Option<[f64; 4]> {
            let v = self.nums(o.as_ref()?, 4)?;
            if v.len() < 4 || v.iter().any(|x| !x.is_finite()) {
                return None;
            }
            let r = [
                v[0].min(v[2]),
                v[1].min(v[3]),
                v[0].max(v[2]),
                v[1].max(v[3]),
            ];
            (r[2] - r[0] > 0.0 && r[3] - r[1] > 0.0).then_some(r)
        };
        let media = rect(&inh.media).unwrap_or([0.0, 0.0, 612.0, 792.0]);
        let mut bounds = media;
        if let Some(c) = rect(&inh.crop) {
            let r = [
                c[0].max(media[0]),
                c[1].max(media[1]),
                c[2].min(media[2]),
                c[3].min(media[3]),
            ];
            if r[2] > r[0] && r[3] > r[1] {
                bounds = r;
            }
        }
        let rotate = inh
            .rotate
            .map_or(0, |o| self.resolve(&o).int().unwrap_or(0));
        let rotate = ((rotate / 90).rem_euclid(4) * 90) as u16;
        let user_unit = self
            .num(&dict, b"UserUnit")
            .filter(|u| *u > 0.0 && u.is_finite())
            .unwrap_or(1.0);
        let resources = inh.resources.map_or(Obj::Null, |o| self.resolve(&o));
        Ok(Page {
            dict,
            resources,
            bounds,
            rotate,
            user_unit,
        })
    }
}

#[derive(Clone, Default)]
struct Inherited {
    media: Option<Obj>,
    crop: Option<Obj>,
    rotate: Option<Obj>,
    resources: Option<Obj>,
    page: Option<Arc<Dict>>,
}

impl Inherited {
    fn take(&mut self, d: &Dict) {
        for (key, slot) in [
            (&b"MediaBox"[..], &mut self.media),
            (b"CropBox", &mut self.crop),
            (b"Rotate", &mut self.rotate),
            (b"Resources", &mut self.resources),
        ] {
            if let Some(v) = d.raw(key)
                && !v.is_null()
            {
                *slot = Some(v.clone());
            }
        }
    }
}

fn merge_trailer(into: &mut Vec<(Name, Obj)>, from: &Dict) {
    for key in [&b"Root"[..], b"Encrypt", b"ID", b"Info"] {
        if let Some(v) = from.raw(key) {
            // The last one in the file wins, but never a null.
            if !v.is_null() {
                into.push((Name::new(key), v.clone()));
            }
        }
    }
}

fn end_by_endobj(d: &[u8], start: usize) -> usize {
    // Bounded: a file without any end marks must not be scanned again and
    // again from each of its streams.
    let window = d.len().min(start.saturating_add(1 << 20));
    find(&d[..window], b"endobj", start).unwrap_or(d.len())
}

// Given the position of "obj", finds the "N G" before it.
fn object_header_before(d: &[u8], at: usize) -> Option<(u32, usize)> {
    if d.get(at + 3)
        .is_some_and(|&b| is_regular(b) && !b.is_ascii_digit())
    {
        return None;
    }
    let mut p = at;
    let back = |p: &mut usize, f: fn(u8) -> bool| {
        let s = *p;
        while *p > 0 && s - *p < 32 && f(d[*p - 1]) {
            *p -= 1;
        }
        s - *p
    };
    back(&mut p, is_space);
    let e = p;
    if back(&mut p, |b| b.is_ascii_digit()) == 0 || e - p > 10 {
        return None;
    }
    if back(&mut p, is_space) == 0 {
        return None;
    }
    let e = p;
    if back(&mut p, |b| b.is_ascii_digit()) == 0 || e - p > 10 {
        return None;
    }
    let (_, n, _, _) = number(&d[p..e])?;
    Some((u32::try_from(n).ok()?, p))
}
