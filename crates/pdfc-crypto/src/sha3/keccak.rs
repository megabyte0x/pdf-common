//! The Keccak-f[1600] permutation (FIPS 202 §3.3).

const ROUNDS: usize = 24;

pub(super) const ROUND_CONSTANTS: [u64; ROUNDS] = [
    0x0000_0000_0000_0001,
    0x0000_0000_0000_8082,
    0x8000_0000_0000_808a,
    0x8000_0000_8000_8000,
    0x0000_0000_0000_808b,
    0x0000_0000_8000_0001,
    0x8000_0000_8000_8081,
    0x8000_0000_0000_8009,
    0x0000_0000_0000_008a,
    0x0000_0000_0000_0088,
    0x0000_0000_8000_8009,
    0x0000_0000_8000_000a,
    0x0000_0000_8000_808b,
    0x8000_0000_0000_008b,
    0x8000_0000_0000_8089,
    0x8000_0000_0000_8003,
    0x8000_0000_0000_8002,
    0x8000_0000_0000_0080,
    0x0000_0000_0000_800a,
    0x8000_0000_8000_000a,
    0x8000_0000_8000_8081,
    0x8000_0000_0000_8080,
    0x0000_0000_8000_0001,
    0x8000_0000_8000_8008,
];

/// Rotation of lane `x + 5y` (the rho step).
pub(super) const ROTATIONS: [u32; 25] = [
    0, 1, 62, 28, 27, 36, 44, 6, 55, 20, 3, 10, 43, 25, 39, 41, 45, 15, 21, 8, 18, 2, 61, 56, 14,
];

/// Applies the permutation to the state, lane `x + 5y` at index `x + 5y`,
/// with AVX-512 when the CPU has it.
pub(super) fn permute(state: &mut [u64; 25]) {
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    if super::avx512::permute(state) {
        return;
    }
    permute_portable(state);
}

/// Adds each block to the first `RATE` bytes of the state and applies the
/// permutation after it.
pub(super) fn absorb_blocks<const RATE: usize>(state: &mut [u64; 25], blocks: &[[u8; RATE]]) {
    #[cfg(all(target_arch = "x86_64", pdfc_avx512))]
    if super::avx512::absorb_blocks(state, blocks) {
        return;
    }
    for block in blocks {
        for (lane, bytes) in state.iter_mut().zip(block.as_chunks::<8>().0) {
            *lane ^= u64::from_le_bytes(*bytes);
        }
        permute_portable(state);
    }
}

pub(super) fn permute_portable(state: &mut [u64; 25]) {
    let mut a = *state;
    for constant in ROUND_CONSTANTS {
        // Theta: each column's parity is added to its two neighbours.
        let mut parity = [0u64; 5];
        for x in 0..5 {
            parity[x] = a[x] ^ a[x + 5] ^ a[x + 10] ^ a[x + 15] ^ a[x + 20];
        }
        for x in 0..5 {
            let mix = parity[(x + 4) % 5] ^ parity[(x + 1) % 5].rotate_left(1);
            for y in 0..5 {
                a[x + 5 * y] ^= mix;
            }
        }
        // Rho and pi: rotate each lane and move it to its new place.
        let mut b = [0u64; 25];
        for y in 0..5 {
            for x in 0..5 {
                let from = x + 5 * y;
                let to = y + 5 * ((2 * x + 3 * y) % 5);
                b[to] = a[from].rotate_left(ROTATIONS[from]);
            }
        }
        // Chi: the one nonlinear step, row by row.
        for y in 0..5 {
            let row = 5 * y;
            for x in 0..5 {
                a[row + x] = b[row + x] ^ (!b[row + (x + 1) % 5] & b[row + (x + 2) % 5]);
            }
        }
        // Iota.
        a[0] ^= constant;
    }
    *state = a;
}
