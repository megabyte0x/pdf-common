use core::arch::aarch64::{__crc32b, __crc32d};

pub(super) fn update(state: u32, data: &[u8]) -> Option<u32> {
    if !std::arch::is_aarch64_feature_detected!("crc") {
        return None;
    }
    #[cfg(target_endian = "little")]
    if data.len() >= 2 * GROUP_BYTES
        && std::arch::is_aarch64_feature_detected!("neon")
        && std::arch::is_aarch64_feature_detected!("aes")
        && std::arch::is_aarch64_feature_detected!("pmull")
    {
        // SAFETY: The CPU supports CRC, NEON, AES and polynomial multiplication.
        #[allow(unsafe_code)]
        return Some(unsafe { fold(state, data) });
    }
    // SAFETY: CRC support was checked before either hardware path.
    #[allow(unsafe_code)]
    Some(unsafe { serial(state, data) })
}

#[target_feature(enable = "crc")]
fn serial(mut state: u32, data: &[u8]) -> u32 {
    let (words, rest) = data.as_chunks::<8>();
    for &word in words {
        state = __crc32d(state, u64::from_le_bytes(word));
    }
    for &byte in rest {
        state = __crc32b(state, byte);
    }
    state
}

#[cfg(target_endian = "little")]
const STREAMS: usize = 12;
#[cfg(target_endian = "little")]
const GROUP_BYTES: usize = STREAMS * 16;

#[cfg(target_endian = "little")]
#[target_feature(enable = "crc,aes,neon")]
fn fold(state: u32, data: &[u8]) -> u32 {
    // Separate contiguous suffixes let the scalar CRC unit work
    // alongside polynomial multiplies without interleaving the input.
    const CHAINS: usize = 3;
    const STEPS: usize = 2048;
    const MAIN: usize = STEPS * GROUP_BYTES;
    const SUFFIX: usize = (STEPS - 1) * 8;
    const RUN: usize = MAIN + CHAINS * SUFFIX;
    const SHIFT: u32 = super::x_pow(8 * SUFFIX as u64);
    let (runs, tail) = data.as_chunks::<RUN>();
    let mut crc = state;
    for run in runs {
        let (main, suffix) = run.split_at(MAIN);
        let mut partial = [0; CHAINS];
        crc = fold_groups(crc, main.as_chunks::<GROUP_BYTES>().0, suffix, &mut partial);
        for value in partial {
            crc = super::mul_mod_p(crc, SHIFT) ^ value;
        }
    }
    let (groups, rest) = tail.as_chunks::<GROUP_BYTES>();
    if groups.len() < 2 {
        return serial(crc, tail);
    }
    serial(fold_groups(crc, groups, &[], &mut []), rest)
}

#[cfg(target_endian = "little")]
#[target_feature(enable = "crc,aes,neon")]
fn fold_groups<const N: usize>(
    state: u32,
    groups: &[[u8; GROUP_BYTES]],
    suffix: &[u8],
    partial: &mut [u32; N],
) -> u32 {
    use core::arch::aarch64::{
        vcombine_p64, vcreate_p64, veorq_u8, vgetq_lane_p64, vmull_high_p64, vmull_p64,
        vreinterpretq_p64_u8, vreinterpretq_p128_u8, vreinterpretq_u8_p128,
    };

    // In reflected bit order the low word has the higher polynomial degree.
    // PMULL shifts the product by one bit, so the exponents are T+63 and T-1.
    const BITS: u64 = 8 * GROUP_BYTES as u64;
    const HIGH: u64 = (super::x_pow(BITS + 63) as u64) << 32;
    const LOW: u64 = (super::x_pow(BITS - 1) as u64) << 32;
    let factors = vcombine_p64(vcreate_p64(HIGH), vcreate_p64(LOW));
    debug_assert!(groups.len() >= 2);
    let mut lanes = [vreinterpretq_u8_p128(0); STREAMS];
    for (lane, block) in lanes.iter_mut().zip(groups[0].as_chunks::<16>().0) {
        *lane = vreinterpretq_u8_p128(u128::from_le_bytes(*block));
    }
    lanes[0] = veorq_u8(lanes[0], vreinterpretq_u8_p128(u128::from(state)));
    let words = suffix.as_chunks::<8>().0;
    let stride = groups.len() - 1;
    assert_eq!(words.len(), N * stride);
    for (i, group) in groups[1..].iter().enumerate() {
        for (j, crc) in partial.iter_mut().enumerate() {
            *crc = __crc32d(*crc, u64::from_le_bytes(words[j * stride + i]));
        }
        for (lane, block) in lanes.iter_mut().zip(group.as_chunks::<16>().0) {
            let acc = vreinterpretq_p64_u8(*lane);
            let high = vmull_p64(vgetq_lane_p64::<0>(acc), HIGH);
            let low = vmull_high_p64(acc, factors);
            let next = vreinterpretq_u8_p128(u128::from_le_bytes(*block));
            *lane = veorq_u8(
                next,
                veorq_u8(vreinterpretq_u8_p128(high), vreinterpretq_u8_p128(low)),
            );
        }
    }
    // The folded group has the same CRC from zero as all the groups from state.
    let mut folded = 0;
    for lane in lanes {
        let word = vreinterpretq_p128_u8(lane);
        folded = __crc32d(folded, word as u64);
        folded = __crc32d(folded, (word >> 64) as u64);
    }
    folded
}

#[cfg(all(test, target_endian = "little"))]
#[test]
fn dispatch_matches_portable_for_every_tail_and_alignment() {
    let mut data = [0; GROUP_BYTES * 5 + 16];
    let mut seed = 0xA93D_5E27u32;
    for byte in &mut data {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        *byte = (seed >> 24) as u8;
    }
    for start in 0..16 {
        for len in 0..=GROUP_BYTES * 4 {
            let input = &data[start..start + len];
            let initial = seed ^ len as u32;
            if let Some(result) = update(initial, input) {
                assert_eq!(
                    result,
                    super::update_portable(initial, input),
                    "{start} {len}"
                );
            }
        }
    }
}
