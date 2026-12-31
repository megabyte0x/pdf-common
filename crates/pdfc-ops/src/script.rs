//! Reading document scripts (JavaScript, ISO 32000-2 §12.6.4.17) far
//! enough to find names in them: a script is split into tokens, with its
//! brackets paired and the bodies of functions marked. Nothing is run.
//!
//! The scanner knows what a name can hide in: strings, comments, regular
//! expressions and templates. Of a script that it cannot read to the end
//! (an open string, brackets that do not pair) it returns nothing, and
//! callers leave such a script as it is.

use std::ops::Range;

/// Longest script that is read.
pub(crate) const MAX_SCRIPT_BYTES: usize = 16 << 20;

/// Most steps of an expression such as `a.b[c].d` that are walked back.
const MAX_CHAIN_STEPS: usize = 64;

/// What a token is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// An identifier or a keyword.
    Word,
    Number,
    /// A string literal with its quotes.
    Text,
    /// A template literal, as one token.
    Template,
    Regex,
    /// An operator, a bracket or other punctuation.
    Mark,
}

/// One token: its kind and its bytes in the source.
#[derive(Clone, Debug)]
pub(crate) struct Token {
    pub(crate) kind: Kind,
    pub(crate) at: Range<usize>,
}

/// A script in tokens.
#[derive(Debug)]
pub(crate) struct Script<'s> {
    source: &'s [u8],
    pub(crate) tokens: Vec<Token>,
    /// For a bracket the index of its partner, for other tokens their own.
    partners: Vec<usize>,
    /// The bracket that a token stands in, if any.
    outer: Vec<Option<usize>>,
    /// Whether a token lies in the parameters or the body of a function.
    in_function: Vec<bool>,
}

/// Operators of more than one character, longest first.
const OPERATORS: [&[u8]; 27] = [
    b">>>=", b"===", b"!==", b">>>", b"<<=", b">>=", b"**=", b"...", b"=>", b"==", b"!=", b"<=",
    b">=", b"&&", b"||", b"++", b"--", b"+=", b"-=", b"*=", b"/=", b"%=", b"&=", b"|=", b"^=",
    b"<<", b">>",
];

/// Operators that change what stands before them.
const ASSIGNMENTS: [&[u8]; 13] = [
    b"=", b"+=", b"-=", b"*=", b"/=", b"%=", b"&=", b"|=", b"^=", b"<<=", b">>=", b">>>=", b"**=",
];

/// Words that are never the name of anything. After most of them an
/// expression starts.
const KEYWORDS: [&[u8]; 36] = [
    b"break",
    b"case",
    b"catch",
    b"class",
    b"const",
    b"continue",
    b"debugger",
    b"default",
    b"delete",
    b"do",
    b"else",
    b"export",
    b"extends",
    b"false",
    b"finally",
    b"for",
    b"function",
    b"if",
    b"import",
    b"in",
    b"instanceof",
    b"let",
    b"new",
    b"null",
    b"return",
    b"super",
    b"switch",
    b"this",
    b"throw",
    b"true",
    b"try",
    b"typeof",
    b"var",
    b"void",
    b"while",
    b"with",
];

/// `true` for a word of the language itself.
pub(crate) fn is_keyword(word: &[u8]) -> bool {
    KEYWORDS.contains(&word)
}

/// `true` for a byte that can stand in a name. Bytes outside ASCII do, in
/// whatever encoding the script has.
pub(crate) const fn in_word(byte: u8) -> bool {
    matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' | b'$' | b'\\' | 0x80..)
}

/// The end of a string literal that starts at `start`, or `None` when it
/// is open at the end of its line.
fn text_end(source: &[u8], start: usize) -> Option<usize> {
    let quote = source[start];
    let mut at = start + 1;
    // Every pass moves on by at least one byte.
    while let Some(&byte) = source.get(at) {
        match byte {
            b'\\' if source[at..].starts_with(b"\\\r\n") => at += 3,
            b'\\' => at += 2,
            b'\r' | b'\n' => return None,
            _ if byte == quote => return Some(at + 1),
            _ => at += 1,
        }
    }
    None
}

