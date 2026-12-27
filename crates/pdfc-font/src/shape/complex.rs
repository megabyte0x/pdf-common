//! Script-specific preparation for horizontal shaping.
use super::buffer::MASK_GLOBAL;
use super::indic::{MASK_BLWF, MASK_HALF, MASK_PSTF, MASK_RPHF};
use super::{Info, Tag, unicode};

/// Script of a single logical run in [`crate::Font::layout_complex`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComplexScript {
    /// Use normal script detection and left-to-right positioning.
    Default,
    /// Contextual joining in logical order, with right-to-left placement.
    Arabic,
    /// Right-to-left placement and Hebrew features.
    Hebrew,
    /// Devanagari, preferring dev2 over deva.
    Devanagari,
    /// Bengali, preferring bng2 over beng.
    Bengali,
    /// Gujarati, preferring gjr2 over gujr.
    Gujarati,
    /// Gurmukhi, preferring gur2 over guru.
    Gurmukhi,
}

impl ComplexScript {
    pub(super) fn tags(self, text: &str) -> &'static [Tag] {
        const AR: &[Tag] = &[Tag(*b"arab")];
        const HE: &[Tag] = &[Tag(*b"hebr")];
        const DE: &[Tag] = &[Tag(*b"dev2"), Tag(*b"deva")];
        const BE: &[Tag] = &[Tag(*b"bng2"), Tag(*b"beng")];
        const GU: &[Tag] = &[Tag(*b"gjr2"), Tag(*b"gujr")];
        const PA: &[Tag] = &[Tag(*b"gur2"), Tag(*b"guru")];
        match self {
            Self::Arabic => AR,
            Self::Hebrew => HE,
            Self::Devanagari => DE,
            Self::Bengali => BE,
            Self::Gujarati => GU,
            Self::Gurmukhi => PA,
            Self::Default => unicode::detect_script(text).tags(),
        }
    }

    pub(super) fn block(self) -> Option<u32> {
        match self {
            Self::Devanagari => Some(0x900),
            Self::Bengali => Some(0x980),
            Self::Gujarati => Some(0xa80),
            Self::Gurmukhi => Some(0xa00),
            _ => None,
        }
    }

    /// Script-specific glyph properties: Arabic joining forms, Indic
    /// syllable clusters, reph and pre-base matra forms.
    pub(super) fn prepare_infos(self, infos: &mut [Info]) {
        if self == Self::Arabic {
            joining(infos);
        } else if self != Self::Devanagari
            && let Some(base) = self.block()
        {
            indic(infos, base);
        }
    }

    /// Script-specific feature stages; depends on the script alone, so the
    /// lookup plans built from the list can be cached.
    pub(super) fn prepare_features(self, list: &mut Vec<(Tag, u32, u8, u8)>) {
        if self == Self::Arabic {
            for f in &mut *list {
                if f.2 != 0 {
                    f.2 = match &f.0.0 {
                        b"ccmp" | b"locl" => 1,
                        b"rlig" => 6,
                        b"calt" => 7,
                        _ => 8,
                    };
                }
            }
            for (stage, tag) in [(2, b"isol"), (3, b"fina"), (4, b"medi"), (5, b"init")] {
                list.push((Tag(*tag), 1, stage, MASK_GLOBAL));
            }
        } else if self == Self::Devanagari {
            for f in &mut *list {
                if f.2 == 1 && !matches!(&f.0.0, b"ccmp" | b"locl") {
                    f.2 = 15;
                }
            }
            for (stage, tag, mask) in [
                (2, b"nukt", MASK_GLOBAL),
                (3, b"akhn", MASK_GLOBAL),
                (4, b"rphf", MASK_RPHF),
                (5, b"rkrf", MASK_GLOBAL),
                (6, b"blwf", MASK_BLWF),
                (7, b"half", MASK_HALF),
                (8, b"pstf", MASK_PSTF),
                (9, b"vatu", MASK_GLOBAL),
                (10, b"cjct", MASK_GLOBAL),
            ] {
                list.push((Tag(*tag), 1, stage, mask));
            }
            for tag in [b"pres", b"abvs", b"blws", b"psts", b"haln"] {
                list.push((Tag(*tag), 1, 14, MASK_GLOBAL));
            }
        } else if self.block().is_some() {
            list.push((Tag(*b"init"), 1, 13, MASK_GLOBAL));
            for f in &mut *list {
                if f.2 == 1 && !matches!(&f.0.0, b"ccmp" | b"locl") {
                    f.2 = 15;
                }
            }
            for (stage, tag) in [
                b"nukt", b"akhn", b"rphf", b"rkrf", b"pref", b"blwf", b"half", b"abvf", b"pstf",
                b"vatu", b"cjct",
            ]
            .into_iter()
            .enumerate()
            {
                list.push((Tag(*tag), 1, stage as u8 + 2, MASK_GLOBAL));
            }
            for tag in [b"pres", b"abvs", b"blws", b"psts", b"haln"] {
                list.push((Tag(*tag), 1, 14, MASK_GLOBAL));
            }
        }
    }
}

