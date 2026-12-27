//! `pdfc-crypto` timed the way `openssl speed -evp <alg> -bytes N -seconds S` times OpenSSL 3.5
//! (apps/speed.c): one buffer of N bytes, the operation repeated on it until S seconds have
//! passed, and the rate reported as bytes per second of *process CPU time*. Digests are one
//! call per buffer (like `EVP_Digest`); AES-256-CBC decryption keeps one expanded key and one
//! output buffer and calls the no-padding decryption per buffer (like `EVP_DecryptUpdate` on
//! a context set up once).
//!
//! Usage: `pdfc-crypto-speed <md5|sha256|sha512|aes-256-cbc-decrypt> <bytes> <seconds>`.
//! Prints `+F:0:<alg>:<bytes per second>`, the format of `openssl speed -mr`.

use std::hint::black_box;

#[repr(C)]
struct Timespec {
    tv_sec: i64,
    tv_nsec: i64,
}

unsafe extern "C" {
    fn clock_gettime(clock: i32, out: *mut Timespec) -> i32;
}

/// `CLOCK_PROCESS_CPUTIME_ID` on Linux and macOS.
#[cfg(target_os = "linux")]
const CPU_CLOCK: i32 = 2;
#[cfg(target_os = "macos")]
const CPU_CLOCK: i32 = 12;

fn cpu_seconds() -> f64 {
    let mut t = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a valid, writable `struct timespec` for the call.
    let status = unsafe { clock_gettime(CPU_CLOCK, &mut t) };
    assert_eq!(status, 0, "clock_gettime failed");
    t.tv_sec as f64 + t.tv_nsec as f64 * 1e-9
}

/// Calls `op` until `seconds` of CPU time have passed (checking the clock
/// every `batch` calls); returns calls made and CPU seconds used.
fn run(seconds: f64, batch: u64, mut op: impl FnMut()) -> (u64, f64) {
    let start = cpu_seconds();
    let mut calls = 0u64;
    loop {
        for _ in 0..batch {
            op();
        }
        calls += batch;
        let used = cpu_seconds() - start;
        if used >= seconds {
            return (calls, used);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    assert_eq!(
        args.len(),
        4,
        "usage: pdfc-crypto-speed <alg> <bytes> <seconds>"
    );
    let alg = args[1].as_str();
    let bytes: usize = args[2].parse().expect("bytes");
    let seconds: f64 = args[3].parse().expect("seconds");
    assert!(
        bytes > 0 && bytes % 16 == 0,
        "bytes must be a positive multiple of 16"
    );
    // Same idea as speed.c: a buffer of pseudo-random bytes.
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let buf: Vec<u8> = (0..bytes)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as u8
        })
        .collect();
    // About 1 ms of work between clock reads.
    let batch = (1_000_000 / bytes).max(1) as u64;
    let (calls, used) = match alg {
        "md5" => run(seconds, batch, || {
            black_box(pdfc_crypto::md5::digest(black_box(&buf)));
        }),
        "sha256" => run(seconds, batch, || {
            black_box(pdfc_crypto::sha2::sha256(black_box(&buf)));
        }),
        "sha512" => run(seconds, batch, || {
            black_box(pdfc_crypto::sha2::sha512(black_box(&buf)));
        }),
        "aes-256-cbc-decrypt" => {
            let cipher = pdfc_crypto::aes::Aes::new(&[7u8; 32]).expect("key");
            let iv = [9u8; 16];
            let mut out = vec![0u8; bytes];
            run(seconds, batch, || {
                cipher
                    .cbc_decrypt_no_padding_into(&iv, black_box(&buf), &mut out)
                    .expect("decrypt");
                black_box(&out);
            })
        }
        other => panic!("unknown algorithm {other}"),
    };
    println!("+R:{calls}:{alg}:{used:.6}");
    println!("+F:0:{alg}:{:.2}", calls as f64 * bytes as f64 / used);
}
