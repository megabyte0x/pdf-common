//! Entropy coding for the VP8L encoder: symbol histograms, grouping of
//! image tiles into prefix code groups (the entropy image of section
//! 6.2.2) and writing the coded pixels.

use super::bit_writer::BitWriter;
use super::huffman_enc::{PrefixCode, entropy_bits};
use super::lz77::Token;
use super::{
    CODE_LENGTH_MAX, NUM_DISTANCE_CODES, NUM_LENGTH_CODES, NUM_LITERAL_CODES, prefix_encode,
    subsample_size,
};

/// Largest number of prefix code groups the encoder makes.
const GROUPS_MAX: usize = 96;
/// Bins per channel for the initial grouping of tiles.
const BINS: usize = 4;

const _: () = assert!(BINS * BINS * BINS <= GROUPS_MAX && GROUPS_MAX <= 1 << 16);

/// Symbol counts of the five alphabets of a prefix code group.
#[derive(Clone, Debug)]
pub(crate) struct Histogram {
    pub green: Vec<u32>,
    pub red: [u32; 256],
    pub blue: [u32; 256],
    pub alpha: [u32; 256],
    pub dist: [u32; NUM_DISTANCE_CODES],
    /// Extra bits of length and distance codes.
    pub extra_bits: u64,
}

impl Histogram {
    pub(crate) fn new(cache_bits: u32) -> Self {
        let cache = if cache_bits > 0 {
            1usize << cache_bits
        } else {
            0
        };
        Self {
            green: vec![0; NUM_LITERAL_CODES + NUM_LENGTH_CODES + cache],
            red: [0; 256],
            blue: [0; 256],
            alpha: [0; 256],
            dist: [0; NUM_DISTANCE_CODES],
            extra_bits: 0,
        }
    }

    #[inline]
    pub(crate) fn add(&mut self, token: Token) {
        match token {
            Token::Literal(p) => {
                self.green[((p >> 8) & 0xff) as usize] += 1;
                self.red[((p >> 16) & 0xff) as usize] += 1;
                self.blue[(p & 0xff) as usize] += 1;
                self.alpha[(p >> 24) as usize] += 1;
            }
            Token::Cache(i) => self.green[NUM_LITERAL_CODES + NUM_LENGTH_CODES + i as usize] += 1,
            Token::Copy { length, dist_code } => {
                let (code, bits, _) = prefix_encode(length);
                self.green[NUM_LITERAL_CODES + code as usize] += 1;
                let (dcode, dbits, _) = prefix_encode(dist_code);
                self.dist[dcode as usize] += 1;
                self.extra_bits += u64::from(bits + dbits);
            }
        }
    }

    pub(crate) fn merge(&mut self, other: &Self) {
        debug_assert_eq!(self.green.len(), other.green.len());
        for (a, b) in self.green.iter_mut().zip(&other.green) {
            *a += b;
        }
        for (a, b) in self.red.iter_mut().zip(&other.red) {
            *a += b;
        }
        for (a, b) in self.blue.iter_mut().zip(&other.blue) {
            *a += b;
        }
        for (a, b) in self.alpha.iter_mut().zip(&other.alpha) {
            *a += b;
        }
        for (a, b) in self.dist.iter_mut().zip(&other.dist) {
            *a += b;
        }
        self.extra_bits += other.extra_bits;
    }

    /// Estimated bits to code the symbols plus the five code headers.
    pub(crate) fn cost(&self) -> f64 {
        let parts: [&[u32]; 5] = [&self.green, &self.red, &self.blue, &self.alpha, &self.dist];
        parts
            .iter()
            .map(|h| entropy_bits(h) + header_bits(h))
            .sum::<f64>()
            + self.extra_bits as f64
    }

    /// Per-channel bits per literal, for binning tiles.
    fn literal_costs(&self) -> [f64; 3] {
        let per = |h: &[u32]| {
            let n: u64 = h.iter().map(|&c| u64::from(c)).sum();
            if n == 0 {
                0.0
            } else {
                entropy_bits(h) / n as f64
            }
        };
        [per(&self.green[..256]), per(&self.red), per(&self.blue)]
    }
}

/// Rough size of a serialised code: a fixed part plus a few bits per used
/// symbol and per change between used and unused runs.
fn header_bits(h: &[u32]) -> f64 {
    let mut used = 0u32;
    let mut changes = 0u32;
    let mut previous = false;
    for &c in h {
        let now = c > 0;
        used += u32::from(now);
        changes += u32::from(now != previous);
        previous = now;
    }
    if used <= 2 {
        return 12.0;
    }
    24.0 + 3.0 * f64::from(used) + 5.0 * f64::from(changes)
}

