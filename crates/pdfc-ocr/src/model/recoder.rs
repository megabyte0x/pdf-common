//! The recoder: maps every unichar to a short sequence of network output
//! codes, so that large character sets (CJK, Indic) need fewer outputs.
//!
//! Layout: a 32-bit entry count (one entry per unichar), then for each
//! entry a signed byte (a "self-normalized" flag, unused here), a 32-bit
//! code count (1 to 9) and that many 32-bit codes.

use super::reader::Reader;
use crate::OcrError;

/// Longest code sequence of one unichar.
pub(crate) const CODE_LEN_MAX: usize = 9;

/// A trie over code sequences that turns decoded codes back into unichars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Recoder {
    /// Number of distinct codes: the width of the network output.
    code_range: u32,
    /// Trie nodes; node 0 is the root.
    nodes: Vec<TrieNode>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct TrieNode {
    /// Children as (code, node index), sorted by code.
    children: Vec<(u32, u32)>,
    /// The unichar whose code sequence ends here, if any.
    unichar: Option<u32>,
}

/// What [`Recoder::step`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// The code continues a sequence; the new trie position is given.
    Partial(u32),
    /// The code completes `unichar`, with no longer sequence possible.
    Complete(u32),
    /// The code cannot follow the current position.
    Invalid,
}

impl Recoder {
    /// Parses the binary form for a unicharset of `unicharset_len` entries.
    /// Codes must be below `code_range_max`. `skip` lists unichars that are
    /// never produced (they share the null code), so their sequences are
    /// left out of the trie.
    pub(crate) fn parse(
        data: &[u8],
        unicharset_len: usize,
        code_range_max: u32,
        null_code: u32,
    ) -> Result<Self, OcrError> {
        let mut reader = Reader::new(data);
        let count = reader.count("recoder entry count", unicharset_len as u32)?;
        if count as usize != unicharset_len {
            return Err(OcrError::Invalid(
                "recoder size differs from the unicharset",
            ));
        }
        let mut code_range = 0u32;
        let mut nodes = vec![TrieNode::default()];
        for unichar in 0..count {
            let _self_normalized = reader.i8("recoder entry")?;
            let len = reader.count("recoder code length", CODE_LEN_MAX as u32)?;
            if len == 0 {
                return Err(OcrError::Invalid("empty recoder code"));
            }
            let mut codes = [0u32; CODE_LEN_MAX];
            for slot in codes.iter_mut().take(len as usize) {
                let code = reader.i32("recoder code")?;
                if code < 0 || code as u32 >= code_range_max {
                    return Err(OcrError::Invalid("recoder code out of range"));
                }
                *slot = code as u32;
                code_range = code_range.max(code as u32 + 1);
            }
            let codes = &codes[..len as usize];
            if codes == [null_code] {
                continue;
            }
            insert(&mut nodes, codes, unichar)?;
        }
        if reader.remaining() != 0 {
            return Err(OcrError::Invalid("trailing bytes after the recoder"));
        }
        Ok(Self { code_range, nodes })
    }

    /// A one-code-per-unichar recoder, for tests.
    #[cfg(test)]
    pub(crate) fn identity(len: u32) -> Self {
        let mut nodes = vec![TrieNode::default()];
        for unichar in 0..len {
            insert(&mut nodes, &[unichar], unichar).ok();
        }
        Self {
            code_range: len,
            nodes,
        }
    }

    /// Number of distinct codes.
    pub(crate) fn code_range(&self) -> u32 {
        self.code_range
    }

    /// Widens the code range to include a null code above every unichar.
    pub(crate) fn set_code_range(&mut self, code_range: u32) {
        assert!(code_range >= self.code_range);
        self.code_range = code_range;
    }

    /// Follows `code` from trie position `node` (0 is the root).
    pub(crate) fn step(&self, node: u32, code: u32) -> Step {
        let Some(current) = self.nodes.get(node as usize) else {
            return Step::Invalid;
        };
        let Ok(found) = current.children.binary_search_by_key(&code, |&(c, _)| c) else {
            return Step::Invalid;
        };
        let next_index = current.children[found].1;
        let next = &self.nodes[next_index as usize];
        match next.unichar {
            Some(unichar) if next.children.is_empty() => Step::Complete(unichar),
            _ => Step::Partial(next_index),
        }
    }
}

/// Adds the sequence `codes` for `unichar`; the first unichar wins when two
/// share a sequence.
fn insert(nodes: &mut Vec<TrieNode>, codes: &[u32], unichar: u32) -> Result<(), OcrError> {
    let mut node = 0usize;
    for &code in codes {
        let children = &nodes[node].children;
        node = match children.binary_search_by_key(&code, |&(c, _)| c) {
            Ok(found) => children[found].1 as usize,
            Err(slot) => {
                let new_index = nodes.len();
                let index =
                    u32::try_from(new_index).map_err(|_| OcrError::Invalid("recoder trie"))?;
                nodes[node].children.insert(slot, (code, index));
                nodes.push(TrieNode::default());
                new_index
            }
        };
    }
    if nodes[node].unichar.is_none() {
        nodes[node].unichar = Some(unichar);
    }
    Ok(())
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    fn entry(codes: &[i32]) -> Vec<u8> {
        let mut out = vec![1u8];
        out.extend_from_slice(&(codes.len() as i32).to_le_bytes());
        for c in codes {
            out.extend_from_slice(&c.to_le_bytes());
        }
        out
    }

    fn file(entries: &[&[i32]]) -> Vec<u8> {
        let mut out = (entries.len() as u32).to_le_bytes().to_vec();
        for e in entries {
            out.extend(entry(e));
        }
        out
    }

    #[test]
    fn multi_code_sequences_decode() {
        let data = file(&[&[0], &[4], &[1, 2], &[1, 3]]);
        let r = Recoder::parse(&data, 4, 10, 4).expect("valid");
        assert_eq!(r.code_range(), 5);
        assert_eq!(r.step(0, 0), Step::Complete(0));
        assert_eq!(r.step(0, 4), Step::Invalid);
        let Step::Partial(mid) = r.step(0, 1) else {
            unreachable!("1 starts a sequence")
        };
        assert_eq!(r.step(mid, 3), Step::Complete(3));
        assert_eq!(r.step(mid, 9), Step::Invalid);
    }

    #[test]
    fn rejects_bad_recoders() {
        assert!(Recoder::parse(&file(&[&[0]]), 2, 10, 9).is_err());
        assert!(Recoder::parse(&file(&[&[11]]), 1, 10, 9).is_err());
        assert!(Recoder::parse(&file(&[&[-1]]), 1, 10, 9).is_err());
        assert!(Recoder::parse(&file(&[&[]]), 1, 10, 9).is_err());
        let mut long = file(&[&[0]]);
        long.push(0);
        assert!(Recoder::parse(&long, 1, 10, 9).is_err());
        let data = file(&[&[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]]);
        assert!(Recoder::parse(&data, 1, 20, 19).is_err());
    }
}
