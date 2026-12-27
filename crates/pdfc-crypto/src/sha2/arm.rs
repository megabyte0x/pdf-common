//! ARM SHA-2 compression. Keep a rolling sixteen-word schedule so the
//! next message expansion can overlap the current state update.
//!
//! SHA-256 is written in assembly because the order of the two tied
//! register operands decides which dependency chain pays for the state
//! copy (see [`compress256`]); SHA-512 uses the intrinsics.
use core::arch::aarch64::{
    uint8x16_t, uint64x2_t, vaddq_u64, vextq_u64, vreinterpretq_u64_u8, vrev64q_u8, vsha512h2q_u64,
    vsha512hq_u64, vsha512su0q_u64, vsha512su1q_u64,
};

/// Four SHA-256 rounds in the instruction order of OpenSSL's
/// `sha256_block_armv8`. `$w0` holds the four message words these rounds
/// consume. With all four registers given, the schedule then advances
/// `$w0` to the words for the rounds sixteen later; with one, the
/// schedule is complete.
///
/// `sha256h` must update `abcd` (`v0`) in place while the copy of the
/// previous `abcd` (`v2`) feeds `sha256h2`. The copy then lies on the
/// `efgh` chain, which is the shorter of the two, and costs nothing. LLVM
/// allocates the intrinsics the other way round and loses about one cycle
/// in ten on the serial chain.
macro_rules! sha256_rounds {
    ($w0:literal, $w1:literal, $w2:literal, $w3:literal) => {
        concat!(
            "ld1 {{v16.4s}}, [{k}], #16\n",
            "add v16.4s, v16.4s, ",
            $w0,
            ".4s\n",
            "sha256su0 ",
            $w0,
            ".4s, ",
            $w1,
            ".4s\n",
            "mov v2.16b, v0.16b\n",
            "sha256h q0, q1, v16.4s\n",
            "sha256h2 q1, q2, v16.4s\n",
            "sha256su1 ",
            $w0,
            ".4s, ",
            $w2,
            ".4s, ",
            $w3,
            ".4s",
        )
    };
    ($w0:literal) => {
        concat!(
            "ld1 {{v16.4s}}, [{k}], #16\n",
            "add v16.4s, v16.4s, ",
            $w0,
            ".4s\n",
            "mov v2.16b, v0.16b\n",
            "sha256h q0, q1, v16.4s\n",
            "sha256h2 q1, q2, v16.4s",
        )
    };
}