/// The entropy image layout: one group index per tile.
pub(crate) struct Groups {
    pub histograms: Vec<Histogram>,
    /// Group per tile (empty when there is a single group).
    pub per_tile: Vec<u16>,
    pub bits: u32,
    pub tiles_x: usize,
}

/// Histogram of every token, attributed to the tile where it starts.
fn tile_histograms(
    tokens: &[Token],
    width: usize,
    height: usize,
    bits: u32,
    cache_bits: u32,
) -> (Vec<Histogram>, usize) {
    let tiles_x = subsample_size(width, bits);
    let tiles = tiles_x * subsample_size(height, bits);
    let mut out = vec![Histogram::new(cache_bits); tiles];
    let mut pos = 0usize;
    for &t in tokens {
        let (x, y) = (pos % width, pos / width);
        out[(y >> bits) * tiles_x + (x >> bits)].add(t);
        pos += t.pixels();
    }
    (out, tiles_x)
}

/// Groups tiles with similar statistics: tiles are binned by their
/// literal entropy, then bins are merged greedily while merging saves
/// bits.
pub(crate) fn cluster(
    tokens: &[Token],
    width: usize,
    height: usize,
    bits: u32,
    cache_bits: u32,
) -> Groups {
    let (tiles, tiles_x) = tile_histograms(tokens, width, height, bits, cache_bits);
    // Initial bins from the per-channel entropy, relative to the range.
    let costs: Vec<[f64; 3]> = tiles.iter().map(Histogram::literal_costs).collect();
    let mut lo = [f64::MAX; 3];
    let mut hi = [f64::MIN; 3];
    for c in &costs {
        for k in 0..3 {
            lo[k] = lo[k].min(c[k]);
            hi[k] = hi[k].max(c[k]);
        }
    }
    let bin_of = |c: &[f64; 3]| {
        let mut b = 0usize;
        for k in 0..3 {
            let span = (hi[k] - lo[k]).max(1e-9);
            let q = (((c[k] - lo[k]) / span) * BINS as f64) as usize;
            b = b * BINS + q.min(BINS - 1);
        }
        b
    };
    let mut bin_group = vec![usize::MAX; BINS * BINS * BINS];
    let mut clusters: Vec<Histogram> = Vec::new();
    let mut tile_cluster = vec![0usize; tiles.len()];
    for (i, tile) in tiles.iter().enumerate() {
        let b = bin_of(&costs[i]);
        if bin_group[b] == usize::MAX {
            bin_group[b] = clusters.len();
            clusters.push(Histogram::new(cache_bits));
        }
        clusters[bin_group[b]].merge(tile);
        tile_cluster[i] = bin_group[b];
    }
    let remap = merge_greedy(&mut clusters);
    let per_tile: Vec<u16> = tile_cluster.iter().map(|&c| remap[c] as u16).collect();
    if clusters.len() == 1 {
        return Groups {
            histograms: clusters,
            per_tile: Vec::new(),
            bits,
            tiles_x,
        };
    }
    Groups {
        histograms: clusters,
        per_tile,
        bits,
        tiles_x,
    }
}

/// Bits of the union of two histograms.
fn merged_cost(a: &Histogram, b: &Histogram, scratch: &mut Vec<u32>) -> f64 {
    let mut part = |x: &[u32], y: &[u32]| {
        scratch.clear();
        scratch.extend(x.iter().zip(y).map(|(p, q)| p + q));
        entropy_bits(scratch) + header_bits(scratch)
    };
    part(&a.green, &b.green)
        + part(&a.red, &b.red)
        + part(&a.blue, &b.blue)
        + part(&a.alpha, &b.alpha)
        + part(&a.dist, &b.dist)
        + (a.extra_bits + b.extra_bits) as f64
}

