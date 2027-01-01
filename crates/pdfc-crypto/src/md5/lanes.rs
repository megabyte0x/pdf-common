//! MD5 of many short messages at once: the same step on a lane for each
//! message, in plain arrays that the compiler puts into vectors. One
//! message alone keeps the processor waiting, because every step needs the
//! one before it.

use super::T;

/// Messages computed together.
const LANES: usize = 32;
/// Words of a block.
const WORDS: usize = 16;
/// The longest message that fits one block with its padding and length.
pub(super) const LEN_MAX: usize = 55;

/// One 32-bit word of each message.
type Words = [u32; LANES];

/// The rotations of the four rounds (RFC 1321 §3.4).
const SHIFTS: [[u32; 4]; 4] = [
    [7, 12, 17, 22],
    [5, 9, 14, 20],
    [4, 11, 16, 23],
    [6, 10, 15, 21],
];
/// The message word of step `i` of a round is `a·i + b` modulo 16.
const ORDER: [(usize, usize); 4] = [(1, 0), (5, 1), (3, 5), (7, 0)];

/// The digests of `messages`, of which the first `len` bytes count.
pub(super) fn digest_each<const N: usize>(messages: &[[u8; N]], len: usize) -> Vec<[u8; 16]> {
    const { assert!(N <= LEN_MAX) };
    assert!(len <= N);
    let mut out = Vec::with_capacity(messages.len());
    for batch in messages.chunks(LANES) {
        let mut block = [[0u32; LANES]; WORDS];
        for (lane, message) in batch.iter().enumerate() {
            let mut bytes = [0u8; 4 * WORDS];
            bytes[..len].copy_from_slice(&message[..len]);
            bytes[len] = 0x80;
            bytes[56..].copy_from_slice(&(8 * len as u64).to_le_bytes());
            for (words, chunk) in block.iter_mut().zip(bytes.as_chunks::<4>().0) {
                words[lane] = u32::from_le_bytes(*chunk);
            }
        }
        let state = compress(&block);
        for lane in 0..batch.len() {
            let mut digest = [0; 16];
            for (chunk, words) in digest.as_chunks_mut::<4>().0.iter_mut().zip(&state) {
                *chunk = words[lane].to_le_bytes();
            }
            out.push(digest);
        }
    }
    out
}

/// The state after one block from the initial one.
fn compress(block: &[Words; WORDS]) -> [Words; 4] {
    let start = super::INITIAL.map(|word| [word; LANES]);
    let [mut a, mut b, mut c, mut d] = start;
    macro_rules! round {
        ($round:literal, $f:expr) => {
            for step in 0..16 {
                let (times, plus) = ORDER[$round];
                let words = &block[(times * step + plus) % WORDS];
                let constant = T[16 * $round + step];
                let shift = SHIFTS[$round][step % 4];
                // One simple loop for each operation, which the compiler
                // turns into vectors without having to find them first.
                let mut next = a;
                for lane in 0..LANES {
                    next[lane] = next[lane].wrapping_add(words[lane]).wrapping_add(constant);
                }
                for lane in 0..LANES {
                    next[lane] = next[lane].wrapping_add(($f)(b[lane], c[lane], d[lane]));
                }
                for lane in 0..LANES {
                    next[lane] = next[lane].rotate_left(shift).wrapping_add(b[lane]);
                }
                (a, d, c, b) = (d, c, b, next);
            }
        };
    }
    round!(0, |x: u32, y: u32, z: u32| z ^ (x & (y ^ z)));
    round!(1, |x: u32, y: u32, z: u32| y ^ (z & (x ^ y)));
    round!(2, |x: u32, y: u32, z: u32| x ^ y ^ z);
    round!(3, |x: u32, y: u32, z: u32| y ^ (x | !z));
    let mut out = [a, b, c, d];
    for (words, initial) in out.iter_mut().zip(&start) {
        for (word, initial) in words.iter_mut().zip(initial) {
            *word = word.wrapping_add(*initial);
        }
    }
    out
}
