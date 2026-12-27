//! Page-range expressions such as `1-3,5,end-2-end,odd,even`.
//!
//! Grammar (page numbers are 1-based; whitespace is ignored):
//!
//! ```text
//! list     := item ("," item)*
//! item     := "all" | "odd" | "even" | "reverse" | range
//! range    := endpoint ("-" endpoint)? | endpoint "-"
//! endpoint := number | "end" | "end-" number
//! ```
//!
//! * `N-M` with `N > M` counts down (`5-3` is 5, 4, 3).
//! * `N-` runs to the last page; `end-K` is the K-th page before the last.
//!   `end-2-end` is the last three pages: an `end` followed by `-` and
//!   digits is read as `end-K` first.
//! * `odd` and `even` select odd- and even-numbered pages of the document;
//!   `reverse` is every page from last to first.
//!
//! The result lists 0-based page indices in the order given; a page may
//! occur more than once.

use crate::error::{OpsError, OpsResult, invalid};

/// Upper bound on the number of entries a range expression may produce.
pub const MAX_SELECTED_PAGES: usize = 1 << 22;
/// Upper bound on the length of a range expression in bytes.
pub const MAX_EXPRESSION_BYTES: usize = 1 << 16;

/// Parses `expression` against a document of `page_count` pages and
/// returns 0-based page indices.
///
/// # Errors
/// [`OpsError::Invalid`] for malformed syntax, page numbers outside
/// `1..=page_count` and empty selections; [`OpsError::Limit`] when the
/// expression or its result is too large.
///
/// # Examples
/// ```
/// use pdfc_ops::range::parse_page_range;
/// assert_eq!(parse_page_range("1-3,5,end-1-end", 10).unwrap(), [0, 1, 2, 4, 8, 9]);
/// assert_eq!(parse_page_range("even", 5).unwrap(), [1, 3]);
/// assert_eq!(parse_page_range("3-1", 5).unwrap(), [2, 1, 0]);
/// ```
pub fn parse_page_range(expression: &str, page_count: usize) -> OpsResult<Vec<usize>> {
    if expression.len() > MAX_EXPRESSION_BYTES {
        return Err(OpsError::Limit("page range expression length"));
    }
    if page_count == 0 {
        return Err(invalid("the document has no pages"));
    }
    let compact: String = expression.chars().filter(|c| !c.is_whitespace()).collect();
    let mut out = Vec::new();
    for item in compact.split(',') {
        if item.is_empty() {
            return Err(invalid(format!("empty item in page range {expression:?}")));
        }
        append_item(&mut out, item, page_count)?;
    }
    debug_assert!(out.iter().all(|&i| i < page_count));
    if out.is_empty() {
        return Err(invalid(format!(
            "page range {expression:?} selects no pages"
        )));
    }
    Ok(out)
}

fn append_item(out: &mut Vec<usize>, item: &str, page_count: usize) -> OpsResult<()> {
    let lower = item.to_ascii_lowercase();
    let (first, last, step_odd_even): (usize, usize, Option<usize>) = match lower.as_str() {
        "all" => (1, page_count, None),
        "reverse" => (page_count, 1, None),
        "odd" => (1, page_count, Some(1)),
        "even" => (2, page_count, Some(0)),
        _ => {
            let (first, last) = parse_range(&lower, page_count)?;
            (first, last, None)
        }
    };
    let count = first.abs_diff(last) + 1;
    if out.len().saturating_add(count) > MAX_SELECTED_PAGES {
        return Err(OpsError::Limit("pages selected by a range expression"));
    }
    if let Some(parity) = step_odd_even {
        out.extend((first..=last).filter(|n| n % 2 == parity).map(|n| n - 1));
    } else if first <= last {
        out.extend((first..=last).map(|n| n - 1));
    } else {
        out.extend((last..=first).rev().map(|n| n - 1));
    }
    Ok(())
}

/// Parses `endpoint` or `endpoint-endpoint` or `endpoint-`.
fn parse_range(item: &str, page_count: usize) -> OpsResult<(usize, usize)> {
    let (first, rest) = parse_endpoint(item, page_count)?;
    if rest.is_empty() {
        return Ok((first, first));
    }
    let Some(rest) = rest.strip_prefix('-') else {
        return Err(invalid(format!("unexpected {rest:?} in page range")));
    };
    if rest.is_empty() {
        return Ok((first, page_count));
    }
    let (last, tail) = parse_endpoint(rest, page_count)?;
    if !tail.is_empty() {
        return Err(invalid(format!("unexpected {tail:?} in page range")));
    }
    Ok((first, last))
}

/// Parses one endpoint at the start of `text`; returns the 1-based page
/// and the unparsed remainder.
fn parse_endpoint(text: &str, page_count: usize) -> OpsResult<(usize, &str)> {
    if let Some(rest) = text.strip_prefix("end") {
        if let Some(after_dash) = rest.strip_prefix('-')
            && after_dash.starts_with(|c: char| c.is_ascii_digit())
        {
            let (back, tail) = parse_number(after_dash)?;
            if back >= page_count {
                return Err(invalid(format!(
                    "end-{back} is before the first page ({page_count} pages)"
                )));
            }
            return Ok((page_count - back, tail));
        }
        return Ok((page_count, rest));
    }
    let (page, tail) = parse_number(text)?;
    if page == 0 || page > page_count {
        return Err(invalid(format!(
            "page {page} is out of range (the document has {page_count} pages)"
        )));
    }
    Ok((page, tail))
}

fn parse_number(text: &str) -> OpsResult<(usize, &str)> {
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return Err(invalid(format!("expected a page number at {text:?}")));
    }
    let value = text[..digits]
        .parse::<usize>()
        .map_err(|_| invalid(format!("page number {:?} is too large", &text[..digits])))?;
    Ok((value, &text[digits..]))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn examples() {
        assert_eq!(
            parse_page_range("1-3,5,end-2-end,odd,even", 6).unwrap(),
            [0, 1, 2, 4, 3, 4, 5, 0, 2, 4, 1, 3, 5]
        );
        assert_eq!(parse_page_range(" 2 - ", 4).unwrap(), [1, 2, 3]);
        assert_eq!(parse_page_range("end", 4).unwrap(), [3]);
        assert_eq!(parse_page_range("end-3", 4).unwrap(), [0]);
        assert_eq!(parse_page_range("end-end", 4).unwrap(), [3]);
        assert_eq!(parse_page_range("reverse", 3).unwrap(), [2, 1, 0]);
        assert_eq!(parse_page_range("3-1", 5).unwrap(), [2, 1, 0]);
        assert_eq!(parse_page_range("ALL", 2).unwrap(), [0, 1]);
        assert_eq!(parse_page_range("4-end-1", 5).unwrap(), [3]);
    }

    #[test]
    fn errors() {
        for bad in [
            "", "0", "7", "1-7", "1,,2", "a", "1-2-3", "end-6", "-3", "1x",
        ] {
            assert!(parse_page_range(bad, 6).is_err(), "{bad:?}");
        }
        assert!(parse_page_range("even", 1).is_err());
        assert!(parse_page_range("1", 0).is_err());
        assert!(parse_page_range("99999999999999999999999", 5).is_err());
        let long = "1,".repeat(MAX_EXPRESSION_BYTES);
        assert!(matches!(
            parse_page_range(&long, 5),
            Err(OpsError::Limit(_))
        ));
    }
}
