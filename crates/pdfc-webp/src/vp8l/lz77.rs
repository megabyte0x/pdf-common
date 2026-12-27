//! Backward references for the VP8L encoder: LZ77 over ARGB pixels with
//! a hash chain, distance codes (section 5.2.2) and the colour cache.

use super::{COPY_LENGTH_MAX, DISTANCE_MAP, cache_index};
/// Largest distance code value (40 distance prefix codes).
const DISTANCE_CODE_MAX: usize = 1 << 20;
/// Farthest a copy may reach back.
const WINDOW_PX: usize = DISTANCE_CODE_MAX - DISTANCE_MAP.len();
const HASH_BITS: u32 = 18;
/// Shortest copy worth a length and distance code.
const MATCH_MIN: usize = 3;

const _: () = assert!(COPY_LENGTH_MAX <= u16::MAX as usize);

/// One coded element of the pixel stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Token {
    /// A pixel sent as its four channels.
    Literal(u32),
    /// A pixel found in the colour cache at this index.
    Cache(u32),
    /// `length` pixels copied from `distance code` back (1-based code
    /// value: 1..=120 are plane codes, larger values are distance + 120).
    Copy { length: u32, dist_code: u32 },
}

impl Token {
    /// Pixels the token produces.
    #[inline]
    pub(crate) fn pixels(self) -> usize {
        match self {
            Token::Copy { length, .. } => length as usize,
            _ => 1,
        }
    }
}

/// How hard to look for copies.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SearchParams {
    /// Hash chain candidates examined per position (0: only the pixel to
    /// the left and the pixel above).
    pub chain_max: u32,
    /// Try deferring a match by one pixel when the next one is longer.
    pub lazy: bool,
}

/// Maps short scan-line distances to their plane code for one width.
pub(crate) struct DistanceCodes {
    codes: Vec<u8>,
}

impl DistanceCodes {
    pub(crate) fn new(width: usize) -> Self {
        let mut codes = vec![0u8; 8 * width + 9];
        for (i, &(dx, dy)) in DISTANCE_MAP.iter().enumerate().rev() {
            let dist = (i64::from(dy) * width as i64 + i64::from(dx)).max(1) as usize;
            codes[dist] = (i + 1) as u8;
        }
        Self { codes }
    }

    /// The distance code value (1-based) for a scan-line distance.
    #[inline]
    pub(crate) fn code(&self, dist: usize) -> u32 {
        debug_assert!(dist >= 1);
        match self.codes.get(dist) {
            Some(&c) if c != 0 => u32::from(c),
            _ => (dist + DISTANCE_MAP.len()) as u32,
        }
    }
}

#[inline]
fn hash2(a: u32, b: u32) -> usize {
    let h = a.wrapping_mul(0x1e35_a7bd) ^ b.wrapping_mul(0x9e37_79b1).rotate_left(13);
    (h >> (32 - HASH_BITS)) as usize
}

#[inline]
fn match_len(argb: &[u32], a: usize, b: usize, limit: usize) -> usize {
    debug_assert!(a < b && b + limit <= argb.len());
    let (x, y) = (&argb[a..a + limit], &argb[b..b + limit]);
    x.iter().zip(y).take_while(|(p, q)| p == q).count()
}

struct Chain {
    head: Vec<u32>,
    prev: Vec<u32>,
}

const NONE: u32 = u32::MAX;

impl Chain {
    fn new(len: usize) -> Self {
        Self {
            head: vec![NONE; 1 << HASH_BITS],
            prev: vec![NONE; len],
        }
    }

    #[inline]
    fn insert(&mut self, argb: &[u32], pos: usize) {
        if pos + 1 < argb.len() {
            let h = hash2(argb[pos], argb[pos + 1]);
            self.prev[pos] = self.head[h];
            self.head[h] = pos as u32;
        }
    }