fn joining(infos: &mut [Info]) {
    let mut prev: Option<usize> = None;
    for i in 0..infos.len() {
        let cp = infos[i].codepoint;
        if unicode::is_nonspacing_mark(cp) || cp == 0x61c {
            continue;
        }
        let dual = match cp {
            0x622..=0x625
            | 0x627
            | 0x629
            | 0x62f..=0x632
            | 0x648
            | 0x671..=0x673
            | 0x675..=0x677
            | 0x688..=0x699
            | 0x6c0
            | 0x6c3..=0x6cb
            | 0x6cd
            | 0x6cf
            | 0x6d2..=0x6d3
            | 0x6d5
            | 0x6ee..=0x6ef => false,
            0x620
            | 0x626..=0x63f
            | 0x640..=0x647
            | 0x649..=0x64a
            | 0x66e..=0x66f
            | 0x678..=0x687
            | 0x69a..=0x6bf
            | 0x6c1..=0x6c2
            | 0x6cc
            | 0x6ce
            | 0x6d0..=0x6d1
            | 0x6fa..=0x6fc
            | 0x6ff
            | 0x200d => true,
            _ => {
                prev = None;
                continue;
            }
        };
        if let Some(j) = prev {
            infos[j].form = if infos[j].form == 3 { 4 } else { 5 };
            infos[i].form = 3;
        } else {
            infos[i].form = 2;
        }
        prev = dual.then_some(i);
    }
}

fn indic(infos: &mut [Info], base: u32) {
    let mut start = 0;
    while start < infos.len() {
        let mut end = start + 1;
        let mut linked = false;
        while let Some(g) = infos.get(end) {
            let c = g.codepoint;
            if c == base + 0x4d {
                linked = true;
            } else if linked && (base + 0x15..=base + 0x39).contains(&c) {
                linked = false;
            } else if !unicode::is_mark(c) && c != unicode::ZWJ {
                break;
            }
            end += 1;
        }
        let initial = start == 0 || !(base..base + 128).contains(&infos[start - 1].codepoint);
        let s = &mut infos[start..end];
        // Gurmukhi (U+0A00..U+0A7F) has no Reph form in OpenType.
        let reph = base != 0xa00
            && s.len() >= 3
            && s[0].codepoint == base + 0x30
            && s[1].codepoint == base + 0x4d
            && (base + 0x15..=base + 0x39).contains(&s[2].codepoint);
        if reph {
            s[0].form = 4;
        }
        let cluster = s[0].cluster;
        for g in &mut *s {
            g.cluster = cluster;
        }
        let first = if reph { 2 } else { 0 };
        if let Some(at) = s.iter().position(|g| {
            g.codepoint == base + 0x3f || (base == 0x980 && matches!(g.codepoint, 0x9c7 | 0x9c8))
        }) && at > first
        {
            s[first..=at].rotate_right(1);
            if initial {
                s[first].form = 13;
            }
        }
        start = end;
    }
}

pub(super) fn move_reph(infos: &mut [Info]) {
    for s in infos.chunk_by_mut(|a, b| a.cluster == b.cluster) {
        if s.len() > 1 && s[0].form == 4 && s[0].flags & super::LIGATED != 0 {
            let end = s.iter().rposition(|g| !g.is_mark()).unwrap_or(0);
            s[..=end].rotate_left(1);
        }
    }
}
