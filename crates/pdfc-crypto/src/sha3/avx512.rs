//! The Keccak-f[1600] permutation in AVX-512 registers.
//!
//! Five registers hold the 25 lanes, five in the low positions of each, and
//! zeros above. Theta is cheap when a register holds lanes of different `x`
//! (the parities of all columns come from the XOR of the registers), and chi is
//! cheap when the lanes it combines stand at the same position of different
//! registers. Between the two, pi sends lane `(x, y)` to `(y, 2x + 3y)`,
//! so a layout that suits one step does not suit the next.
//!
//! Moving every lane back to one fixed layout costs more than the rest of a
//! round. Instead the layout changes from round to round. In each one the
//! register and the position of a lane are linear in its coordinates modulo
//! five ([`Layout`]), pi only renames the lanes, and each step needs no more
//! than turning each register by some number of positions. Three
//! kinds of round take the natural layout (a register for each `y`, sorted
//! by `x`) through five others and back in six rounds:
//!
//! | Round | Layout before | Kind |
//! | --- | --- | --- |
//! | 0 | natural | [`Columns`], no turn at the end |
//! | 1 | a register for each `x` | [`Sideways`] |
//! | 2, 3, 4 | skewed | [`Columns`] |
//! | 5 | skewed so that pi leaves one `y` in a register | [`Rows`] |

use core::arch::x86_64::{
    __m512i, _mm512_mask_blend_epi64, _mm512_mask_storeu_epi64, _mm512_maskz_loadu_epi64,
    _mm512_maskz_set1_epi64, _mm512_permutex2var_epi64, _mm512_permutexvar_epi64, _mm512_rol_epi64,
    _mm512_rolv_epi64, _mm512_setr_epi64, _mm512_ternarylogic_epi64, _mm512_unpackhi_epi64,
    _mm512_unpacklo_epi64, _mm512_xor_si512,
};

use super::keccak::{ROTATIONS, ROUND_CONSTANTS};

/// The five positions of a register that are in use.
const PLANE: u8 = 0b1_1111;
/// `a ^ b ^ c` as a truth table for `VPTERNLOGQ`.
const XOR3: i32 = 0x96;
/// `a ^ (!b & c)`.
const CHI: i32 = 0xd2;

/// A number modulo five.
const fn modulo5(value: usize) -> usize {
    value % 5
}

/// `value / divisor` modulo five, for a divisor that is not 0.
const fn divide5(value: usize, divisor: usize) -> usize {
    assert!(!divisor.is_multiple_of(5));
    // d^3 is the inverse of d, since d^4 = 1.
    modulo5(value * divisor * divisor * divisor)
}

/// Where the lanes are: lane `(x, y)` is in register `a·x + b·y`, at
/// position `c·x + d·y`, all modulo five.
#[derive(Clone, Copy)]
struct Layout {
    a: usize,
    b: usize,
    c: usize,
    d: usize,
}

impl Layout {
    const NATURAL: Self = Self {
        a: 0,
        b: 1,
        c: 1,
        d: 0,
    };

    /// The lane `(x, y)` in `register` at `position`.
    const fn lane(self, register: usize, position: usize) -> (usize, usize) {
        let determinant = modulo5(self.a * self.d + 4 * self.b * self.c);
        let x = modulo5(self.d * register + 4 * self.b * position);
        let y = modulo5(self.a * position + 4 * self.c * register);
        (divide5(x, determinant), divide5(y, determinant))
    }

    /// The same places with the coordinates that pi gives the lanes: the
    /// lane now called `(x, y)` was `(x + 3y, x)`.
    const fn after_pi(self) -> Self {
        Self {
            a: modulo5(self.a + self.b),
            b: modulo5(3 * self.a),
            c: modulo5(self.c + self.d),
            d: modulo5(3 * self.c),
        }
    }

    /// The layout after turning register `r` up by `step · r` positions.
    const fn turned(self, step: usize) -> Self {
        Self {
            a: self.a,
            b: self.b,
            c: modulo5(self.c + step * self.a),
            d: modulo5(self.d + step * self.b),
        }
    }

    /// The rotations of rho for the lanes of each register.
    const fn rho(self) -> [[u64; 8]; 5] {
        let mut out = [[0; 8]; 5];
        let mut place = 0;
        while place < 25 {
            let (x, y) = self.lane(place / 5, place % 5);
            out[place / 5][place % 5] = ROTATIONS[x + 5 * y] as u64;
            place += 1;
        }
        out
    }
}

/// Positions to read from so that a register turns up by `up`; the unused
/// positions stay zero.
const fn turn(up: usize) -> [u64; 8] {
    let mut out = [7; 8];
    let mut position = 0;
    while position < 5 {
        out[position] = modulo5(position + 4 * up) as u64;
        position += 1;
    }
    out
}

