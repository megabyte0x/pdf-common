//! Serving a directory: media types, index files, validators and
//! conditional requests (RFC 9110 §8.8, §13), single byte ranges
//! (RFC 9110 §14) and path containment.

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};

use crate::date::{format_http_date, parse_http_date, unix_seconds};
use crate::mime::mime_type_for;
use crate::parse::Method;
use crate::percent::percent_decode;
use crate::request::Request;
use crate::response::{Body, Response};
use crate::router::Handler;

/// Most path segments a static request may have.
const PATH_SEGMENTS_MAX: usize = 256;
/// Shallow paths check each segment with `symlink_metadata` before falling
/// back to `fs::canonicalize` when a symbolic link is present.
const FAST_RESOLVE_SEGMENTS_MAX: usize = 4;
/// Largest single file kept in the in-memory static cache.
const CACHE_FILE_BYTES_MAX: u64 = 4 * 1024 * 1024;
/// Total byte budget across all entries in one [`StaticFiles`] cache.
const CACHE_TOTAL_BYTES_MAX: usize = 16 * 1024 * 1024;
/// Maximum number of files held in one [`StaticFiles`] cache.
const CACHE_ENTRIES_MAX: usize = 256;

/// Serves the files under one directory.
///
/// Requests are resolved strictly inside the root: each path segment is
/// percent-decoded on its own, and a segment that decodes to `..`, or
/// contains `/`, `\` or NUL, gets `403 Forbidden`; so does a file whose real
/// path (after following symbolic links) lies outside the root. Hidden
/// names (starting with `.`, other than `.well-known`) get `404` unless
/// [`StaticFiles::serve_hidden`] is set.
#[derive(Clone, Debug)]
pub struct StaticFiles {
    root: PathBuf,
    index_file: String,
    spa_fallback: bool,
    serve_hidden: bool,
    cache_control: Option<String>,
    cache: Arc<RwLock<FileCache>>,
}

