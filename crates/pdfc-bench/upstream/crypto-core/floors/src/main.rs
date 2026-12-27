//! Interleaved ours-vs-OpenSSL timing of the `crypto` bench rows, plus bare-instruction
//! floors (x86-64 with SHA-NI, VAES and AVX-512). Not a benchmark of record: it exists to
//! show where each row's time goes. See ../README.md.
//!
//! Usage: `floors [rounds] [groups]`, groups a comma list of md5, sha256, sha512, s512,
//! aes, aesalloc, parts (default: all). Prints minimum and median microseconds per call.
#![allow(unsafe_code, clippy::all)]
use std::arch::asm;
use std::ffi::{c_int, c_uchar, c_void};
use std::hint::black_box;
use std::time::Instant;

unsafe extern "C" {
    fn EVP_md5() -> *const c_void;
    fn EVP_sha256() -> *const c_void;
    fn EVP_sha512() -> *const c_void;
    fn EVP_MD_CTX_new() -> *mut c_void;
    fn EVP_MD_CTX_free(c: *mut c_void);
    fn EVP_DigestInit_ex(c: *mut c_void, md: *const c_void, e: *mut c_void) -> c_int;
    fn EVP_DigestUpdate(c: *mut c_void, d: *const c_void, n: usize) -> c_int;
    fn EVP_DigestFinal_ex(c: *mut c_void, md: *mut c_uchar, n: *mut u32) -> c_int;
    fn EVP_aes_256_cbc() -> *const c_void;
    fn EVP_CIPHER_CTX_new() -> *mut c_void;
    fn EVP_CIPHER_CTX_free(c: *mut c_void);
    fn EVP_DecryptInit_ex(
        c: *mut c_void,
        t: *const c_void,
        e: *mut c_void,
        k: *const c_uchar,
        iv: *const c_uchar,
    ) -> c_int;
    fn EVP_DecryptUpdate(
        c: *mut c_void,
        o: *mut c_uchar,
        ol: *mut c_int,
        i: *const c_uchar,
        il: c_int,
    ) -> c_int;
    fn EVP_DecryptFinal_ex(c: *mut c_void, o: *mut c_uchar, ol: *mut c_int) -> c_int;
}

/// Mirrors `openssl::hash::hash` (Hasher: new ctx, init, update, final, free).
fn ossl_hash(md: *const c_void, data: &[u8], out: &mut [u8; 64]) -> u32 {
    unsafe {
        let c = EVP_MD_CTX_new();
        EVP_DigestInit_ex(c, md, std::ptr::null_mut());
        EVP_DigestUpdate(c, data.as_ptr().cast(), data.len());
        let mut n = 0u32;
        EVP_DigestFinal_ex(c, out.as_mut_ptr(), &mut n);
        EVP_MD_CTX_free(c);
        n
    }
}

/// Mirrors `openssl::symm::decrypt` (new ctx, init, Vec of len+16, update, final, truncate).
fn ossl_cbc_decrypt(key: &[u8; 32], iv: &[u8; 16], data: &[u8]) -> Vec<u8> {
    unsafe {
        let c = EVP_CIPHER_CTX_new();
        assert_eq!(
            EVP_DecryptInit_ex(
                c,
                EVP_aes_256_cbc(),
                std::ptr::null_mut(),
                key.as_ptr(),
                iv.as_ptr()
            ),
            1
        );
        let mut out = vec![0u8; data.len() + 16];
        let mut n: c_int = 0;
        assert_eq!(
            EVP_DecryptUpdate(
                c,
                out.as_mut_ptr(),
                &mut n,
                data.as_ptr(),
                data.len() as c_int
            ),
            1
        );
        let mut m: c_int = 0;
        assert_eq!(
            EVP_DecryptFinal_ex(c, out.as_mut_ptr().add(n as usize), &mut m),
            1
        );
        out.truncate((n + m) as usize);
        EVP_CIPHER_CTX_free(c);
        out
    }
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut s = 0x9e37_79b9_7f4a_7c15u64;
    (0..n)
        .map(|_| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 24) as u8
        })
        .collect()
}