/// [`turn`] by `step · r` for each register `r`.
const fn turns(step: usize) -> [[u64; 8]; 5] {
    [
        turn(0),
        turn(step),
        turn(2 * step),
        turn(3 * step),
        turn(4 * step),
    ]
}

/// The tables of a round whose theta works on columns: in `layout`, the
/// position of a lane depends on `x` alone.
struct Columns {
    /// Turns that bring the parities of columns `x - 1` and `x + 1` to `x`.
    left: [u64; 8],
    right: [u64; 8],
    rho: [[u64; 8]; 5],
    /// Turns that put the lanes of a row (after pi) at the same position.
    align: [[u64; 8]; 5],
    /// Registers from lane `x` of a row to lane `x + 1`.
    next: usize,
    /// Turns that make the position depend on `x` alone again.
    settle: [[u64; 8]; 5],
    after: Layout,
}

impl Columns {
    const fn new(layout: Layout) -> Self {
        assert!(layout.d == 0);
        let piped = layout.after_pi();
        // Make the position independent of x: c + step·a = 0.
        let align = divide5(4 * piped.c, piped.a);
        let aligned = piped.turned(align);
        assert!(aligned.c == 0);
        // Then independent of y, unless a register holds a single x.
        let settle = if aligned.b == 0 {
            0
        } else {
            divide5(4 * aligned.d, aligned.b)
        };
        Self {
            left: turn(layout.c),
            right: turn(4 * layout.c),
            rho: layout.rho(),
            align: turns(align),
            next: aligned.a,
            settle: turns(settle),
            after: aligned.turned(settle),
        }
    }
}

/// The tables of a round after whose pi a register holds a row: one `y`.
struct Rows {
    left: [u64; 8],
    right: [u64; 8],
    rho: [[u64; 8]; 5],
    /// For each register, turns that bring the lanes `x`, `x + 1` and
    /// `x + 2` to position `x`.
    turns: [[[u64; 8]; 3]; 5],
    /// The register that holds row `y`.
    register: [usize; 5],
}

impl Rows {
    const fn new(layout: Layout) -> Self {
        assert!(layout.d == 0);
        let piped = layout.after_pi();
        assert!(piped.a == 0);
        let mut turns = [[[7; 8]; 3]; 5];
        let mut register = [0; 5];
        let mut y = 0;
        while y < 5 {
            register[y] = modulo5(piped.b * y);
            let mut place = 0;
            while place < 15 {
                let (x, ahead) = (place % 5, place / 5);
                turns[y][ahead][x] = modulo5(piped.c * (x + ahead) + piped.d * y) as u64;
                place += 1;
            }
            y += 1;
        }
        Self {
            left: turn(layout.c),
            right: turn(4 * layout.c),
            rho: layout.rho(),
            turns,
            register,
        }
    }
}

/// The tables of a round that starts with a register for each `x`.
struct Sideways {
    rho: [[u64; 8]; 5],
    align: [[u64; 8]; 5],
    settle: [[u64; 8]; 5],
    next: usize,
    after: Layout,
}

impl Sideways {
    const fn new(layout: Layout) -> Self {
        // Register x holds column x.
        assert!(layout.a == 1 && layout.b == 0 && layout.c == 0);
        let piped = layout.after_pi();
        let align = divide5(4 * piped.c, piped.a);
        let aligned = piped.turned(align);
        assert!(aligned.c == 0);
        let settle = divide5(4 * aligned.d, aligned.b);
        Self {
            rho: layout.rho(),
            align: turns(align),
            settle: turns(settle),
            next: aligned.a,
            after: aligned.turned(settle),
        }
    }
}

const ROUND_0: Columns = Columns::new(Layout::NATURAL);
const ROUND_1: Sideways = Sideways::new(ROUND_0.after);
const ROUND_2: Columns = Columns::new(ROUND_1.after);
const ROUND_3: Columns = Columns::new(ROUND_2.after);
const ROUND_4: Columns = Columns::new(ROUND_3.after);
const ROUND_5: Rows = Rows::new(ROUND_4.after);

/// Whether the CPU has the instructions this module uses.
#[inline]
pub(super) fn available() -> bool {
    std::arch::is_x86_feature_detected!("avx512f")
}

/// Applies the permutation. Returns `false`, without touching `state`, if
/// the CPU lacks AVX-512F.
pub(super) fn permute(state: &mut [u64; 25]) -> bool {
    // A block of no lanes leaves only the permutation.
    absorb_blocks::<0>(state, &[[]])
}