/// The end of a template literal. What stands in its `${}` is skipped by
/// counting brackets, which is enough to find the end of all but the most
/// unusual ones.
fn template_end(source: &[u8], start: usize) -> Option<usize> {
    let mut at = start + 1;
    let mut depth = 0_usize;
    // Every pass moves on by at least one byte.
    while let Some(&byte) = source.get(at) {
        match byte {
            b'\\' => at += 1,
            b'`' if depth == 0 => return Some(at + 1),
            b'$' if depth == 0 && source.get(at + 1) == Some(&b'{') => {
                depth = 1;
                at += 1;
            }
            b'{' if depth > 0 => depth += 1,
            b'}' if depth > 0 => depth -= 1,
            _ => {}
        }
        at += 1;
    }
    None
}

fn regex_end(source: &[u8], start: usize) -> Option<usize> {
    let mut at = start + 1;
    let mut class = false;
    // Every pass moves on by at least one byte.
    while let Some(&byte) = source.get(at) {
        match byte {
            b'\r' | b'\n' => return None,
            b'\\' => at += 1,
            b'[' => class = true,
            b']' => class = false,
            b'/' if !class => {
                let flags = source[at + 1..].iter().take_while(|&&b| in_word(b));
                return Some(at + 1 + flags.count());
            }
            _ => {}
        }
        at += 1;
    }
    None
}

fn number_end(source: &[u8], start: usize) -> usize {
    let hexadecimal = matches!(source.get(start + 1), Some(b'x' | b'X'));
    let mut at = start + 1;
    // Every pass moves on by one byte.
    while let Some(&byte) = source.get(at) {
        let sign =
            matches!(byte, b'+' | b'-') && matches!(source[at - 1], b'e' | b'E') && !hexadecimal;
        if !(byte.is_ascii_alphanumeric() || byte == b'.' || sign) {
            break;
        }
        at += 1;
    }
    at
}

impl<'s> Script<'s> {
    /// Splits `source` into tokens; `None` when it cannot be read.
    pub(crate) fn read(source: &'s [u8]) -> Option<Self> {
        if source.len() > MAX_SCRIPT_BYTES {
            return None;
        }
        let mut script = Self {
            source,
            tokens: Vec::new(),
            partners: Vec::new(),
            outer: Vec::new(),
            in_function: Vec::new(),
        };
        script.split()?;
        script.pair()?;
        script.mark_functions();
        debug_assert_eq!(script.tokens.len(), script.partners.len());
        debug_assert_eq!(script.tokens.len(), script.in_function.len());
        Some(script)
    }

    fn split(&mut self) -> Option<()> {
        let source = self.source;
        let mut at = 0;
        // Every pass moves on by at least one byte.
        while let Some(&byte) = source.get(at) {
            let rest = &source[at..];
            if byte.is_ascii_whitespace() || matches!(byte, 0 | 0x0B) {
                at += 1;
                continue;
            }
            if rest.starts_with(b"//") {
                let line = rest.iter().position(|b| matches!(b, b'\r' | b'\n'));
                at += line.unwrap_or(rest.len());
                continue;
            }
            if rest.starts_with(b"/*") {
                at += 4 + rest[2..].windows(2).position(|pair| pair == b"*/")?;
                continue;
            }
            let next = source.get(at + 1);
            let (kind, end) = match byte {
                b'"' | b'\'' => (Kind::Text, text_end(source, at)?),
                b'`' => (Kind::Template, template_end(source, at)?),
                b'/' if self.expression_starts() => (Kind::Regex, regex_end(source, at)?),
                b'.' if next.is_some_and(u8::is_ascii_digit) => {
                    (Kind::Number, number_end(source, at))
                }
                b'0'..=b'9' => (Kind::Number, number_end(source, at)),
                _ if in_word(byte) => {
                    let length = rest.iter().take_while(|&&b| in_word(b)).count();
                    (Kind::Word, at + length)
                }
                _ => {
                    let operator = OPERATORS.iter().find(|known| rest.starts_with(known));
                    (Kind::Mark, at + operator.map_or(1, |known| known.len()))
                }
            };
            debug_assert!(end > at && end <= source.len());
            self.tokens.push(Token { kind, at: at..end });
            at = end;
        }
        Some(())
    }

    /// Whether an expression can start after the last token, so that a `/`
    /// opens a regular expression and does not divide.
    fn expression_starts(&self) -> bool {
        let Some(last) = self.tokens.last() else {
            return true;
        };
        let word = &self.source[last.at.clone()];
        match last.kind {
            Kind::Mark => !matches!(word, b")" | b"]" | b"}" | b"++" | b"--"),
            Kind::Word => {
                is_keyword(word)
                    && !matches!(word, b"this" | b"super" | b"null" | b"true" | b"false")
            }
            _ => false,
        }
    }

