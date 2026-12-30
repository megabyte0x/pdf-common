//! A streaming Deflate decoder that keeps what it could read of damaged data.
use crate::filter::Source;

const WINDOW: usize = 32_768;
const CHUNK: usize = 65_536;
const LIT_BITS: u32 = 11;
const DIST_BITS: u32 = 9;

// Table entries: value in the high half, extra bits in bits 8..13, code
// length in bits 0..5, and what it is in bits 13..16.
const KIND_LITERAL: u32 = 0;
const KIND_COPY: u32 = 1 << 13;
const KIND_END: u32 = 2 << 13;
const KIND_SUB: u32 = 3 << 13;
const KIND_BAD: u32 = 4 << 13;
const KIND: u32 = 7 << 13;

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn litlen_entry(sym: usize) -> u32 {
    match sym {
        0..256 => KIND_LITERAL | (sym as u32) << 16,
        256 => KIND_END,
        257..286 => {
            KIND_COPY | u32::from(LEN_BASE[sym - 257]) << 16 | u32::from(LEN_EXTRA[sym - 257]) << 8
        }
        _ => KIND_BAD,
    }
}
fn dist_entry(sym: usize) -> u32 {
    if sym < 30 {
        KIND_COPY | u32::from(DIST_BASE[sym]) << 16 | u32::from(DIST_EXTRA[sym]) << 8
    } else {
        KIND_BAD
    }
}

// Builds a two-level table. False when the code is over-subscribed.
fn build(lens: &[u8], bits: u32, entry: fn(usize) -> u32, table: &mut Vec<u32>) -> bool {
    let mut count = [0u32; 16];
    for &l in lens {
        count[l as usize] += 1;
    }
    count[0] = 0;
    let mut next = [0u32; 17];
    let mut code = 0u32;
    for l in 1..16 {
        next[l] = code;
        code = (code + count[l]) << 1;
        if next[l] + count[l] > 1 << l {
            return false;
        }
    }
    table.clear();
    table.resize(1 << bits, KIND_BAD);
    let mask = (1usize << bits) - 1;
    let longest = (1..16).rev().find(|&l| count[l] > 0).unwrap_or(0) as u32;
    let sub_bits = longest.saturating_sub(bits);
    for (sym, &l) in lens.iter().enumerate() {
        if l == 0 {
            continue;
        }
        let l = u32::from(l);
        let c = next[l as usize];
        next[l as usize] += 1;
        let rev = (c.reverse_bits() >> (32 - l)) as usize;
        let e = entry(sym) | l;
        if l <= bits {
            let mut i = rev;
            while i <= mask {
                table[i] = e;
                i += 1 << l;
            }
        } else {
            let head = rev & mask;
            if table[head] & KIND != KIND_SUB {
                let at = table.len() as u32;
                table[head] = KIND_SUB | at << 16 | sub_bits << 8;
                table.resize(table.len() + (1 << sub_bits), KIND_BAD);
            }
            let at = (table[head] >> 16) as usize;
            let mut i = rev >> bits;
            while i < 1 << sub_bits {
                table[at + i] = e;
                i += 1 << (l - bits);
            }
        }
    }
    true
}

enum State {
    Header,
    Block,
    Stored(usize),
    Codes,
    // After the last block, or where the data makes no sense.
    Ended,
    Done,
}

pub(crate) struct Inflate<'a> {
    src: Box<dyn Source + Send + 'a>,
    input: Vec<u8>,
    ip: usize,
    src_done: bool,
    bits: u64,
    n: u32,
    win: Vec<u8>,
    op: usize,
    state: State,
    last: bool,
    lit: Vec<u32>,
    dist: Vec<u32>,
    zlib: bool,
}

impl<'a> Inflate<'a> {
    pub(crate) fn new(src: Box<dyn Source + Send + 'a>, zlib: bool) -> Self {
        Self {
            src,
            input: Vec::new(),
            ip: 0,
            src_done: false,
            bits: 0,
            n: 0,
            win: vec![0; WINDOW + CHUNK + 512],
            op: WINDOW,
            state: State::Header,
            last: false,
            lit: Vec::new(),
            dist: Vec::new(),
            zlib,
        }
    }

    /// Bytes taken from below that come after the data, once it has ended as
    /// it should.
    pub(crate) fn left(&self) -> Option<usize> {
        matches!(self.state, State::Ended)
            .then(|| self.input.len() - self.ip + (self.n / 8) as usize)
    }

    // Makes sure at least 512 input bytes are at hand, unless they ran out.
    fn feed(&mut self) {
        while !self.src_done && self.input.len() - self.ip < 512 {
            if self.ip > 0 {
                let len = self.input.len();
                self.input.copy_within(self.ip..len, 0);
                self.input.truncate(len - self.ip);
                self.ip = 0;
            }
            if self.src.pull(&mut self.input) == 0 {
                self.src_done = true;
            }
        }
    }

