//! `ASCIIHexDecode` and `ASCII85Decode` (ISO 32000-1 §7.4.2, §7.4.3).

use crate::error::{Error, Result};
use crate::lexer::is_whitespace;

/// Decodes hexadecimal pairs up to `>`; whitespace is ignored and an odd
/// final digit is padded with `0`.
pub(super) fn hex_decode(input: &[u8], max_output: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() / 2).min(max_output));
    let mut high: Option<u8> = None;
    for &byte in input {
        if byte == b'>' {
            break;
        }
        if is_whitespace(byte) {
            continue;
        }
        let Some(nibble) = hex_value(byte) else {
            return Err(Error::Filter {
                filter: "ASCIIHexDecode",
                reason: "invalid hex digit",
            });
        };
        match high.take() {
            Some(high_nibble) => {
                if out.len() >= max_output {
                    return Err(Error::Limit("decoded stream size"));
                }
                out.push((high_nibble << 4) | nibble);
            }
            None => high = Some(nibble),
        }
    }
    // The odd final digit is not counted against `max_output`.
    if let Some(high_nibble) = high {
        out.push(high_nibble << 4);
    }
    debug_assert!(out.len() <= max_output + 1);
    Ok(out)
}

/// The value of one hexadecimal digit.
pub(crate) const fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decodes base-85 groups up to `~>`; `z` stands for four zero bytes.
pub(super) fn ascii85_decode(input: &[u8], max_output: usize) -> Result<Vec<u8>> {
    let body = input.strip_prefix(b"<~").unwrap_or(input);
    let mut out = Vec::with_capacity((body.len() / 5 * 4).min(max_output));
    let mut group = [0_u8; 5];
    let mut filled = 0;
    let mut pos = 0;
    // Every pass consumes at least one byte of `body`.
    while let Some(&byte) = body.get(pos) {
        debug_assert!(filled < 5);
        // Fast path: a complete group of five digits with no white space.
        if filled == 0
            && let Some(chunk) = body.get(pos..pos + 5)
            && chunk.iter().all(|b| matches!(b, b'!'..=b'u'))
        {
            if out.len() + 4 > max_output {
                return Err(Error::Limit("decoded stream size"));
            }
            let digits = [
                chunk[0] - b'!',
                chunk[1] - b'!',
                chunk[2] - b'!',
                chunk[3] - b'!',
                chunk[4] - b'!',
            ];
            out.extend_from_slice(&group_value(digits)?.to_be_bytes());
            pos += 5;
            continue;
        }
        pos += 1;
        match byte {
            b'~' => break,
            b'z' if filled == 0 => {
                if out.len() + 4 > max_output {
                    return Err(Error::Limit("decoded stream size"));
                }
                out.extend_from_slice(&[0; 4]);
            }
            b'!'..=b'u' => {
                group[filled] = byte - b'!';
                filled += 1;
                if filled == 5 {
                    if out.len() + 4 > max_output {
                        return Err(Error::Limit("decoded stream size"));
                    }
                    out.extend_from_slice(&group_value(group)?.to_be_bytes());
                    filled = 0;
                }
            }
            _ if is_whitespace(byte) => {}
            _ => {
                return Err(Error::Filter {
                    filter: "ASCII85Decode",
                    reason: "invalid base-85 character",
                });
            }
        }
    }
    if filled == 1 {
        return Err(Error::Filter {
            filter: "ASCII85Decode",
            reason: "dangling final character",
        });
    }
    if filled > 1 {
        for slot in &mut group[filled..] {
            *slot = b'u' - b'!';
        }
        // The partial final group is not counted against `max_output`.
        let bytes = group_value(group)?.to_be_bytes();
        out.extend_from_slice(&bytes[..filled - 1]);
    }
    debug_assert!(out.len() <= max_output + 3);
    Ok(out)
}

fn group_value(group: [u8; 5]) -> Result<u32> {
    debug_assert!(group.iter().all(|&digit| digit < 85));
    let value = group
        .iter()
        .fold(0_u64, |acc, &digit| acc * 85 + u64::from(digit));
    u32::try_from(value).map_err(|_| Error::Filter {
        filter: "ASCII85Decode",
        reason: "group value overflows 32 bits",
    })
}
