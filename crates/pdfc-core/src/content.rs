//! Content streams (ISO 32000-2 §7.8.2): parsing into operations and
//! encoding them back.
//!
//! A content stream is a sequence of operands (ordinary PDF objects) each
//! group followed by an operator keyword. Inline images (`BI ... ID data
//! EI`, ISO 32000-2 §8.9.7) are returned as one [`Operation`] with
//! operator `BI` and two operands: the image dictionary and the raw image
//! bytes as a string.
//!
//! Parsing is bounded by [`ContentLimits`]; hostile input yields an error,
//! never a panic.
//!
//! ```
//! use pdfc_core::content::{encode_content, parse_content};
//! let ops = parse_content(b"q 1 0 0 1 10 20 cm BT /F1 12 Tf (Hi) Tj ET Q").unwrap();
//! assert_eq!(ops.len(), 7);
//! assert_eq!(ops[1].operator, b"cm");
//! let again = parse_content(&encode_content(&ops)).unwrap();
//! assert_eq!(ops, again);
//! ```

use crate::dictionary::Dictionary;
use crate::error::{Error, Result};
use crate::lexer::{is_regular, is_whitespace, skip_whitespace};
use crate::object::{Object, StringFormat};
use crate::parser::{DEFAULT_MAX_NESTING, Parser};

/// One operator with its operands.
#[derive(Clone, Debug, PartialEq)]
pub struct Operation {
    /// The operator keyword, e.g. `Tj` or `cm`.
    pub operator: Vec<u8>,
    /// The operands in stream order.
    pub operands: Vec<Object<'static>>,
}

impl Operation {
    /// Builds an operation.
    #[must_use]
    pub fn new(operator: &str, operands: Vec<Object<'static>>) -> Self {
        Self {
            operator: operator.as_bytes().to_vec(),
            operands,
        }
    }
}

/// Bounds applied while parsing a content stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentLimits {
    /// Maximum number of operations.
    pub max_operations: usize,
    /// Maximum number of operands before one operator.
    pub max_operands: usize,
    /// Maximum array/dictionary nesting inside one operand.
    /// Values above 256 are clamped to protect the parser stack.
    pub max_nesting: usize,
}

impl Default for ContentLimits {
    fn default() -> Self {
        Self {
            max_operations: 10_000_000,
            max_operands: 4096,
            max_nesting: DEFAULT_MAX_NESTING,
        }
    }
}

/// Parses `data` with the default [`ContentLimits`].
///
/// # Errors
/// [`Error::Parse`] for malformed syntax and [`Error::Limit`] when a limit
/// is exceeded.
pub fn parse_content(data: &[u8]) -> Result<Vec<Operation>> {
    parse_content_with(data, &ContentLimits::default())
}

/// Parses `data` with explicit limits.
///
/// # Errors
/// See [`parse_content`].
pub fn parse_content_with(data: &[u8], limits: &ContentLimits) -> Result<Vec<Operation>> {
    let mut budget = u32::MAX;
    parse_bounded(data, limits, &mut budget, false, None)
}

/// As [`parse_content_with`], with the position just after each operation,
/// so that something can be put between two of them without writing the rest
/// anew.
///
/// ```
/// use pdfc_core::content::{ContentLimits, parse_content_positions};
///
/// let (operations, ends) = parse_content_positions(b"q 1 0 0 RG Q", &ContentLimits::default())?;
/// assert_eq!((operations.len(), ends), (3, vec![1, 10, 12]));
/// # Ok::<(), pdfc_core::Error>(())
/// ```
///
/// # Errors
/// As [`parse_content_with`].
pub fn parse_content_positions(
    data: &[u8],
    limits: &ContentLimits,
) -> Result<(Vec<Operation>, Vec<usize>)> {
    let mut budget = u32::MAX;
    let mut ends = Vec::new();
    let operations = parse_bounded(data, limits, &mut budget, false, Some(&mut ends))?;
    debug_assert_eq!(operations.len(), ends.len());
    Ok((operations, ends))
}

/// Parses an executable stream, charging nested operands to a shared budget.
/// # Errors
/// Rejects dangling operands, exhausted budgets and malformed content.
pub fn parse_program(
    data: &[u8],
    limits: &ContentLimits,
    budget: &mut u32,
) -> Result<Vec<Operation>> {
    parse_bounded(data, limits, budget, true, None)
}