    #[inline(always)]
    fn refill(&mut self) {
        if let Some(b) = self.input.get(self.ip..self.ip + 8) {
            let mut a = [0; 8];
            a.copy_from_slice(b);
            self.bits |= u64::from_le_bytes(a) << self.n;
            let took = (63 - self.n) >> 3;
            self.ip += took as usize;
            self.n += took * 8;
        } else {
            while self.n <= 56 {
                let Some(&b) = self.input.get(self.ip) else {
                    break;
                };
                self.bits |= u64::from(b) << self.n;
                self.ip += 1;
                self.n += 8;
            }
        }
    }

    fn take(&mut self, n: u32) -> Option<u32> {
        if self.n < n {
            self.feed();
            self.refill();
            if self.n < n {
                return None;
            }
        }
        let v = (self.bits & ((1 << n) - 1)) as u32;
        self.bits >>= n;
        self.n -= n;
        Some(v)
    }

    fn header(&mut self) {
        self.feed();
        if self.zlib {
            let h = &self.input[self.ip..];
            let ok = |h: &[u8]| {
                h.len() >= 2
                    && h[0] & 15 == 8
                    && (u32::from(h[0]) << 8 | u32::from(h[1])).is_multiple_of(31)
            };
            // Line ends that slipped in before the data.
            let skip = (0..3)
                .find(|&k| h.len() > k + 2 && ok(&h[k..]))
                .unwrap_or(0);
            self.ip += skip;
            self.ip = (self.ip + 2).min(self.input.len());
        }
        self.state = State::Block;
    }

    fn block(&mut self) -> Option<()> {
        if self.last {
            self.state = State::Ended;
            return Some(());
        }
        self.last = self.take(1)? == 1;
        match self.take(2)? {
            0 => {
                let drop = self.n % 8;
                self.take(drop)?;
                let len = self.take(16)?;
                let not = self.take(16)?;
                if len != not ^ 0xffff {
                    return None;
                }
                // Whole bytes in the bit buffer go back to the input.
                self.ip -= (self.n / 8) as usize;
                self.bits = 0;
                self.n = 0;
                self.state = State::Stored(len as usize);
            }
            1 => {
                let mut l = [8u8; 288];
                l[144..256].fill(9);
                l[256..280].fill(7);
                build(&l, LIT_BITS, litlen_entry, &mut self.lit);
                build(&[5; 32], DIST_BITS, dist_entry, &mut self.dist);
                self.state = State::Codes;
            }
            2 => {
                const ORDER: [usize; 19] = [
                    16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
                ];
                let nl = self.take(5)? as usize + 257;
                let nd = self.take(5)? as usize + 1;
                let nc = self.take(4)? as usize + 4;
                let mut cl = [0u8; 19];
                for &o in &ORDER[..nc] {
                    cl[o] = self.take(3)? as u8;
                }
                let mut table = Vec::new();
                if !build(&cl, 7, |s| (s as u32) << 16, &mut table) {
                    return None;
                }
                let mut lens = [0u8; 320];
                let mut i = 0;
                while i < nl + nd {
                    if self.n < 16 {
                        self.feed();
                        self.refill();
                    }
                    let e = table[(self.bits & 127) as usize];
                    let len = e & 31;
                    if e & KIND == KIND_BAD || len > self.n {
                        return None;
                    }
                    self.bits >>= len;
                    self.n -= len;
                    let (v, times) = match e >> 16 {
                        s @ 0..16 => (s as u8, 1),
                        16 => {
                            if i == 0 {
                                return None;
                            }
                            (lens[i - 1], self.take(2)? as usize + 3)
                        }
                        17 => (0, self.take(3)? as usize + 3),
                        _ => (0, self.take(7)? as usize + 11),
                    };
                    let end = (i + times).min(nl + nd);
                    lens[i..end].fill(v);
                    i = end;
                }
                if !build(&lens[..nl], LIT_BITS, litlen_entry, &mut self.lit)
                    || !build(&lens[nl..nl + nd], DIST_BITS, dist_entry, &mut self.dist)
                {
                    return None;
                }
                self.state = State::Codes;
            }
            _ => return None,
        }
        Some(())
    }

