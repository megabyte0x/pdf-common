//! HTML tokenizer: the state machine of the HTML Living Standard,
//! section 13.2.5 ("Tokenization").
//!
//! The input is a `&str` whose newlines were already normalised (CR LF and
//! lone CR become LF, section 13.2.3.5). All characters that drive state
//! changes are ASCII, so the machine works on bytes and copies runs of
//! other bytes unchanged; slicing only ever happens next to an ASCII byte,
//! which keeps every slice valid UTF-8.
//!
//! The tree builder pulls one token at a time with [`Tokenizer::next_token`]
//! and switches [`Tokenizer::state`] when a start tag requires it (RCDATA,
//! RAWTEXT, script data, PLAINTEXT), and sets [`Tokenizer::allow_cdata`]
//! while the adjusted current node is a foreign element.

mod charref;
mod markup;
mod rawtext;
mod tag;

use std::borrow::Cow;

use crate::atoms::{Interner, Name};

/// Tokenizer states that the tree builder may select.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    Data,
    Rcdata,
    Rawtext,
    ScriptData,
    Plaintext,
    TagOpen,
    EndTagOpen,
    TagName,
    ScriptEscaped,
    ScriptEscapedDash,
    ScriptEscapedDashDash,
    ScriptDoubleEscaped,
    ScriptDoubleEscapedDash,
    ScriptDoubleEscapedDashDash,
    BeforeAttrName,
    AttrName,
    AfterAttrName,
    BeforeAttrValue,
    AttrValueDouble,
    AttrValueSingle,
    AttrValueUnquoted,
    AfterAttrValueQuoted,
    SelfClosingStartTag,
    BogusComment,
    MarkupDeclarationOpen,
    CommentStart,
    CommentStartDash,
    Comment,
    CommentEndDash,
    CommentEnd,
    CommentEndBang,
    Doctype,
    BeforeDoctypeName,
    DoctypeName,
    AfterDoctypeName,
    BeforeDoctypePublicId,
    DoctypePublicId(u8),
    AfterDoctypePublicId,
    BeforeDoctypeSystemId,
    DoctypeSystemId(u8),
    AfterDoctypeSystemId,
    BogusDoctype,
    CdataSection,
}

/// One attribute of a tag token: lower-cased name and decoded value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Attr {
    pub(crate) name: Name,
    pub(crate) value: String,
}

/// A start or end tag token.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Tag {
    pub(crate) name: Option<Name>,
    pub(crate) attrs: Vec<Attr>,
    pub(crate) self_closing: bool,
}

impl Tag {
    pub(crate) fn name(&self) -> Name {
        // Every emitted tag has a name; `Name(0)` never matches tree-builder
        // logic that depends on specific names.
        self.name.unwrap_or(Name(u32::MAX))
    }

    pub(crate) fn attr(&self, name: Name) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_str())
    }
}

/// A DOCTYPE token.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Doctype {
    pub(crate) name: Option<String>,
    pub(crate) public_id: Option<String>,
    pub(crate) system_id: Option<String>,
    pub(crate) force_quirks: bool,
}

/// A token handed to the tree builder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Token<'a> {
    Doctype(Doctype),
    StartTag(Tag),
    EndTag(Tag),
    Comment(String),
    /// Character tokens without U+0000.
    Text(Cow<'a, str>),
    /// A U+0000 character token from the data state.
    Null,
    Eof,
}

/// Why tokenizing stopped early.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokenizerLimit {
    /// A tag had more attributes than allowed.
    Attributes,
}

/// The tokenizer for one input.
#[derive(Debug)]
// Independent switches of the tokenizer state machine.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Tokenizer<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
    /// Current state; the tree builder switches it for raw-text elements.
    pub(crate) state: State,
    /// Whether `<![CDATA[` opens a CDATA section (foreign content).
    pub(crate) allow_cdata: bool,
    pub(crate) interner: Interner,
    /// Name of the last start tag emitted, for "appropriate end tag".
    last_start_tag: Option<Name>,
    tag_is_end: bool,
    tag_name: String,
    tag: Tag,
    attr_name: String,
    attr_value: String,
    attr_open: bool,
    attrs_max: usize,
    comment: String,
    doctype: Doctype,
    pub(crate) limit_hit: Option<TokenizerLimit>,
    finished: bool,
}

/// U+FFFD REPLACEMENT CHARACTER, used in place of U+0000 in most states.
pub(crate) const REPLACEMENT: &str = "\u{FFFD}";

pub(crate) fn is_whitespace(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | 0x0C | b' ')
}

