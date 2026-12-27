//! `LZWDecode` (ISO 32000-1 §7.4.4): variable-width codes of 9 to 12 bits,
//! most significant bit first, with clear-table code 256 and end-of-data
//! code 257.

use crate::error::{Error, Result};

const CLEAR: u16 = 256;
const END: u16 = 257;
const FIRST_FREE: usize = 258;
const MAX_CODES: usize = 4096;
/// Code widths in bits.
const WIDTH_MIN: u32 = 9;
const WIDTH_MAX: u32 = 12;

const _: () = assert!(FIRST_FREE == END as usize + 1);
const _: () = assert!(MAX_CODES == 1 << WIDTH_MAX);
const _: () = assert!(1 << (WIDTH_MIN - 1) == CLEAR as usize);

/// Decodes LZW data. `early_change` is the `/EarlyChange` flag (default on).
pub(super) fn decode(input: &[u8], early_change: bool, max_output: usize) -> Result<Vec<u8>> {
    // Each table entry is a (start, length) slice of the output produced so
    // far: an entry is always the previous code's output plus the first byte
    // of the following output, which sit next to each other in `out`.
    let mut table: Vec<(usize, usize)> = Vec::with_capacity(MAX_CODES);
    let mut out: Vec<u8> = Vec::with_capacity(input.len().saturating_mul(3).min(max_output));
    let early = usize::from(early_change);
    let mut width = WIDTH_MIN;
    let mut previous: Option<(usize, usize)> = None;

    let mut accumulator = 0_u32;
    let mut available = 0_u32;
    let mut bytes = input.iter();
    reset(&mut table);

    // Every code takes at least nine bits, so the input runs out (and the
    // function returns) by this many codes.
    let codes_max = input.len() as u64 * 8 / u64::from(WIDTH_MIN) + 1;
    for _ in 0..codes_max {
        debug_assert!((WIDTH_MIN..=WIDTH_MAX).contains(&width));
        debug_assert!(table.len() <= MAX_CODES);
        while available < width {
            let Some(&byte) = bytes.next() else {
                // Missing EOD marker: accept what was decoded.
                return Ok(out);
            };
            accumulator = (accumulator << 8) | u32::from(byte);
            available += 8;
        }
        available -= width;
        let code = ((accumulator >> available) & ((1 << width) - 1)) as u16;
        accumulator &= (1 << available) - 1;

        if code == CLEAR {
            reset(&mut table);
            width = WIDTH_MIN;
            previous = None;
            continue;
        }
        if code == END {
            return Ok(out);
        }

        let start = out.len();
        emit(code, &table, previous, &mut out, max_output)?;
        if let Some((prev_start, prev_len)) = previous
            && table.len() < MAX_CODES
        {
            table.push((prev_start, prev_len + 1));
            if table.len() + early >= (1 << width) && width < WIDTH_MAX {
                width += 1;
            }
        }
        previous = Some((start, out.len() - start));
    }
    unreachable!("every code consumes at least nine bits of input");
}

/// Appends the string of `code` to `out`.
#[inline]
fn emit(
    code: u16,
    table: &[(usize, usize)],
    previous: Option<(usize, usize)>,
    out: &mut Vec<u8>,
    max_output: usize,
) -> Result<()> {
    debug_assert!(code != CLEAR && code != END);
    let index = usize::from(code);
    if let Some(&(entry_start, entry_len)) = table.get(index) {
        if out.len() + entry_len > max_output {
            return Err(Error::Limit("decoded stream size"));
        }
        if index < 256 {
            out.push(code as u8);
        } else {
            out.extend_from_within(entry_start..entry_start + entry_len);
        }
    } else if index == table.len() {
        // The KwKwK case: previous string plus its own first byte.
        let Some((prev_start, prev_len)) = previous else {
            return Err(corrupt());
        };
        if out.len() + prev_len + 1 > max_output {
            return Err(Error::Limit("decoded stream size"));
        }
        out.extend_from_within(prev_start..prev_start + prev_len);
        out.push(out[prev_start]);
    } else {
        return Err(corrupt());
    }
    debug_assert!(out.len() <= max_output);
    Ok(())
}

/// Restores the 256 single-byte entries plus the two control codes.
fn reset(table: &mut Vec<(usize, usize)>) {
    table.clear();
    // Literal entries are emitted directly; their slice is unused.
    table.extend((0..FIRST_FREE).map(|_| (0, 1)));
    debug_assert_eq!(table.len(), FIRST_FREE);
}

fn corrupt() -> Error {
    Error::Filter {
        filter: "LZWDecode",
        reason: "invalid code",
    }
}
