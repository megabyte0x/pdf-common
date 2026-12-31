//! Round trips through a small encoder, around the limits of the row loop.

use super::{BAND_BYTES, Error, Params, ROW_CHANGES_SHORT, WORD_BITS_MIN, decode, decode_mmr};
use super::{runs, tail_word, word_at};

type Changes = Vec<usize>;

/// First change of one color right of `start`, or at it before the first
/// code of a row. Returns its position and that of the change after it.
fn find(list: &[usize], black: bool, start: Option<usize>, width: usize) -> (usize, usize) {
    let at = |i: usize| list.get(i).copied().unwrap_or(width);
    let passed = start.map_or(0, |start| list.partition_point(|&x| x <= start));
    let i = passed + usize::from(passed % 2 != usize::from(black));
    (at(i), at(i + 1))
}

/// Append T.6 codes for the changes of a row and its reference.
fn encode_2d(out: &mut String, reference: &[usize], row: &[usize], width: usize) {
    let mut start = None;
    let mut black = false;
    while start != Some(width) {
        let (a1, a2) = find(row, black, start, width);
        let (b1, b2) = find(reference, black, start, width);
        if b2 < a1 {
            out.push_str("0001");
            start = Some(b2);
            continue;
        }
        let vertical = match (a1 >= b1, a1.abs_diff(b1)) {
            (_, 0) => "1",
            (true, 1) => "011",
            (true, 2) => "000011",
            (true, 3) => "0000011",
            (false, 1) => "010",
            (false, 2) => "000010",
            (false, 3) => "0000010",
            _ => {
                out.push_str("001");
                runs::encode(out, black, a1 - start.unwrap_or(0));
                runs::encode(out, !black, a2 - a1);
                start = Some(a2);
                continue;
            }
        };
        out.push_str(vertical);
        start = Some(a1);
        black = !black;
    }
}

/// Append T.4 codes for the changes of a row.
fn encode_1d(out: &mut String, row: &[usize], width: usize) {
    let mut start = 0;
    let mut black = false;
    for &change in row.iter().chain([&width]) {
        runs::encode(out, black, change - start);
        start = change;
        black = !black;
    }
}

fn pack(codes: &str) -> Vec<u8> {
    let mut out = vec![0; codes.len().div_ceil(8)];
    for (i, bit) in codes.bytes().enumerate() {
        out[i / 8] |= (bit - b'0') << (7 - i % 8);
    }
    out
}