    fn pair(&mut self) -> Option<()> {
        self.partners = (0..self.tokens.len()).collect();
        self.outer = vec![None; self.tokens.len()];
        let mut open: Vec<(usize, u8)> = Vec::new();
        for (index, token) in self.tokens.iter().enumerate() {
            self.outer[index] = open.last().map(|(bracket, _)| *bracket);
            if token.kind != Kind::Mark {
                continue;
            }
            match self.source[token.at.start] {
                b'(' => open.push((index, b')')),
                b'[' => open.push((index, b']')),
                b'{' => open.push((index, b'}')),
                close @ (b')' | b']' | b'}') => {
                    let (partner, _) = open.pop().filter(|(_, expected)| *expected == close)?;
                    self.partners[partner] = index;
                    self.partners[index] = partner;
                    self.outer[index] = self.outer[partner];
                }
                _ => {}
            }
        }
        open.is_empty().then_some(())
    }

    fn mark_functions(&mut self) {
        self.in_function = vec![false; self.tokens.len()];
        // The outermost function that was met last, from its parameters to
        // the end of its body. Those inside it need no look.
        let mut function = 0..0;
        for index in 0..self.tokens.len() {
            if index >= function.end {
                let start = if self.is(index, b"function") {
                    // `function name(parameters) { body }`
                    index + 1 + usize::from(!self.is(index + 1, b"("))
                } else {
                    index
                };
                let body = match self.word(start) {
                    b"(" if start > index => self.partners[start] + 1,
                    b"=>" => start + 1,
                    _ => continue,
                };
                if self.is(body, b"{") {
                    function = start..self.partners[body];
                }
            }
            self.in_function[index] = function.contains(&index);
        }
    }

    /// The bytes of token `index`; empty past the end.
    pub(crate) fn word(&self, index: usize) -> &'s [u8] {
        let token = self.tokens.get(index);
        token.map_or(b"", |token| &self.source[token.at.clone()])
    }

    /// Whether token `index` is the word or mark `expected`.
    pub(crate) fn is(&self, index: usize, expected: &[u8]) -> bool {
        self.word(index) == expected
    }

    /// Whether the token before `index` is `expected`.
    pub(crate) fn follows(&self, index: usize, expected: &[u8]) -> bool {
        index > 0 && self.is(index - 1, expected)
    }

    pub(crate) fn kind(&self, index: usize) -> Option<Kind> {
        self.tokens.get(index).map(|token| token.kind)
    }

    /// Whether token `index` runs only when a function is called.
    pub(crate) fn in_function(&self, index: usize) -> bool {
        self.in_function.get(index).copied().unwrap_or(false)
    }

    /// Whether an assignment follows token `index`.
    pub(crate) fn is_assigned(&self, index: usize) -> bool {
        ASSIGNMENTS.contains(&self.word(index + 1))
    }

    /// Whether word `index` names a property, as in `object.word`.
    pub(crate) fn is_property(&self, index: usize) -> bool {
        self.follows(index, b".")
    }

    /// Whether word `index` is a key, as in `{ word: value }`.
    pub(crate) fn is_key(&self, index: usize) -> bool {
        self.is(index + 1, b":") && (self.follows(index, b"{") || self.follows(index, b","))
    }

    /// The partner of bracket `index`.
    pub(crate) fn partner(&self, index: usize) -> usize {
        self.partners[index]
    }

    /// The bracket that token `index` stands in.
    pub(crate) fn outer(&self, index: usize) -> Option<usize> {
        self.outer.get(index).copied().flatten()
    }

    /// The tokens in `range` that stand in no bracket that opens there. A
    /// bracket stands for all it holds.
    pub(crate) fn top_level(&self, range: Range<usize>) -> impl Iterator<Item = usize> {
        let mut next = range.start;
        std::iter::from_fn(move || {
            let index = next;
            next = self.partners.get(index)?.max(&index) + 1;
            (index < range.end).then_some(index)
        })
    }

    /// The tokens of argument `position` of the call whose `(` is token
    /// `open`; `None` when it has fewer.
    pub(crate) fn argument(&self, open: usize, position: usize) -> Option<Range<usize>> {
        debug_assert!(self.is(open, b"("));
        let mut start = open + 1;
        // At most one pass for each argument.
        for _ in 0..position {
            start = self.expression_end(start);
            if !self.is(start, b",") {
                return None;
            }
            start += 1;
        }
        let end = self.expression_end(start);
        (start < end).then_some(start..end)
    }

    /// The end of the expression that starts at token `start`: the next
    /// comma or semicolon outside brackets, the bracket that closes around
    /// it, or the end of the script.
    pub(crate) fn expression_end(&self, start: usize) -> usize {
        let ends = |&index: &usize| matches!(self.word(index), b"," | b";" | b")" | b"]" | b"}");
        let mut tokens = self.top_level(start..self.tokens.len());
        tokens.find(ends).unwrap_or(self.tokens.len()).max(start)
    }

    /// The first token of the expression that ends right before the `.` at
    /// token `dot`, as `a.b[c].d(e)` in `a.b[c].d(e).name`.
    pub(crate) fn chain_start(&self, dot: usize) -> Option<usize> {
        let mut index = dot.checked_sub(1)?;
        for _ in 0..MAX_CHAIN_STEPS {
            if matches!(self.word(index), b")" | b"]") {
                index = self.partners[index];
                let before = index.checked_sub(1);
                let called = before.filter(|&before| {
                    let word = self.word(before);
                    matches!(word, b")" | b"]" | b"this")
                        || self.kind(before) == Some(Kind::Word) && !is_keyword(word)
                });
                if let Some(before) = called {
                    index = before;
                    continue;
                }
            } else if self.kind(index) == Some(Kind::Mark) {
                return None;
            }
            if !self.follows(index, b".") {
                return Some(index);
            }
            index = index.checked_sub(2)?;
        }
        None
    }
}

