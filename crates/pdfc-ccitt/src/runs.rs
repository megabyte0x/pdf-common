//! T.4 run codes in increasing run order, followed by multiples of 64.

use super::{Error, Window};

const WHITE: &str = "00110101 000111 0111 1000 1011 1100 1110 1111
10011 10100 00111 01000 001000 000011 110100 110101
101010 101011 0100111 0001100 0001000 0010111 0000011 0000100
0101000 0101011 0010011 0100100 0011000 00000010 00000011 00011010
00011011 00010010 00010011 00010100 00010101 00010110 00010111 00101000
00101001 00101010 00101011 00101100 00101101 00000100 00000101 00001010
00001011 01010010 01010011 01010100 01010101 00100100 00100101 01011000
01011001 01011010 01011011 01001010 01001011 00110010 00110011 00110100
11011 10010 010111 0110111 00110110 00110111 01100100 01100101
01101000 01100111 011001100 011001101 011010010 011010011 011010100 011010101
011010110 011010111 011011000 011011001 011011010 011011011 010011000 010011001
010011010 011000 010011011";

const BLACK: &str = "0000110111 010 11 10 011 0011 0010 00011
000101 000100 0000100 0000101 0000111 00000100 00000111 000011000
0000010111 0000011000 0000001000 00001100111 00001101000 00001101100 00000110111 00000101000
00000010111 00000011000 000011001010 000011001011 000011001100 000011001101 000001101000 000001101001
000001101010 000001101011 000011010010 000011010011 000011010100 000011010101 000011010110 000011010111
000001101100 000001101101 000011011010 000011011011 000001010100 000001010101 000001010110 000001010111
000001100100 000001100101 000001010010 000001010011 000000100100 000000110111 000000111000 000000100111
000000101000 000001011000 000001011001 000000101011 000000101100 000001011010 000001100110 000001100111
0000001111 000011001000 000011001001 000001011011 000000110011 000000110100 000000110101 0000001101100
0000001101101 0000001001010 0000001001011 0000001001100 0000001001101 0000001110010 0000001110011 0000001110100
0000001110101 0000001110110 0000001110111 0000001010010 0000001010011 0000001010100 0000001010101 0000001011010
0000001011011 0000001100100 0000001100101";

const COMMON: &str = "00000001000 00000001100 00000001101 000000010010 000000010011
000000010100 000000010101 000000010110 000000010111 000000011100 000000011101 000000011110 000000011111";

// Each 13-bit prefix selects a run length and the number of bits consumed.
// Zero marks a prefix that cannot start a code of this color.
const PREFIX_BITS: usize = 13;
type Table = [u16; 1 << PREFIX_BITS];

const fn build(table: &str) -> Table {
    let mut entries = [0; 1 << PREFIX_BITS];
    let mut code = 0;
    let mut part = 0;
    while part < 2 {
        let bytes = if part == 0 { table } else { COMMON }.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let mut prefix = 0;
            let mut len = 0;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                assert!(matches!(bytes[i], b'0' | b'1'));
                prefix = 2 * prefix + (bytes[i] - b'0') as usize;
                len += 1;
                i += 1;
            }
            assert!(len > 0 && len <= PREFIX_BITS);
            let run = if code < 64 { code } else { (code - 63) * 64 };
            let suffixes = 1 << (PREFIX_BITS - len);
            let mut index = prefix * suffixes;
            while index < (prefix + 1) * suffixes {
                assert!(entries[index] == 0);
                entries[index] = (run << 4) | len as u16;
                index += 1;
            }
            code += 1;
            i += 1;
        }
        part += 1;
    }
    assert!(code == 104);
    entries
}

static TABLES: [Table; 2] = [build(WHITE), build(BLACK)];

/// Decode one run, at most `remaining` pixels long.
#[inline]
pub(super) fn run(bits: &mut Window<'_>, black: bool, remaining: usize) -> Result<usize, Error> {
    let table = &TABLES[usize::from(black)];
    let mut total = 0;
    // Every iteration consumes input or fails, and makeup codes add at least
    // 64 pixels, so `remaining` also bounds the loop.
    loop {
        let entry = table[(bits.peek() >> (u64::BITS as usize - PREFIX_BITS)) as usize];
        let length = usize::from(entry >> 4);
        let used = u32::from(entry & 15);
        total += length;
        if used == 0 || total > remaining {
            return Err(Error::Malformed);
        }
        bits.skip(used);
        if length < 64 {
            return Ok(total);
        }
    }
}

/// Append the codes of one run to a string of binary digits.
#[cfg(test)]
pub(super) fn encode(out: &mut String, black: bool, mut length: usize) {
    const MAKEUP_MAX: usize = 2560;
    let table = if black { BLACK } else { WHITE };
    let codes: Vec<&str> = table
        .split_whitespace()
        .chain(COMMON.split_whitespace())
        .collect();
    while length >= MAKEUP_MAX + 64 {
        out.push_str(codes[63 + MAKEUP_MAX / 64]);
        length -= MAKEUP_MAX;
    }
    if length >= 64 {
        out.push_str(codes[63 + length / 64]);
    }
    out.push_str(codes[length % 64]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_tail_and_missing_last_bit() -> Result<(), Error> {
        for (black, codes) in [(false, WHITE), (true, BLACK)] {
            let zero = codes.split_whitespace().next().ok_or(Error::Malformed)?;
            for (i, code) in codes
                .split_whitespace()
                .chain(COMMON.split_whitespace())
                .enumerate()
            {
                let length = if i < 64 { i } else { (i - 63) * 64 };
                let encoded = if i < 64 {
                    code.to_owned()
                } else {
                    format!("{code}{zero}")
                };
                let value = u32::from_str_radix(&encoded, 2).map_err(|_| Error::Malformed)?;
                let bytes = value.to_be_bytes();
                let mut bits = Window::new(&bytes, 32 - encoded.len());
                assert_eq!(run(&mut bits, black, length), Ok(length));
                assert_eq!(bits.end(), Ok(32));
                let short = (value >> 1).to_be_bytes();
                let mut bits = Window::new(&short, 33 - encoded.len());
                assert_eq!(
                    run(&mut bits, black, length).and_then(|_| bits.end()),
                    Err(Error::Malformed)
                );
            }
        }
        Ok(())
    }
}