// ---------- floors ----------
/// 32 dependent SHA256RNDS2 per block (the serial chain of one block), `blocks` times.
fn floor_sha256(blocks: u64) {
    unsafe {
        asm!(
            "2:",
            ".rept 16",
            "sha256rnds2 xmm1, xmm2",
            "sha256rnds2 xmm2, xmm1",
            ".endr",
            "dec {n}", "jnz 2b",
            n = inout(reg) blocks => _,
            out("xmm0") _, out("xmm1") _, out("xmm2") _,
            options(nostack),
        );
    }
}
/// The same with the loads, byte swaps, message schedule and K adds of a real block.
fn floor_sha256_full(data: &[u8]) {
    unsafe {
        asm!(
            "movdqa xmm7, [{mask}]",
            "2:",
            "movdqu xmm3, [{p}]", "pshufb xmm3, xmm7",
            "movdqu xmm4, [{p}+16]", "pshufb xmm4, xmm7",
            "movdqu xmm5, [{p}+32]", "pshufb xmm5, xmm7",
            "movdqu xmm6, [{p}+48]", "pshufb xmm6, xmm7",
            "movdqa xmm8, xmm1", "movdqa xmm9, xmm2",
            ".rept 4",
            // 4 quads with schedule
            "movdqa xmm0, xmm3", "paddd xmm0, [{k}]", "sha256rnds2 xmm2, xmm1", "pshufd xmm0, xmm0, 0x0e", "sha256rnds2 xmm1, xmm2",
            "sha256msg1 xmm3, xmm4", "movdqa xmm10, xmm6", "palignr xmm10, xmm5, 4", "paddd xmm3, xmm10", "sha256msg2 xmm3, xmm6",
            "movdqa xmm0, xmm4", "paddd xmm0, [{k}+16]", "sha256rnds2 xmm2, xmm1", "pshufd xmm0, xmm0, 0x0e", "sha256rnds2 xmm1, xmm2",
            "sha256msg1 xmm4, xmm5", "movdqa xmm10, xmm3", "palignr xmm10, xmm6, 4", "paddd xmm4, xmm10", "sha256msg2 xmm4, xmm3",
            "movdqa xmm0, xmm5", "paddd xmm0, [{k}+32]", "sha256rnds2 xmm2, xmm1", "pshufd xmm0, xmm0, 0x0e", "sha256rnds2 xmm1, xmm2",
            "sha256msg1 xmm5, xmm6", "movdqa xmm10, xmm4", "palignr xmm10, xmm3, 4", "paddd xmm5, xmm10", "sha256msg2 xmm5, xmm4",
            "movdqa xmm0, xmm6", "paddd xmm0, [{k}+48]", "sha256rnds2 xmm2, xmm1", "pshufd xmm0, xmm0, 0x0e", "sha256rnds2 xmm1, xmm2",
            "sha256msg1 xmm6, xmm3", "movdqa xmm10, xmm5", "palignr xmm10, xmm4, 4", "paddd xmm6, xmm10", "sha256msg2 xmm6, xmm5",
            ".endr",
            "paddd xmm1, xmm8", "paddd xmm2, xmm9",
            "add {p}, 64",
            "dec {n}", "jnz 2b",
            p = inout(reg) data.as_ptr() => _,
            n = inout(reg) (data.len() / 64) as u64 => _,
            k = in(reg) KS.0.as_ptr(),
            mask = in(reg) BSWAP.0.as_ptr(),
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _,
            out("xmm6") _, out("xmm7") _, out("xmm8") _, out("xmm9") _, out("xmm10") _,
            options(nostack),
        );
    }
}
#[repr(align(16))]
struct A16<const N: usize>([u8; N]);
static KS: A16<64> = A16([0x11; 64]);
static BSWAP: A16<16> = A16([3, 2, 1, 0, 7, 6, 5, 4, 11, 10, 9, 8, 15, 14, 13, 12]);