    // Decodes symbols until the block or the output chunk ends.
    fn codes(&mut self) -> Option<()> {
        let stop = WINDOW + CHUNK;
        while self.op < stop {
            if self.input.len() - self.ip < 32 {
                self.feed();
            }
            self.refill();
            let mut e = self.lit[(self.bits & ((1 << LIT_BITS) - 1)) as usize];
            // Up to three literals fit in one refill.
            if e & KIND == KIND_LITERAL {
                let len = e & 31;
                if len > self.n {
                    return None;
                }
                self.bits >>= len;
                self.n -= len;
                self.win[self.op] = (e >> 16) as u8;
                self.op += 1;
                e = self.lit[(self.bits & ((1 << LIT_BITS) - 1)) as usize];
                if e & KIND == KIND_LITERAL {
                    let len = e & 31;
                    if len > self.n {
                        return None;
                    }
                    self.bits >>= len;
                    self.n -= len;
                    self.win[self.op] = (e >> 16) as u8;
                    self.op += 1;
                    self.refill();
                    e = self.lit[(self.bits & ((1 << LIT_BITS) - 1)) as usize];
                }
            }
            if e & KIND == KIND_SUB {
                let sub = (self.bits >> LIT_BITS) & ((1 << (e >> 8 & 31)) - 1);
                e = self.lit[(e >> 16) as usize + sub as usize];
            }
            let len = e & 31;
            if len > self.n {
                return None;
            }
            match e & KIND {
                KIND_LITERAL => {
                    self.bits >>= len;
                    self.n -= len;
                    self.win[self.op] = (e >> 16) as u8;
                    self.op += 1;
                }
                KIND_COPY => {
                    self.bits >>= len;
                    self.n -= len;
                    let x = e >> 8 & 31;
                    let mut length = (e >> 16) as usize;
                    if self.n < x {
                        return None;
                    }
                    length += (self.bits & ((1 << x) - 1)) as usize;
                    self.bits >>= x;
                    self.n -= x;
                    self.refill();
                    let mut d = self.dist[(self.bits & ((1 << DIST_BITS) - 1)) as usize];
                    if d & KIND == KIND_SUB {
                        let sub = (self.bits >> DIST_BITS) & ((1 << (d >> 8 & 31)) - 1);
                        d = self.dist[(d >> 16) as usize + sub as usize];
                    }
                    let x = d >> 8 & 31;
                    if d & KIND != KIND_COPY || (d & 31) + x > self.n {
                        return None;
                    }
                    self.bits >>= d & 31;
                    let distance = (d >> 16) as usize + (self.bits & ((1 << x) - 1)) as usize;
                    self.bits >>= x;
                    self.n -= (d & 31) + x;
                    let op = self.op;
                    let from = op.checked_sub(distance)?;
                    if distance >= length {
                        if length <= 16 && from + 16 <= op {
                            // A fixed size copy is one load and one store.
                            let mut t = [0u8; 16];
                            t.copy_from_slice(&self.win[from..from + 16]);
                            self.win[op..op + 16].copy_from_slice(&t);
                        } else {
                            self.win.copy_within(from..from + length, op);
                        }
                    } else if distance == 1 {
                        let b = self.win[from];
                        self.win[op..op + length].fill(b);
                    } else {
                        // Overlapping: double what is there.
                        let mut have = distance;
                        let mut done = 0;
                        while done < length {
                            let n = have.min(length - done);
                            self.win.copy_within(from..from + n, op + done);
                            done += n;
                            have += n;
                        }
                    }
                    self.op += length;
                }
                KIND_END => {
                    self.bits >>= len;
                    self.n -= len;
                    self.state = State::Block;
                    return Some(());
                }
                _ => return None,
            }
        }
        Some(())
    }
}

impl Source for Inflate<'_> {
    fn pull(&mut self, out: &mut Vec<u8>) -> usize {
        if self.op > WINDOW {
            // Keep the last 32 KiB in front of the next chunk.
            let op = self.op;
            self.win.copy_within(op - WINDOW..op, 0);
            self.op = WINDOW;
        }
        while self.op < WINDOW + CHUNK {
            let ok = match self.state {
                State::Ended | State::Done => break,
                State::Header => {
                    self.header();
                    Some(())
                }
                State::Block => self.block(),
                State::Stored(left) => {
                    self.feed();
                    let n = left
                        .min(self.input.len() - self.ip)
                        .min(WINDOW + CHUNK - self.op);
                    self.win[self.op..self.op + n]
                        .copy_from_slice(&self.input[self.ip..self.ip + n]);
                    self.ip += n;
                    self.op += n;
                    if left == n {
                        self.state = State::Block;
                        Some(())
                    } else if n == 0 {
                        None
                    } else {
                        self.state = State::Stored(left - n);
                        Some(())
                    }
                }
                State::Codes => self.codes(),
            };
            if ok.is_none() {
                self.state = State::Done;
            }
        }
        out.extend_from_slice(&self.win[WINDOW..self.op]);
        self.op - WINDOW
    }
}