    /// Longest match at `pos`: (length, distance).
    fn best(&self, argb: &[u32], pos: usize, width: usize, params: SearchParams) -> (usize, usize) {
        let limit = (argb.len() - pos).min(COPY_LENGTH_MAX);
        let mut best = (0usize, 0usize);
        if limit < MATCH_MIN {
            return best;
        }
        for dist in [1, width] {
            if dist <= pos {
                let len = match_len(argb, pos - dist, pos, limit);
                if len > best.0 {
                    best = (len, dist);
                }
            }
        }
        if best.0 == limit || params.chain_max == 0 || pos + 1 >= argb.len() {
            return best;
        }
        let mut candidate = self.head[hash2(argb[pos], argb[pos + 1])];
        let mut left = params.chain_max;
        while candidate != NONE && left > 0 {
            let c = candidate as usize;
            let dist = pos - c;
            if dist > WINDOW_PX {
                break;
            }
            left -= 1;
            if argb[c + best.0.min(limit - 1)] == argb[pos + best.0.min(limit - 1)] {
                let len = match_len(argb, c, pos, limit);
                if len > best.0 {
                    best = (len, dist);
                    if len == limit {
                        break;
                    }
                }
            }
            candidate = self.prev[c];
        }
        best
    }
}

/// Greedy (optionally lazy) LZ77 parse of `argb`.
pub(crate) fn backward_refs(argb: &[u32], width: usize, params: SearchParams) -> Vec<Token> {
    assert!(width > 0 && argb.len().is_multiple_of(width));
    let codes = DistanceCodes::new(width);
    let mut chain = Chain::new(argb.len());
    let mut tokens = Vec::with_capacity(argb.len() / 2);
    let mut pos = 0usize;
    while pos < argb.len() {
        let (mut len, mut dist) = chain.best(argb, pos, width, params);
        let mut inserted = false;
        if params.lazy && (MATCH_MIN..32).contains(&len) && pos + 1 < argb.len() {
            chain.insert(argb, pos);
            inserted = true;
            let (next_len, _) = chain.best(argb, pos + 1, width, params);
            if next_len > len + 1 {
                tokens.push(Token::Literal(argb[pos]));
                pos += 1;
                inserted = false;
                (len, dist) = chain.best(argb, pos, width, params);
            }
        }
        let start = pos + usize::from(inserted);
        if len >= MATCH_MIN {
            tokens.push(Token::Copy {
                length: len as u32,
                dist_code: codes.code(dist),
            });
            pos += len;
        } else {
            tokens.push(Token::Literal(argb[pos]));
            pos += 1;
        }
        for p in start..pos {
            chain.insert(argb, p);
        }
    }
    tokens
}

/// Re-codes literals found in a colour cache of `1 << bits` entries.
pub(crate) fn apply_cache(tokens: &mut [Token], argb: &[u32], bits: u32) {
    if bits == 0 {
        return;
    }
    let mut cache = vec![0u32; 1 << bits];
    let mut pos = 0usize;
    for t in tokens.iter_mut() {
        match *t {
            Token::Literal(p) => {
                let i = cache_index(p, bits);
                if cache[i] == p {
                    *t = Token::Cache(i as u32);
                } else {
                    cache[i] = p;
                }
                pos += 1;
            }
            Token::Cache(_) => unreachable!("cache applied once"),
            Token::Copy { length, .. } => {
                for &p in &argb[pos..pos + length as usize] {
                    cache[cache_index(p, bits)] = p;
                }
                pos += length as usize;
            }
        }
    }
    debug_assert_eq!(pos, argb.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand(tokens: &[Token], width: usize) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        for &t in tokens {
            match t {
                Token::Literal(p) => out.push(p),
                Token::Cache(_) => unreachable!(),
                Token::Copy { length, dist_code } => {
                    let dist = if dist_code as usize > DISTANCE_MAP.len() {
                        dist_code as usize - DISTANCE_MAP.len()
                    } else {
                        let (dx, dy) = DISTANCE_MAP[dist_code as usize - 1];
                        (i64::from(dy) * width as i64 + i64::from(dx)).max(1) as usize
                    };
                    for _ in 0..length {
                        out.push(out[out.len() - dist]);
                    }
                }
            }
        }
        out
    }

    #[test]
    fn parse_reproduces_the_pixels() {
        let width = 37;
        let mut argb: Vec<u32> = (0..width * 29).map(|i| ((i * 7919) % 13) as u32).collect();
        argb[100..400].fill(5);
        for params in [
            SearchParams {
                chain_max: 0,
                lazy: false,
            },
            SearchParams {
                chain_max: 16,
                lazy: false,
            },
            SearchParams {
                chain_max: 64,
                lazy: true,
            },
        ] {
            let tokens = backward_refs(&argb, width, params);
            if params.chain_max > 0 {
                assert!(tokens.len() < argb.len() / 2);
            }
            assert_eq!(expand(&tokens, width), argb);
        }
    }
}