/// MD5 on AVX-512: 4 single-cycle ops per step on the chain (ternlog, add, rol, add), 64 steps per block.
fn floor_md5_avx512(blocks: u64) {
    unsafe {
        asm!(
            "2:",
            ".rept 64",
            "vmovdqa xmm4, xmm3",
            "vpternlogd xmm4, xmm2, xmm1, 0xd8",
            "vpaddd xmm0, xmm0, xmm4",
            "vprold xmm0, xmm0, 7",
            "vpaddd xmm0, xmm0, xmm1",
            // rotate roles: (a,b,c,d) <- (d,a,b,c)
            "vmovdqa xmm5, xmm3", "vmovdqa xmm3, xmm2", "vmovdqa xmm2, xmm1", "vmovdqa xmm1, xmm0", "vmovdqa xmm0, xmm5",
            ".endr",
            "dec {n}", "jnz 2b",
            n = inout(reg) blocks => _,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _, out("xmm4") _, out("xmm5") _,
            options(nostack),
        );
    }
}
/// MD5 in general-purpose registers, OpenSSL md5-x86_64 shape: rounds 1 and 4 have 5 ops on the
/// chain, rounds 2 and 3 have 4 (16 steps each).
fn floor_md5_gpr(blocks: u64) {
    unsafe {
        asm!(
            "2:",
            ".rept 16", // round 1: t=c^d (off), t&=b, t^=d, a+=t, rol, a+=b
            "mov {t:e}, {c:e}", "xor {t:e}, {d:e}", "and {t:e}, {b:e}", "xor {t:e}, {d:e}", "add {a:e}, {t:e}", "rol {a:e}, 7", "add {a:e}, {b:e}",
            "mov {t:e}, {d:e}", "mov {d:e}, {c:e}", "mov {c:e}, {b:e}", "mov {b:e}, {a:e}", "mov {a:e}, {t:e}",
            ".endr",
            ".rept 16", // round 2: a += c&~d (off); t=b&d; a+=t; rol; add
            "mov {t:e}, {d:e}", "not {t:e}", "and {t:e}, {c:e}", "add {a:e}, {t:e}", "mov {t:e}, {d:e}", "and {t:e}, {b:e}", "add {a:e}, {t:e}", "rol {a:e}, 5", "add {a:e}, {b:e}",
            "mov {t:e}, {d:e}", "mov {d:e}, {c:e}", "mov {c:e}, {b:e}", "mov {b:e}, {a:e}", "mov {a:e}, {t:e}",
            ".endr",
            ".rept 16", // round 3: t=c^d (off) ^ b
            "mov {t:e}, {c:e}", "xor {t:e}, {d:e}", "xor {t:e}, {b:e}", "add {a:e}, {t:e}", "rol {a:e}, 4", "add {a:e}, {b:e}",
            "mov {t:e}, {d:e}", "mov {d:e}, {c:e}", "mov {c:e}, {b:e}", "mov {b:e}, {a:e}", "mov {a:e}, {t:e}",
            ".endr",
            ".rept 16", // round 4: t=~d (off) | b, ^c
            "mov {t:e}, {d:e}", "not {t:e}", "or {t:e}, {b:e}", "xor {t:e}, {c:e}", "add {a:e}, {t:e}", "rol {a:e}, 6", "add {a:e}, {b:e}",
            "mov {t:e}, {d:e}", "mov {d:e}, {c:e}", "mov {c:e}, {b:e}", "mov {b:e}, {a:e}", "mov {a:e}, {t:e}",
            ".endr",
            "dec {n}", "jnz 2b",
            n = inout(reg) blocks => _,
            a = out(reg) _, b = out(reg) _, c = out(reg) _, d = out(reg) _, t = out(reg) _,
            options(nostack),
        );
    }
}
/// AES-256 decryption floor with VAES zmm: 8 registers (32 blocks) per group, load, 14 rounds, store.
fn floor_aes_vaes(src: &[u8], dst: &mut [u8]) {
    assert_eq!(src.len(), dst.len());
    unsafe {
        asm!(
            "vpxord zmm16, zmm16, zmm16",
            "2:",
            "vmovdqu64 zmm0, [{s}]", "vmovdqu64 zmm1, [{s}+64]", "vmovdqu64 zmm2, [{s}+128]", "vmovdqu64 zmm3, [{s}+192]",
            "vmovdqu64 zmm4, [{s}+256]", "vmovdqu64 zmm5, [{s}+320]", "vmovdqu64 zmm6, [{s}+384]", "vmovdqu64 zmm7, [{s}+448]",
            ".rept 13",
            "vaesdec zmm0, zmm0, zmm16", "vaesdec zmm1, zmm1, zmm16", "vaesdec zmm2, zmm2, zmm16", "vaesdec zmm3, zmm3, zmm16",
            "vaesdec zmm4, zmm4, zmm16", "vaesdec zmm5, zmm5, zmm16", "vaesdec zmm6, zmm6, zmm16", "vaesdec zmm7, zmm7, zmm16",
            ".endr",
            "vaesdeclast zmm0, zmm0, zmm16", "vaesdeclast zmm1, zmm1, zmm16", "vaesdeclast zmm2, zmm2, zmm16", "vaesdeclast zmm3, zmm3, zmm16",
            "vaesdeclast zmm4, zmm4, zmm16", "vaesdeclast zmm5, zmm5, zmm16", "vaesdeclast zmm6, zmm6, zmm16", "vaesdeclast zmm7, zmm7, zmm16",
            "vmovdqu64 [{d}], zmm0", "vmovdqu64 [{d}+64], zmm1", "vmovdqu64 [{d}+128], zmm2", "vmovdqu64 [{d}+192], zmm3",
            "vmovdqu64 [{d}+256], zmm4", "vmovdqu64 [{d}+320], zmm5", "vmovdqu64 [{d}+384], zmm6", "vmovdqu64 [{d}+448], zmm7",
            "add {s}, 512", "add {d}, 512",
            "dec {n}", "jnz 2b",
            "vzeroupper",
            s = inout(reg) src.as_ptr() => _,
            d = inout(reg) dst.as_mut_ptr() => _,
            n = inout(reg) (src.len() / 512) as u64 => _,
            out("zmm0") _, out("zmm1") _, out("zmm2") _, out("zmm3") _, out("zmm4") _, out("zmm5") _, out("zmm6") _, out("zmm7") _, out("zmm16") _,
            options(nostack),
        );
    }
}
/// The same with ymm (2 blocks per instruction, two AES ports).
fn floor_aes_vaes_ymm(src: &[u8], dst: &mut [u8]) {
    unsafe {
        asm!(
            "vpxor ymm15, ymm15, ymm15",
            "2:",
            "vmovdqu ymm0, [{s}]", "vmovdqu ymm1, [{s}+32]", "vmovdqu ymm2, [{s}+64]", "vmovdqu ymm3, [{s}+96]",
            "vmovdqu ymm4, [{s}+128]", "vmovdqu ymm5, [{s}+160]", "vmovdqu ymm6, [{s}+192]", "vmovdqu ymm7, [{s}+224]",
            ".rept 13",
            "vaesdec ymm0, ymm0, ymm15", "vaesdec ymm1, ymm1, ymm15", "vaesdec ymm2, ymm2, ymm15", "vaesdec ymm3, ymm3, ymm15",
            "vaesdec ymm4, ymm4, ymm15", "vaesdec ymm5, ymm5, ymm15", "vaesdec ymm6, ymm6, ymm15", "vaesdec ymm7, ymm7, ymm15",
            ".endr",
            "vaesdeclast ymm0, ymm0, ymm15", "vaesdeclast ymm1, ymm1, ymm15", "vaesdeclast ymm2, ymm2, ymm15", "vaesdeclast ymm3, ymm3, ymm15",
            "vaesdeclast ymm4, ymm4, ymm15", "vaesdeclast ymm5, ymm5, ymm15", "vaesdeclast ymm6, ymm6, ymm15", "vaesdeclast ymm7, ymm7, ymm15",
            "vmovdqu [{d}], ymm0", "vmovdqu [{d}+32], ymm1", "vmovdqu [{d}+64], ymm2", "vmovdqu [{d}+96], ymm3",
            "vmovdqu [{d}+128], ymm4", "vmovdqu [{d}+160], ymm5", "vmovdqu [{d}+192], ymm6", "vmovdqu [{d}+224], ymm7",
            "add {s}, 256", "add {d}, 256",
            "dec {n}", "jnz 2b",
            "vzeroupper",
            s = inout(reg) src.as_ptr() => _,
            d = inout(reg) dst.as_mut_ptr() => _,
            n = inout(reg) (src.len() / 256) as u64 => _,
            out("ymm0") _, out("ymm1") _, out("ymm2") _, out("ymm3") _, out("ymm4") _, out("ymm5") _, out("ymm6") _, out("ymm7") _, out("ymm15") _,
            options(nostack),
        );
    }
}