/// Pack rows one pixel at a time, as bytes with black set or white set.
fn paint(rows: &[Changes], width: usize, black_is_1: bool) -> Vec<u8> {
    let stride = width.div_ceil(8);
    let mut out = vec![0; stride * rows.len()];
    for (row, pixels) in rows.iter().zip(out.chunks_exact_mut(stride)) {
        let mut changes = row.iter().peekable();
        let mut black = false;
        for x in 0..width {
            if changes.next_if(|&&change| change == x).is_some() {
                black = !black;
            }
            if black == black_is_1 {
                pixels[x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    out
}

/// Check Group 4, tagged and one-dimensional Group 3 in both polarities, and
/// that a truncated Group 4 stream fails.
fn check(rows: &[Changes], width: usize) {
    let eol = "000000000001";
    let mut mmr = String::new();
    let mut mixed = String::new();
    let mut single = String::new();
    let mut reference: &[usize] = &[];
    for (y, row) in rows.iter().enumerate() {
        encode_2d(&mut mmr, reference, row, width);
        single.push_str(eol);
        encode_1d(&mut single, row, width);
        mixed.push_str(eol);
        if y % 4 == 0 {
            mixed.push('1');
            encode_1d(&mut mixed, row, width);
        } else {
            mixed.push('0');
            encode_2d(&mut mixed, reference, row, width);
        }
        reference = row;
    }
    let (w, h) = (width as u32, rows.len() as u32);
    let black = paint(rows, width, true);
    let size = black.len();
    let data = pack(&mmr);
    assert_eq!(decode_mmr(&data, w, h, size), Ok((black, mmr.len())));
    for len in [0, data.len() / 2, data.len() - 1] {
        let result = decode_mmr(&data[..len], w, h, size);
        assert_eq!(result, Err(Error::Malformed), "{len} bytes");
    }
    let marker = mmr + &eol.repeat(2);
    for (codes, k) in [(&marker, -1), (&mixed, 4), (&single, 0)] {
        for black_is_1 in [false, true] {
            let params = Params {
                k,
                columns: w,
                end_of_line: k >= 0,
                end_of_block: k < 0,
                black_is_1,
                ..Params::default()
            };
            let expected = paint(rows, width, black_is_1);
            assert_eq!(decode(&pack(codes), w, h, params, size), Ok(expected));
        }
    }
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % limit
    }
}

#[test]
fn random_rows() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    for _ in 0..200 {
        let width = 1 + random.below(700);
        let step = [2, 5, 40, 400][random.below(4)];
        let mut rows: Vec<Changes> = vec![vec![]];
        for _ in 0..=random.below(12) {
            let mut row = rows[rows.len() - 1].clone();
            // Repeat, shift, thin out or replace the row above.
            match random.below(4) {
                0 => {}
                1 => {
                    let delta = random.below(7);
                    for x in &mut row {
                        *x = (*x + delta).max(3) - 3;
                    }
                }
                2 => row.retain(|_| random.below(4) != 0),
                _ => {
                    row.clear();
                    let mut x = random.below(step);
                    while x < width && random.below(50) != 0 {
                        row.push(x);
                        x += 1 + random.below(step);
                    }
                }
            }
            row.retain(|&x| x < width);
            row.dedup();
            rows.push(row);
        }
        check(&rows, width);
    }
}

#[test]
fn repeated_rows_around_the_lookahead() {
    // A row with one change fewer than the lookahead is the last to repeat
    // without decoding. The leading rows vary the bit offset.
    let word = WORD_BITS_MIN as usize;
    for changes in [0, 1, 7, 8, word - 2, word - 1, word, word + 1, 63, 64, 65] {
        for lead in 0..8 {
            let row: Changes = (0..changes).map(|i| 3 + 2 * i).collect();
            let mut rows = vec![vec![1, 3]; lead];
            rows.extend(vec![row; 5]);
            rows.push(vec![2]);
            check(&rows, 2 * changes + 4);
        }
    }
}

#[test]
fn rows_outgrow_the_short_change_list() {
    let short = ROW_CHANGES_SHORT;
    for changes in [short - 1, short, short + 1, short + 2, 4 * short] {
        let row: Changes = (1..=changes).collect();
        // One change is stored on either side of the first longer row.
        for extra in [1, 2, 64] {
            let width = changes + extra;
            check(&[vec![1], row.clone(), row.clone(), vec![]], width);
            check(&[row.clone(), row[1..].to_vec(), row.clone()], width);
        }
    }
}

#[test]
fn rows_cross_fill_bands() {
    for (width, height) in [
        (16, BAND_BYTES / 2),
        (16, BAND_BYTES / 2 + 1),
        (16_376, 9),
        (16_384, 8),
        (16_384, 9),
    ] {
        let mut rows = vec![vec![]; height];
        for (y, row) in rows.iter_mut().enumerate() {
            if y % 3 == 0 {
                *row = vec![y % 5, width - 1];
            }
        }
        check(&rows, width);
    }
}

#[test]
fn viewers_get_pages_of_any_size_up_to_an_error() {
    // A little more than the strict entry points take: 5000 by 3600 pixels.
    let (w, h) = (5000, 3600);
    let rows: Vec<Changes> = (0..h).map(|y| vec![y, y + 700]).collect();
    let eol = "000000000001";
    let mut codes = String::new();
    let mut half = 0;
    for (y, row) in rows.iter().enumerate() {
        if y == h / 2 {
            half = codes.len();
        }
        codes.push_str(eol);
        encode_1d(&mut codes, row, w);
    }
    let params = Params {
        columns: w as u32,
        ..Params::default()
    };
    let (data, expected) = (pack(&codes), paint(&rows, w, false));
    let size = expected.len();
    let (w, h) = (w as u32, h as u32);
    assert_eq!(decode(&data, w, h, params, size), Err(Error::Limit));
    for end_of_line in [false, true] {
        let params = Params {
            end_of_line,
            ..params
        };
        let all = decode_rows(&data, w, h, params, size).unwrap();
        assert_eq!((all.rows, all.bits), (h, codes.len()));
        assert_eq!(all.samples, expected);
        // Broken off within a row, and with nothing at all.
        let part = decode_rows(&data[..half / 8 + 4], w, h, params, size).unwrap();
        assert_eq!(part.rows, h / 2);
        assert_eq!(part.samples, expected[..size / 2]);
        assert_eq!(decode_rows(&[], w, h, params, size).unwrap().rows, 0);
        let result = decode_rows(&data, w, h, params, size - 1);
        assert_eq!(result.map(|r| r.rows), Err(Error::Limit));
    }
}

#[test]
fn lookahead_is_zero_extended() {
    let data: Vec<u8> = (1..=20).map(|i: u8| i.wrapping_mul(77) | 1).collect();
    for len in 0..=data.len() {
        let data = &data[..len];
        for pos in 0..len * 8 + 80 {
            let bit = |i: usize| {
                data.get(i / 8)
                    .map_or(0, |b| u64::from(b >> (7 - i % 8)) & 1)
            };
            let expected = (0..57).fold(0, |word, i| word << 1 | bit(pos + i));
            assert_eq!(word_at(data, pos) >> 7, expected, "{pos} of {len} bytes");
        }
        assert_eq!(tail_word(data, len), 0);
        assert_eq!(tail_word(data, usize::MAX), 0);
    }
}
