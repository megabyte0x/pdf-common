//! Character to glyph mapping with Unicode normalization (Unicode Standard
//! Annex #15, canonical decomposition, ordering and composition) adapted
//! to the font: a character the font lacks is decomposed when the font has
//! its parts, combining marks are put in canonical order, and a base and
//! mark are recomposed when the font has the composite.

use crate::font::Font;
use crate::shape::unicode::{self, combining_class, is_mark, is_variation_selector};

/// Longest run of combining marks that is reordered.
const REORDER_MAX: usize = 32;
/// Deepest chain of decompositions followed.
const DECOMPOSE_DEPTH_MAX: u32 = 8;

/// A character mapped to a glyph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mapped {
    pub(crate) cp: u32,
    pub(crate) cluster: u32,
    pub(crate) glyph: u16,
    /// A space character drawn with the space glyph.
    pub(crate) space_fallback: bool,
}

struct Mapper<'f, 'a> {
    font: &'f Font<'a>,
    out: Vec<Mapped>,
}

/// Code points below this are neither marks nor grapheme continuations.
const SIMPLE_CODE_POINTS_END: u32 = 0x300;

/// [`map`] of the characters of `text` with each character as its own
/// cluster at its byte offset, passed to `emit` in order, when no
/// character is a mark or grapheme continuation (so none joins another's
/// cluster and nothing is reordered or composed); false otherwise, after
/// emitting a prefix. What is emitted equals the result of [`map`] then.
pub(crate) fn map_simple(font: &Font<'_>, text: &str, mut emit: impl FnMut(Mapped)) -> bool {
    // Characters the font lacks are decomposed or replaced through here.
    let mut fallback = Mapper {
        font,
        out: Vec::new(),
    };
    for (offset, c) in text.char_indices() {
        let cp = u32::from(c);
        if cp >= SIMPLE_CODE_POINTS_END && unicode::is_continuation(cp) {
            return false;
        }
        debug_assert!(!is_mark(cp) && !unicode::is_continuation(cp));
        if let Some(glyph) = font.glyph_for_char(c) {
            emit(Mapped {
                cp,
                cluster: offset as u32,
                glyph: glyph.0,
                space_fallback: false,
            });
        } else {
            fallback.map_char(cp, offset as u32);
            fallback.out.drain(..).for_each(&mut emit);
        }
    }
    true
}

impl Mapper<'_, '_> {
    fn nominal(&self, cp: u32) -> Option<u16> {
        char::from_u32(cp)
            .and_then(|c| self.font.glyph_for_char(c))
            .map(|g| g.0)
    }

    fn push(&mut self, cp: u32, cluster: u32, glyph: u16) {
        self.out.push(Mapped {
            cp,
            cluster,
            glyph,
            space_fallback: false,
        });
    }

    /// Maps one character, decomposing it when the font lacks it.
    fn map_char(&mut self, cp: u32, cluster: u32) {
        if let Some(g) = self.nominal(cp) {
            self.push(cp, cluster, g);
            return;
        }
        if self.decompose(cp, cluster, DECOMPOSE_DEPTH_MAX) > 0 {
            return;
        }
        if unicode::space_kind(cp).is_some()
            && let Some(space) = self.nominal(0x20)
        {
            self.out.push(Mapped {
                cp,
                cluster,
                glyph: space,
                space_fallback: true,
            });
            return;
        }
        let glyph = if cp == 0x2011 {
            self.nominal(0x2010).unwrap_or(0)
        } else {
            0
        };
        self.push(cp, cluster, glyph);
    }

    /// Outputs the shortest decomposition of `ab` the font can draw;
    /// returns the number of characters output (0: none).
    fn decompose(&mut self, ab: u32, cluster: u32, depth: u32) -> usize {
        let Some((a, b)) = unicode::decompose(ab) else {
            return 0;
        };
        let b_glyph = if b == 0 {
            None
        } else {
            match self.nominal(b) {
                Some(g) => Some(g),
                None => return 0,
            }
        };
        let mut done = if let Some(g) = self.nominal(a) {
            self.push(a, cluster, g);
            1
        } else if depth > 0 {
            self.decompose(a, cluster, depth - 1)
        } else {
            0
        };
        if done == 0 {
            return 0;
        }
        if let Some(g) = b_glyph {
            self.push(b, cluster, g);
            done += 1;
        }
        done
    }