/// The text between the quotes of a string literal, with its escapes
/// undone. `decode` reads the bytes in the encoding of the script.
pub(crate) fn unquote(literal: &[u8], decode: fn(&[u8]) -> String) -> String {
    debug_assert!(literal.len() >= 2);
    let raw = decode(&literal[1..literal.len() - 1]);
    if !raw.contains('\\') {
        return raw;
    }
    let mut units: Vec<u16> = Vec::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let push = |units: &mut Vec<u16>, c: char| units.extend(c.encode_utf16(&mut [0; 2]).iter());
    // Every pass takes at least one character.
    while let Some(c) = chars.next() {
        if c != '\\' {
            push(&mut units, c);
            continue;
        }
        let Some(escape) = chars.next() else {
            break;
        };
        let digits = match escape {
            'x' => 2,
            'u' => 4,
            _ => 0,
        };
        if digits > 0 {
            let ahead: String = chars.clone().take(digits).collect();
            if ahead.len() == digits
                && let Ok(unit) = u16::from_str_radix(&ahead, 16)
            {
                units.push(unit);
                chars.nth(digits - 1);
                continue;
            }
        }
        match escape {
            'n' => units.push(0x0A),
            'r' => units.push(0x0D),
            't' => units.push(0x09),
            'b' => units.push(0x08),
            'f' => units.push(0x0C),
            'v' => units.push(0x0B),
            // An escaped line end continues the string on the next line.
            '\n' => {}
            '\r' => {
                chars.next_if_eq(&'\n');
            }
            '0'..='7' => {
                let mut value = escape.to_digit(8).unwrap_or(0);
                for _ in 0..2 {
                    let digit = chars.peek().and_then(|c| c.to_digit(8));
                    let Some(digit) = digit.filter(|digit| value * 8 + digit <= 0xFF) else {
                        break;
                    };
                    value = value * 8 + digit;
                    chars.next();
                }
                units.push(value as u16);
            }
            other => push(&mut units, other),
        }
    }
    String::from_utf16_lossy(&units)
}

