//! Devanagari syllable segmentation and reordering (Microsoft "Developing
//! OpenType Fonts for Devanagari Script" and Unicode Indic categories).

use std::ops::Range;

use super::buffer::{IS_ZWJ, IS_ZWNJ, Info, LIGATED, PRE_BASE_MOVED};
use crate::tag::Tag;

/// Maximum code points in one Devanagari syllable before splitting.
pub(super) const SYLLABLE_CHARS_MAX: usize = 64;

/// Feature mask bit for Devanagari `rphf`.
pub(super) const MASK_RPHF: u8 = 1 << 0;
/// Feature mask bit for Devanagari `half`.
pub(super) const MASK_HALF: u8 = 1 << 1;
/// Feature mask bit for Devanagari `blwf`.
pub(super) const MASK_BLWF: u8 = 1 << 2;
/// Feature mask bit for Devanagari `pstf`.
pub(super) const MASK_PSTF: u8 = 1 << 3;

/// `Info::form` tag marking the syllable's base glyph for Devanagari.
pub(super) const FORM_BASE: u8 = 1;

/// Probes whether a single OpenType feature would substitute a short glyph
/// sequence (at most 3 glyphs).
pub(super) trait WouldSubstitute {
    fn would(&mut self, feature: Tag, glyphs: &[u16]) -> bool;
}

/// Devanagari syllabic category for a code point.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cat {
    Consonant,
    Ra,
    Vowel,
    Nukta,
    Halant,
    Matra,
    SyllableModifier,
    Vedic,
    Placeholder,
    Zwj,
    Zwnj,
    Other,
}

impl Cat {
    #[inline]
    pub(super) fn is_consonant(self) -> bool {
        matches!(self, Self::Consonant | Self::Ra)
    }
}

/// Positional category of a Devanagari vowel matra.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pos {
    PreBase = 0,
    Above = 1,
    Below = 2,
    Post = 3,
}

/// Kind of syllable produced by [`syllables`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Consonant,
    Vowel,
    Standalone,
    Broken,
    Other,
}

/// Classifies a Unicode scalar value for Devanagari shaping.
pub(super) fn cat(cp: u32) -> Cat {
    match cp {
        0x0930 => Cat::Ra,
        0x0915..=0x092F | 0x0931..=0x0939 | 0x0958..=0x095F | 0x0978..=0x097F => Cat::Consonant,
        0x0904..=0x0914 | 0x0960..=0x0961 | 0x0972..=0x0977 => Cat::Vowel,
        0x093C => Cat::Nukta,
        0x094D => Cat::Halant,
        0x093A..=0x093B | 0x093E..=0x094C | 0x094E..=0x094F | 0x0955..=0x0957 | 0x0962..=0x0963 => {
            Cat::Matra
        }
        0x0900..=0x0903 => Cat::SyllableModifier,
        0x0951..=0x0954 => Cat::Vedic,
        0x00A0 | 0x25CC => Cat::Placeholder,
        0x200D => Cat::Zwj,
        0x200C => Cat::Zwnj,
        _ => Cat::Other,
    }
}

/// Visual position of a Devanagari matra code point, if it is a matra.
pub(super) fn matra_pos(cp: u32) -> Option<Pos> {
    match cp {
        0x093F | 0x094E => Some(Pos::PreBase),
        0x093A | 0x0945..=0x0948 | 0x0955 => Some(Pos::Above),
        0x0941..=0x0944 | 0x0956..=0x0957 | 0x0962..=0x0963 => Some(Pos::Below),
        0x093B | 0x093E | 0x0940 | 0x0949..=0x094C | 0x094F => Some(Pos::Post),
        _ => None,
    }
}

#[inline]
fn cat_at(len: usize, cp_at: &impl Fn(usize) -> u32, i: usize) -> Option<Cat> {
    (i < len).then(|| cat(cp_at(i)))
}

