//! `RunLengthDecode` (ISO 32000-1 §7.4.5).

use crate::error::{Error, Result};

/// Decodes PackBits-style runs up to the end-of-data byte 128.
pub(super) fn decode(input: &[u8], max_output: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len().min(max_output));
    let mut index = 0;
    // Every pass consumes at least the length byte.
    while let Some(&length) = input.get(index) {
        index += 1;
        match length {
            128 => break,
            0..=127 => {
                let count = usize::from(length) + 1;
                let end = (index + count).min(input.len());
                if out.len() + (end - index) > max_output {
                    return Err(Error::Limit("decoded stream size"));
                }
                out.extend_from_slice(&input[index..end]);
                index = end;
            }
            _ => {
                let count = 257 - usize::from(length);
                let Some(&byte) = input.get(index) else {
                    break;
                };
                index += 1;
                if out.len() + count > max_output {
                    return Err(Error::Limit("decoded stream size"));
                }
                out.resize(out.len() + count, byte);
            }
        }
    }
    debug_assert!(out.len() <= max_output);
    Ok(out)
}