    /// Maps a base and its marks when they contain a variation selector:
    /// a variation sequence the font maps becomes one glyph.
    fn map_variation_cluster(&mut self, input: &[(u32, u32)]) {
        let mut k = 0;
        while k + 1 < input.len() {
            let (cp, cluster) = input[k];
            let (next, _) = input[k + 1];
            if !is_variation_selector(next) {
                self.push(cp, cluster, self.nominal(cp).unwrap_or(0));
                k += 1;
                continue;
            }
            let variant = char::from_u32(cp)
                .zip(char::from_u32(next))
                .and_then(|(c, vs)| self.font.glyph_variant(c, vs));
            if let Some(g) = variant {
                self.push(cp, cluster, g.0);
            } else {
                self.push(cp, cluster, self.nominal(cp).unwrap_or(0));
                self.push(next, cluster, self.nominal(next).unwrap_or(0));
            }
            k += 2;
            while k < input.len() && is_variation_selector(input[k].0) {
                let (vs, c) = input[k];
                self.push(vs, c, self.nominal(vs).unwrap_or(0));
                k += 1;
            }
        }
        if let Some(&(cp, cluster)) = input.get(k) {
            self.push(cp, cluster, self.nominal(cp).unwrap_or(0));
        }
    }
}

/// The combining class that ordering and composition look at.
fn class(cp: u32) -> u8 {
    if is_mark(cp) { combining_class(cp) } else { 0 }
}

/// Maps `chars` (code point, cluster) to glyphs.
pub(crate) fn map(font: &Font<'_>, chars: &[(u32, u32)], compose: bool) -> Vec<Mapped> {
    let mut m = Mapper {
        font,
        out: Vec::with_capacity(chars.len()),
    };
    let mut all_simple = true;
    let mut i = 0;
    while i < chars.len() {
        let mut end = i + 1;
        while end < chars.len() && is_mark(chars[end].0) {
            end += 1;
        }
        if end - i == 1 {
            m.map_char(chars[i].0, chars[i].1);
        } else {
            all_simple = false;
            let cluster = &chars[i..end];
            if cluster.iter().any(|c| is_variation_selector(c.0)) {
                m.map_variation_cluster(cluster);
            } else {
                for &(cp, cl) in cluster {
                    m.map_char(cp, cl);
                }
            }
        }
        i = end;
    }
    let mut out = m.out;
    if all_simple {
        return out;
    }
    reorder_marks(&mut out);
    if !compose {
        return out;
    }
    let mut m = Mapper { font, out };
    recompose(&mut m);
    m.out
}

/// Sorts each run of marks by combining class (stable).
fn reorder_marks(out: &mut [Mapped]) {
    let mut i = 0;
    while i < out.len() {
        if class(out[i].cp) == 0 {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < out.len() && class(out[end].cp) != 0 {
            end += 1;
        }
        if end - i <= REORDER_MAX {
            out[i..end].sort_by_key(|m| class(m.cp));
        }
        i = end;
    }
}

/// Composes marks into the preceding starter in place when the font has the
/// composite and nothing between them blocks it.
fn recompose(m: &mut Mapper<'_, '_>) {
    if m.out.len() <= 1 {
        return;
    }
    let len = m.out.len();
    let mut write = 1usize;
    let mut starter = 0usize;
    for read in 1..len {
        let cur = m.out[read];
        if is_mark(cur.cp) {
            let unblocked = starter == write - 1 || class(m.out[write - 1].cp) < class(cur.cp);
            if unblocked
                && let Some((c, g)) = unicode::compose(m.out[starter].cp, cur.cp)
                    .and_then(|c| Some((c, m.nominal(c)?)))
            {
                let cluster = m.out[starter..write]
                    .iter()
                    .map(|r| r.cluster)
                    .fold(cur.cluster, u32::min);
                for r in &mut m.out[starter..write] {
                    r.cluster = cluster;
                }
                let s = &mut m.out[starter];
                s.cp = c;
                s.glyph = g;
                s.space_fallback = false;
                continue;
            }
        }
        m.out[write] = cur;
        if class(cur.cp) == 0 {
            starter = write;
        }
        write += 1;
    }
    m.out.truncate(write);
}