#[inline]
fn eat_cn(len: usize, cp_at: &impl Fn(usize) -> u32, i: usize) -> Option<usize> {
    if cat_at(len, cp_at, i).is_some_and(Cat::is_consonant) {
        let j = i + 1;
        if cat_at(len, cp_at, j) == Some(Cat::Nukta) {
            Some(j + 1)
        } else {
            Some(j)
        }
    } else {
        None
    }
}

#[inline]
fn eat_hz(len: usize, cp_at: &impl Fn(usize) -> u32, i: usize) -> Option<usize> {
    match cat_at(len, cp_at, i) {
        Some(Cat::Halant) => {
            if matches!(cat_at(len, cp_at, i + 1), Some(Cat::Zwj | Cat::Zwnj)) {
                Some(i + 2)
            } else {
                Some(i + 1)
            }
        }
        Some(Cat::Zwj | Cat::Zwnj) if cat_at(len, cp_at, i + 1) == Some(Cat::Halant) => Some(i + 2),
        _ => None,
    }
}

#[inline]
fn eat_matra_group(len: usize, cp_at: &impl Fn(usize) -> u32, mut i: usize) -> usize {
    let mut seen_pos = 0u8;
    while cat_at(len, cp_at, i) == Some(Cat::Matra) {
        let bit = matra_pos(cp_at(i)).map_or(0, |p| 1u8 << (p as u8));
        if seen_pos & bit != 0 {
            break;
        }
        seen_pos |= bit;
        i += 1;
        if cat_at(len, cp_at, i) == Some(Cat::Nukta) {
            i += 1;
        }
        if cat_at(len, cp_at, i) == Some(Cat::Halant) {
            i += 1;
        }
    }
    i
}

#[inline]
fn eat_tail_modifiers(len: usize, cp_at: &impl Fn(usize) -> u32, mut i: usize) -> usize {
    while cat_at(len, cp_at, i) == Some(Cat::SyllableModifier) {
        i += 1;
    }
    while cat_at(len, cp_at, i) == Some(Cat::Vedic) {
        i += 1;
    }
    i
}

/// Partitions a sequence of `len` code points (accessed via `cp_at`) into
/// Devanagari syllables, splitting any syllable longer than
/// [`SYLLABLE_CHARS_MAX`] code points.
pub(super) fn syllables_by(len: usize, cp_at: impl Fn(usize) -> u32) -> Vec<(Range<usize>, Kind)> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < len {
        let (mut end, kind) = match cat(cp_at(start)) {
            Cat::Consonant | Cat::Ra => {
                let mut i = eat_cn(len, &cp_at, start).unwrap_or(start + 1);
                while let Some(after_hz) = eat_hz(len, &cp_at, i) {
                    if let Some(after_cn) = eat_cn(len, &cp_at, after_hz) {
                        i = after_cn;
                    } else {
                        break;
                    }
                }
                if let Some(after_hz) = eat_hz(len, &cp_at, i) {
                    i = after_hz;
                } else {
                    i = eat_matra_group(len, &cp_at, i);
                    if cat_at(len, &cp_at, i) == Some(Cat::Halant) {
                        i += 1;
                        if cat_at(len, &cp_at, i) == Some(Cat::Zwnj) {
                            i += 1;
                        }
                    }
                }
                i = eat_tail_modifiers(len, &cp_at, i);
                (i, Kind::Consonant)
            }
            Cat::Vowel => {
                let mut i = start + 1;
                if cat_at(len, &cp_at, i) == Some(Cat::Nukta) {
                    i += 1;
                }
                loop {
                    let j = if cat_at(len, &cp_at, i) == Some(Cat::Zwj) {
                        i + 1
                    } else {
                        i
                    };
                    if cat_at(len, &cp_at, j) == Some(Cat::Halant)
                        && let Some(after_cn) = eat_cn(len, &cp_at, j + 1)
                    {
                        i = after_cn;
                    } else {
                        break;
                    }
                }
                i = eat_matra_group(len, &cp_at, i);
                i = eat_tail_modifiers(len, &cp_at, i);
                (i, Kind::Vowel)
            }
            Cat::Placeholder => {
                let mut i = start + 1;
                if cat_at(len, &cp_at, i) == Some(Cat::Nukta) {
                    i += 1;
                }
                while cat_at(len, &cp_at, i) == Some(Cat::Halant)
                    && let Some(after_cn) = eat_cn(len, &cp_at, i + 1)
                {
                    i = after_cn;
                }
                i = eat_matra_group(len, &cp_at, i);
                i = eat_tail_modifiers(len, &cp_at, i);
                (i, Kind::Standalone)
            }
            Cat::Nukta
            | Cat::Halant
            | Cat::Matra
            | Cat::SyllableModifier
            | Cat::Vedic
            | Cat::Zwj
            | Cat::Zwnj => {
                let mut i = start;
                if cat_at(len, &cp_at, i) == Some(Cat::Nukta) {
                    i += 1;
                }
                while cat_at(len, &cp_at, i) == Some(Cat::Halant)
                    && let Some(after_cn) = eat_cn(len, &cp_at, i + 1)
                {
                    i = after_cn;
                }
                if let Some(after_hz) = eat_hz(len, &cp_at, i) {
                    i = after_hz;
                }
                i = eat_matra_group(len, &cp_at, i);
                i = eat_tail_modifiers(len, &cp_at, i);
                if i == start {
                    i = start + 1;
                }
                (i, Kind::Broken)
            }
            Cat::Other => (start + 1, Kind::Other),
        };
        end = end.min(start + SYLLABLE_CHARS_MAX);
        debug_assert!(end > start);
        out.push((start..end, kind));
        start = end;
    }
    out
}