fn parse_bounded(
    data: &[u8],
    limits: &ContentLimits,
    budget: &mut u32,
    strict: bool,
    mut ends: Option<&mut Vec<usize>>,
) -> Result<Vec<Operation>> {
    let mut operations = Vec::with_capacity(limits.max_operations.min(data.len() / 8).min(4096));
    let mut operands: Vec<Object<'static>> = Vec::new();
    let mut pos = 0_usize;
    // Every pass consumes at least one byte or ends the loop.
    for _ in 0..=data.len() {
        pos = skip_whitespace(data, pos);
        let Some(&byte) = data.get(pos) else {
            break;
        };
        if starts_operand(byte) {
            let mut parser = Parser::new(data, pos, limits.max_nesting);
            parser.objects_left = *budget;
            let operand = parser.object()?;
            *budget = parser.objects_left;
            debug_assert!(parser.position() > pos);
            pos = parser.position();
            push_operand(&mut operands, operand, limits)?;
            continue;
        }
        if !is_regular(byte) {
            return Err(Error::Parse {
                offset: pos,
                reason: "unexpected delimiter in content stream",
            });
        }
        let end = token_end(data, pos);
        let token = &data[pos..end];
        pos = end;
        let operand = match token {
            b"true" => Some(Object::Boolean(true)),
            b"false" => Some(Object::Boolean(false)),
            b"null" => Some(Object::Null),
            _ => None,
        };
        if let Some(operand) = operand {
            *budget = budget
                .checked_sub(1)
                .ok_or(Error::Limit("operand objects"))?;
            push_operand(&mut operands, operand, limits)?;
            continue;
        }
        if operations.len() >= limits.max_operations {
            return Err(Error::Limit("content stream operations"));
        }
        if token == b"BI" {
            let (image, after) = inline_image(data, pos, limits, budget)?;
            pos = after;
            if let Some(ends) = &mut ends {
                ends.push(pos);
            }
            operations.push(Operation {
                operator: b"BI".to_vec(),
                operands: image,
            });
            operands.clear();
            continue;
        }
        if let Some(ends) = &mut ends {
            ends.push(pos);
        }
        operations.push(Operation {
            operator: token.to_vec(),
            operands: std::mem::take(&mut operands),
        });
    }
    if strict && !operands.is_empty() {
        return Err(Error::Parse {
            offset: pos,
            reason: "dangling operands",
        });
    }
    Ok(operations)
}

const fn starts_operand(byte: u8) -> bool {
    matches!(
        byte,
        b'/' | b'(' | b'<' | b'[' | b'0'..=b'9' | b'+' | b'-' | b'.'
    )
}

fn token_end(data: &[u8], start: usize) -> usize {
    let rest = &data[start..];
    start
        + rest
            .iter()
            .position(|&b| !is_regular(b))
            .unwrap_or(rest.len())
}

fn push_operand(
    operands: &mut Vec<Object<'static>>,
    operand: Object<'static>,
    limits: &ContentLimits,
) -> Result<()> {
    if operands.len() >= limits.max_operands {
        return Err(Error::Limit("content stream operands"));
    }
    operands.push(operand);
    Ok(())
}