/// SHA-512 rounds only (no message schedule): 80 OpenSSL-style BMI2 rounds per block with
/// W+K read from a 640-byte stack-like array, `blocks` times. Both the e and a chains and the
/// integer-port throughput of a real round are present; the schedule's work is not.
#[inline(never)]
fn floor_sha512_rounds(blocks: u64, wk: &[u64; 80]) {
    unsafe {
        asm!(
            ".macro R512 a, b, c, d, e, f, g, h, x, y, off",
            "rorx r13, \\e, 14",
            "rorx r14, \\e, 18",
            "add \\h, [r15 + \\off]",
            "xor r13, r14",
            "rorx r14, \\e, 41",
            "xor r13, r14",
            "mov r14, \\f",
            "xor r14, \\g",
            "and r14, \\e",
            "xor r14, \\g",
            "add \\h, r13",
            "add \\h, r14",
            "add \\d, \\h",
            "rorx r13, \\a, 28",
            "rorx r14, \\a, 34",
            "xor r13, r14",
            "rorx r14, \\a, 39",
            "xor r13, r14",
            "mov \\y, \\a",
            "xor \\y, \\b",
            "and \\x, \\y",
            "xor \\x, \\b",
            "add \\h, r13",
            "add \\h, \\x",
            ".endm",
            "push rbx",
            "2:",
            "R512 rax, rbx, rcx, rdx, rsi, rdi, r8, r9, r10, r11, 0",
            "R512 r9, rax, rbx, rcx, rdx, rsi, rdi, r8, r11, r10, 8",
            "R512 r8, r9, rax, rbx, rcx, rdx, rsi, rdi, r10, r11, 16",
            "R512 rdi, r8, r9, rax, rbx, rcx, rdx, rsi, r11, r10, 24",
            "R512 rsi, rdi, r8, r9, rax, rbx, rcx, rdx, r10, r11, 32",
            "R512 rdx, rsi, rdi, r8, r9, rax, rbx, rcx, r11, r10, 40",
            "R512 rcx, rdx, rsi, rdi, r8, r9, rax, rbx, r10, r11, 48",
            "R512 rbx, rcx, rdx, rsi, rdi, r8, r9, rax, r11, r10, 56",
            ".rept 9",
            "R512 rax, rbx, rcx, rdx, rsi, rdi, r8, r9, r10, r11, 0",
            "R512 r9, rax, rbx, rcx, rdx, rsi, rdi, r8, r11, r10, 8",
            "R512 r8, r9, rax, rbx, rcx, rdx, rsi, rdi, r10, r11, 16",
            "R512 rdi, r8, r9, rax, rbx, rcx, rdx, rsi, r11, r10, 24",
            "R512 rsi, rdi, r8, r9, rax, rbx, rcx, rdx, r10, r11, 32",
            "R512 rdx, rsi, rdi, r8, r9, rax, rbx, rcx, r11, r10, 40",
            "R512 rcx, rdx, rsi, rdi, r8, r9, rax, rbx, r10, r11, 48",
            "R512 rbx, rcx, rdx, rsi, rdi, r8, r9, rax, r11, r10, 56",
            ".endr",
            "dec r12", "jnz 2b",
            ".purgem R512",
            "pop rbx",
            inout("r12") blocks => _, in("r15") wk.as_ptr(),
            out("rax") _, out("rcx") _, out("rdx") _, out("rsi") _, out("rdi") _,
            out("r8") _, out("r9") _, out("r10") _, out("r11") _, out("r13") _, out("r14") _,
        );
    }
}