impl StaticFiles {
    /// Serves `root`, which must be an existing directory.
    ///
    /// # Errors
    ///
    /// If `root` cannot be resolved or is not a directory.
    pub fn new(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                "static root is not a directory",
            ));
        }
        Ok(Self {
            root,
            index_file: "index.html".to_owned(),
            spa_fallback: false,
            serve_hidden: false,
            cache_control: None,
            cache: Arc::new(RwLock::new(FileCache::default())),
        })
    }

    /// The resolved root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The file served for a directory (default `index.html`).
    ///
    /// # Panics
    ///
    /// If `name` is empty or contains a path separator.
    #[must_use]
    pub fn index_file(mut self, name: &str) -> Self {
        assert!(
            !name.is_empty() && !name.contains(['/', '\\']),
            "index file must be a plain name"
        );
        name.clone_into(&mut self.index_file);
        self
    }

    /// When set, a missing path whose last segment has no extension is
    /// answered with the root index file, as single-page apps with
    /// client-side routing need. Default: off.
    #[must_use]
    pub fn spa_fallback(mut self, enabled: bool) -> Self {
        self.spa_fallback = enabled;
        self
    }

    /// Whether to serve names starting with `.`. Default: off.
    #[must_use]
    pub fn serve_hidden(mut self, enabled: bool) -> Self {
        self.serve_hidden = enabled;
        self
    }

    /// A `Cache-Control` value for every file response. Default: none.
    ///
    /// # Panics
    ///
    /// If the value contains control characters.
    #[must_use]
    pub fn cache_control(mut self, value: &str) -> Self {
        assert!(
            !value.bytes().any(|b| b < 0x20 || b == 0x7f),
            "invalid Cache-Control"
        );
        self.cache_control = Some(value.to_owned());
        self
    }

    /// Answers a request whose path relative to the root, still
    /// percent-encoded, is `relative`.
    #[must_use]
    pub fn serve(&self, request: &Request, relative: &str) -> Response {
        if !matches!(request.method(), Method::Get | Method::Head) {
            return Response::status_page(405).with_header("Allow", "GET, HEAD");
        }
        let cacheable_key = can_use_raw_cache_key(relative, self.serve_hidden);
        if cacheable_key && let Some(entry) = self.lookup_valid_cached(relative) {
            return self.cached_response(request, &entry);
        }
        let segments = match self.decode_segments(relative) {
            Ok(segments) => segments,
            Err(status) => return Response::status_page(status),
        };
        let requested_name = segments.last().map_or("", Cow::as_ref);
        match self.resolve_segments(&segments) {
            Ok(Resolved::File {
                real,
                metadata,
                symlink_free,
            }) => {
                if cacheable_key
                    && symlink_free
                    && request.method() == Method::Get
                    && metadata.len() <= CACHE_FILE_BYTES_MAX
                    && let Some(entry) = self.populate_cache(
                        relative,
                        &segments,
                        real.clone(),
                        &metadata,
                        requested_name,
                    )
                {
                    return self.cached_response(request, &entry);
                }
                self.file_response(request, &real, &metadata, requested_name)
            }
            Ok(Resolved::Directory(_)) if !relative.is_empty() && !relative.ends_with('/') => {
                directory_redirect(request)
            }
            Ok(Resolved::Directory(mut dir)) => {
                dir.push(&self.index_file);
                match self.resolve_leaf(dir) {
                    Ok(Resolved::File { real, metadata, .. }) => {
                        self.file_response(request, &real, &metadata, &self.index_file)
                    }
                    _ => Response::status_page(404),
                }
            }
            Err(403) => Response::status_page(403),
            Err(_) if self.spa_fallback && segments.last().is_none_or(|s| !s.contains('.')) => {
                match self.resolve_leaf(self.root.join(&self.index_file)) {
                    Ok(Resolved::File { real, metadata, .. }) => {
                        self.file_response(request, &real, &metadata, &self.index_file)
                    }
                    _ => Response::status_page(404),
                }
            }
            Err(status) => Response::status_page(status),
        }
    }

    /// Looks up `relative` in the cache and validates with `symlink_metadata`
    /// that neither the file nor any ancestor directory has changed or turned
    /// into a symbolic link.
    fn lookup_valid_cached(&self, relative: &str) -> Option<Arc<CachedFile>> {
        let entry = {
            let guard = self.cache.read().unwrap_or_else(PoisonError::into_inner);
            guard.entries.get(relative).cloned()?
        };
        let valid = entry.ancestors.iter().all(|dir| {
            fs::symlink_metadata(dir)
                .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
        }) && fs::symlink_metadata(&entry.path).is_ok_and(|meta| {
            !meta.file_type().is_symlink()
                && meta.is_file()
                && FileStamp::from_metadata(&meta) == entry.stamp
        });
        if valid {
            Some(entry)
        } else {
            let mut guard = self.cache.write().unwrap_or_else(PoisonError::into_inner);
            guard.remove(relative);
            None
        }
    }

    /// Reads a small/medium symlink-free file into the bounded cache.
    fn populate_cache(
        &self,
        relative: &str,
        segments: &[Cow<'_, str>],
        real: PathBuf,
        metadata: &fs::Metadata,
        name: &str,
    ) -> Option<Arc<CachedFile>> {
        let length = usize::try_from(metadata.len()).ok()?;
        let mut file = File::open(&real).ok()?;
        let mut buf = vec![0_u8; length];
        let mut filled = 0;
        while filled < length {
            match file.read(&mut buf[filled..]) {
                Ok(0) => return None,
                Ok(read) => filled += read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        // Check for a concurrent append so a truncated snapshot is never cached.
        let mut extra = [0_u8; 1];
        if !matches!(file.read(&mut extra), Ok(0)) {
            return None;
        }
        let mut ancestors = Vec::with_capacity(segments.len().saturating_sub(1));
        if segments.len() > 1 {
            let mut dir = self.root.clone();
            for segment in &segments[..segments.len() - 1] {
                dir.push(segment.as_ref());
                ancestors.push(dir.clone());
            }
        }
        let modified = metadata.modified().ok();
        let validators = Validators::new(metadata.len(), modified);
        let last_modified = validators.modified_seconds.map(|seconds| {
            let date = format_http_date(seconds);
            String::from_utf8_lossy(&date).into_owned()
        });
        let entry = Arc::new(CachedFile {
            path: real,
            ancestors: ancestors.into_boxed_slice(),
            stamp: FileStamp::from_metadata(metadata),
            mime_type: mime_type_for(name),
            validators,
            last_modified,
            bytes: buf.into(),
        });
        let mut guard = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        guard.insert(relative.into(), Arc::clone(&entry));
        Some(entry)
    }

    /// Builds a response (200, 206, 304, or 416) from a validated cache entry.
    fn cached_response(&self, request: &Request, entry: &CachedFile) -> Response {
        if entry.validators.not_modified(request) {
            let mut not_modified = entry.add_validator_headers(Response::new(304));
            if let Some(cache_control) = &self.cache_control {
                not_modified = not_modified.with_header("Cache-Control", cache_control.clone());
            }
            return not_modified;
        }
        let length = entry.bytes.len() as u64;
        let range = request
            .header("range")
            .filter(|_| request.method() == Method::Get && entry.validators.if_range_holds(request))
            .map(|value| parse_range(value, length));
        match range {
            Some(RangeRequest::Satisfiable(start, end)) => {
                let mut partial = Response::new(206)
                    .with_header("Content-Type", entry.mime_type)
                    .with_header("Accept-Ranges", "bytes");
                partial = entry.add_validator_headers(partial);
                if let Some(cache_control) = &self.cache_control {
                    partial = partial.with_header("Cache-Control", cache_control.clone());
                }
                partial
                    .with_header("Content-Range", format!("bytes {start}-{end}/{length}"))
                    .with_body(Body::Shared {
                        bytes: Arc::clone(&entry.bytes),
                        offset: start as usize,
                        length: (end - start + 1) as usize,
                    })
            }
            Some(RangeRequest::Unsatisfiable) => {
                Response::status_page(416).with_header("Content-Range", format!("bytes */{length}"))
            }
            Some(RangeRequest::Ignore) | None => {
                let mut response = Response::new(200)
                    .with_header("Content-Type", entry.mime_type)
                    .with_header("Accept-Ranges", "bytes");
                response = entry.add_validator_headers(response);
                if let Some(cache_control) = &self.cache_control {
                    response = response.with_header("Cache-Control", cache_control.clone());
                }
                response.with_body(Body::Shared {
                    bytes: Arc::clone(&entry.bytes),
                    offset: 0,
                    length: entry.bytes.len(),
                })
            }
        }
    }

    /// Splits and decodes the relative path, rejecting anything that could
    /// leave the root. Returns the status to answer with on failure.
    fn decode_segments<'a>(&self, relative: &'a str) -> Result<Vec<Cow<'a, str>>, u16> {
        let mut segments = Vec::new();
        for raw in relative.split('/').filter(|s| !s.is_empty()) {
            if segments.len() >= PATH_SEGMENTS_MAX {
                return Err(404);
            }
            let decoded = percent_decode(raw, false).ok_or(400_u16)?;
            let segment: &str = &decoded;
            if segment == "." {
                continue;
            }
            if segment == ".." || segment.contains(['/', '\\', '\0']) || has_windows_prefix(segment)
            {
                return Err(403);
            }
            if segment.starts_with('.') && !self.serve_hidden && segment != ".well-known" {
                return Err(404);
            }
            // Each segment must be a single normal component.
            let mut components = Path::new(segment).components();
            if !matches!(
                (components.next(), components.next()),
                (Some(Component::Normal(_)), None)
            ) {
                return Err(403);
            }
            segments.push(decoded);
        }
        Ok(segments)
    }

    /// Resolves `segments` under the canonical `self.root`, avoiding
    /// `fs::canonicalize` when no component is a symbolic link.
    fn resolve_segments(&self, segments: &[Cow<'_, str>]) -> Result<Resolved, u16> {
        let mut path = self.root.clone();
        if segments.is_empty() {
            return self.resolve_leaf(path);
        }
        if segments.len() > FAST_RESOLVE_SEGMENTS_MAX {
            for segment in segments {
                path.push(segment.as_ref());
            }
            return self.resolve_canonical(&path);
        }
        for (index, segment) in segments.iter().enumerate() {
            path.push(segment.as_ref());
            let metadata = fs::symlink_metadata(&path).map_err(|_| 404_u16)?;
            if metadata.file_type().is_symlink() {
                for rest in &segments[index + 1..] {
                    path.push(rest.as_ref());
                }
                return self.resolve_canonical(&path);
            }
            if index + 1 < segments.len() {
                if !metadata.is_dir() {
                    return Err(404);
                }
            } else if metadata.is_dir() {
                return Ok(Resolved::Directory(path));
            } else if metadata.is_file() {
                return Ok(Resolved::File {
                    real: path,
                    metadata,
                    symlink_free: true,
                });
            } else {
                return Err(404);
            }
        }
        Err(404)
    }

    /// Resolves a single child inside an already-canonical directory.
    fn resolve_leaf(&self, path: PathBuf) -> Result<Resolved, u16> {
        let metadata = fs::symlink_metadata(&path).map_err(|_| 404_u16)?;
        if metadata.file_type().is_symlink() {
            return self.resolve_canonical(&path);
        }
        if metadata.is_dir() {
            Ok(Resolved::Directory(path))
        } else if metadata.is_file() {
            Ok(Resolved::File {
                real: path,
                metadata,
                symlink_free: true,
            })
        } else {
            Err(404)
        }
    }

    /// Resolves symbolic links and checks the result is inside the root.
    fn resolve_canonical(&self, path: &Path) -> Result<Resolved, u16> {
        let real = fs::canonicalize(path).map_err(|_| 404_u16)?;
        if !real.starts_with(&self.root) {
            return Err(403);
        }
        let metadata = fs::metadata(&real).map_err(|_| 404_u16)?;
        if metadata.is_dir() {
            Ok(Resolved::Directory(real))
        } else if metadata.is_file() {
            Ok(Resolved::File {
                real,
                metadata,
                symlink_free: false,
            })
        } else {
            Err(404)
        }
    }

    /// Serves the file at `real`; its media type comes from `name`, the
    /// name the client asked for, so a symbolic link keeps its own type.
    fn file_response(
        &self,
        request: &Request,
        real: &Path,
        metadata: &fs::Metadata,
        name: &str,
    ) -> Response {
        let length = metadata.len();
        let modified = metadata.modified().ok();
        let validators = Validators::new(length, modified);
        if validators.not_modified(request) {
            let mut not_modified = validators.add_headers(Response::new(304));
            if let Some(cache_control) = &self.cache_control {
                not_modified = not_modified.with_header("Cache-Control", cache_control.clone());
            }
            return not_modified;
        }
        let Ok(file) = File::open(real) else {
            return Response::status_page(404);
        };
        let mut response = Response::new(200)
            .with_header("Content-Type", mime_type_for(name))
            .with_header("Accept-Ranges", "bytes");
        response = validators.add_headers(response);
        if let Some(cache_control) = &self.cache_control {
            response = response.with_header("Cache-Control", cache_control.clone());
        }
        let range = request
            .header("range")
            .filter(|_| request.method() == Method::Get && validators.if_range_holds(request))
            .map(|value| parse_range(value, length));
        match range {
            Some(RangeRequest::Satisfiable(start, end)) => {
                response_with_range(&response, file, start, end, length)
            }
            Some(RangeRequest::Unsatisfiable) => {
                Response::status_page(416).with_header("Content-Range", format!("bytes */{length}"))
            }
            Some(RangeRequest::Ignore) | None => response.with_body(Body::File {
                file,
                offset: 0,
                length,
            }),
        }
    }
}

impl Handler for StaticFiles {
    fn handle(&self, request: &Request) -> Response {
        let relative = request
            .wildcard()
            .unwrap_or_else(|| request.path().trim_start_matches('/'));
        self.serve(request, relative)
    }
}

enum Resolved {
    File {
        real: PathBuf,
        metadata: fs::Metadata,
        symlink_free: bool,
    },
    Directory(PathBuf),
}

/// Whether `relative` is already a clean, unencoded relative file path of at
/// most [`FAST_RESOLVE_SEGMENTS_MAX`] normal segments, suitable as a zero-alloc
/// cache key.
fn can_use_raw_cache_key(relative: &str, serve_hidden: bool) -> bool {
    if relative.is_empty()
        || relative.starts_with('/')
        || relative.ends_with('/')
        || relative.bytes().any(|b| matches!(b, b'%' | b'\\' | 0))
    {
        return false;
    }
    let mut count = 0;
    for segment in relative.split('/') {
        count += 1;
        if count > FAST_RESOLVE_SEGMENTS_MAX
            || segment.is_empty()
            || segment == "."
            || segment == ".."
            || has_windows_prefix(segment)
            || (segment.starts_with('.') && !serve_hidden && segment != ".well-known")
        {
            return false;
        }
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    length: u64,
    modified_nanos: u128,
    #[cfg(unix)]
    unix: (u64, u64, i64, i64),
}

impl FileStamp {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        let modified_nanos = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |elapsed| elapsed.as_nanos());
        #[cfg(unix)]
        let unix = {
            use std::os::unix::fs::MetadataExt as _;
            (
                metadata.dev(),
                metadata.ino(),
                metadata.ctime(),
                metadata.ctime_nsec(),
            )
        };
        Self {
            length: metadata.len(),
            modified_nanos,
            #[cfg(unix)]
            unix,
        }
    }
}