/// For each block, adds it to the first `RATE` bytes of the state and
/// applies the permutation. The state stays in registers from block to
/// block. Returns `false`, without touching `state`, if the CPU lacks
/// AVX-512F.
pub(super) fn absorb_blocks<const RATE: usize>(
    state: &mut [u64; 25],
    blocks: &[[u8; RATE]],
) -> bool {
    if !available() {
        return false;
    }
    // SAFETY: `available()` returned true just above, so the CPU supports
    // the target feature `absorb_avx512` enables.
    #[allow(unsafe_code)]
    unsafe {
        absorb_avx512(state, blocks);
    }
    true
}

#[inline]
#[target_feature(enable = "avx512f")]
fn load(plane: &[u64; 5]) -> __m512i {
    // SAFETY: the mask limits the load to the five 64-bit values of
    // `plane`, a live reference; the instruction needs no alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm512_maskz_loadu_epi64(PLANE, plane.as_ptr().cast())
    }
}

/// The lanes of plane `y` that `block` has, and zeros for the others.
#[inline]
#[target_feature(enable = "avx512f")]
fn load_block<const RATE: usize>(block: &[u8; RATE], y: usize) -> __m512i {
    const { assert!(RATE <= 200 && RATE.is_multiple_of(8)) };
    let start = (40 * y).min(RATE);
    let lanes = &block[start..(start + 40).min(RATE)];
    let mask = PLANE >> (5 - lanes.len() / 8);
    // SAFETY: the mask has one bit for each eight bytes of `lanes`, a live
    // slice, which limits the load to them; the instruction needs no
    // alignment. Little-endian like the lanes of the state.
    #[allow(unsafe_code)]
    unsafe {
        _mm512_maskz_loadu_epi64(mask, lanes.as_ptr().cast())
    }
}

#[inline]
#[target_feature(enable = "avx512f")]
fn store(plane: &mut [u64; 5], value: __m512i) {
    // SAFETY: the mask limits the store to the five 64-bit values of
    // `plane`, a live and exclusive reference; the instruction needs no
    // alignment.
    #[allow(unsafe_code)]
    unsafe {
        _mm512_mask_storeu_epi64(plane.as_mut_ptr().cast(), PLANE, value);
    }
}

#[inline]
#[target_feature(enable = "avx512f")]
fn vector([a, b, c, d, e, f, g, h]: [u64; 8]) -> __m512i {
    let lane = |value: u64| value as i64;
    _mm512_setr_epi64(
        lane(a),
        lane(b),
        lane(c),
        lane(d),
        lane(e),
        lane(f),
        lane(g),
        lane(h),
    )
}

/// `f(0), f(1), …, f(4)`: written out so that each register has a name of
/// its own.
macro_rules! each {
    ($f:expr) => {{
        let f = $f;
        [f(0), f(1), f(2), f(3), f(4)]
    }};
}

/// Theta and rho when positions depend on `x` alone.
macro_rules! theta_rho {
    ($s:ident, $tables:ident) => {{
        let parity = _mm512_ternarylogic_epi64::<XOR3>($s[0], $s[1], $s[2]);
        let parity = _mm512_ternarylogic_epi64::<XOR3>(parity, $s[3], $s[4]);
        let left = _mm512_permutexvar_epi64(vector($tables.left), parity);
        let right = _mm512_permutexvar_epi64(vector($tables.right), parity);
        let right = _mm512_rol_epi64::<1>(right);
        each!(|r: usize| {
            let sum = _mm512_ternarylogic_epi64::<XOR3>($s[r], left, right);
            _mm512_rolv_epi64(sum, vector($tables.rho[r]))
        })
    }};
}

/// Chi between registers, and iota, whose lane `(0, 0)` stays in register
/// 0 at position 0 in every layout.
macro_rules! chi_iota {
    ($s:ident, $next:expr, $constant:expr) => {{
        let mut out = each!(|r: usize| _mm512_ternarylogic_epi64::<CHI>(
            $s[r],
            $s[(r + $next) % 5],
            $s[(r + 2 * $next) % 5]
        ));
        out[0] = _mm512_xor_si512(out[0], _mm512_maskz_set1_epi64(1, $constant as i64));
        out
    }};
}

/// Turns each register but register 0, which stays as it is.
macro_rules! turn_each {
    ($s:ident, $turns:expr) => {
        [
            $s[0],
            _mm512_permutexvar_epi64(vector($turns[1]), $s[1]),
            _mm512_permutexvar_epi64(vector($turns[2]), $s[2]),
            _mm512_permutexvar_epi64(vector($turns[3]), $s[3]),
            _mm512_permutexvar_epi64(vector($turns[4]), $s[4]),
        ]
    };
}

