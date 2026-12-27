//! An HTML, SVG and MathML sanitiser written from scratch: untrusted markup
//! in, markup that cannot run script out.
//!
//! # Scope
//!
//! Replaces DOMPurify (and, on the Rust side, `ammonia`). The pipeline is
//! the one a browser would run, implemented from the HTML Living Standard:
//!
//! 1. **Tokenizer** (section 13.2.5): every state that body content can
//!    reach: data, tags and attributes, comments, DOCTYPE, character
//!    references with the full named-reference table generated from the
//!    WHATWG `entities.json`, RCDATA, RAWTEXT, script data with its escape
//!    states, PLAINTEXT, and CDATA sections in foreign content.
//! 2. **Tree construction** (section 13.2.6) with scripting disabled, as
//!    `DOMParser` does: all insertion modes, implied end tags, the
//!    adoption agency algorithm and formatting-element reconstruction,
//!    foster parenting, `template` contents, foreign content (SVG,
//!    MathML) with integration points and namespace-correct attributes, and
//!    quirks-mode detection. Input is parsed as a whole document and the
//!    body's contents are returned, as DOMPurify does; leading whitespace
//!    is kept. `select` contents follow the current standard (the
//!    customizable-select parser: in-body rules, `select` as a scope
//!    boundary), as current browsers do. Nesting deeper than
//!    [`Limits::depth_max`] continues as siblings, as in browsers, and the
//!    stack of open elements stays bounded.
//! 3. **Sanitising** with a DOMPurify-like default policy (see
//!    [`Config`]): allow-lists of HTML, SVG (with filters) and MathML
//!    elements and attributes per namespace; every `on*` attribute removed;
//!    URLs limited to `http`, `https`, `mailto`, `tel`, relative URLs, and
//!    `data:image/*` on image elements only, with scheme detection that
//!    sees through entity, whitespace, control-character and case tricks;
//!    inline `style` checked for `expression()`, `url(javascript:...)` and
//!    similar; `id`/`name` values that would clobber DOM properties
//!    removed; namespace-confusion checks (an element must sit where the
//!    parser could have put it); `script`, `style`, `template`, `noscript`,
//!    `noembed`, `iframe` and similar dropped together with their content;
//!    other removed elements replaced by their children (keep-content).
//! 4. **Serialisation** (section 13.3), escaping `<` and `>` in attribute
//!    values as current browsers do.
//! 5. **Mutation-XSS defence**: the result is reparsed in a body context,
//!    sanitised and serialised again until it stops changing, so the tree
//!    a browser builds from the output is the sanitised one. Output made
//!    only of plain HTML (no foreign content, comments, raw text, forms,
//!    and nesting the parser cannot rearrange) is proved stable by a
//!    structural check instead, which skips the reparse; everything else
//!    takes the full loop. If the loop does not settle, the escaped text
//!    content is returned.
//!
//! Not implemented: hooks, `RETURN_DOM`-style live node output, trusted
//! types, `SAFE_FOR_TEMPLATES`, the XHTML parser mode, custom-element
//! name patterns, and cloning an `option` into `selectedcontent` (a DOM
//! step after parsing; `selectedcontent` is not allowed by default).
//!
//! Differences from the default policy of the library this replaces:
//! `style` elements are removed (inline `style` attributes are checked and
//! kept); the URL scheme list is `http`, `https`, `mailto` and `tel` plus
//! relative URLs; output is the reparse-stable form, so for example
//! `<p><table>` (legal in quirks mode) comes out as `<p></p><table>`.
//!
//! # Examples
//!
//! ```
//! let dirty = r#"<p onclick="steal()">Hi <a href="javascript:alert(1)">there</a><script>x()</script></p>"#;
//! let clean = pdfc_sanitize::sanitize(dirty)?;
//! assert_eq!(clean, "<p>Hi <a>there</a></p>");
//!
//! let config = pdfc_sanitize::Config {
//!     forbid_tags: vec!["a".into()],
//!     ..Default::default()
//! };
//! let sanitizer = pdfc_sanitize::Sanitizer::new(config);
//! assert_eq!(sanitizer.sanitize("<a href=/x>link</a>")?, "link");
//! # Ok::<(), pdfc_sanitize::SanitizeError>(())
//! ```
//!
//! # Security
//!
//! * No `unsafe` code. Untrusted input never panics; every loop is
//!   bounded by the input size, and parsing never recurses.
//! * [`Limits`] caps input size, node count, nesting depth and attributes
//!   per tag; exceeding one returns a [`SanitizeError`].
//! * The default policy is an allow-list; unknown elements and attributes
//!   are removed, never passed through.
//!
//! # Specifications
//!
//! HTML Living Standard (sections 13.2 parsing, 13.3 serialisation, 13.5
//! named character references, 7.2.2.3 named access), WHATWG URL Standard
//! (scheme parsing), SVG 2 and MathML Core element and attribute indexes,
//! CSS Syntax Level 3 (escapes and comments).

// Proper names such as MathML and DOMPurify read as code to this lint.
#![allow(clippy::doc_markdown)]

mod atoms;
mod builder;
mod clobber;
mod config;
pub mod dom;
mod entity_table;
mod error;
mod policy;
mod sanitize;
mod serialize;
mod stable;
mod tokenizer;
mod url;

use std::sync::OnceLock;

pub use atoms::Name;
pub use config::{Config, Limits};
pub use dom::Dom;
pub use error::SanitizeError;
pub use sanitize::Sanitizer;
pub use serialize::{serialize_children, serialize_node};

/// Sanitises `input` with the default [`Config`].
///
/// # Errors
///
/// Only when a default [`Limits`] value is exceeded.
pub fn sanitize(input: &str) -> Result<String, SanitizeError> {
    static DEFAULT: OnceLock<Sanitizer> = OnceLock::new();
    DEFAULT.get_or_init(Sanitizer::default).sanitize(input)
}

/// Parses `input` as a complete document, as `DOMParser` does for
/// `text/html` (scripting disabled).
///
/// # Errors
///
/// When a [`Limits`] value is exceeded.
pub fn parse_document(input: &str, limits: &Limits) -> Result<Dom, SanitizeError> {
    builder::parse_document(input, limits)
}

/// Parses `input` as the contents of `<body>` in a no-quirks document, as
/// assigning `innerHTML` on a `<body>` or `<div>` does. The nodes are the
/// children of the `body` element ([`Dom::body`]).
///
/// # Errors
///
/// When a [`Limits`] value is exceeded.
pub fn parse_fragment(input: &str, limits: &Limits) -> Result<Dom, SanitizeError> {
    builder::parse_in_body(input, limits, false)
}
