//! Tag name and attribute states (sections 13.2.5.8 and 13.2.5.32 to
//! 13.2.5.40).

use super::{REPLACEMENT, State, Tag, Token, Tokenizer, TokenizerLimit, is_whitespace, stop_table};
use crate::tokenizer::Attr;

impl<'a> Tokenizer<'a> {
    pub(super) fn begin_tag(&mut self, is_end: bool) {
        self.tag_is_end = is_end;
        self.tag_name.clear();
        self.tag = Tag::default();
        self.attr_open = false;
    }

    /// Appends `run` to `buffer`, lower-casing ASCII upper-case letters.
    fn push_lowercase(buffer: &mut String, run: &str) {
        if run.bytes().any(|b| b.is_ascii_uppercase()) {
            for ch in run.chars() {
                buffer.push(ch.to_ascii_lowercase());
            }
        } else {
            buffer.push_str(run);
        }
    }

    pub(super) fn tag_name_state(&mut self) -> Option<Token<'a>> {
        const STOP: [bool; 256] = stop_table(b"\t\n\x0C />\0");
        let start = self.pos;
        let end = self.scan(start, &STOP);
        let run = self.slice(start, end);
        Self::push_lowercase(&mut self.tag_name, run);
        self.pos = end;
        let Some(byte) = self.peek() else {
            return Some(Token::Eof);
        };
        self.pos += 1;
        match byte {
            b'/' => self.state = State::SelfClosingStartTag,
            b'>' => return Some(self.emit_tag()),
            0 => self.tag_name.push_str(REPLACEMENT),
            _ => self.state = State::BeforeAttrName,
        }
        None
    }

    pub(super) fn before_attr_name(&mut self) -> Option<Token<'a>> {
        match self.peek() {
            Some(byte) if is_whitespace(byte) => self.pos += 1,
            Some(b'/' | b'>') | None => self.state = State::AfterAttrName,
            Some(b'=') => {
                self.pos += 1;
                self.start_attr();
                self.attr_name.push('=');
                self.state = State::AttrName;
            }
            Some(_) => {
                self.start_attr();
                self.state = State::AttrName;
            }
        }
        None
    }

    pub(super) fn attr_name_state(&mut self) -> Option<Token<'a>> {
        const STOP: [bool; 256] = stop_table(b"\t\n\x0C />=\0");
        let start = self.pos;
        let end = self.scan(start, &STOP);
        let run = self.slice(start, end);
        Self::push_lowercase(&mut self.attr_name, run);
        self.pos = end;
        match self.peek() {
            Some(b'=') => {
                self.pos += 1;
                self.state = State::BeforeAttrValue;
            }
            Some(0) => {
                self.pos += 1;
                self.attr_name.push_str(REPLACEMENT);
            }
            _ => self.state = State::AfterAttrName,
        }
        None
    }

    pub(super) fn after_attr_name(&mut self) -> Option<Token<'a>> {
        let Some(byte) = self.peek() else {
            return Some(Token::Eof);
        };
        match byte {
            _ if is_whitespace(byte) => self.pos += 1,
            b'/' => {
                self.pos += 1;
                self.state = State::SelfClosingStartTag;
            }
            b'=' => {
                self.pos += 1;
                self.state = State::BeforeAttrValue;
            }
            b'>' => {
                self.pos += 1;
                return Some(self.emit_tag());
            }
            _ => {
                self.start_attr();
                self.state = State::AttrName;
            }
        }
        None
    }

    pub(super) fn before_attr_value(&mut self) -> Option<Token<'a>> {
        match self.peek() {
            Some(byte) if is_whitespace(byte) => self.pos += 1,
            Some(b'"') => {
                self.pos += 1;
                self.state = State::AttrValueDouble;
            }
            Some(b'\'') => {
                self.pos += 1;
                self.state = State::AttrValueSingle;
            }
            Some(b'>') => {
                self.pos += 1;
                return Some(self.emit_tag());
            }
            _ => self.state = State::AttrValueUnquoted,
        }
        None
    }

    pub(super) fn attr_value_quoted(&mut self, quote: u8) -> Option<Token<'a>> {
        const STOP_DOUBLE: [bool; 256] = stop_table(b"\"&\0");
        const STOP_SINGLE: [bool; 256] = stop_table(b"'&\0");
        let stop = if quote == b'"' {
            &STOP_DOUBLE
        } else {
            &STOP_SINGLE
        };
        let start = self.pos;
        let end = self.scan(start, stop);
        self.attr_value.push_str(self.slice(start, end));
        self.pos = end;
        let Some(byte) = self.peek() else {
            return Some(Token::Eof);
        };
        self.pos += 1;
        match byte {
            b'&' => self.attr_char_ref(),
            0 => self.attr_value.push_str(REPLACEMENT),
            _ => {
                debug_assert_eq!(byte, quote);
                self.state = State::AfterAttrValueQuoted;
            }
        }
        None
    }

    pub(super) fn attr_value_unquoted(&mut self) -> Option<Token<'a>> {
        const STOP: [bool; 256] = stop_table(b"\t\n\x0C &>\0");
        let start = self.pos;
        let end = self.scan(start, &STOP);
        self.attr_value.push_str(self.slice(start, end));
        self.pos = end;
        let Some(byte) = self.peek() else {
            return Some(Token::Eof);
        };
        self.pos += 1;
        match byte {
            b'&' => self.attr_char_ref(),
            b'>' => return Some(self.emit_tag()),
            0 => self.attr_value.push_str(REPLACEMENT),
            _ => self.state = State::BeforeAttrName,
        }
        None
    }

    /// Decodes a character reference inside an attribute value; `&` was
    /// just consumed.
    fn attr_char_ref(&mut self) {
        match self.char_ref(true) {
            Some(decoded) => self.attr_value.push_str(&decoded),
            None => self.attr_value.push('&'),
        }
    }

    pub(super) fn after_attr_value_quoted(&mut self) -> Option<Token<'a>> {
        match self.peek() {
            None => return Some(Token::Eof),
            Some(byte) if is_whitespace(byte) => {
                self.pos += 1;
                self.state = State::BeforeAttrName;
            }
            Some(b'/') => {
                self.pos += 1;
                self.state = State::SelfClosingStartTag;
            }
            Some(b'>') => {
                self.pos += 1;
                return Some(self.emit_tag());
            }
            Some(_) => self.state = State::BeforeAttrName,
        }
        None
    }

    pub(super) fn self_closing_start_tag(&mut self) -> Option<Token<'a>> {
        match self.peek() {
            None => Some(Token::Eof),
            Some(b'>') => {
                self.pos += 1;
                self.tag.self_closing = true;
                Some(self.emit_tag())
            }
            Some(_) => {
                self.state = State::BeforeAttrName;
                None
            }
        }
    }

    fn start_attr(&mut self) {
        self.finish_attr();
        self.attr_open = true;
        self.attr_name.clear();
        self.attr_value.clear();
    }

    /// Adds the attribute being built to the tag, unless its name repeats
    /// an earlier one (the later duplicate is dropped).
    fn finish_attr(&mut self) {
        if !self.attr_open {
            return;
        }
        self.attr_open = false;
        if self.tag_is_end {
            return;
        }
        let name = self.interner.intern(&self.attr_name);
        if self.tag.attrs.iter().any(|a| a.name == name) {
            return;
        }
        if self.tag.attrs.len() >= self.attrs_max {
            self.limit_hit = Some(TokenizerLimit::Attributes);
            return;
        }
        let value = std::mem::take(&mut self.attr_value);
        self.tag.attrs.push(Attr { name, value });
    }

    fn emit_tag(&mut self) -> Token<'a> {
        self.finish_attr();
        self.state = State::Data;
        let name = self.interner.intern(&self.tag_name);
        let mut tag = std::mem::take(&mut self.tag);
        tag.name = Some(name);
        if self.tag_is_end {
            tag.attrs.clear();
            Token::EndTag(tag)
        } else {
            self.last_start_tag = Some(name);
            Token::StartTag(tag)
        }
    }

    /// For raw-text states: if the input at `pos` (just after `</`) is an
    /// appropriate end tag name followed by whitespace, `/` or `>`, starts
    /// that end tag and returns true.
    pub(super) fn try_appropriate_end_tag(&mut self) -> bool {
        let Some(last) = self.last_start_tag else {
            return false;
        };
        let start = self.pos;
        let mut end = start;
        while end < self.bytes.len() && self.bytes[end].is_ascii_alphabetic() {
            end += 1;
        }
        if end == start {
            return false;
        }
        let terminator_ok =
            matches!(self.bytes.get(end), Some(&b) if is_whitespace(b) || b == b'/' || b == b'>');
        if !terminator_ok {
            return false;
        }
        let candidate = self.slice(start, end);
        if !candidate.eq_ignore_ascii_case(self.interner.text(last)) {
            return false;
        }
        self.begin_tag(true);
        Self::push_lowercase(&mut self.tag_name, candidate);
        self.pos = end;
        self.state = State::TagName;
        true
    }
}
