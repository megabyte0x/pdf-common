//! Operator codes and operand counts for the content operators the walk admits.

/// Operand count of an operator code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Arity {
    /// Exactly this many operands.
    Fixed(u8),
    /// Exactly this many operands, and only in Type 3 glyph descriptions.
    Type3(u8),
    /// Any number of operands (colour components).
    Any,
}

/// Every admitted operator, indexed by its code.
const OPERATORS: [(&[u8], Arity); 71] = {
    use Arity::{Any, Fixed, Type3};
    [
        (b"q", Fixed(0)),
        (b"Q", Fixed(0)),
        (b"BT", Fixed(0)),
        (b"ET", Fixed(0)),
        (b"T*", Fixed(0)),
        (b"h", Fixed(0)),
        (b"S", Fixed(0)),
        (b"s", Fixed(0)),
        (b"f", Fixed(0)),
        (b"F", Fixed(0)),
        (b"f*", Fixed(0)),
        (b"B", Fixed(0)),
        (b"B*", Fixed(0)),
        (b"b", Fixed(0)),
        (b"b*", Fixed(0)),
        (b"n", Fixed(0)),
        (b"W", Fixed(0)),
        (b"W*", Fixed(0)),
        (b"EMC", Fixed(0)),
        (b"BX", Fixed(0)),
        (b"EX", Fixed(0)),
        (b"Do", Fixed(1)),
        (b"gs", Fixed(1)),
        (b"w", Fixed(1)),
        (b"j", Fixed(1)),
        (b"J", Fixed(1)),
        (b"M", Fixed(1)),
        (b"i", Fixed(1)),
        (b"ri", Fixed(1)),
        (b"cs", Fixed(1)),
        (b"CS", Fixed(1)),
        (b"g", Fixed(1)),
        (b"G", Fixed(1)),
        (b"Tr", Fixed(1)),
        (b"Tc", Fixed(1)),
        (b"Tw", Fixed(1)),
        (b"Ts", Fixed(1)),
        (b"Tz", Fixed(1)),
        (b"TL", Fixed(1)),
        (b"Tj", Fixed(1)),
        (b"TJ", Fixed(1)),
        (b"'", Fixed(1)),
        (b"MP", Fixed(1)),
        (b"BMC", Fixed(1)),
        (b"sh", Fixed(1)),
        (b"m", Fixed(2)),
        (b"l", Fixed(2)),
        (b"Td", Fixed(2)),
        (b"TD", Fixed(2)),
        (b"Tf", Fixed(2)),
        (b"d", Fixed(2)),
        (b"BI", Fixed(2)),
        (b"DP", Fixed(2)),
        (b"BDC", Fixed(2)),
        (b"d0", Type3(2)),
        (b"rg", Fixed(3)),
        (b"RG", Fixed(3)),
        (b"\"", Fixed(3)),
        (b"k", Fixed(4)),
        (b"K", Fixed(4)),
        (b"v", Fixed(4)),
        (b"y", Fixed(4)),
        (b"re", Fixed(4)),
        (b"cm", Fixed(6)),
        (b"Tm", Fixed(6)),
        (b"c", Fixed(6)),
        (b"d1", Type3(6)),
        (b"sc", Any),
        (b"SC", Any),
        (b"scn", Any),
        (b"SCN", Any),
    ]
};

/// Number of operator codes.
pub(super) const COUNT: usize = OPERATORS.len();
/// Code of every operator the walk rejects.
pub(super) const UNKNOWN: u8 = u8::MAX;
/// `q`.
pub(super) const SAVE: u8 = 0;
/// `Q`.
pub(super) const RESTORE: u8 = 1;
/// `Do`.
pub(super) const XOBJECT: u8 = 21;
/// `cm`.
pub(super) const CONCAT: u8 = 63;

/// Most bytes in an admitted operator name.
pub(super) const NAME_BYTES_MAX: usize = 3;

/// Admitted operators have at most three bytes, so a name packs into one
/// key: the name bytes in little-endian order, then the length in the top byte.
pub(super) const fn key(name: &[u8]) -> u32 {
    let mut key = (name.len() as u32) << 24;
    let mut i = 0;
    while i < name.len() && i < NAME_BYTES_MAX {
        key |= (name[i] as u32) << (8 * i);
        i += 1;
    }
    key
}

/// The key of a name of `len` bytes (one to three), unused bytes zero.
pub(super) fn key_of(len: u32, a: u8, b: u8, c: u8) -> u32 {
    debug_assert!((1..=3).contains(&len));
    (len << 24) | u32::from(a) | (u32::from(b) << 8) | (u32::from(c) << 16)
}

/// Packed keys of [`OPERATORS`], in code order.
const KEYS: [u32; OPERATORS.len()] = {
    let mut keys = [0; OPERATORS.len()];
    let mut i = 0;
    while i < OPERATORS.len() {
        keys[i] = key(OPERATORS[i].0);
        i += 1;
    }
    keys
};

/// Multiplier whose top byte of `key * HASH_MULTIPLIER` differs for every
/// admitted operator; [`SLOTS`] fails to build if that stops holding.
const HASH_MULTIPLIER: u32 = 0xc7a4_7cc7;

const fn slot(key: u32) -> usize {
    (key.wrapping_mul(HASH_MULTIPLIER) >> 24) as usize
}

/// Operator code by hash slot, or [`UNKNOWN`].
const SLOTS: [u8; 256] = {
    assert!(OPERATORS.len() < UNKNOWN as usize);
    let mut slots = [UNKNOWN; 256];
    let mut i = 0;
    while i < OPERATORS.len() {
        let s = slot(KEYS[i]);
        assert!(slots[s] == UNKNOWN, "operator hash collision");
        slots[s] = i as u8;
        i += 1;
    }
    slots
};

/// The code of an operator name, or [`UNKNOWN`].
pub(super) fn code(name: &[u8]) -> u8 {
    if name.is_empty() || name.len() > NAME_BYTES_MAX {
        return UNKNOWN;
    }
    code_of_key(key(name))
}

/// The code of a packed name of one to three bytes, or [`UNKNOWN`].
pub(super) fn code_of_key(packed: u32) -> u8 {
    let code = SLOTS[slot(packed)];
    match KEYS.get(usize::from(code)) {
        Some(&k) if k == packed => code,
        _ => UNKNOWN,
    }
}

/// The name of a known operator code.
pub(super) fn name(code: u8) -> &'static [u8] {
    OPERATORS[usize::from(code)].0
}

/// The operand count of an operator code, or `None` for [`UNKNOWN`].
pub(super) fn arity(code: u8) -> Option<Arity> {
    OPERATORS.get(usize::from(code)).map(|&(_, arity)| arity)
}

#[cfg(test)]
mod tests {
    use super::{CONCAT, COUNT, RESTORE, SAVE, UNKNOWN, XOBJECT, code, name};

    #[test]
    fn codes_round_trip_and_named_codes_match() {
        for c in 0..COUNT as u8 {
            assert_eq!(code(name(c)), c);
        }
        assert_eq!(name(SAVE), b"q");
        assert_eq!(name(RESTORE), b"Q");
        assert_eq!(name(XOBJECT), b"Do");
        assert_eq!(name(CONCAT), b"cm");
        for unknown in [&b""[..], b"x", b"qq", b"SCNX", b"Tjx", b"scN"] {
            assert_eq!(code(unknown), UNKNOWN);
        }
    }
}
