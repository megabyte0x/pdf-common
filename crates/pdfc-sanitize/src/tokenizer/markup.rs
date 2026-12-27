//! Markup declarations: comments, DOCTYPE and CDATA sections (sections
//! 13.2.5.41 to 13.2.5.71). The comment less-than-sign states only report
//! parse errors and never change the comment's data, so they are folded
//! into the comment state; the DOCTYPE "after keyword" and "between
//! identifiers" states are folded into their neighbours for the same
//! reason.

use std::borrow::Cow;

use super::{Doctype, REPLACEMENT, State, Token, Tokenizer, is_whitespace, stop_table};

impl<'a> Tokenizer<'a> {
    pub(super) fn step_markup(&mut self) -> Option<Token<'a>> {
        match self.state {
            State::BogusComment => self.bogus_comment(),
            State::MarkupDeclarationOpen => {
                self.markup_declaration_open();
                None
            }
            State::CommentStart
            | State::CommentStartDash
            | State::Comment
            | State::CommentEndDash
            | State::CommentEnd
            | State::CommentEndBang => self.comment_state(),
            State::CdataSection => self.cdata_section(),
            _ => self.doctype_state(),
        }
    }

    fn starts_with_at(&self, pattern: &[u8], ignore_case: bool) -> bool {
        let Some(window) = self.bytes.get(self.pos..self.pos + pattern.len()) else {
            return false;
        };
        if ignore_case {
            window.eq_ignore_ascii_case(pattern)
        } else {
            window == pattern
        }
    }

    fn markup_declaration_open(&mut self) {
        self.comment.clear();
        if self.starts_with_at(b"--", false) {
            self.pos += 2;
            self.state = State::CommentStart;
        } else if self.starts_with_at(b"doctype", true) {
            self.pos += 7;
            self.state = State::Doctype;
        } else if self.starts_with_at(b"[CDATA[", false) {
            self.pos += 7;
            if self.allow_cdata {
                self.state = State::CdataSection;
            } else {
                self.comment.push_str("[CDATA[");
                self.state = State::BogusComment;
            }
        } else {
            self.state = State::BogusComment;
        }
    }

    fn emit_comment(&mut self) -> Token<'a> {
        self.state = State::Data;
        Token::Comment(std::mem::take(&mut self.comment))
    }

    fn bogus_comment(&mut self) -> Option<Token<'a>> {
        const STOP: [bool; 256] = stop_table(b">\0");
        let start = self.pos;
        let end = self.scan(start, &STOP);
        self.comment.push_str(self.slice(start, end));
        self.pos = end;
        match self.peek() {
            None => Some(self.emit_comment()),
            Some(b'>') => {
                self.pos += 1;
                Some(self.emit_comment())
            }
            Some(_) => {
                self.pos += 1;
                self.comment.push_str(REPLACEMENT);
                None
            }
        }
    }

    fn comment_state(&mut self) -> Option<Token<'a>> {
        const STOP: [bool; 256] = stop_table(b"-\0");
        if self.state == State::Comment {
            let start = self.pos;
            let end = self.scan(start, &STOP);
            self.comment.push_str(self.slice(start, end));
            self.pos = end;
        }
        let Some(byte) = self.peek() else {
            return Some(self.emit_comment());
        };
        let (consume, next) = match (self.state, byte) {
            (State::CommentStart, b'-') => (true, State::CommentStartDash),
            (
                State::CommentStart
                | State::CommentStartDash
                | State::CommentEnd
                | State::CommentEndBang,
                b'>',
            ) => {
                self.pos += 1;
                return Some(self.emit_comment());
            }
            (State::CommentStart, _) => (false, State::Comment),
            (State::CommentStartDash | State::CommentEndDash | State::CommentEndBang, b'-') => {
                if self.state == State::CommentEndBang {
                    self.comment.push_str("--!");
                    (true, State::CommentEndDash)
                } else {
                    (true, State::CommentEnd)
                }
            }
            (State::CommentStartDash | State::CommentEndDash, _) => {
                self.comment.push('-');
                (false, State::Comment)
            }
            (State::CommentEnd, b'!') => (true, State::CommentEndBang),
            (State::CommentEnd, b'-') => {
                self.comment.push('-');
                (true, State::CommentEnd)
            }
            (State::CommentEnd, _) => {
                self.comment.push_str("--");
                (false, State::Comment)
            }
            (State::CommentEndBang, _) => {
                self.comment.push_str("--!");
                (false, State::Comment)
            }
            (_, b'-') => (true, State::CommentEndDash),
            (_, _) => {
                // A U+0000 in the comment state.
                self.comment.push_str(REPLACEMENT);
                (true, State::Comment)
            }
        };
        if consume {
            self.pos += 1;
        }
        self.state = next;
        None
    }

    fn cdata_section(&mut self) -> Option<Token<'a>> {
        let start = self.pos;
        let rest = self.slice(start, self.bytes.len());
        let (body_end, next) = match rest.find("]]>") {
            Some(offset) => (start + offset, start + offset + 3),
            None => (self.bytes.len(), self.bytes.len()),
        };
        self.pos = next;
        self.state = State::Data;
        let body = self.slice(start, body_end);
        if body.is_empty() {
            // `]]>` right away emits nothing; at the end of input, EOF.
            return (next == body_end).then_some(Token::Eof);
        }
        if body.contains('\0') {
            return Some(Token::Text(Cow::Owned(body.replace('\0', REPLACEMENT))));
        }
        Some(Token::Text(Cow::Borrowed(body)))
    }

    fn emit_doctype(&mut self, force_quirks: bool) -> Token<'a> {
        self.state = State::Data;
        let mut doctype = std::mem::take(&mut self.doctype);
        doctype.force_quirks |= force_quirks;
        Token::Doctype(doctype)
    }

    fn doctype_state(&mut self) -> Option<Token<'a>> {
        let Some(byte) = self.peek() else {
            return Some(self.emit_doctype(true));
        };
        match self.state {
            State::Doctype => {
                self.doctype = Doctype::default();
                if is_whitespace(byte) {
                    self.pos += 1;
                }
                self.state = State::BeforeDoctypeName;
                None
            }
            State::BeforeDoctypeName => self.before_doctype_name(byte),
            State::DoctypeName => self.doctype_name(byte),
            State::AfterDoctypeName => self.after_doctype_name(byte),
            State::BeforeDoctypePublicId | State::BeforeDoctypeSystemId => {
                self.before_doctype_id(byte)
            }
            State::DoctypePublicId(quote) | State::DoctypeSystemId(quote) => {
                self.doctype_id(byte, quote)
            }
            State::AfterDoctypePublicId | State::AfterDoctypeSystemId => {
                self.after_doctype_id(byte)
            }
            _ => self.bogus_doctype(byte),
        }
    }

    fn before_doctype_name(&mut self, byte: u8) -> Option<Token<'a>> {
        if is_whitespace(byte) {
            self.pos += 1;
            return None;
        }
        if byte == b'>' {
            self.pos += 1;
            return Some(self.emit_doctype(true));
        }
        self.doctype.name = Some(String::new());
        self.state = State::DoctypeName;
        None
    }

    fn doctype_name(&mut self, byte: u8) -> Option<Token<'a>> {
        const STOP: [bool; 256] = stop_table(b"\t\n\x0C >\0");
        let start = self.pos;
        let end = self.scan(start, &STOP);
        let run = self.slice(start, end);
        let name = self.doctype.name.get_or_insert_with(String::new);
        name.extend(run.chars().map(|c| c.to_ascii_lowercase()));
        if end > start {
            self.pos = end;
            return None;
        }
        self.pos += 1;
        match byte {
            b'>' => return Some(self.emit_doctype(false)),
            0 => name.push_str(REPLACEMENT),
            _ => self.state = State::AfterDoctypeName,
        }
        None
    }

    fn after_doctype_name(&mut self, byte: u8) -> Option<Token<'a>> {
        if is_whitespace(byte) {
            self.pos += 1;
        } else if byte == b'>' {
            self.pos += 1;
            return Some(self.emit_doctype(false));
        } else if self.starts_with_at(b"public", true) {
            self.pos += 6;
            self.state = State::BeforeDoctypePublicId;
        } else if self.starts_with_at(b"system", true) {
            self.pos += 6;
            self.state = State::BeforeDoctypeSystemId;
        } else {
            self.doctype.force_quirks = true;
            self.state = State::BogusDoctype;
        }
        None
    }

    fn before_doctype_id(&mut self, byte: u8) -> Option<Token<'a>> {
        let public = self.state == State::BeforeDoctypePublicId;
        self.pos += 1;
        match byte {
            _ if is_whitespace(byte) => {}
            b'"' | b'\'' => self.open_doctype_id(public, byte),
            b'>' => return Some(self.emit_doctype(true)),
            _ => {
                self.pos -= 1;
                self.doctype.force_quirks = true;
                self.state = State::BogusDoctype;
            }
        }
        None
    }

    fn open_doctype_id(&mut self, public: bool, quote: u8) {
        if public {
            self.doctype.public_id = Some(String::new());
            self.state = State::DoctypePublicId(quote);
        } else {
            self.doctype.system_id = Some(String::new());
            self.state = State::DoctypeSystemId(quote);
        }
    }

    fn doctype_id(&mut self, byte: u8, quote: u8) -> Option<Token<'a>> {
        let public = matches!(self.state, State::DoctypePublicId(_));
        self.pos += 1;
        if byte == quote {
            self.state = if public {
                State::AfterDoctypePublicId
            } else {
                State::AfterDoctypeSystemId
            };
            return None;
        }
        if byte == b'>' {
            return Some(self.emit_doctype(true));
        }
        let target = if public {
            &mut self.doctype.public_id
        } else {
            &mut self.doctype.system_id
        };
        let id = target.get_or_insert_with(String::new);
        if byte == 0 {
            id.push_str(REPLACEMENT);
        } else {
            // Copy the whole UTF-8 sequence that starts here.
            let start = self.pos - 1;
            let mut end = self.pos;
            while end < self.bytes.len() && (self.bytes[end] & 0xC0) == 0x80 {
                end += 1;
            }
            id.push_str(&self.input[start..end]);
            self.pos = end;
        }
        None
    }

    fn after_doctype_id(&mut self, byte: u8) -> Option<Token<'a>> {
        let public = self.state == State::AfterDoctypePublicId;
        self.pos += 1;
        match byte {
            _ if is_whitespace(byte) => {}
            b'>' => return Some(self.emit_doctype(false)),
            b'"' | b'\'' if public => self.open_doctype_id(false, byte),
            _ => {
                self.pos -= 1;
                // After a system identifier, trailing junk does not set
                // force-quirks.
                self.doctype.force_quirks |= public;
                self.state = State::BogusDoctype;
            }
        }
        None
    }

    fn bogus_doctype(&mut self, byte: u8) -> Option<Token<'a>> {
        self.pos += 1;
        if byte == b'>' {
            return Some(self.emit_doctype(false));
        }
        None
    }
}