/// Partitions `cps` into Devanagari syllables, splitting any syllable
/// longer than [`SYLLABLE_CHARS_MAX`] code points.
#[cfg(test)]
pub(super) fn syllables(cps: &[u32]) -> Vec<(Range<usize>, Kind)> {
    syllables_by(cps.len(), |i| cps[i])
}

/// Merges clusters of `s[start..end]` (extending over neighbours that share a
/// cluster with either endpoint) to the smallest cluster in the span.
fn merge_clusters(s: &mut [Info], mut start: usize, mut end: usize) {
    if end <= start + 1 || end > s.len() {
        return;
    }
    let cluster = s[start..end].iter().map(|g| g.cluster).min().unwrap_or(0);
    let end_cluster = s[end - 1].cluster;
    while end < s.len() && s[end].cluster == end_cluster {
        end += 1;
    }
    let start_cluster = s[start].cluster;
    while start > 0 && s[start - 1].cluster == start_cluster {
        start -= 1;
    }
    for g in &mut s[start..end] {
        g.cluster = cluster;
    }
}

/// Performs Devanagari initial reordering and assigns per-glyph feature masks
/// (`rphf`, `half`, `blwf`, `pstf`) before GSUB runs.
pub(super) fn initial_reorder(
    infos: &mut [Info],
    syllables: &[(Range<usize>, Kind)],
    ws: &mut impl WouldSubstitute,
) {
    let rphf = Tag::new(b"rphf");
    let blwf = Tag::new(b"blwf");
    let pstf = Tag::new(b"pstf");
    let mut cats_buf = [Cat::Other; SYLLABLE_CHARS_MAX + 1];

    for (range, kind) in syllables {
        if !matches!(kind, Kind::Consonant | Kind::Vowel | Kind::Standalone) {
            continue;
        }
        let s = &mut infos[range.clone()];
        let len = s.len();
        if len == 0 || len > cats_buf.len() {
            continue;
        }
        let cats = &mut cats_buf[..len];
        for (dst, info) in cats.iter_mut().zip(s.iter()) {
            *dst = cat(info.codepoint);
        }

        // 1. Reph detection: Ra + Halant at start, >2 code points, 3rd not ZWJ/ZWNJ,
        //    and font's `rphf` would substitute [ra, halant].
        let reph = *kind == Kind::Consonant
            && len > 2
            && cats[0] == Cat::Ra
            && cats[1] == Cat::Halant
            && !matches!(cats[2], Cat::Zwj | Cat::Zwnj)
            && ws.would(rphf, &[s[0].glyph, s[1].glyph]);
        let limit = if reph { 2 } else { 0 };

        // 2. Base consonant search.
        let base = if matches!(kind, Kind::Vowel | Kind::Standalone) {
            0
        } else {
            let mut found = None;
            let mut first_cons = None;
            let mut i = len;
            while i > limit {
                i -= 1;
                if cats[i].is_consonant() {
                    first_cons = Some(i);
                    let preceded_by_halant = i > limit && cats[i - 1] == Cat::Halant;
                    if preceded_by_halant {
                        let pair = [s[i - 1].glyph, s[i].glyph];
                        if ws.would(blwf, &pair) || ws.would(pstf, &pair) {
                            continue;
                        }
                    }
                    found = Some(i);
                    break;
                }
            }
            found.or(first_cons).unwrap_or(limit)
        };
        if base < len {
            s[base].form = FORM_BASE;
        }

        // 3. Per-glyph feature masks.
        if reph {
            s[0].mask |= MASK_RPHF;
            s[1].mask |= MASK_RPHF;
        }
        // Pre-base `Consonant Nukta? Halant` pairs get `MASK_HALF` unless followed by ZWNJ.
        let mut i = limit;
        while i < base {
            if cats[i].is_consonant() {
                let mut h = i + 1;
                if h < base && cats[h] == Cat::Nukta {
                    h += 1;
                }
                if h < base && cats[h] == Cat::Halant {
                    let followed_by_zwnj = h + 1 < len && cats[h + 1] == Cat::Zwnj;
                    if !followed_by_zwnj {
                        for g in &mut s[i..=h] {
                            g.mask |= MASK_HALF;
                        }
                    }
                    i = h + 1;
                    continue;
                }
            }
            i += 1;
        }
        // Explicit trailing half-form: base Nukta? Halant ZWJ at syllable end.
        if *kind == Kind::Consonant {
            let mut h = base + 1;
            if h < len && cats[h] == Cat::Nukta {
                h += 1;
            }
            if h + 1 < len && cats[h] == Cat::Halant && cats[h + 1] == Cat::Zwj {
                for g in &mut s[base..=h] {
                    g.mask |= MASK_HALF;
                }
            }
        }
        // Post-base `Halant Consonant Nukta?` pairs get `MASK_BLWF | MASK_PSTF`.
        let mut i = base + 1;
        while i < len {
            if cats[i] == Cat::Halant && i + 1 < len && cats[i + 1].is_consonant() {
                let mut end = i + 2;
                if end < len && cats[end] == Cat::Nukta {
                    end += 1;
                }
                for g in &mut s[i..end] {
                    g.mask |= MASK_BLWF | MASK_PSTF;
                }
                i = end;
                continue;
            }
            i += 1;
        }

        // 4. Move each PreBase matra (with optional following Nukta) to `limit`.
        let mut insert_at = limit;
        let mut m = limit;
        while m < len {
            if cat(s[m].codepoint) == Cat::Matra && matra_pos(s[m].codepoint) == Some(Pos::PreBase)
            {
                let mut m_end = m + 1;
                if m_end < len && cat(s[m_end].codepoint) == Cat::Nukta {
                    m_end += 1;
                }
                s[m].flags |= PRE_BASE_MOVED;
                if m > insert_at {
                    merge_clusters(s, insert_at, m_end);
                    s[insert_at..m_end].rotate_right(m_end - m);
                }
                insert_at += m_end - m;
                m = m_end;
            } else {
                m += 1;
            }
        }
    }
}

