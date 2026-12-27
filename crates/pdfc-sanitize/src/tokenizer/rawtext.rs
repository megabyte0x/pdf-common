//! RCDATA, RAWTEXT, PLAINTEXT and script data states (sections 13.2.5.2 to
//! 13.2.5.5 and 13.2.5.9 to 13.2.5.31). The end-tag-open and end-tag-name
//! sub-states are folded into a look-ahead: `</name` followed by
//! whitespace, `/` or `>` where `name` is the last start tag becomes an end
//! tag; anything else is text, exactly as the separate states would emit.

use std::borrow::Cow;

use super::{REPLACEMENT, State, Token, Tokenizer, is_whitespace, stop_table};

impl<'a> Tokenizer<'a> {
    fn text(&self, start: usize, end: usize) -> Token<'a> {
        Token::Text(Cow::Borrowed(self.slice(start, end)))
    }

    pub(super) fn rcdata(&mut self) -> Option<Token<'a>> {
        self.raw_text_run(true)
    }

    pub(super) fn rawtext(&mut self) -> Option<Token<'a>> {
        self.raw_text_run(false)
    }

    fn raw_text_run(&mut self, references: bool) -> Option<Token<'a>> {
        const STOP_RCDATA: [bool; 256] = stop_table(b"<&\0");
        const STOP_RAWTEXT: [bool; 256] = stop_table(b"<\0");
        let stop = if references {
            &STOP_RCDATA
        } else {
            &STOP_RAWTEXT
        };
        let start = self.pos;
        let end = self.scan(start, stop);
        if end > start {
            self.pos = end;
            return Some(self.text(start, end));
        }
        match self.peek() {
            None => Some(Token::Eof),
            Some(b'&') => Some(self.text_char_ref()),
            Some(b'<') => self.raw_less_than(),
            Some(_) => {
                self.pos += 1;
                Some(Token::Text(Cow::Borrowed(REPLACEMENT)))
            }
        }
    }

    /// `<` in RCDATA, RAWTEXT or script data: an appropriate end tag, or
    /// text.
    fn raw_less_than(&mut self) -> Option<Token<'a>> {
        let lt = self.pos;
        if self.peek_at(1) == Some(b'/') {
            self.pos = lt + 2;
            if self.try_appropriate_end_tag() {
                return None;
            }
            return Some(self.text(lt, lt + 2));
        }
        self.pos = lt + 1;
        Some(self.text(lt, lt + 1))
    }

    pub(super) fn plaintext(&mut self) -> Token<'a> {
        const STOP: [bool; 256] = stop_table(b"\0");
        let start = self.pos;
        let end = self.scan(start, &STOP);
        if end > start {
            self.pos = end;
            return self.text(start, end);
        }
        if self.peek().is_none() {
            return Token::Eof;
        }
        self.pos += 1;
        Token::Text(Cow::Borrowed(REPLACEMENT))
    }

    pub(super) fn script_data(&mut self) -> Option<Token<'a>> {
        const STOP: [bool; 256] = stop_table(b"<\0");
        let start = self.pos;
        let end = self.scan(start, &STOP);
        if end > start {
            self.pos = end;
            return Some(self.text(start, end));
        }
        match self.peek() {
            None => Some(Token::Eof),
            Some(0) => {
                self.pos += 1;
                Some(Token::Text(Cow::Borrowed(REPLACEMENT)))
            }
            Some(_) => {
                if self.peek_at(1) == Some(b'!') {
                    // Script data escape start: `<!--` enters the escaped
                    // states with the two dashes already seen.
                    let lt = self.pos;
                    if self.peek_at(2) == Some(b'-') && self.peek_at(3) == Some(b'-') {
                        self.pos = lt + 4;
                        self.state = State::ScriptEscapedDashDash;
                    } else {
                        self.pos = lt + 2;
                    }
                    return Some(self.text(lt, self.pos));
                }
                self.raw_less_than()
            }
        }
    }

    /// The six escaped and double-escaped script states. Emits one run of
    /// text, stopping before an end tag, a U+0000 or the end of input.
    pub(super) fn script_escaped(&mut self) -> Option<Token<'a>> {
        let start = self.pos;
        while let Some(byte) = self.peek() {
            let double = matches!(
                self.state,
                State::ScriptDoubleEscaped
                    | State::ScriptDoubleEscapedDash
                    | State::ScriptDoubleEscapedDashDash
            );
            match byte {
                0 => {
                    if self.pos > start {
                        return Some(self.text(start, self.pos));
                    }
                    self.pos += 1;
                    self.state = if double {
                        State::ScriptDoubleEscaped
                    } else {
                        State::ScriptEscaped
                    };
                    return Some(Token::Text(Cow::Borrowed(REPLACEMENT)));
                }
                b'-' => {
                    self.pos += 1;
                    self.state = next_dash_state(self.state);
                }
                b'>' => {
                    self.pos += 1;
                    self.state = match self.state {
                        State::ScriptEscapedDashDash | State::ScriptDoubleEscapedDashDash => {
                            State::ScriptData
                        }
                        _ if double => State::ScriptDoubleEscaped,
                        _ => State::ScriptEscaped,
                    };
                    if self.state == State::ScriptData {
                        return Some(self.text(start, self.pos));
                    }
                }
                b'<' if double => self.double_escaped_less_than(),
                b'<' => {
                    if self.pos > start {
                        return Some(self.text(start, self.pos));
                    }
                    return self.escaped_less_than();
                }
                _ => {
                    self.pos += 1;
                    self.state = if double {
                        State::ScriptDoubleEscaped
                    } else {
                        State::ScriptEscaped
                    };
                }
            }
        }
        if self.pos > start {
            return Some(self.text(start, self.pos));
        }
        Some(Token::Eof)
    }

    /// `<` in the escaped states: an end tag, the start of a double
    /// escape (`<script`), or text.
    fn escaped_less_than(&mut self) -> Option<Token<'a>> {
        let lt = self.pos;
        self.state = State::ScriptEscaped;
        if self.peek_at(1) == Some(b'/') {
            self.pos = lt + 2;
            if self.try_appropriate_end_tag() {
                return None;
            }
            return Some(self.text(lt, lt + 2));
        }
        let (name_end, is_script) = self.script_name_at(lt + 1);
        if is_script {
            // The terminator is consumed with the name.
            self.pos = name_end + 1;
            self.state = State::ScriptDoubleEscaped;
        } else {
            self.pos = name_end.max(lt + 1);
        }
        Some(self.text(lt, self.pos))
    }

    /// `<` in the double-escaped states; `</script` ends the double escape.
    fn double_escaped_less_than(&mut self) {
        let lt = self.pos;
        self.state = State::ScriptDoubleEscaped;
        if self.peek_at(1) == Some(b'/') {
            let (name_end, is_script) = self.script_name_at(lt + 2);
            if is_script {
                self.pos = name_end + 1;
                self.state = State::ScriptEscaped;
                return;
            }
            self.pos = name_end;
            return;
        }
        self.pos = lt + 1;
    }

    /// Scans ASCII letters from `from`; returns where they end and whether
    /// they spell `script` followed by whitespace, `/` or `>`.
    fn script_name_at(&self, from: usize) -> (usize, bool) {
        let mut end = from;
        while end < self.bytes.len() && self.bytes[end].is_ascii_alphabetic() {
            end += 1;
        }
        let terminated =
            matches!(self.bytes.get(end), Some(&b) if is_whitespace(b) || b == b'/' || b == b'>');
        let is_script = terminated && self.slice(from, end).eq_ignore_ascii_case("script");
        (end, is_script)
    }
}

fn next_dash_state(state: State) -> State {
    match state {
        State::ScriptEscaped => State::ScriptEscapedDash,
        State::ScriptEscapedDash | State::ScriptEscapedDashDash => State::ScriptEscapedDashDash,
        State::ScriptDoubleEscaped => State::ScriptDoubleEscapedDash,
        _ => State::ScriptDoubleEscapedDashDash,
    }
}