/// Parses the dictionary and data of an inline image; `pos` is just after
/// `BI`. Returns `[dictionary, data]` and the position after `EI`.
fn inline_image(
    data: &[u8],
    mut pos: usize,
    limits: &ContentLimits,
    budget: &mut u32,
) -> Result<(Vec<Object<'static>>, usize)> {
    let mut dict = Dictionary::new();
    // Every pass consumes a key and a value, or ends the loop.
    for _ in 0..=data.len() {
        pos = skip_whitespace(data, pos);
        if data.get(pos..pos + 2) == Some(b"ID")
            && data.get(pos + 2).is_none_or(|&b| !is_regular(b))
        {
            pos += 2;
            break;
        }
        if data.get(pos) != Some(&b'/') {
            return Err(Error::Parse {
                offset: pos,
                reason: "inline image key",
            });
        }
        let mut parser = Parser::new(data, pos, limits.max_nesting);
        parser.objects_left = *budget;
        let key = parser.object()?;
        let value = parser.object()?;
        *budget = parser.objects_left;
        pos = parser.position();
        if dict.len() >= limits.max_operands {
            return Err(Error::Limit("inline image entries"));
        }
        if let Object::Name(key) = key {
            dict.set(key, value);
        }
    }
    // A single white-space byte separates `ID` from the data.
    if data.get(pos).is_some_and(|&b| is_whitespace(b)) {
        pos += 1;
    }
    let start = pos.min(data.len());
    let declared = dict
        .get(b"L")
        .or_else(|_| dict.get(b"Length"))
        .and_then(Object::as_i64)
        .ok()
        .and_then(|length| usize::try_from(length).ok())
        .or_else(|| unfiltered_length(&dict));
    let end = declared
        .and_then(|length| start.checked_add(length))
        .filter(|&end| ends_with_ei(data, end))
        .or_else(|| find_ei(data, start))
        .ok_or(Error::Parse {
            offset: start,
            reason: "inline image without EI",
        })?;
    let image = data[start..end].to_vec();
    let after = skip_whitespace(data, end) + 2;
    let image = Object::String(image, StringFormat::Hexadecimal);
    Ok((vec![Object::Dictionary(dict), image], after.min(data.len())))
}

/// The length of the data of an inline image without a filter, when its
/// dictionary tells it. Such data may hold `EI` anywhere.
fn unfiltered_length(dict: &Dictionary<'_>) -> Option<usize> {
    let get = |short: &str, long: &str| {
        dict.get(short.as_bytes())
            .or_else(|_| dict.get(long.as_bytes()))
            .ok()
    };
    if get("F", "Filter").is_some() {
        return None;
    }
    let side = |value: Option<&Object<'_>>| usize::try_from(value?.as_i64().ok()?).ok();
    let (width, height) = (side(get("W", "Width"))?, side(get("H", "Height"))?);
    let is_mask = get("IM", "ImageMask").is_some_and(|mask| mask.as_bool().unwrap_or(false));
    let bits = if is_mask {
        1
    } else {
        let components = match get("CS", "ColorSpace")? {
            Object::Array(_) => 1,
            space => match space.as_name().ok()? {
                b"G" | b"DeviceGray" | b"CalGray" => 1,
                b"RGB" | b"DeviceRGB" | b"CalRGB" => 3,
                b"CMYK" | b"DeviceCMYK" => 4,
                _ => return None,
            },
        };
        side(get("BPC", "BitsPerComponent"))?.checked_mul(components)?
    };
    width.checked_mul(bits)?.div_ceil(8).checked_mul(height)
}

/// `true` when white space then `EI` then white space (or the end) follow
/// `end`.
fn ends_with_ei(data: &[u8], end: usize) -> bool {
    let at = skip_whitespace(data, end);
    data.get(at..at + 2) == Some(b"EI") && data.get(at + 2).is_none_or(|&b| !is_regular(b))
}

/// Bytes after an `EI` that must be text for it to end the image.
const AFTER_EI: usize = 10;

/// Finds the end of inline image data: the first `EI` preceded by white
/// space and followed by white space or the end of the data, and then by
/// something that can be content.
fn find_ei(data: &[u8], start: usize) -> Option<usize> {
    let mut at = start;
    // Taken when no `EI` has text after it.
    let mut first = None;
    // Every pass advances `at` by at least one byte.
    while at + 2 <= data.len() {
        let Some(offset) = data[at..].windows(2).position(|w| w == b"EI") else {
            break;
        };
        let candidate = at + offset;
        let before_ok = candidate > start && is_whitespace(data[candidate - 1]);
        let after_ok = data.get(candidate + 2).is_none_or(|&b| is_whitespace(b));
        let rest = &data[candidate + 2..data.len().min(candidate + 2 + AFTER_EI)];
        let text = rest
            .iter()
            .all(|&b| is_whitespace(b) && b != 0 || (0x20..0x7F).contains(&b));
        if before_ok && after_ok {
            if text {
                return Some(candidate - 1);
            }
            first = first.or(Some(candidate - 1));
        }
        at = candidate + 1;
    }
    first
}