impl<'a> Tokenizer<'a> {
    /// A tokenizer over `input`, which must already be newline-normalised.
    pub(crate) fn new(input: &'a str, interner: Interner, attrs_max: usize) -> Self {
        debug_assert!(!input.contains('\r'));
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
            state: State::Data,
            allow_cdata: false,
            interner,
            last_start_tag: None,
            tag_is_end: false,
            tag_name: String::new(),
            tag: Tag::default(),
            attr_name: String::new(),
            attr_value: String::new(),
            attr_open: false,
            attrs_max,
            comment: String::new(),
            doctype: Doctype::default(),
            limit_hit: None,
            finished: false,
        }
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn slice(&self, start: usize, end: usize) -> &'a str {
        let input: &'a str = self.input;
        &input[start..end]
    }

    /// Index of the first byte at or after `from` for which `stop` is true.
    fn scan(&self, from: usize, stop: &[bool; 256]) -> usize {
        let mut index = from;
        while index < self.bytes.len() && !stop[usize::from(self.bytes[index])] {
            index += 1;
        }
        index
    }

    /// Returns the next token. After [`Token::Eof`] it keeps returning EOF.
    pub(crate) fn next_token(&mut self) -> Token<'a> {
        if self.finished {
            return Token::Eof;
        }
        // Every step consumes input or moves to a state that will; the
        // bound is a safety net several times above what any input needs.
        let steps_max = self.bytes.len().saturating_mul(8).saturating_add(64);
        for _ in 0..steps_max {
            if let Some(token) = self.step() {
                if token == Token::Eof {
                    self.finished = true;
                }
                return token;
            }
        }
        debug_assert!(false, "tokenizer made no progress");
        self.finished = true;
        Token::Eof
    }

    fn step(&mut self) -> Option<Token<'a>> {
        match self.state {
            State::Data => self.data(),
            State::Rcdata => self.rcdata(),
            State::Rawtext => self.rawtext(),
            State::Plaintext => Some(self.plaintext()),
            State::ScriptData => self.script_data(),
            State::ScriptEscaped
            | State::ScriptEscapedDash
            | State::ScriptEscapedDashDash
            | State::ScriptDoubleEscaped
            | State::ScriptDoubleEscapedDash
            | State::ScriptDoubleEscapedDashDash => self.script_escaped(),
            State::TagOpen => self.tag_open(),
            State::EndTagOpen => self.end_tag_open(),
            State::TagName => self.tag_name_state(),
            State::BeforeAttrName => self.before_attr_name(),
            State::AttrName => self.attr_name_state(),
            State::AfterAttrName => self.after_attr_name(),
            State::BeforeAttrValue => self.before_attr_value(),
            State::AttrValueDouble => self.attr_value_quoted(b'"'),
            State::AttrValueSingle => self.attr_value_quoted(b'\''),
            State::AttrValueUnquoted => self.attr_value_unquoted(),
            State::AfterAttrValueQuoted => self.after_attr_value_quoted(),
            State::SelfClosingStartTag => self.self_closing_start_tag(),
            _ => self.step_markup(),
        }
    }

    fn data(&mut self) -> Option<Token<'a>> {
        const STOP: [bool; 256] = stop_table(b"<&\0");
        let start = self.pos;
        let end = self.scan(start, &STOP);
        if end > start {
            self.pos = end;
            return Some(Token::Text(Cow::Borrowed(self.slice(start, end))));
        }
        match self.peek() {
            None => Some(Token::Eof),
            Some(b'<') => {
                self.pos += 1;
                self.state = State::TagOpen;
                None
            }
            Some(b'&') => Some(self.text_char_ref()),
            Some(_) => {
                self.pos += 1;
                Some(Token::Null)
            }
        }
    }

    /// Handles `&` in data or RCDATA: emits the decoded reference or `&`.
    fn text_char_ref(&mut self) -> Token<'a> {
        debug_assert_eq!(self.peek(), Some(b'&'));
        let amp = self.pos;
        self.pos += 1;
        match self.char_ref(false) {
            Some(decoded) => Token::Text(Cow::Owned(decoded)),
            None => Token::Text(Cow::Borrowed(self.slice(amp, amp + 1))),
        }
    }

    fn tag_open(&mut self) -> Option<Token<'a>> {
        match self.peek() {
            Some(b'!') => {
                self.pos += 1;
                self.state = State::MarkupDeclarationOpen;
                None
            }
            Some(b'/') => {
                self.pos += 1;
                self.state = State::EndTagOpen;
                None
            }
            Some(byte) if byte.is_ascii_alphabetic() => {
                self.begin_tag(false);
                self.state = State::TagName;
                None
            }
            Some(b'?') => {
                self.comment.clear();
                self.state = State::BogusComment;
                None
            }
            _ => {
                // Not a tag: the `<` is text; reconsume in the data state.
                self.state = State::Data;
                Some(Token::Text(Cow::Borrowed("<")))
            }
        }
    }

    fn end_tag_open(&mut self) -> Option<Token<'a>> {
        match self.peek() {
            Some(byte) if byte.is_ascii_alphabetic() => {
                self.begin_tag(true);
                self.state = State::TagName;
                None
            }
            Some(b'>') => {
                self.pos += 1;
                self.state = State::Data;
                None
            }
            None => {
                self.state = State::Data;
                Some(Token::Text(Cow::Borrowed("</")))
            }
            Some(_) => {
                self.comment.clear();
                self.state = State::BogusComment;
                None
            }
        }
    }
}

/// A 256-entry table that is true for the listed bytes.
pub(crate) const fn stop_table(bytes: &[u8]) -> [bool; 256] {
    let mut table = [false; 256];
    let mut index = 0;
    while index < bytes.len() {
        table[bytes[index] as usize] = true;
        index += 1;
    }
    table
}

/// Replaces CR LF and lone CR with LF (section 13.2.3.5).
#[must_use]
pub(crate) fn normalize_newlines(input: &str) -> Cow<'_, str> {
    if !input.contains('\r') {
        return Cow::Borrowed(input);
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(index) = rest.find('\r') {
        out.push_str(&rest[..index]);
        out.push('\n');
        rest = &rest[index + 1..];
        if let Some(after) = rest.strip_prefix('\n') {
            rest = after;
        }
    }
    out.push_str(rest);
    Cow::Owned(out)
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests;