/// The same rounds-only floor with a round arranged for the shortest chains: d + h + W + K is
/// formed off the chain, Ch's two halves and Sigma1 are added to d and h separately, and Maj is
/// (a & (b | c)) | (b & c) from carried b | c and b & c (four cycles on each chain at best).
#[inline(never)]
fn floor_sha512_rounds_fast(blocks: u64, wk: &[u64; 80]) {
    unsafe {
        asm!(
            ".macro Q512 a, b, c, d, e, f, g, h, off",
            "mov r13, [r15 + \\off]",
            "add \\h, r13",
            "add \\d, \\h",
            "rorx r13, \\e, 14",
            "rorx r14, \\e, 18",
            "xor r13, r14",
            "rorx r14, \\e, 41",
            "xor r13, r14",
            "mov r14, \\e",
            "and r14, \\f",
            "add \\d, r14",
            "add \\h, r14",
            "andn r14, \\e, \\g",
            "add \\d, r14",
            "add \\h, r14",
            "add \\d, r13",
            "add \\h, r13",
            "rorx r13, \\a, 28",
            "rorx r14, \\a, 34",
            "xor r13, r14",
            "rorx r14, \\a, 39",
            "xor r13, r14",
            "mov r14, \\a",
            "and r14, r10",
            "or r14, r11",
            "add \\h, r14",
            "add \\h, r13",
            "mov r10, \\a",
            "or r10, \\b",
            "mov r11, \\a",
            "and r11, \\b",
            ".endm",
            "push rbx",
            "2:",
            ".rept 10",
            "Q512 rax, rbx, rcx, rdx, rsi, rdi, r8, r9, 0",
            "Q512 r9, rax, rbx, rcx, rdx, rsi, rdi, r8, 8",
            "Q512 r8, r9, rax, rbx, rcx, rdx, rsi, rdi, 16",
            "Q512 rdi, r8, r9, rax, rbx, rcx, rdx, rsi, 24",
            "Q512 rsi, rdi, r8, r9, rax, rbx, rcx, rdx, 32",
            "Q512 rdx, rsi, rdi, r8, r9, rax, rbx, rcx, 40",
            "Q512 rcx, rdx, rsi, rdi, r8, r9, rax, rbx, 48",
            "Q512 rbx, rcx, rdx, rsi, rdi, r8, r9, rax, 56",
            ".endr",
            "dec r12", "jnz 2b",
            ".purgem Q512",
            "pop rbx",
            inout("r12") blocks => _, in("r15") wk.as_ptr(),
            out("rax") _, out("rcx") _, out("rdx") _, out("rsi") _, out("rdi") _,
            out("r8") _, out("r9") _, out("r10") _, out("r11") _, out("r13") _, out("r14") _,
        );
    }
}