struct CachedFile {
    path: PathBuf,
    ancestors: Box<[PathBuf]>,
    stamp: FileStamp,
    mime_type: &'static str,
    validators: Validators,
    last_modified: Option<String>,
    bytes: Arc<[u8]>,
}

impl CachedFile {
    fn add_validator_headers(&self, response: Response) -> Response {
        let response = response.with_header("ETag", self.validators.etag.clone());
        match &self.last_modified {
            Some(date) => response.with_header("Last-Modified", date.clone()),
            None => response,
        }
    }
}

#[derive(Default)]
struct FileCache {
    entries: HashMap<Box<str>, Arc<CachedFile>>,
    total_bytes: usize,
}

impl fmt::Debug for FileCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileCache")
            .field("entries", &self.entries.len())
            .field("total_bytes", &self.total_bytes)
            .finish()
    }
}

impl FileCache {
    fn remove(&mut self, key: &str) {
        if let Some(removed) = self.entries.remove(key) {
            self.total_bytes = self.total_bytes.saturating_sub(removed.bytes.len());
        }
    }

    fn insert(&mut self, key: Box<str>, entry: Arc<CachedFile>) {
        self.remove(&key);
        let size = entry.bytes.len();
        if self.entries.len() >= CACHE_ENTRIES_MAX
            || self.total_bytes.saturating_add(size) > CACHE_TOTAL_BYTES_MAX
        {
            self.entries.clear();
            self.total_bytes = 0;
        }
        self.total_bytes += size;
        self.entries.insert(key, entry);
    }
}

