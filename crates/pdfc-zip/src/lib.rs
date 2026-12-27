//! ZIP archive writer and reader, written from scratch.
//!
//! # Scope
//!
//! Replaces `jszip` (and the Rust `zip` crate) for writing archives such as
//! batches of split PDFs, EPUB books (whose first entry, `mimetype`, must be
//! stored uncompressed) and PPTX decks, and for reading archives back.
//!
//! Implemented from PKWARE's APPNOTE.TXT 6.3.10:
//!
//! * Writing ([`ZipWriter`]): stored and DEFLATE entries (via `pdfc-flate`),
//!   CRC-32, MS-DOS timestamps, Unix permissions, entry and archive
//!   comments, UTF-8 names (general-purpose flag bit 11), and ZIP64 records
//!   whenever sizes, offsets or the entry count exceed the classic limits.
//!   Data that DEFLATE would not shrink is stored instead.
//! * Reading ([`ZipArchive`]): end-record search past comments of up to
//!   65 535 bytes, ZIP64 end records and extra fields, prepended-data
//!   tolerance, UTF-8, code page 437 and Info-ZIP Unicode Path names,
//!   methods 0 and 8.
//!
//! Not implemented, by design: encryption (encrypted entries are rejected),
//! other compression methods, multi-disk archives, data descriptors on write
//! (sizes are always known up front) and streaming I/O; archives are built
//! and read in memory.
//!
//! # Security
//!
//! * No `unsafe` code; no panics on malformed archives.
//! * Every offset and length read from an archive is bounds-checked before
//!   use; declared entry counts never drive allocations.
//! * Extraction enforces the recorded uncompressed size (decompression stops
//!   as soon as it would be exceeded), verifies the CRC-32, rejects
//!   implausible compression ratios, and [`ZipArchive::read_with_limit`]
//!   caps memory per entry.
//! * [`is_safe_path`] detects path-traversal names ("zip slip"); the writer
//!   refuses them, and callers should check entry names before extracting
//!   to a file system.
//!
//! # Examples
//!
//! ```
//! use pdfc_zip::{FileOptions, ZipArchive, ZipWriter};
//!
//! let mut zip = ZipWriter::new();
//! zip.add_file("page-1.pdf", b"%PDF-1.7 ...", &FileOptions::default())?;
//! let bytes = zip.finish()?;
//!
//! let archive = ZipArchive::new(&bytes)?;
//! for entry in archive.entries() {
//!     assert!(pdfc_zip::is_safe_path(&entry.name));
//!     assert_eq!(archive.read(entry)?, b"%PDF-1.7 ...");
//! }
//! # Ok::<(), pdfc_zip::ZipError>(())
//! ```

mod bytes;
mod datetime;
mod error;
mod names;
mod path;
mod reader;
mod writer;

pub use datetime::DosDateTime;
pub use error::ZipError;
pub use path::is_safe_path;
pub use reader::{Entry, ZipArchive};
pub use writer::{Compression, FileOptions, ZipWriter};