/// Merges the pair of clusters that saves the most bits until no merge
/// saves any; returns the new index of every old cluster.
fn merge_greedy(clusters: &mut Vec<Histogram>) -> Vec<usize> {
    let n = clusters.len();
    assert!(n <= GROUPS_MAX);
    let mut alive: Vec<bool> = vec![true; n];
    let mut owner: Vec<usize> = (0..n).collect();
    let mut cost: Vec<f64> = clusters.iter().map(Histogram::cost).collect();
    let mut scratch = Vec::new();
    // gain[a * n + b] for a < b: bits saved by merging a and b.
    let mut gain = vec![f64::MIN; n * n];
    for a in 0..n {
        for b in a + 1..n {
            gain[a * n + b] =
                cost[a] + cost[b] - merged_cost(&clusters[a], &clusters[b], &mut scratch);
        }
    }
    // Bounded: each round merges one pair or stops.
    for _ in 0..n {
        let mut best = (0.0f64, 0usize, 0usize);
        for a in (0..n).filter(|&a| alive[a]) {
            for b in (a + 1..n).filter(|&b| alive[b]) {
                if gain[a * n + b] > best.0 {
                    best = (gain[a * n + b], a, b);
                }
            }
        }
        let (_, a, b) = best;
        if a == b {
            break;
        }
        let other = clusters[b].clone();
        clusters[a].merge(&other);
        cost[a] = clusters[a].cost();
        alive[b] = false;
        for o in owner.iter_mut().filter(|o| **o == b) {
            *o = a;
        }
        for c in (0..n).filter(|&c| alive[c] && c != a) {
            let (lo, hi) = (a.min(c), a.max(c));
            gain[lo * n + hi] =
                cost[lo] + cost[hi] - merged_cost(&clusters[lo], &clusters[hi], &mut scratch);
        }
    }
    let mut new_index = vec![usize::MAX; n];
    let mut kept = Vec::with_capacity(n);
    for (i, h) in std::mem::take(clusters).into_iter().enumerate() {
        if alive[i] {
            new_index[i] = kept.len();
            kept.push(h);
        }
    }
    *clusters = kept;
    owner.iter().map(|&o| new_index[o]).collect()
}

/// The five prefix codes of one group.
pub(crate) struct GroupCodes {
    green: PrefixCode,
    red: PrefixCode,
    blue: PrefixCode,
    alpha: PrefixCode,
    dist: PrefixCode,
}

impl GroupCodes {
    pub(crate) fn new(h: &Histogram) -> Self {
        let limit = CODE_LENGTH_MAX as u32;
        Self {
            green: PrefixCode::from_histogram(&h.green, limit),
            red: PrefixCode::from_histogram(&h.red, limit),
            blue: PrefixCode::from_histogram(&h.blue, limit),
            alpha: PrefixCode::from_histogram(&h.alpha, limit),
            dist: PrefixCode::from_histogram(&h.dist, limit),
        }
    }

    pub(crate) fn write_headers(&self, bw: &mut BitWriter) {
        for code in [&self.green, &self.red, &self.blue, &self.alpha, &self.dist] {
            code.write_header(bw);
        }
    }

    #[inline]
    fn write_token(&self, bw: &mut BitWriter, token: Token) {
        match token {
            Token::Literal(p) => {
                self.green.write(bw, ((p >> 8) & 0xff) as usize);
                self.red.write(bw, ((p >> 16) & 0xff) as usize);
                self.blue.write(bw, (p & 0xff) as usize);
                self.alpha.write(bw, (p >> 24) as usize);
            }
            Token::Cache(i) => self
                .green
                .write(bw, NUM_LITERAL_CODES + NUM_LENGTH_CODES + i as usize),
            Token::Copy { length, dist_code } => {
                let (code, bits, extra) = prefix_encode(length);
                self.green.write(bw, NUM_LITERAL_CODES + code as usize);
                bw.write(extra, bits);
                let (dcode, dbits, dextra) = prefix_encode(dist_code);
                self.dist.write(bw, dcode as usize);
                bw.write(dextra, dbits);
            }
        }
    }

    /// Exact bits of a literal under this group (for cost decisions).
    #[allow(dead_code)]
    pub(crate) fn literal_bits(&self, p: u32) -> u32 {
        self.green.cost(((p >> 8) & 0xff) as usize)
            + self.red.cost(((p >> 16) & 0xff) as usize)
            + self.blue.cost((p & 0xff) as usize)
            + self.alpha.cost((p >> 24) as usize)
    }
}

/// Writes the coded pixels, switching groups per tile.
pub(crate) fn write_tokens(
    bw: &mut BitWriter,
    tokens: &[Token],
    width: usize,
    groups: &Groups,
    codes: &[GroupCodes],
) {
    let mut pos = 0usize;
    for &t in tokens {
        let g = if groups.per_tile.is_empty() {
            0
        } else {
            let (x, y) = (pos % width, pos / width);
            usize::from(groups.per_tile[(y >> groups.bits) * groups.tiles_x + (x >> groups.bits)])
        };
        codes[g].write_token(bw, t);
        pos += t.pixels();
    }
}