/// Performs Devanagari final reordering right before presentation forms
/// (stage 14): repositions pre-base matras past any remaining explicit halant,
/// and moves a formed Reph to its post-base position.
pub(super) fn final_reorder(infos: &mut [Info], ra_glyph: Option<u16>) {
    for s in infos.chunk_by_mut(|a, b| a.syllable == b.syllable) {
        let len = s.len();
        if len <= 1 {
            continue;
        }
        let has_reph = s[0].mask & MASK_RPHF != 0
            && (s[0].flags & LIGATED != 0 || ra_glyph.is_some_and(|g| s[0].glyph != g));
        let start = usize::from(has_reph);

        // Locate the base glyph (either still carrying FORM_BASE, or if ligated
        // with a preceding consonant, the last consonant not marked blwf/pstf).
        let base = s
            .iter()
            .position(|g| g.form == FORM_BASE)
            .or_else(|| {
                (start..len).rev().find(|&i| {
                    s[i].flags & PRE_BASE_MOVED == 0
                        && s[i].mask & (MASK_BLWF | MASK_PSTF) == 0
                        && cat(s[i].codepoint).is_consonant()
                })
            })
            .unwrap_or(start);

        // 1. Pre-base matra: move past the last remaining unligated halant
        //    between the matra and the base.
        let mut i = start;
        while i < base {
            if s[i].flags & PRE_BASE_MOVED != 0 {
                let mut m_end = i + 1;
                if m_end < base && cat(s[m_end].codepoint) == Cat::Nukta {
                    m_end += 1;
                }
                if let Some(mut halant) = (m_end..base)
                    .rev()
                    .find(|&j| s[j].codepoint == 0x094D && s[j].flags & LIGATED == 0)
                {
                    if halant + 1 < base && s[halant + 1].flags & (IS_ZWNJ | IS_ZWJ) != 0 {
                        halant += 1;
                    }
                    merge_clusters(s, i, halant + 1);
                    s[i..=halant].rotate_left(m_end - i);
                    // Don't increment `i`; inspect the glyph that shifted into `i`.
                    continue;
                }
                i = m_end;
            } else {
                i += 1;
            }
        }

        // 2. Reph: move to its post-base position if `rphf` substituted it.
        if has_reph {
            let reph_base = s
                .iter()
                .position(|g| g.form == FORM_BASE)
                .or_else(|| {
                    (1..len).rev().find(|&i| {
                        s[i].flags & PRE_BASE_MOVED == 0
                            && s[i].mask & (MASK_BLWF | MASK_PSTF) == 0
                            && cat(s[i].codepoint).is_consonant()
                    })
                })
                .unwrap_or(0);
            let target = ((reph_base + 1)..len)
                .find(|&j| {
                    let c = cat(s[j].codepoint);
                    matches!(c, Cat::SyllableModifier | Cat::Vedic)
                        || (s[j].mask & MASK_PSTF != 0 && s[j].flags & LIGATED != 0)
                })
                .unwrap_or(len);
            if target > 1 {
                merge_clusters(s, 0, target);
                s[..target].rotate_left(1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::super::buffer::MASK_GLOBAL;
    use super::*;

    struct FakeWs(HashSet<(Tag, Vec<u16>)>);

    impl WouldSubstitute for FakeWs {
        fn would(&mut self, feature: Tag, glyphs: &[u16]) -> bool {
            self.0.contains(&(feature, glyphs.to_vec()))
        }
    }

    fn make_infos(s: &str) -> (Vec<Info>, Vec<(Range<usize>, Kind)>) {
        let cps: Vec<u32> = s.chars().map(u32::from).collect();
        let syls = syllables(&cps);
        let infos = cps
            .iter()
            .map(|&cp| Info {
                glyph: cp as u16,
                codepoint: cp,
                mask: MASK_GLOBAL,
                ..Info::default()
            })
            .collect();
        (infos, syls)
    }

    fn chars_of(infos: &[Info]) -> Vec<char> {
        infos
            .iter()
            .filter_map(|i| char::from_u32(i.codepoint))
            .collect()
    }

    #[test]
    fn initial_reorder_reph_available() {
        let mut set = HashSet::new();
        set.insert((Tag::new(b"rphf"), vec![0x0930, 0x094D]));
        let mut ws = FakeWs(set);
        let (mut infos, syls) = make_infos("र्कि");
        initial_reorder(&mut infos, &syls, &mut ws);
        assert_eq!(chars_of(&infos), vec!['र', '्', 'ि', 'क']);
        assert_ne!(infos[0].mask & MASK_RPHF, 0);
        assert_ne!(infos[1].mask & MASK_RPHF, 0);
        assert_eq!(infos[2].flags & PRE_BASE_MOVED, PRE_BASE_MOVED);
        assert_eq!(infos[3].form, FORM_BASE);
    }

    #[test]
    fn initial_reorder_reph_unavailable() {
        let mut ws = FakeWs(HashSet::new());
        let (mut infos, syls) = make_infos("र्कि");
        initial_reorder(&mut infos, &syls, &mut ws);
        assert_eq!(chars_of(&infos), vec!['ि', 'र', '्', 'क']);
        assert_eq!(infos[1].mask & MASK_RPHF, 0);
        assert_ne!(infos[1].mask & MASK_HALF, 0);
        assert_ne!(infos[2].mask & MASK_HALF, 0);
        assert_eq!(infos[3].form, FORM_BASE);
    }

    #[test]
    fn initial_reorder_half_and_pre_base() {
        let mut ws = FakeWs(HashSet::new());
        let (mut infos, syls) = make_infos("स्थि");
        initial_reorder(&mut infos, &syls, &mut ws);
        assert_eq!(chars_of(&infos), vec!['ि', 'स', '्', 'थ']);
        assert_ne!(infos[1].mask & MASK_HALF, 0);
        assert_ne!(infos[2].mask & MASK_HALF, 0);
        assert_eq!(infos[3].mask & MASK_HALF, 0);
        assert_eq!(infos[3].form, FORM_BASE);
    }

    #[test]
    fn initial_reorder_blwf_rakar() {
        let mut set = HashSet::new();
        set.insert((Tag::new(b"blwf"), vec![0x094D, 0x0930]));
        let mut ws = FakeWs(set);
        let (mut infos, syls) = make_infos("क्र");
        initial_reorder(&mut infos, &syls, &mut ws);
        assert_eq!(chars_of(&infos), vec!['क', '्', 'र']);
        assert_eq!(infos[0].form, FORM_BASE);
        assert_eq!(infos[0].mask & (MASK_BLWF | MASK_PSTF), 0);
        assert_eq!(
            infos[1].mask & (MASK_BLWF | MASK_PSTF),
            MASK_BLWF | MASK_PSTF
        );
        assert_eq!(
            infos[2].mask & (MASK_BLWF | MASK_PSTF),
            MASK_BLWF | MASK_PSTF
        );
    }

    #[test]
    fn initial_reorder_zwnj_blocks_half() {
        let mut ws = FakeWs(HashSet::new());
        let (mut infos, syls) = make_infos("क्\u{200C}षि");
        initial_reorder(&mut infos, &syls, &mut ws);
        assert_eq!(chars_of(&infos), vec!['ि', 'क', '्', '\u{200C}', 'ष']);
        assert_eq!(infos[1].mask & MASK_HALF, 0);
        assert_eq!(infos[2].mask & MASK_HALF, 0);
        assert_eq!(infos[0].flags & PRE_BASE_MOVED, PRE_BASE_MOVED);
    }

    fn scan(s: &str) -> Vec<(String, Kind)> {
        let cps: Vec<u32> = s.chars().map(u32::from).collect();
        syllables(&cps)
            .into_iter()
            .map(|(r, k)| {
                let text: String = cps[r].iter().filter_map(|&c| char::from_u32(c)).collect();
                (text, k)
            })
            .collect()
    }

    #[test]
    fn basic_syllables() {
        assert_eq!(
            scan("नमस्ते"),
            vec![
                ("न".into(), Kind::Consonant),
                ("म".into(), Kind::Consonant),
                ("स्ते".into(), Kind::Consonant),
            ]
        );
        assert_eq!(
            scan("हिन्दी"),
            vec![
                ("हि".into(), Kind::Consonant),
                ("न्दी".into(), Kind::Consonant),
            ]
        );
        assert_eq!(scan("र्क"), vec![("र्क".into(), Kind::Consonant)]);
        assert_eq!(
            scan("क्\u{200C}ष"),
            vec![("क्\u{200C}ष".into(), Kind::Consonant)]
        );
        assert_eq!(
            scan("आर्द्र"),
            vec![("आ".into(), Kind::Vowel), ("र्द्र".into(), Kind::Consonant),]
        );
        assert_eq!(
            scan("१२३।"),
            vec![
                ("१".into(), Kind::Other),
                ("२".into(), Kind::Other),
                ("३".into(), Kind::Other),
                ("।".into(), Kind::Other),
            ]
        );
    }

    #[test]
    fn broken_syllables() {
        assert_eq!(scan("ि"), vec![("ि".into(), Kind::Broken)]);
        assert_eq!(scan("्"), vec![("्".into(), Kind::Broken)]);
        assert_eq!(scan("ं"), vec![("ं".into(), Kind::Broken)]);
        assert_eq!(
            scan("किि"),
            vec![("कि".into(), Kind::Consonant), ("ि".into(), Kind::Broken),]
        );
    }

    #[test]
    fn syllable_length_limit() {
        let mut s64 = "क्".repeat(31);
        s64.push('क');
        s64.push('ि');
        let cps64: Vec<u32> = s64.chars().map(u32::from).collect();
        assert_eq!(cps64.len(), SYLLABLE_CHARS_MAX);
        let res64 = syllables(&cps64);
        assert_eq!(res64, vec![(0..64, Kind::Consonant)]);

        let mut cps65 = cps64;
        cps65.push(0x0902); // anusvara
        assert_eq!(cps65.len(), SYLLABLE_CHARS_MAX + 1);
        let res65 = syllables(&cps65);
        assert_eq!(
            res65,
            vec![(0..64, Kind::Consonant), (64..65, Kind::Broken)]
        );
    }

    #[test]
    fn random_fuzz_partitions_input() {
        const ALPHABET: &[u32] = &[
            0x0915, // Consonant
            0x0930, // Ra
            0x0905, // Vowel
            0x093C, // Nukta
            0x094D, // Halant
            0x093F, // PreBase Matra
            0x093E, // Post Matra
            0x0941, // Below Matra
            0x0947, // Above Matra
            0x0902, // SyllableModifier
            0x0951, // Vedic
            0x25CC, // Placeholder
            0x200D, // ZWJ
            0x200C, // ZWNJ
            0x0966, // Other
            0x0020, // Space (Other)
        ];
        let mut state: u64 = 0xDEAD_BEEF_CAFE_BABE;
        let mut cps = Vec::with_capacity(10_000);
        for _ in 0..10_000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let idx = ((state >> 32) as usize) % ALPHABET.len();
            cps.push(ALPHABET[idx]);
        }
        let res = syllables(&cps);
        let mut cursor = 0;
        for (range, _) in res {
            assert_eq!(range.start, cursor);
            assert!(range.end > range.start);
            assert!(range.end - range.start <= SYLLABLE_CHARS_MAX);
            cursor = range.end;
        }
        assert_eq!(cursor, cps.len());
    }
}
