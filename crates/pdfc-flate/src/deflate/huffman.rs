//! Construction of length-limited canonical Huffman codes for the encoder.

/// Largest alphabet a code is built for (the literal/length alphabet).
const ALPHABET_SIZE_MAX: usize = 288;
/// Longest code length the depth arithmetic handles.
const CODE_LENGTH_LIMIT_MAX: u32 = 15;

/// Computes code lengths for symbols with frequencies `freqs` such that no
/// length exceeds `limit` and the code is complete (Kraft sum exactly one).
///
/// Unused symbols get length 0. If fewer than two symbols are used, the
/// used symbol (or symbols 0 and 1) receive length 1 together with a partner,
/// because some decoders reject one-symbol and empty codes.
pub(super) fn code_lengths(freqs: &[u32], limit: u32, lengths: &mut [u8]) {
    assert!((1..=CODE_LENGTH_LIMIT_MAX).contains(&limit));
    assert!(lengths.len() >= 2);
    let n_symbols = freqs.len().min(lengths.len());
    assert!(n_symbols <= ALPHABET_SIZE_MAX);
    lengths.fill(0);

    // Used symbols ordered by ascending frequency, ties by symbol.
    let mut leaves = [0u64; ALPHABET_SIZE_MAX];
    let mut n = 0;
    for (symbol, &freq) in freqs[..n_symbols].iter().enumerate() {
        if freq != 0 {
            leaves[n] = (u64::from(freq) << 16) | symbol as u64;
            n += 1;
        }
    }
    if n < 2 {
        let used = if n == 1 {
            (leaves[0] & 0xffff) as usize
        } else {
            0
        };
        let partner = usize::from(used == 0);
        if let Some(slot) = lengths.get_mut(used) {
            *slot = 1;
        }
        if let Some(slot) = lengths.get_mut(partner) {
            *slot = 1;
        }
        return;
    }
    let leaves = &mut leaves[..n];
    leaves.sort_unstable();

    let mut depth = [0u32; ALPHABET_SIZE_MAX];
    huffman_depths(leaves, &mut depth[..n]);

    let max_depth = depth[..n].iter().copied().max().unwrap_or(0);
    if max_depth > limit {
        limit_depths(&mut depth[..n], limit);
    }
    // The code is complete and within the limit, which the decoder checks
    // with the same Kraft sum.
    assert!(depth[..n].iter().all(|&d| (1..=limit).contains(&d)));
    assert_eq!(kraft_sum(&depth[..n], limit), 1 << limit);
    for (leaf, &d) in leaves.iter().zip(&depth[..n]) {
        lengths[(leaf & 0xffff) as usize] = d as u8;
    }
}

/// Sum of `2^(limit - d)` over the depths `d` (each at most `limit`): equal
/// to `2^limit` exactly when the code is complete.
fn kraft_sum(depth: &[u32], limit: u32) -> u64 {
    depth.iter().map(|&d| 1u64 << (limit - d)).sum()
}

/// Computes optimal (unlimited) Huffman depths for leaves sorted by
/// ascending weight, using the two-queue construction.
fn huffman_depths(leaves: &[u64], depth: &mut [u32]) {
    let n = leaves.len();
    assert!((2..=ALPHABET_SIZE_MAX).contains(&n) && depth.len() == n);
    // Nodes 0..n are leaves, n..2n-1 are internal nodes in creation order,
    // which is also ascending weight order.
    let mut weight = [0u64; 2 * ALPHABET_SIZE_MAX];
    let mut parent = [0usize; 2 * ALPHABET_SIZE_MAX];
    for (w, &leaf) in weight.iter_mut().zip(leaves) {
        *w = leaf >> 16;
    }
    let mut next_leaf = 0;
    let mut next_internal = n;
    for created in n..2 * n - 1 {
        let mut pick = || {
            let take_leaf = next_leaf < n
                && (next_internal >= created || weight[next_leaf] <= weight[next_internal]);
            if take_leaf {
                next_leaf += 1;
                next_leaf - 1
            } else {
                next_internal += 1;
                next_internal - 1
            }
        };
        let a = pick();
        let b = pick();
        weight[created] = weight[a] + weight[b];
        parent[a] = created;
        parent[b] = created;
    }
    // Parents always have larger indices, so one backward pass suffices.
    let root = 2 * n - 2;
    let mut node_depth = [0u32; 2 * ALPHABET_SIZE_MAX];
    for node in (0..root).rev() {
        node_depth[node] = node_depth[parent[node]] + 1;
    }
    depth.copy_from_slice(&node_depth[..n]);
}

/// Rewrites `depth` (indexed like leaves in ascending weight order) so that
/// no depth exceeds `limit` while keeping the code complete. Shorter codes
/// are handed to heavier leaves.
fn limit_depths(depth: &mut [u32], limit: u32) {
    assert!(depth.len() >= 2 && limit <= CODE_LENGTH_LIMIT_MAX);
    let limit_us = limit as usize;
    let mut count = [0u32; 16];
    for &d in depth.iter() {
        count[d.min(limit) as usize] += 1;
    }
    // Kraft sum scaled by 2^limit.
    let full = 1u64 << limit;
    let mut kraft: u64 = (1..=limit_us)
        .map(|len| u64::from(count[len]) << (limit_us - len))
        .sum();

    // Too many short codes: push leaves one level deeper, starting with the
    // deepest level below the limit (smallest Kraft reduction). Each step
    // lowers the sum, so this runs at most `kraft - full` times.
    while kraft > full {
        let Some(len) = (1..limit_us).rev().find(|&len| count[len] > 0) else {
            break;
        };
        count[len] -= 1;
        count[len + 1] += 1;
        kraft -= 1 << (limit_us - len - 1);
    }
    // Spare code space: pull the deepest leaves up while they still fit.
    // Each step raises the sum without passing `full`.
    while kraft < full {
        let Some(len) = (2..=limit_us)
            .rev()
            .find(|&len| count[len] > 0 && (1u64 << (limit_us - len)) <= full - kraft)
        else {
            break;
        };
        count[len] -= 1;
        count[len - 1] += 1;
        kraft += 1 << (limit_us - len);
    }

    // Leaves are in ascending weight order: lightest get the longest codes.
    let mut len = limit_us;
    for d in depth.iter_mut() {
        while count[len] == 0 {
            len -= 1;
        }
        *d = len as u32;
        count[len] -= 1;
    }
}

/// Assigns canonical codes (RFC 1951 section 3.2.2) for `lengths`, stored
/// bit-reversed so they can be emitted least significant bit first.
pub(super) const fn canonical_codes(lengths: &[u8], codes: &mut [u16]) {
    let mut count = [0u16; 16];
    let mut i = 0;
    while i < lengths.len() {
        let length = lengths[i] as usize & 15;
        if length != 0 {
            count[length] += 1;
        }
        i += 1;
    }
    let mut next = [0u16; 16];
    let mut code = 0u16;
    let mut len = 1;
    while len < 16 {
        code = code.wrapping_add(count[len - 1]).wrapping_shl(1);
        next[len] = code;
        len += 1;
    }
    let mut symbol = 0;
    while symbol < lengths.len() && symbol < codes.len() {
        let len = lengths[symbol] as usize & 15;
        if len != 0 {
            codes[symbol] = next[len].reverse_bits() >> (16 - len);
            next[len] = next[len].wrapping_add(1);
        } else {
            codes[symbol] = 0;
        }
        symbol += 1;
    }
}