/// Whether a segment could act as a drive or UNC prefix on Windows.
fn has_windows_prefix(segment: &str) -> bool {
    cfg!(windows) && segment.contains(':')
}

/// `301` to the same path with a trailing slash, built from the request's
/// non-empty raw segments so the target can never be protocol-relative.
fn directory_redirect(request: &Request) -> Response {
    let mut location = String::with_capacity(request.path().len() + 2);
    for segment in request.path().split('/').filter(|s| !s.is_empty()) {
        location.push('/');
        location.push_str(segment);
    }
    location.push('/');
    if let Some(query) = request.query() {
        location.push('?');
        location.push_str(query);
    }
    match Response::status_page(301).try_with_header("Location", location) {
        Ok(response) => response,
        Err(_) => Response::status_page(400),
    }
}

fn response_with_range(
    response: &Response,
    file: File,
    start: u64,
    end: u64,
    length: u64,
) -> Response {
    debug_assert!(start <= end && end < length);
    let mut partial = Response::new(206);
    for (name, value) in response.headers() {
        partial = partial.with_header(name.to_owned(), value.to_owned());
    }
    partial
        .with_header("Content-Range", format!("bytes {start}-{end}/{length}"))
        .with_body(Body::File {
            file,
            offset: start,
            length: end - start + 1,
        })
}

