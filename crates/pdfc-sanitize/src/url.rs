//! URL, `srcset` and inline-style checks.
//!
//! Scheme detection follows the WHATWG URL Standard's basic URL parser:
//! leading and trailing C0 controls and spaces are ignored, tabs and
//! newlines anywhere are removed, and a scheme is an ASCII letter followed
//! by letters, digits, `+`, `-` or `.`, ending at the first `:`. To be
//! stricter than any browser, every Unicode space and C0 control is
//! removed before the check, so `java&#x09;script:`, `&#14;javascript:` or
//! `java\u{2000}script:` are all seen as `javascript:`. Anything without a
//! scheme is a relative URL and allowed.

/// Characters removed before looking for a scheme.
fn is_ignorable(ch: char) -> bool {
    ch <= '\u{20}'
        || matches!(
            ch,
            '\u{7F}' | '\u{A0}' | '\u{1680}' | '\u{180E}' | '\u{2000}'
                ..='\u{200B}'
                    | '\u{2028}'
                    | '\u{2029}'
                    | '\u{202F}'
                    | '\u{205F}'
                    | '\u{3000}'
                    | '\u{FEFF}'
        )
}

/// The URL's scheme, lower-cased, or `None` for a relative URL.
pub(crate) fn scheme_of(value: &str) -> Option<String> {
    let mut scheme = String::new();
    for ch in value.chars() {
        if is_ignorable(ch) {
            continue;
        }
        if ch == ':' {
            return (!scheme.is_empty()).then_some(scheme);
        }
        let valid = if scheme.is_empty() {
            ch.is_ascii_alphabetic()
        } else {
            ch.is_ascii_alphanumeric() || matches!(ch, '+' | '-' | '.')
        };
        if !valid {
            return None;
        }
        scheme.push(ch.to_ascii_lowercase());
        // No registered scheme is this long; treat as relative.
        if scheme.len() > 64 {
            return None;
        }
    }
    None
}

/// Whether a `data:` URL carries an image.
fn is_image_data_url(value: &str) -> bool {
    let compact: String = value
        .chars()
        .filter(|&c| !is_ignorable(c))
        .take(32)
        .collect::<String>()
        .to_ascii_lowercase();
    compact
        .strip_prefix("data:")
        .is_some_and(|rest| rest.starts_with("image/"))
}

/// What a URL check allows besides relative URLs and listed schemes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct UrlRules<'a> {
    pub(crate) schemes: &'a [String],
    pub(crate) data_images: bool,
    pub(crate) unknown_protocols: bool,
}

pub(crate) fn url_allowed(value: &str, rules: UrlRules<'_>) -> bool {
    let Some(scheme) = scheme_of(value) else {
        return true;
    };
    if rules.schemes.contains(&scheme) {
        return true;
    }
    if scheme == "data" {
        return rules.data_images && is_image_data_url(value);
    }
    rules.unknown_protocols && !scheme.ends_with("script")
}

/// Checks every candidate URL of a `srcset` value (HTML section 4.8.4.3,
/// "parse a srcset attribute", reduced to finding the URLs).
pub(crate) fn srcset_allowed(value: &str, rules: UrlRules<'_>) -> bool {
    let bytes = value.as_bytes();
    let mut index = 0;
    // Each pass consumes at least one byte.
    while index < bytes.len() {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b',') {
            index += 1;
        }
        let start = index;
        while index < bytes.len() && !bytes[index].is_ascii_whitespace() {
            index += 1;
        }
        let mut url = &value[start..index];
        let ends_candidate = url.ends_with(',');
        url = url.trim_end_matches(',');
        if !url.is_empty() && !url_allowed(url, rules) {
            return false;
        }
        if !ends_candidate {
            // Skip descriptors up to the next comma outside parentheses.
            let mut depth = 0u32;
            while index < bytes.len() {
                match bytes[index] {
                    b'(' => depth += 1,
                    b')' => depth = depth.saturating_sub(1),
                    b',' if depth == 0 => break,
                    _ => {}
                }
                index += 1;
            }
        }
    }
    true
}