/// The parity of each register, at the register's position.
#[inline]
#[target_feature(enable = "avx512f")]
fn parity_of_each(s: &[__m512i; 5]) -> __m512i {
    /// The position of register 4's parity.
    const FIFTH: u8 = 0b1_0000;
    // Positions 0 and 1 of each 128-bit block: two lanes of register 0 (or
    // 2) and two of register 1 (or 3), added.
    let halve = |a, b| _mm512_xor_si512(_mm512_unpacklo_epi64(a, b), _mm512_unpackhi_epi64(a, b));
    let (first, second) = (halve(s[0], s[1]), halve(s[2], s[3]));
    // Of register 4, positions 0, 2 and 4.
    let fifth = _mm512_xor_si512(s[4], _mm512_unpackhi_epi64(s[4], s[4]));
    // Block i of both, and position 2i of register 4, for i = 0, 1, 2.
    let pair = |positions| _mm512_permutex2var_epi64(first, vector(positions), second);
    let fourth = |positions| _mm512_permutexvar_epi64(vector(positions), fifth);
    let block0 = _mm512_mask_blend_epi64(
        FIFTH,
        pair([0, 1, 8, 9, 7, 7, 7, 7]),
        fourth([7, 7, 7, 7, 0, 7, 7, 7]),
    );
    let block1 = _mm512_mask_blend_epi64(
        FIFTH,
        pair([2, 3, 10, 11, 7, 7, 7, 7]),
        fourth([7, 7, 7, 7, 2, 7, 7, 7]),
    );
    let block2 = _mm512_mask_blend_epi64(FIFTH, pair([4, 5, 12, 13, 7, 7, 7, 7]), fifth);
    _mm512_ternarylogic_epi64::<XOR3>(block0, block1, block2)
}

#[target_feature(enable = "avx512f")]
fn absorb_avx512<const RATE: usize>(state: &mut [u64; 25], blocks: &[[u8; RATE]]) {
    let (planes, []) = state.as_chunks_mut::<5>() else {
        unreachable!("25 lanes are five planes");
    };
    let mut s: [__m512i; 5] = each!(|y: usize| load(&planes[y]));
    for block in blocks {
        s = each!(|y: usize| _mm512_xor_si512(s[y], load_block(block, y)));
        for constants in ROUND_CONSTANTS.as_chunks::<6>().0 {
            {
                const T: Columns = ROUND_0;
                // `T.settle` turns by nothing in this round.
                let t = theta_rho!(s, T);
                let t = turn_each!(t, T.align);
                s = chi_iota!(t, T.next, constants[0]);
            }
            {
                const T: Sideways = ROUND_1;
                let parity = parity_of_each(&s);
                let natural = turn(1);
                let left = _mm512_permutexvar_epi64(vector(natural), parity);
                let right = _mm512_permutexvar_epi64(vector(turn(4)), parity);
                let mix = _mm512_xor_si512(left, _mm512_rol_epi64::<1>(right));
                let t = each!(|x: usize| {
                    let at = x as u64;
                    let mix = _mm512_permutexvar_epi64(vector([at, at, at, at, at, 7, 7, 7]), mix);
                    let sum = _mm512_xor_si512(s[x], mix);
                    _mm512_rolv_epi64(sum, vector(T.rho[x]))
                });
                let t = turn_each!(t, T.align);
                let t = chi_iota!(t, T.next, constants[1]);
                s = turn_each!(t, T.settle);
            }
            macro_rules! skewed {
                ($round:ident, $constant:expr) => {
                    const T: Columns = $round;
                    let t = theta_rho!(s, T);
                    let t = turn_each!(t, T.align);
                    let t = chi_iota!(t, T.next, $constant);
                    s = turn_each!(t, T.settle);
                };
            }
            {
                skewed!(ROUND_2, constants[2]);
            }
            {
                skewed!(ROUND_3, constants[3]);
            }
            {
                skewed!(ROUND_4, constants[4]);
            }
            {
                const T: Rows = ROUND_5;
                let t = theta_rho!(s, T);
                s = each!(|y: usize| {
                    let ahead = |by: usize| {
                        _mm512_permutexvar_epi64(vector(T.turns[y][by]), t[T.register[y]])
                    };
                    _mm512_ternarylogic_epi64::<CHI>(ahead(0), ahead(1), ahead(2))
                });
                s[0] = _mm512_xor_si512(s[0], _mm512_maskz_set1_epi64(1, constants[5] as i64));
            }
        }
    }
    for (plane, value) in planes.iter_mut().zip(s) {
        store(plane, value);
    }
}