/// The validators of one file version.
struct Validators {
    etag: String,
    modified_seconds: Option<u64>,
}

impl Validators {
    fn new(length: u64, modified: Option<std::time::SystemTime>) -> Self {
        let nanos = modified
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |elapsed| elapsed.as_nanos() as u64);
        Self {
            etag: format!("\"{length:x}-{nanos:x}\""),
            modified_seconds: modified.map(unix_seconds),
        }
    }

    fn add_headers(&self, response: Response) -> Response {
        let response = response.with_header("ETag", self.etag.clone());
        match self.modified_seconds {
            Some(seconds) => {
                let date = format_http_date(seconds);
                let text = String::from_utf8_lossy(&date).into_owned();
                response.with_header("Last-Modified", text)
            }
            None => response,
        }
    }

    /// RFC 9110 §13.2.2: `If-None-Match` wins over `If-Modified-Since`.
    fn not_modified(&self, request: &Request) -> bool {
        if let Some(value) = request.header("if-none-match") {
            return etag_list_matches(value, &self.etag, false);
        }
        match (request.header("if-modified-since"), self.modified_seconds) {
            (Some(value), Some(modified)) => {
                parse_http_date(value).is_some_and(|since| modified <= since)
            }
            _ => false,
        }
    }

    /// RFC 9110 §13.1.5: a range applies only if `If-Range` (when present)
    /// still names this version, by strong entity tag or exact date.
    fn if_range_holds(&self, request: &Request) -> bool {
        let Some(value) = request.header("if-range") else {
            return true;
        };
        if value.starts_with('"') {
            return value == self.etag;
        }
        match (parse_http_date(value), self.modified_seconds) {
            (Some(date), Some(modified)) => date == modified,
            _ => false,
        }
    }
}

