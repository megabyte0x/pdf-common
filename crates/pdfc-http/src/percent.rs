//! Percent-decoding (RFC 3986 §2.1) and `application/x-www-form-urlencoded`
//! query strings (WHATWG URL Standard §5).

use std::borrow::Cow;

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decodes `%XX` escapes strictly: a `%` not followed by two hex digits, or
/// a result that is not UTF-8, gives `None`. With `plus_as_space`, `+`
/// decodes to a space (form encoding).
///
/// ```
/// use pdfc_http::percent_decode;
/// assert_eq!(percent_decode("a%20b", false).as_deref(), Some("a b"));
/// assert_eq!(percent_decode("a+b", true).as_deref(), Some("a b"));
/// assert_eq!(percent_decode("%zz", false), None);
/// ```
#[must_use]
pub fn percent_decode(input: &str, plus_as_space: bool) -> Option<Cow<'_, str>> {
    let bytes = input.as_bytes();
    let needs_work = bytes
        .iter()
        .any(|&b| b == b'%' || (plus_as_space && b == b'+'));
    if !needs_work {
        return Some(Cow::Borrowed(input));
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'%' {
            let high = hex_value(*bytes.get(index + 1)?)?;
            let low = hex_value(*bytes.get(index + 2)?)?;
            out.push(high << 4 | low);
            index += 3;
        } else {
            out.push(if plus_as_space && byte == b'+' {
                b' '
            } else {
                byte
            });
            index += 1;
        }
    }
    debug_assert!(out.len() <= bytes.len());
    String::from_utf8(out).ok().map(Cow::Owned)
}

/// Decodes like a browser's `URLSearchParams`: malformed escapes are kept
/// as written and invalid UTF-8 becomes U+FFFD.
fn decode_form_lossy(input: &str) -> String {
    if let Some(decoded) = percent_decode(input, true) {
        return decoded.into_owned();
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        let escape = (byte == b'%')
            .then(|| {
                Some((
                    hex_value(*bytes.get(index + 1)?)?,
                    hex_value(*bytes.get(index + 2)?)?,
                ))
            })
            .flatten();
        if let Some((high, low)) = escape {
            out.push(high << 4 | low);
            index += 3;
        } else {
            out.push(if byte == b'+' { b' ' } else { byte });
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Splits a query string (without the `?`) into decoded name/value pairs in
/// order. Pairs are separated by `&`; a pair without `=` has an empty value;
/// empty pairs are skipped.
///
/// ```
/// let pairs = pdfc_http::parse_query("q=rust+http&page=2&flag&x=%E2%9C%93");
/// assert_eq!(pairs[0], ("q".to_owned(), "rust http".to_owned()));
/// assert_eq!(pairs[2], ("flag".to_owned(), String::new()));
/// assert_eq!(pairs[3].1, "✓");
/// ```
#[must_use]
pub fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            (decode_form_lossy(name), decode_form_lossy(value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_decoding() {
        assert_eq!(percent_decode("plain", false).as_deref(), Some("plain"));
        assert!(matches!(
            percent_decode("plain", false),
            Some(Cow::Borrowed(_))
        ));
        assert_eq!(percent_decode("%2F%2f", false).as_deref(), Some("//"));
        assert_eq!(percent_decode("a+b", false).as_deref(), Some("a+b"));
        assert_eq!(percent_decode("%", false), None);
        assert_eq!(percent_decode("%4", false), None);
        assert_eq!(percent_decode("%ff", false), None);
        assert_eq!(percent_decode("%C3%A9", false).as_deref(), Some("é"));
    }

    #[test]
    fn lossy_query_values() {
        let pairs = parse_query("a=%zz&b=%ff&&c=1=2");
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[0].1, "%zz");
        assert_eq!(pairs[1].1, "\u{fffd}");
        assert_eq!(pairs[2], ("c".to_owned(), "1=2".to_owned()));
        assert_eq!(parse_query("").len(), 0);
    }
}