/// SHA-256 over whole blocks with the `ARMv8` SHA-256 instructions.
///
/// The loop runs once per block: it loads and byte-swaps the sixteen
/// message words into `v4`–`v7`, keeps a copy of the state in `v18`/`v19`,
/// runs the 64 rounds in sixteen quads with the round constants streamed
/// from `K` through `v16`, and adds the copy back.
#[target_feature(enable = "sha2")]
#[allow(unsafe_code)]
pub(super) fn compress256(state: &mut [u32; 8], blocks: &[[u8; 64]]) {
    if blocks.is_empty() {
        return;
    }
    // SAFETY: Only the compression function's callers reach this
    // `#[target_feature]` function, after `is_aarch64_feature_detected!`
    // confirmed the SHA-256 instructions. `state` is a valid, exclusive
    // pointer to eight `u32`, read once and written once. `data` walks
    // exactly `blocks.len()` blocks of 64 readable bytes, `k` walks the 64
    // constants of `K` (256 bytes) once per block, and the loop counter is
    // `blocks.len()`, which is at least one. Every vector register the
    // code writes is declared clobbered, no stack is used and the flags
    // are only used by the loop itself.
    unsafe {
        core::arch::asm!(
            "ld1 {{v0.4s, v1.4s}}, [{state}]",
            "2:",
            "ld1 {{v4.16b, v5.16b, v6.16b, v7.16b}}, [{data}], #64",
            "mov {k}, {constants}",
            "rev32 v4.16b, v4.16b",
            "rev32 v5.16b, v5.16b",
            "rev32 v6.16b, v6.16b",
            "rev32 v7.16b, v7.16b",
            "mov v18.16b, v0.16b",
            "mov v19.16b, v1.16b",
            sha256_rounds!("v4", "v5", "v6", "v7"),
            sha256_rounds!("v5", "v6", "v7", "v4"),
            sha256_rounds!("v6", "v7", "v4", "v5"),
            sha256_rounds!("v7", "v4", "v5", "v6"),
            sha256_rounds!("v4", "v5", "v6", "v7"),
            sha256_rounds!("v5", "v6", "v7", "v4"),
            sha256_rounds!("v6", "v7", "v4", "v5"),
            sha256_rounds!("v7", "v4", "v5", "v6"),
            sha256_rounds!("v4", "v5", "v6", "v7"),
            sha256_rounds!("v5", "v6", "v7", "v4"),
            sha256_rounds!("v6", "v7", "v4", "v5"),
            sha256_rounds!("v7", "v4", "v5", "v6"),
            sha256_rounds!("v4"),
            sha256_rounds!("v5"),
            sha256_rounds!("v6"),
            sha256_rounds!("v7"),
            "add v0.4s, v0.4s, v18.4s",
            "add v1.4s, v1.4s, v19.4s",
            "subs {remaining}, {remaining}, #1",
            "b.ne 2b",
            "st1 {{v0.4s, v1.4s}}, [{state}]",
            state = in(reg) state.as_mut_ptr(),
            constants = in(reg) super::sha256::K.as_ptr(),
            data = inout(reg) blocks.as_ptr() => _,
            remaining = inout(reg) blocks.len() => _,
            k = out(reg) _,
            out("v0") _,
            out("v1") _,
            out("v2") _,
            out("v4") _,
            out("v5") _,
            out("v6") _,
            out("v7") _,
            out("v16") _,
            out("v18") _,
            out("v19") _,
            options(nostack),
        );
    }
}

#[target_feature(enable = "sha3")]
#[allow(unsafe_code)]
pub(super) fn compress512(state: &mut [u64; 8], blocks: &[[u8; 128]]) {
    // SAFETY: Four vectors cover the eight words. All bit patterns are valid.
    let mut hash: [uint64x2_t; 4] = unsafe { std::mem::transmute(*state) };
    for block in blocks {
        // SAFETY: Eight byte vectors cover exactly one block.
        let bytes: [uint8x16_t; 8] = unsafe { std::mem::transmute(*block) };
        let mut w = bytes.map(|v| vreinterpretq_u64_u8(vrev64q_u8(v)));
        let [mut ab, mut cd, mut ef, mut gh] = hash;
        for (group, constants) in super::sha512::K.as_chunks::<16>().0.iter().enumerate() {
            for k in constants.as_chunks::<2>().0 {
                // SAFETY: Each group has exactly two constants.
                let constants = unsafe { std::mem::transmute::<[u64; 2], uint64x2_t>(*k) };
                let wk = vaddq_u64(w[0], constants);
                if group < 4 {
                    let middle = vextq_u64::<1>(w[4], w[5]);
                    w[0] = vsha512su1q_u64(vsha512su0q_u64(w[0], w[1]), w[7], middle);
                }
                w = [w[1], w[2], w[3], w[4], w[5], w[6], w[7], w[0]];
                // The first round consumes H in the high lane, then G in the low lane.
                let input = vaddq_u64(gh, vextq_u64::<1>(wk, wk));
                let t = vsha512hq_u64(input, vextq_u64::<1>(ef, gh), vextq_u64::<1>(cd, ef));
                (ab, cd, ef, gh) = (vsha512h2q_u64(t, cd, ab), ab, vaddq_u64(cd, t), ef);
            }
        }
        for (dst, value) in hash.iter_mut().zip([ab, cd, ef, gh]) {
            *dst = vaddq_u64(*dst, value);
        }
    }
    // SAFETY: Inverse of the state conversion above.
    *state = unsafe { std::mem::transmute::<[uint64x2_t; 4], [u64; 8]>(hash) };
}