/// `text` as it stands between two `quote`s of a string literal, in ASCII,
/// so that it reads the same in every encoding of a script.
pub(crate) fn quote(text: &str, quote: char) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ if c == quote => out.extend(['\\', c]),
            ' '..='~' => out.push(c),
            _ => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.extend(['\\', 'u']);
                    let digits = [12, 8, 4, 0].map(|shift| u32::from(*unit >> shift & 0xF));
                    out.extend(
                        digits
                            .iter()
                            .filter_map(|&digit| char::from_digit(digit, 16)),
                    );
                }
            }
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn utf8(bytes: &[u8]) -> String {
        String::from_utf8_lossy(bytes).into_owned()
    }

    fn words(source: &str) -> Vec<String> {
        let script = Script::read(source.as_bytes()).unwrap();
        (0..script.tokens.len())
            .map(|index| utf8(script.word(index)))
            .collect()
    }

    #[test]
    fn scripts_are_split_into_tokens() {
        assert_eq!(
            words("var a=1e-6+.5; // rest\n/* b */c>>>=d"),
            ["var", "a", "=", "1e-6", "+", ".5", ";", "c", ">>>=", "d"]
        );
        assert_eq!(words(r#"'a"\'' + "\\""#), [r#"'a"\''"#, "+", r#""\\""#]);
        assert_eq!(words("a = /[/\"]'/g.test(b)")[2], "/[/\"]'/g");
        assert_eq!(words("a / b / c").len(), 5);
        assert_eq!(words("(a) / 2 + b[1] / 3").len(), 12);
        assert_eq!(words("return /x/")[1], "/x/");
        assert_eq!(words("`a${b ? {c: 1} + `c` : 1}`").len(), 1);
        assert_eq!(words(""), [""; 0]);
    }

    #[test]
    fn unreadable_scripts_give_nothing() {
        for source in [
            "'open", "\"a\nb\"", "(", "(]", "}", "/* open", "`a", "/open", "'a\\",
        ] {
            assert!(Script::read(source.as_bytes()).is_none(), "{source}");
        }
        let longest = vec![b' '; MAX_SCRIPT_BYTES];
        assert!(Script::read(&longest).is_some());
        let longer = vec![b' '; MAX_SCRIPT_BYTES + 1];
        assert!(Script::read(&longer).is_none());
    }

    #[test]
    fn functions_and_arguments_are_found() {
        let source = b"a; function f(x) { b; g = function () { c } } d; e(1, [2, 3], h(4, 5))";
        let script = Script::read(source).unwrap();
        let at = |word: &[u8]| {
            let mut indices = 0..script.tokens.len();
            indices.find(|&index| script.is(index, word)).unwrap()
        };
        for (word, inside) in [
            ("a", false),
            ("f", false),
            ("x", true),
            ("b", true),
            ("c", true),
            ("d", false),
        ] {
            assert_eq!(script.in_function(at(word.as_bytes())), inside, "{word}");
        }
        let open = at(b"e") + 1;
        let argument = |position| {
            let range = script.argument(open, position)?;
            Some(
                range
                    .map(|index| utf8(script.word(index)))
                    .collect::<String>(),
            )
        };
        assert_eq!(argument(0).as_deref(), Some("1"));
        assert_eq!(argument(1).as_deref(), Some("[2,3]"));
        assert_eq!(argument(2).as_deref(), Some("h(4,5)"));
        assert_eq!(argument(3), None);
    }

    #[test]
    fn the_start_of_a_chain_is_found() {
        for (source, start) in [
            ("x = event.target.name", Some("event")),
            ("x = a.b[c].d(e).name", Some("a")),
            ("return (a || b).name", Some("(")),
            ("x = this.getField('a').name", Some("this")),
            ("x = [a][0].name", Some("[")),
            ("x = }.name", None),
        ] {
            let source = source.replace('}', "+");
            let script = Script::read(source.as_bytes()).unwrap();
            let dot = script.tokens.len() - 2;
            let found = script
                .chain_start(dot)
                .map(|index| utf8(script.word(index)));
            assert_eq!(found.as_deref(), start, "{source}");
        }
    }

    #[test]
    fn strings_are_unquoted_and_quoted() {
        for (literal, text) in [
            (r#""a b""#, "a b"),
            (r"'it\'s'", "it's"),
            (r#""\x41\u00e9\u20AC\n\t\\""#, "Aé€\n\t\\"),
            (r#""\uD83D\uDE00""#, "😀"),
            (r#""\101\0\7z""#, "A\0\u{7}z"),
            ("'a\\\nb\\\r\nc'", "abc"),
            (r#""\xZZ\u12""#, "xZZu12"),
        ] {
            assert_eq!(unquote(literal.as_bytes(), utf8), text);
        }
        for text in ["plain", "it's \"so\"", "é€😀", "a\\b\n"] {
            let quoted = format!("'{}'", quote(text, '\''));
            assert!(quoted.is_ascii());
            assert_eq!(unquote(quoted.as_bytes(), utf8), text);
        }
    }
}