/// 4M dependent adds, to estimate the clock.
fn clock_probe() -> f64 {
    let t = Instant::now();
    unsafe {
        asm!("2:", ".rept 100", "imul {x}, {y}", ".endr", "dec {n}", "jnz 2b",
             n = inout(reg) 40_000u64 => _, x = inout(reg) 0u64 => _, y = in(reg) black_box(3u64), options(nostack, nomem));
    }
    12.0e6 / t.elapsed().as_secs_f64()
}

struct Row {
    name: &'static str,
    f: Box<dyn FnMut()>,
    t: Vec<f64>,
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let rounds: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(40);
    let which = args.get(2).cloned().unwrap_or_else(|| "all".into());
    let data = random_bytes(4 << 20);
    let key = [7u8; 32];
    let iv = [9u8; 16];
    let plain = random_bytes(1 << 20);
    let cipher = pdfc_crypto::aes::cbc_encrypt_pkcs7(&key, &iv, &plain).unwrap();
    assert_eq!(ossl_cbc_decrypt(&key, &iv, &cipher), plain);
    assert_eq!(
        pdfc_crypto::aes::cbc_decrypt_pkcs7(&key, &iv, &cipher).unwrap(),
        plain
    );
    let mut o = [0u8; 64];
    unsafe {
        ossl_hash(EVP_md5(), &data, &mut o);
        assert_eq!(o[..16], pdfc_crypto::md5::digest(&data));
        ossl_hash(EVP_sha256(), &data, &mut o);
        assert_eq!(o[..32], pdfc_crypto::sha2::sha256(&data));
        ossl_hash(EVP_sha512(), &data, &mut o);
        assert_eq!(o[..], pdfc_crypto::sha2::sha512(&data));
    }
    let d = std::rc::Rc::new(data);
    let c = std::rc::Rc::new(cipher);
    let mut rows: Vec<Row> = Vec::new();
    macro_rules! row {
        ($n:expr, $body:expr) => {
            rows.push(Row {
                name: $n,
                f: Box::new($body),
                t: Vec::new(),
            })
        };
    }
    let sel = |g: &str| which == "all" || which.split(',').any(|w| w == g);
    if sel("md5") {
        let x = d.clone();
        row!("md5/ours", move || {
            black_box(pdfc_crypto::md5::digest(black_box(&x)));
        });
        let x = d.clone();
        row!("md5/openssl", move || {
            let mut o = [0u8; 64];
            black_box(ossl_hash(unsafe { EVP_md5() }, black_box(&x), &mut o));
        });
        row!("md5/floor-avx512", || floor_md5_avx512(65536));
        row!("md5/floor-gpr", || floor_md5_gpr(65536));
    }
    if sel("sha256") {
        let x = d.clone();
        row!("sha256/ours", move || {
            black_box(pdfc_crypto::sha2::sha256(black_box(&x)));
        });
        let x = d.clone();
        row!("sha256/openssl", move || {
            let mut o = [0u8; 64];
            black_box(ossl_hash(unsafe { EVP_sha256() }, black_box(&x), &mut o));
        });
        row!("sha256/floor-rnds2", || floor_sha256(65536));
        let x = d.clone();
        row!("sha256/floor-full", move || floor_sha256_full(black_box(
            &x
        )));
    }
    if sel("s512") {
        let wk = [0x0123_4567_89ab_cdefu64; 80];
        row!("s512/floor-rounds", move || floor_sha512_rounds(
            32768,
            black_box(&wk)
        ));
        row!("s512/floor-rounds-fast", move || floor_sha512_rounds_fast(
            32768,
            black_box(&wk)
        ));
        let x = d.clone();
        row!("s512/ours", move || {
            black_box(pdfc_crypto::sha2::sha512(black_box(&x)));
        });
        let x = d.clone();
        row!("s512/openssl", move || {
            let mut o = [0u8; 64];
            black_box(ossl_hash(unsafe { EVP_sha512() }, black_box(&x), &mut o));
        });
    }
    if sel("sha512") {
        let x = d.clone();
        row!("sha512/ours", move || {
            black_box(pdfc_crypto::sha2::sha512(black_box(&x)));
        });
        let x = d.clone();
        row!("sha512/openssl", move || {
            let mut o = [0u8; 64];
            black_box(ossl_hash(unsafe { EVP_sha512() }, black_box(&x), &mut o));
        });
    }
    if sel("aes") {
        let x = c.clone();
        row!("aes/ours", move || {
            black_box(pdfc_crypto::aes::cbc_decrypt_pkcs7(&key, &iv, black_box(&x)).unwrap());
        });
        let x = c.clone();
        row!("aes/openssl", move || {
            black_box(ossl_cbc_decrypt(&key, &iv, black_box(&x)));
        });
        let x = c.clone();
        let aes = pdfc_crypto::aes::Aes::new(&key).unwrap();
        let mut out = vec![0u8; x.len()];
        row!("aes/ours-into", move || {
            aes.cbc_decrypt_no_padding_into(&iv, black_box(&x), &mut out)
                .unwrap();
            black_box(&out);
        });
        let x = c.clone();
        let mut out = vec![0u8; x.len()];
        row!("aes/floor-zmm", move || {
            floor_aes_vaes(black_box(&x[..1 << 20]), &mut out[..1 << 20]);
            black_box(&out);
        });
        let x = c.clone();
        let mut out = vec![0u8; x.len()];
        row!("aes/floor-ymm", move || {
            floor_aes_vaes_ymm(black_box(&x[..1 << 20]), &mut out[..1 << 20]);
            black_box(&out);
        });
    }
    if sel("aesalloc") {
        let x = c.clone();
        let aes = pdfc_crypto::aes::Aes::new(&key).unwrap();
        row!("aesalloc/zeroed", move || {
            let mut out = vec![0u8; x.len()];
            aes.cbc_decrypt_no_padding_into(&iv, black_box(&x), &mut out)
                .unwrap();
            black_box(out);
        });
        let x = c.clone();
        let aes = pdfc_crypto::aes::Aes::new(&key).unwrap();
        row!("aesalloc/uninit", move || {
            let mut out: Vec<u8> = Vec::with_capacity(x.len());
            unsafe {
                out.set_len(x.len());
            }
            aes.cbc_decrypt_no_padding_into(&iv, black_box(&x), &mut out)
                .unwrap();
            black_box(out);
        });
    }
    if sel("parts") {
        row!("parts/calloc-1M", || {
            black_box(vec![0u8; 1 << 20]);
        });
        row!("parts/calloc-1M+16", || {
            black_box(vec![0u8; (1 << 20) + 16]);
        });
        row!("parts/withcap-fill-1M", || {
            let mut v: Vec<u8> = Vec::with_capacity(1 << 20);
            v.resize(1 << 20, 1);
            black_box(v);
        });
        row!("parts/aes-new-x1000", move || {
            for _ in 0..1000 {
                black_box(pdfc_crypto::aes::Aes::new(black_box(&key)).unwrap());
            }
        });
    }
    for r in &mut rows {
        for _ in 0..3 {
            (r.f)();
        }
    }
    let mut ghz = Vec::new();
    for _ in 0..rounds {
        ghz.push(clock_probe());
        for r in &mut rows {
            let t = Instant::now();
            (r.f)();
            r.t.push(t.elapsed().as_secs_f64() * 1e6);
        }
    }
    ghz.sort_by(f64::total_cmp);
    println!(
        "clock ~{:.2} GHz (max of probes), median {:.2}",
        ghz[ghz.len() - 1] / 1e9,
        ghz[ghz.len() / 2] / 1e9
    );
    println!("{:<22} {:>10} {:>10}", "row", "min us", "median us");
    for r in &mut rows {
        r.t.sort_by(f64::total_cmp);
        println!(
            "{:<22} {:>10.1} {:>10.1}",
            r.name,
            r.t[0],
            r.t[r.t.len() / 2]
        );
    }
}