/// Whether a comma-separated entity-tag list matches `etag`; weak
/// comparison ignores `W/` prefixes. `*` matches any current file.
fn etag_list_matches(list: &str, etag: &str, strong: bool) -> bool {
    list.split(',').map(str::trim).any(|candidate| {
        if candidate == "*" {
            return true;
        }
        let weak = candidate.starts_with("W/");
        if strong && weak {
            return false;
        }
        candidate.trim_start_matches("W/") == etag
    })
}

#[derive(Debug, PartialEq, Eq)]
enum RangeRequest {
    /// Inclusive first and last byte.
    Satisfiable(u64, u64),
    Unsatisfiable,
    /// Not a single byte range we understand: send the whole file.
    Ignore,
}

/// Parses a `Range` value for a file of `length` bytes. Only one range is
/// served; lists of several are answered with the whole file, which RFC
/// 9110 §14.2 allows.
fn parse_range(value: &str, length: u64) -> RangeRequest {
    let Some(spec) = value.trim().strip_prefix("bytes=") else {
        return RangeRequest::Ignore;
    };
    if spec.contains(',') {
        return RangeRequest::Ignore;
    }
    let Some((first, last)) = spec.trim().split_once('-') else {
        return RangeRequest::Ignore;
    };
    let number = |text: &str| -> Option<u64> {
        if text.is_empty() || text.len() > 19 || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()
    };
    match (first.is_empty(), number(first), number(last)) {
        // bytes=-N: the last N bytes.
        (true, _, Some(suffix)) => {
            if suffix == 0 || length == 0 {
                return RangeRequest::Unsatisfiable;
            }
            RangeRequest::Satisfiable(length - suffix.min(length), length - 1)
        }
        (false, Some(start), None) if last.is_empty() => {
            if start >= length {
                RangeRequest::Unsatisfiable
            } else {
                RangeRequest::Satisfiable(start, length - 1)
            }
        }
        (false, Some(start), Some(end)) if start <= end => {
            if start >= length {
                RangeRequest::Unsatisfiable
            } else {
                RangeRequest::Satisfiable(start, end.min(length - 1))
            }
        }
        _ => RangeRequest::Ignore,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn range_forms() {
        assert_eq!(
            parse_range("bytes=0-9", 100),
            RangeRequest::Satisfiable(0, 9)
        );
        assert_eq!(
            parse_range("bytes=90-", 100),
            RangeRequest::Satisfiable(90, 99)
        );
        assert_eq!(
            parse_range("bytes=-10", 100),
            RangeRequest::Satisfiable(90, 99)
        );
        assert_eq!(
            parse_range("bytes=-1000", 100),
            RangeRequest::Satisfiable(0, 99)
        );
        assert_eq!(
            parse_range("bytes=50-1000", 100),
            RangeRequest::Satisfiable(50, 99)
        );
        assert_eq!(parse_range("bytes=100-", 100), RangeRequest::Unsatisfiable);
        assert_eq!(parse_range("bytes=-0", 100), RangeRequest::Unsatisfiable);
        assert_eq!(parse_range("bytes=0-0", 0), RangeRequest::Unsatisfiable);
        assert_eq!(parse_range("bytes=9-1", 100), RangeRequest::Ignore);
        assert_eq!(parse_range("bytes=0-1,5-6", 100), RangeRequest::Ignore);
        assert_eq!(parse_range("items=0-1", 100), RangeRequest::Ignore);
        assert_eq!(parse_range("bytes=x-1", 100), RangeRequest::Ignore);
        assert_eq!(
            parse_range("bytes=99999999999999999999-", 100),
            RangeRequest::Ignore
        );
    }

    #[test]
    fn etag_matching() {
        let etag = "\"a-b\"";
        assert!(etag_list_matches("\"x\", \"a-b\"", etag, false));
        assert!(etag_list_matches("W/\"a-b\"", etag, false));
        assert!(!etag_list_matches("W/\"a-b\"", etag, true));
        assert!(etag_list_matches("*", etag, true));
        assert!(!etag_list_matches("\"a\"", etag, false));
    }
}