/// Whether two parts of a page's content need white space between them to
/// be read as one: `before` ends in, and `after` starts with, a character
/// that is part of a number, name or operator.
///
/// The parts are divided between tokens and are read with white space added
/// between them (ISO 32000-2 §7.8.2): `Q` ending one stream and `q` starting
/// the next are two operators. Other boundaries read the same either way.
///
/// # Examples
/// ```
/// use pdfc_core::content::needs_space;
/// assert!(needs_space(b"EMC", b"Q"));
/// assert!(!needs_space(b"EMC\n", b"Q"));
/// assert!(!needs_space(b"(a)", b"Tj"));
/// ```
#[must_use]
pub fn needs_space(before: &[u8], after: &[u8]) -> bool {
    let regular = |byte: Option<&u8>| byte.is_some_and(|&byte| is_regular(byte));
    regular(before.last()) && regular(after.first())
}

/// Encodes operations as content-stream bytes, one operation per line.
#[must_use]
pub fn encode_content(operations: &[Operation]) -> Vec<u8> {
    let mut out = Vec::with_capacity(operations.len() * 16);
    for operation in operations {
        encode_operation(&mut out, operation);
    }
    out
}

/// Appends one operation to `out`.
pub fn encode_operation(out: &mut Vec<u8>, operation: &Operation) {
    if operation.operator == b"BI" {
        encode_inline_image(out, operation);
        return;
    }
    for operand in &operation.operands {
        operand.write_to(out);
    }
    if out.last().is_some_and(|&b| is_regular(b)) {
        out.push(b' ');
    }
    out.extend_from_slice(&operation.operator);
    out.push(b'\n');
}

fn encode_inline_image(out: &mut Vec<u8>, operation: &Operation) {
    out.extend_from_slice(b"BI");
    if let Some(Object::Dictionary(dict)) = operation.operands.first() {
        for (key, value) in dict.iter() {
            out.push(b' ');
            Object::Name(key.to_vec()).write_to(out);
            value.write_to(out);
        }
    }
    out.extend_from_slice(b" ID ");
    if let Some(Object::String(data, _)) = operation.operands.get(1) {
        out.extend_from_slice(data);
    }
    out.extend_from_slice(b"\nEI\n");
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn parses_operators_and_operands() {
        let ops = parse_content(b"0.5 g [(A) -20 (B)] TJ /GS0 gs T* 'x' true null").unwrap();
        let names: Vec<&[u8]> = ops.iter().map(|o| o.operator.as_slice()).collect();
        assert_eq!(names, [b"g".as_slice(), b"TJ", b"gs", b"T*", b"'x'"]);
        assert_eq!(ops[1].operands.len(), 1);
    }

    #[test]
    fn inline_image_round_trip() {
        let src = b"q BI /W 2 /H 1 /CS /G /BPC 8 ID \x00\xFF\nEI Q";
        let ops = parse_content(src).unwrap();
        assert_eq!(ops.len(), 3);
        assert_eq!(ops[1].operator, b"BI");
        assert_eq!(ops[1].operands[1].as_str().unwrap(), b"\x00\xFF");
        let again = parse_content(&encode_content(&ops)).unwrap();
        assert_eq!(ops, again);
    }

    #[test]
    fn inline_image_data_may_hold_its_end_marker() {
        // The length follows from the size of an image without a filter.
        let src = b"BI /W 2 /H 4 /CS /G /BPC 8 ID a EI b \x80\nEI Q";
        let ops = parse_content(src).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].operands[1].as_str().unwrap(), b"a EI b \x80");
        // Otherwise text has to follow.
        let src = b"BI /W 9 /H 9 /F /Fl ID a EI \x80\x81\nEI Q";
        let ops = parse_content(src).unwrap();
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].operands[1].as_str().unwrap(), b"a EI \x80\x81");
        let ops = parse_content(b"BI /W 9 /H 9 /F /Fl ID a\nEI \x80").unwrap();
        assert_eq!(ops[0].operands[1].as_str().unwrap(), b"a");
    }

    #[test]
    fn hostile_input_errors() {
        assert!(parse_content(b"] Tj").is_err());
        assert!(parse_content(b"BI /W 1 ID abc").is_err());
        assert!(parse_content(b"[[[[[[").is_err());
        let limits = ContentLimits {
            max_operations: 1,
            ..ContentLimits::default()
        };
        assert!(parse_content_with(b"q Q", &limits).is_err());
        let limits = ContentLimits {
            max_operands: 2,
            ..ContentLimits::default()
        };
        assert!(parse_content_with(b"1 2 3 cm", &limits).is_err());
    }
}
