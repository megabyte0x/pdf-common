//! A minimal, allocation-friendly XML writer (XML 1.0, fifth edition).
//!
//! Parts are built by appending to one `String`. Text and attribute values
//! are escaped, and characters that XML 1.0 does not allow (C0 controls other
//! than tab, line feed and carriage return; U+FFFE and U+FFFF) are dropped,
//! so any Rust string produces a well-formed part.

/// The declaration every OOXML part starts with.
pub(crate) const DECLARATION: &str =
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\r\n";

/// Namespace of `DrawingML`.
pub(crate) const NS_A: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
/// Namespace of relationship references.
pub(crate) const NS_R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
/// Namespace of `PresentationML`.
pub(crate) const NS_P: &str = "http://schemas.openxmlformats.org/presentationml/2006/main";
/// Namespace of `DrawingML` charts.
pub(crate) const NS_C: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";

/// An XML document under construction.
#[derive(Debug, Default)]
pub(crate) struct Xml {
    buf: String,
}

impl Xml {
    /// A writer whose buffer starts with `capacity_bytes` reserved.
    pub(crate) fn with_capacity(capacity_bytes: usize) -> Self {
        Self {
            buf: String::with_capacity(capacity_bytes),
        }
    }

    /// A writer that already holds the XML declaration.
    pub(crate) fn document(capacity_bytes: usize) -> Self {
        let mut x = Self::with_capacity(capacity_bytes.max(DECLARATION.len()));
        x.raw(DECLARATION);
        x
    }

    /// Appends markup as it is; the caller guarantees it is well-formed.
    #[inline]
    pub(crate) fn raw(&mut self, markup: &str) {
        self.buf.push_str(markup);
    }

    /// Appends escaped character data.
    #[inline]
    pub(crate) fn text(&mut self, value: &str) {
        escape_into(&mut self.buf, value, false);
    }

    /// Appends ` name="value"` with the value escaped.
    #[inline]
    pub(crate) fn attr(&mut self, name: &str, value: &str) {
        self.buf.push(' ');
        self.buf.push_str(name);
        self.buf.push_str("=\"");
        escape_into(&mut self.buf, value, true);
        self.buf.push('"');
    }

    /// Appends ` name="123"`.
    #[inline]
    pub(crate) fn attr_int(&mut self, name: &str, value: i64) {
        self.buf.push(' ');
        self.buf.push_str(name);
        self.buf.push_str("=\"");
        push_int(&mut self.buf, value);
        self.buf.push('"');
    }

    /// Appends an integer as character data.
    #[inline]
    pub(crate) fn int(&mut self, value: i64) {
        push_int(&mut self.buf, value);
    }

    /// Appends a finite floating-point number in its shortest exact form
    /// (`xsd:double` lexical space). Non-finite values are written as `0`.
    pub(crate) fn float(&mut self, value: f64) {
        use std::fmt::Write as _;
        if value.is_finite() {
            // Writing to a String cannot fail.
            let _ = write!(self.buf, "{value}");
        } else {
            self.buf.push('0');
        }
    }

    /// Appends `<name val="value"/>`, the shape of most chart properties.
    pub(crate) fn val(&mut self, name: &str, value: &str) {
        self.buf.push('<');
        self.buf.push_str(name);
        self.attr("val", value);
        self.buf.push_str("/>");
    }

    /// Appends `<name val="123"/>`.
    pub(crate) fn val_int(&mut self, name: &str, value: i64) {
        self.buf.push('<');
        self.buf.push_str(name);
        self.attr_int("val", value);
        self.buf.push_str("/>");
    }

    /// The finished document.
    pub(crate) fn finish(self) -> String {
        self.buf
    }
}

/// Appends the decimal form of `value`.
pub(crate) fn push_int(out: &mut String, value: i64) {
    let mut digits = [0u8; 20];
    let mut n = value.unsigned_abs();
    let mut start = digits.len();
    // At most 20 digits for a u64.
    loop {
        start -= 1;
        digits[start] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if value < 0 {
        out.push('-');
    }
    for &d in &digits[start..] {
        out.push(char::from(d));
    }
}

/// Whether the byte needs attention: markup characters, controls, and the
/// lead byte of U+FFFE / U+FFFF.
#[inline]
fn is_special(byte: u8) -> bool {
    matches!(byte, b'&' | b'<' | b'>' | b'"' | 0xEF) || byte < 0x20
}

/// Appends `value` escaped for character data (`in_attr == false`) or for a
/// double-quoted attribute value.
pub(crate) fn escape_into(out: &mut String, value: &str, in_attr: bool) {
    let bytes = value.as_bytes();
    let Some(first) = bytes.iter().position(|&b| is_special(b)) else {
        out.push_str(value);
        return;
    };
    out.reserve(value.len() + 16);
    out.push_str(&value[..first]);
    for ch in value[first..].chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if in_attr => out.push_str("&quot;"),
            // Attribute-value normalisation would turn these into spaces.
            '\t' if in_attr => out.push_str("&#9;"),
            '\n' if in_attr => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' | '\n' => out.push(ch),
            '\u{FFFE}' | '\u{FFFF}' => {}
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esc(s: &str, attr: bool) -> String {
        let mut out = String::new();
        escape_into(&mut out, s, attr);
        out
    }

    #[test]
    fn escapes_markup_and_drops_invalid_characters() {
        assert_eq!(esc("plain", false), "plain");
        assert_eq!(esc("a<b>&\"c\"", false), "a&lt;b&gt;&amp;\"c\"");
        assert_eq!(esc("a<b>&\"c\"", true), "a&lt;b&gt;&amp;&quot;c&quot;");
        assert_eq!(esc("x\u{0}\u{1}\u{b}y\u{FFFE}\u{FFFF}z", false), "xyz");
        assert_eq!(esc("t\tn\nr\r", false), "t\tn\nr&#13;");
        assert_eq!(esc("t\tn\n", true), "t&#9;n&#10;");
        assert_eq!(esc("é€\u{FFFD}😀", false), "é€\u{FFFD}😀");
    }

    #[test]
    fn integers_are_written_exactly() {
        for v in [0, 7, -7, 914_400, i64::MAX, i64::MIN] {
            let mut s = String::new();
            push_int(&mut s, v);
            assert_eq!(s, v.to_string());
        }
    }

    #[test]
    fn floats_are_finite() {
        let mut x = Xml::default();
        x.float(1.5);
        x.raw(" ");
        x.float(f64::NAN);
        x.raw(" ");
        x.float(-0.25);
        assert_eq!(x.finish(), "1.5 0 -0.25");
    }
}
