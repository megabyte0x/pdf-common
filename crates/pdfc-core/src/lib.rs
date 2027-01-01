//! # pdfc-core
//!
//! A from-scratch PDF object model, parser, filter pipeline, decryptor and
//! writer, implemented from ISO 32000-1:2008 and ISO 32000-2:2020.
//!
//! It replaces `lopdf` (and, transitively, `nom` and `weezl`).
//! The API deliberately mirrors the commonly used parts of `lopdf` —
//! [`Document`], [`Object`], [`Dictionary`], [`Stream`], [`ObjectId`],
//! [`xref::Xref`] — so porting is mechanical.
//!
//! ## Scope
//! * **Parsing**: hand-written lexer and recursive-descent parser for all
//!   object types; classic cross-reference tables, cross-reference streams
//!   (`/W`, `/Index`, `/Prev`, PNG predictors), hybrid files (`/XRefStm`),
//!   incremental updates (newest definition wins), object streams, indirect
//!   or wrong `/Length`, headers anywhere in the first 1024 bytes and junk
//!   after `%%EOF`.
//! * **Recovery**: when the cross-reference chain is unusable the file is
//!   scanned for `N G obj` headers ([`Document::xref_recovery`] is set);
//!   individual broken entries are relocated the same way. A missing or
//!   dangling trailer `/Root` is pointed at the last `/Type /Catalog`
//!   object found (this alone does not set `xref_recovery`).
//! * **Filters**: `FlateDecode`, `LZWDecode`, `ASCIIHexDecode`,
//!   `ASCII85Decode`, `RunLengthDecode`, PNG predictors 10–15 and TIFF
//!   predictor 2. Image codecs end the chain with [`Decoded::Image`].
//! * **Encryption**: detection, and decryption with the standard security
//!   handler (RC4 40–128 bit, AES-128, AES-256; revisions 2–6). Documents
//!   whose user password is empty are decrypted on load. Encryption on
//!   save ([`Document::save_encrypted`], [`Document::save_modern_encrypted`])
//!   with RC4-40 (R2), RC4-128 (R3), AES-128 (R4) or AES-256 (R6), user and
//!   owner passwords and [`Permissions`].
//! * **Content streams**: [`content`] parses operators and operands
//!   (inline images included) and encodes them back.
//! * **Writing**: classic layout ([`Document::save`]) and compact layout
//!   with object streams and a cross-reference stream
//!   ([`Document::save_modern`]).
//!
//! Not implemented: public-key security handlers, linearised output, and
//! the image codecs.
//!
//! ## Zero-copy loading
//! [`Document::load`] borrows stream bodies from the input buffer instead
//! of copying them, so a loaded [`Document`] carries the lifetime of that
//! buffer (`Document<'a>`, likewise [`Object`], [`Dictionary`] and
//! [`Stream`]). Only the object structure is materialised; a multi-megabyte
//! image costs nothing to load and is copied once, when it is written.
//! Use [`Document::into_owned`] to detach a document from its input.
//!
//! ## Security
//! All input is untrusted. Parsing never panics; nesting depth, object
//! count, cross-reference chain length, per-stream and total decompressed
//! sizes are bounded by [`LoadOptions`]. `/Prev` loops and page-tree cycles
//! are detected. The crate contains no `unsafe` code.
//!
//! ## Example
//! ```
//! use pdfc_core::{Dictionary, Document, Object, Stream};
//!
//! let mut doc = Document::with_version("1.7");
//! let content = doc.add_object(Stream::new(Dictionary::new(), b"BT ET".to_vec()));
//! let pages_id = doc.new_object_id();
//! let page = doc.add_object(Dictionary::from_iter([
//!     ("Type", Object::name("Page")),
//!     ("Parent", Object::Reference(pages_id)),
//!     ("Contents", Object::Reference(content)),
//! ]));
//! doc.objects.insert(
//!     pages_id,
//!     Object::Dictionary(Dictionary::from_iter([
//!         ("Type", Object::name("Pages")),
//!         ("Kids", Object::Array(vec![Object::Reference(page)])),
//!         ("Count", Object::Integer(1)),
//!     ])),
//! );
//! let catalog = doc.add_object(Dictionary::from_iter([
//!     ("Type", Object::name("Catalog")),
//!     ("Pages", Object::Reference(pages_id)),
//! ]));
//! doc.trailer.set("Root", catalog);
//!
//! let bytes = doc.save_modern();
//! let reloaded = Document::load(&bytes).unwrap();
//! assert_eq!(reloaded.get_pages().len(), 1);
//! ```

pub mod content;
mod dictionary;
mod document;
mod encryption;
mod error;
mod filters;
mod ids;
mod incremental;
mod key;
mod lexer;
mod object;
mod object_writer;
mod parser;
mod reader;
mod stream;
mod writer;
pub mod xref;

pub use dictionary::Dictionary;
pub use document::{Document, MAX_PAGE_TREE_DEPTH};
pub use encryption::integrity::Integrity;
pub use encryption::recipients::{
    CertificateEncryption, EnvelopeKey, KeyDecrypter, KeyTransport, Recipients,
};
pub use encryption::write::{EncryptionAlgorithm, EncryptionSettings, Permissions};
pub use encryption::{DecryptionInfo, PasswordKind};
pub use error::{Error, Result};
pub use ids::{IdMap, IdSet, IdState};
pub use object::{Object, ObjectId, StringFormat};
pub use object_writer::ObjectWriter;
pub use parser::DEFAULT_MAX_NESTING;
pub use reader::LoadOptions;
pub use stream::{DEFAULT_MAX_DECODED_STREAM, DecodeOptions, Decoded, Stream};
pub use xref::{Xref, XrefEntry, XrefRecovery, XrefType};