/// Decodes CSS escapes (a backslash and 1 to 6 hex digits with an optional
/// space, or a backslash and any other character) and drops comments, so
/// checks see what the CSS parser sees.
fn css_unescape(style: &str) -> String {
    let mut out = String::with_capacity(style.len());
    let mut chars = style.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            let mut previous = ' ';
            for inner in chars.by_ref() {
                if previous == '*' && inner == '/' {
                    break;
                }
                previous = inner;
            }
            continue;
        }
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && chars.peek().is_some_and(char::is_ascii_hexdigit) {
            hex.extend(chars.next());
        }
        if hex.is_empty() {
            out.extend(chars.next());
            continue;
        }
        if chars.peek().is_some_and(char::is_ascii_whitespace) {
            chars.next();
        }
        let code = u32::from_str_radix(&hex, 16).unwrap_or(0xFFFD);
        out.push(
            char::from_u32(code)
                .filter(|&c| c != '\0')
                .unwrap_or('\u{FFFD}'),
        );
    }
    out
}

/// Whether an inline `style` value is free of script vectors: legacy
/// `expression()`, `behavior`, `-moz-binding`, `@import`, and `url(...)`
/// arguments that fail the URL rules.
pub(crate) fn style_allowed(style: &str, rules: UrlRules<'_>) -> bool {
    let decoded = css_unescape(style).to_ascii_lowercase();
    let compact: String = decoded.chars().filter(|&c| !is_ignorable(c)).collect();
    let banned = [
        "expression(",
        "behavior:",
        "behaviour:",
        "-moz-binding",
        "@import",
        "javascript:",
        "vbscript:",
    ];
    if banned.iter().any(|b| compact.contains(b)) {
        return false;
    }
    let mut rest = decoded.as_str();
    // Each pass advances past one `url(`.
    while let Some(offset) = rest.find("url(") {
        rest = &rest[offset + 4..];
        let end = rest.find(')').unwrap_or(rest.len());
        let argument = rest[..end].trim().trim_matches(|c| c == '"' || c == '\'');
        let css_rules = UrlRules {
            data_images: true,
            ..rules
        };
        if !url_allowed(argument, css_rules) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(schemes: &[String]) -> UrlRules<'_> {
        UrlRules {
            schemes,
            data_images: false,
            unknown_protocols: false,
        }
    }

    #[test]
    fn schemes_are_found_through_obfuscation() {
        assert_eq!(scheme_of("javascript:x"), Some("javascript".into()));
        assert_eq!(scheme_of(" \u{1}JaVa\tScRipt:x"), Some("javascript".into()));
        assert_eq!(scheme_of("java\u{2000}script:"), Some("javascript".into()));
        assert_eq!(scheme_of("/path:x"), None);
        // Stricter than the URL Standard: inner spaces are dropped too.
        assert_eq!(scheme_of("x y:z"), Some("xy".into()));
        assert_eq!(scheme_of("1abc:x"), None);
        assert_eq!(scheme_of("page.html"), None);
    }

    #[test]
    fn url_rules() {
        let schemes = vec!["https".to_owned(), "mailto".to_owned()];
        assert!(url_allowed("https://example.com", rules(&schemes)));
        assert!(url_allowed("#top", rules(&schemes)));
        assert!(!url_allowed("javascript:alert(1)", rules(&schemes)));
        assert!(!url_allowed("data:image/png;base64,AA", rules(&schemes)));
        let images = UrlRules {
            data_images: true,
            ..rules(&schemes)
        };
        assert!(url_allowed("data:image/png;base64,AA", images));
        assert!(!url_allowed("data:text/html,<script>", images));
        let unknown = UrlRules {
            unknown_protocols: true,
            ..rules(&schemes)
        };
        assert!(url_allowed("ftp://x", unknown));
        assert!(!url_allowed("vbscript:x", unknown));
    }

    #[test]
    fn srcset_and_style() {
        let schemes = vec!["https".to_owned()];
        assert!(srcset_allowed(
            "a.png 1x, https://x/b.png 2x",
            rules(&schemes)
        ));
        assert!(!srcset_allowed(
            "a.png 1x, javascript:alert(1) 2x",
            rules(&schemes)
        ));
        assert!(style_allowed(
            "color: red; background: url(a.png)",
            rules(&schemes)
        ));
        assert!(!style_allowed(
            "background:url( 'javascript:alert(1)' )",
            rules(&schemes)
        ));
        assert!(!style_allowed(
            "width: expr/**/ession(alert(1))",
            rules(&schemes)
        ));
        assert!(!style_allowed("x: \\65 xpression(1)", rules(&schemes)));
    }
}
