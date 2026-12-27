//! The glyph buffer used while applying lookups, and the "skipping"
//! iteration that finds the next or previous glyph a lookup considers.

use crate::tables::gdef::{Gdef, props};
use crate::tables::layout::{GlyphSet, flag};

/// Info flag: the glyph came from a default-ignorable character.
pub(crate) const IGNORABLE: u8 = 0x01;
/// Info flag: ZERO WIDTH JOINER.
pub(crate) const IS_ZWJ: u8 = 0x02;
/// Info flag: ZERO WIDTH NON-JOINER.
pub(crate) const IS_ZWNJ: u8 = 0x04;
/// Info flag: an ignorable that substitution must still see (combining
/// grapheme joiner, Mongolian free variation selectors, tags).
pub(crate) const HIDDEN: u8 = 0x08;
/// Info flag: the glyph is a ligature formed by GSUB.
pub(crate) const LIGATED: u8 = 0x10;
/// Info flag: pre-base Devanagari matra moved during initial reordering.
pub(crate) const PRE_BASE_MOVED: u8 = 0x40;
/// Feature mask bit: global features apply to every glyph.
pub(crate) const MASK_GLOBAL: u8 = 1 << 7;

/// One glyph and what layout knows about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Info {
    /// Glyph id.
    pub(crate) glyph: u16,
    pub(crate) form: u8,
    pub(crate) component: Option<u16>,
    /// Class bits and mark attachment class (see [`props`]).
    pub(crate) props: u16,
    /// Byte offset of the character the glyph came from.
    pub(crate) cluster: u32,
    /// The character (for glyphs produced by substitution, the character
    /// of the first input glyph).
    pub(crate) codepoint: u32,
    /// Feature mask bits; [`MASK_GLOBAL`] is set on every glyph.
    pub(crate) mask: u8,
    /// Syllable serial for complex scripts (adjacent syllables differ).
    pub(crate) syllable: u8,
    /// [`IGNORABLE`], [`IS_ZWJ`], [`IS_ZWNJ`].
    pub(crate) flags: u8,
}

impl Default for Info {
    fn default() -> Self {
        Self {
            glyph: 0,
            form: 0,
            component: None,
            props: 0,
            cluster: 0,
            codepoint: 0,
            mask: MASK_GLOBAL,
            syllable: 0,
            flags: 0,
        }
    }
}

impl Info {
    #[inline(always)]
    pub(crate) fn is_mark(&self) -> bool {
        self.props & props::MARK != 0
    }

    /// Whether the glyph stands for a default-ignorable character that has
    /// not been ligated.
    #[inline(always)]
    pub(crate) fn is_ignorable(&self) -> bool {
        self.flags & (IGNORABLE | LIGATED) == IGNORABLE
    }
}

/// Positions of the glyphs a match covers (logical indices).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Matched {
    pub(crate) len: usize,
    pub(crate) at: [usize; MATCH_MAX],
}

/// Longest input sequence a rule may match.
pub(crate) const MATCH_MAX: usize = 64;

impl Matched {
    pub(crate) fn new(first: usize) -> Self {
        let mut at = [0; MATCH_MAX];
        at[0] = first;
        Self { len: 1, at }
    }

    #[inline]
    pub(crate) fn push(&mut self, p: usize) -> bool {
        if self.len == MATCH_MAX {
            return false;
        }
        self.at[self.len] = p;
        self.len += 1;
        true
    }

    pub(crate) fn last(&self) -> usize {
        self.at[self.len - 1]
    }
}

/// Glyphs a lookup reads, by logical index.
pub(crate) trait Glyphs {
    /// Number of glyphs.
    fn count(&self) -> usize;
    /// Glyph at logical index `i < count()`.
    fn at(&self, i: usize) -> &Info;
}

impl Glyphs for [Info] {
    #[inline(always)]
    fn count(&self) -> usize {
        self.len()
    }
    #[inline(always)]
    fn at(&self, i: usize) -> &Info {
        &self[i]
    }
}

/// How a glyph relates to the current lookup's flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Skip {
    /// The lookup ignores this glyph.
    Yes,
    /// Default ignorable: skipped unless it matches.
    Maybe,
    /// The glyph must match.
    No,
}

/// The first glyph a forward match compares, from [`Filter::first_after`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Candidate {
    /// Its id and skip class, or None at the end of the buffer.
    pub(crate) glyph: Option<(u16, Skip)>,
    /// Glyphs visited, the candidate included.
    pub(crate) visited: usize,
}

/// Lookup flags plus what is needed to test glyphs against them.
#[derive(Clone, Copy)]
pub(crate) struct Filter<'a> {
    pub(crate) ops: &'a super::Operations,
    pub(crate) data: &'a [u8],
    pub(crate) gdef: &'a Gdef,
    pub(crate) flags: u16,
    pub(crate) mark_set: u16,
    /// ZWNJ may be skipped (positioning, or backtrack/lookahead matching).
    pub(crate) ignore_zwnj: bool,
    /// Hidden ignorables may be skipped (positioning).
    pub(crate) ignore_hidden: bool,
}

impl Filter<'_> {
    /// Whether the lookup considers `info` at all.
    #[inline(always)]
    pub(crate) fn accepts(&self, info: &Info) -> bool {
        if info.props & self.flags & flag::IGNORE_FLAGS != 0 {
            return false;
        }
        if info.props & props::MARK != 0 {
            if self.flags & flag::USE_MARK_FILTERING_SET != 0 {
                return self
                    .gdef
                    .mark_set_contains(self.data, self.mark_set, info.glyph);
            }
            if self.flags & flag::MARK_ATTACHMENT_TYPE != 0 {
                return self.flags & flag::MARK_ATTACHMENT_TYPE == info.props & 0xFF00;
            }
        }
        true
    }

    #[inline(always)]
    pub(crate) fn skip(&self, info: &Info) -> Skip {
        if !self.accepts(info) {
            return Skip::Yes;
        }
        if info.is_ignorable()
            && (self.ignore_zwnj || info.flags & IS_ZWNJ == 0)
            && (self.ignore_hidden || info.flags & HIDDEN == 0)
        {
            return Skip::Maybe;
        }
        Skip::No
    }

    /// The first glyph after `start` that the lookup does not skip, with
    /// its [`Skip`] class, and how many glyphs a forward scan visits to
    /// reach it (all those to the end when there is none).
    #[inline]
    pub(crate) fn first_after<G: Glyphs + ?Sized>(&self, glyphs: &G, start: usize) -> Candidate {
        let n = glyphs.count();
        let mut i = start;
        loop {
            i += 1;
            if i >= n {
                return Candidate {
                    glyph: None,
                    visited: i - start - 1,
                };
            }
            let info = glyphs.at(i);
            let skip = self.skip(info);
            if skip != Skip::Yes {
                return Candidate {
                    glyph: Some((info.glyph, skip)),
                    visited: i - start,
                };
            }
        }
    }

    /// Records in `m` the positions [`Filter::scan_forward`] visited when
    /// it matched: the same walk, without spending operations again.
    /// Returns false when the sequence does not match or `m` is full.
    #[inline]
    pub(crate) fn collect_forward<G: Glyphs + ?Sized>(
        &self,
        glyphs: &G,
        start: usize,
        count: usize,
        m: &mut Matched,
        mut pred: impl FnMut(usize, &Info) -> bool,
    ) -> bool {
        let mut i = start;
        let n = glyphs.count();
        for k in 1..=count {
            loop {
                i += 1;
                if i >= n {
                    return false;
                }
                let info = glyphs.at(i);
                match self.skip(info) {
                    Skip::Yes => {}
                    s => {
                        if pred(k, info) {
                            if !m.push(i) {
                                return false;
                            }
                            break;
                        }
                        if s == Skip::No {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    /// Finds `count` glyphs after `start` satisfying `pred(k, info)` for
    /// k = 1..=count, spending one operation per glyph visited; returns
    /// the position of the last glyph matched.
    #[inline]
    pub(crate) fn scan_forward<G: Glyphs + ?Sized>(
        &self,
        glyphs: &G,
        start: usize,
        count: usize,
        mut pred: impl FnMut(usize, &Info) -> bool,
    ) -> Option<usize> {
        let mut i = start;
        let n = glyphs.count();
        for k in 1..=count {
            loop {
                i += 1;
                if i >= n {
                    return None;
                }
                self.ops.spend(1).ok()?;
                let info = glyphs.at(i);
                match self.skip(info) {
                    Skip::Yes => {}
                    s => {
                        if pred(k, info) {
                            break;
                        }
                        if s == Skip::No {
                            return None;
                        }
                    }
                }
            }
        }
        Some(i)
    }

    /// Matches `count` glyphs before `start` (k = 1 is the nearest).
    #[inline]
    pub(crate) fn scan_backward<G: Glyphs + ?Sized>(
        &self,
        glyphs: &G,
        start: usize,
        count: usize,
        mut pred: impl FnMut(usize, &Info) -> bool,
    ) -> Option<usize> {
        let mut i = start;
        for k in 1..=count {
            loop {
                if i == 0 {
                    return None;
                }
                i -= 1;
                self.ops.spend(1).ok()?;
                let info = glyphs.at(i);
                match self.skip(info) {
                    Skip::Yes => {}
                    s => {
                        if pred(k, info) {
                            break;
                        }
                        if s == Skip::No {
                            return None;
                        }
                    }
                }
            }
        }
        Some(i)
    }

    /// The nearest glyph before `start` the lookup considers.
    #[inline]
    pub(crate) fn prev<G: Glyphs + ?Sized>(&self, glyphs: &G, start: usize) -> Option<usize> {
        let mut i = start;
        while i > 0 {
            i -= 1;
            self.ops.spend(1).ok()?;
            if self.skip(glyphs.at(i)) == Skip::No {
                return Some(i);
            }
        }
        None
    }

    /// [`Filter::next`] without spending: the glyph, and the number of
    /// glyphs `next` would visit (and spend one operation each) to find it.
    #[inline]
    pub(crate) fn next_counted<G: Glyphs + ?Sized>(
        &self,
        glyphs: &G,
        start: usize,
    ) -> (Option<usize>, usize) {
        let n = glyphs.count();
        let mut i = start + 1;
        while i < n {
            if self.skip(glyphs.at(i)) == Skip::No {
                return (Some(i), i - start);
            }
            i += 1;
        }
        (None, n.saturating_sub(start + 1))
    }

    /// The nearest glyph after `start` the lookup considers.
    #[inline]
    pub(crate) fn next<G: Glyphs + ?Sized>(&self, glyphs: &G, start: usize) -> Option<usize> {
        let n = glyphs.count();
        let mut i = start + 1;
        while i < n {
            self.ops.spend(1).ok()?;
            if self.skip(glyphs.at(i)) == Skip::No {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// The same filter for backtrack and lookahead matching.
    pub(crate) fn for_context(self) -> Self {
        Self {
            ignore_zwnj: true,
            ..self
        }
    }
}

/// The substitution buffer: glyphs already processed by the current lookup
/// pass (`out`, or `info[..idx]` while nothing changed length) followed by
/// the unprocessed glyphs `info[idx..]`. Logical index `i` addresses that
/// concatenation.
#[derive(Debug, Default)]
pub(crate) struct SubstBuffer {
    pub(crate) info: Vec<Info>,
    out: Vec<Info>,
    pub(crate) idx: usize,
    separate: bool,
}

impl Glyphs for SubstBuffer {
    #[inline(always)]
    fn count(&self) -> usize {
        self.out_len() + (self.info.len() - self.idx)
    }

    #[inline(always)]
    fn at(&self, i: usize) -> &Info {
        let out_len = self.out_len();
        if i < out_len {
            if self.separate {
                &self.out[i]
            } else {
                &self.info[i]
            }
        } else {
            &self.info[self.idx + (i - out_len)]
        }
    }
}

impl SubstBuffer {
    pub(crate) fn new(info: Vec<Info>) -> Self {
        Self {
            info,
            out: Vec::new(),
            idx: 0,
            separate: false,
        }
    }

    /// Logical index of the cursor.
    #[inline(always)]
    pub(crate) fn out_len(&self) -> usize {
        if self.separate {
            self.out.len()
        } else {
            self.idx
        }
    }

    /// Starts a lookup pass.
    pub(crate) fn start_pass(&mut self) {
        self.idx = 0;
        self.separate = false;
        self.out.clear();
    }

    /// Ends a lookup pass, making the output the new input.
    pub(crate) fn finish_pass(&mut self) {
        if self.separate {
            self.out.extend_from_slice(&self.info[self.idx..]);
            std::mem::swap(&mut self.info, &mut self.out);
            self.out.clear();
            self.separate = false;
        }
        self.idx = 0;
    }

    /// Whether unprocessed glyphs remain.
    #[inline(always)]
    pub(crate) fn has_current(&self) -> bool {
        self.idx < self.info.len()
    }

    /// The glyph under the cursor.
    #[inline(always)]
    pub(crate) fn cur(&self) -> &Info {
        &self.info[self.idx]
    }

    #[inline(always)]
    pub(crate) fn cur_mut(&mut self) -> &mut Info {
        &mut self.info[self.idx]
    }

    /// Moves the glyph under the cursor to the output.
    #[inline(always)]
    pub(crate) fn next_glyph(&mut self) {
        if self.separate {
            self.out.push(self.info[self.idx]);
        }
        self.idx += 1;
    }

    /// Moves the `n` glyphs from the cursor on to the output.
    #[inline]
    pub(crate) fn next_glyphs(&mut self, n: usize) {
        let end = self.idx + n;
        debug_assert!(end <= self.info.len());
        if self.separate {
            self.out.extend_from_slice(&self.info[self.idx..end]);
        }
        self.idx = end;
    }

    /// Number of glyphs from the cursor on before one in `first` (all of
    /// them when none is).
    #[inline]
    pub(crate) fn run_outside(&self, first: &GlyphSet) -> usize {
        let rest = &self.info[self.idx..];
        rest.iter()
            .position(|g| first.contains(g.glyph))
            .unwrap_or(rest.len())
    }

    fn make_separate(&mut self) {
        if !self.separate {
            self.out.clear();
            // Room for the whole pass plus a few added glyphs, at once.
            self.out.reserve(self.info.len() + 8);
            self.out.extend_from_slice(&self.info[..self.idx]);
            self.separate = true;
        }
    }

    /// Drops the glyph under the cursor, merging its cluster into a
    /// neighbour when no other glyph keeps it.
    pub(crate) fn delete_glyph(&mut self, ops: &super::Operations) -> crate::error::Result<()> {
        self.make_separate();
        let cluster = self.info[self.idx].cluster;
        let next_same = self
            .info
            .get(self.idx + 1)
            .is_some_and(|n| n.cluster == cluster);
        let prev = self.out.last().map(|p| p.cluster);
        if !next_same && prev != Some(cluster) {
            if let Some(old) = prev {
                if cluster < old {
                    for o in self.out.iter_mut().rev().take_while(|o| o.cluster == old) {
                        ops.spend(1)?;
                        o.cluster = cluster;
                    }
                }
            } else if self.idx + 1 < self.info.len() {
                self.merge_input_clusters(self.idx, self.idx + 2, ops)?;
            }
        }
        self.idx += 1;
        Ok(())
    }

    /// Outputs `glyphs` in place of the glyph under the cursor.
    pub(crate) fn replace_with(&mut self, glyphs: impl Iterator<Item = Info>) {
        self.make_separate();
        self.out.extend(glyphs);
        self.idx += 1;
    }

    /// Gives the unprocessed glyphs `info[start..end]` one cluster (the
    /// smallest), extending over neighbours that shared a cluster with the
    /// ends, into already output glyphs if needed.
    fn merge_input_clusters(
        &mut self,
        start: usize,
        end: usize,
        ops: &super::Operations,
    ) -> crate::error::Result<()> {
        if end - start < 2 {
            return Ok(());
        }
        let mut start = start;
        let mut end = end;
        let cluster = self.info[start..end]
            .iter()
            .map(|i| i.cluster)
            .min()
            .unwrap_or(0);
        if cluster != self.info[end - 1].cluster {
            while end < self.info.len() && self.info[end - 1].cluster == self.info[end].cluster {
                ops.spend(1)?;
                end += 1;
            }
        }
        if cluster != self.info[start].cluster {
            while self.idx < start && self.info[start - 1].cluster == self.info[start].cluster {
                ops.spend(1)?;
                start -= 1;
            }
        }
        if self.idx == start && self.info[start].cluster != cluster {
            let old = self.info[start].cluster;
            let len = self.out_len();
            for i in (0..len).rev() {
                let o = if self.separate {
                    &mut self.out[i]
                } else {
                    &mut self.info[i]
                };
                if o.cluster != old {
                    break;
                }
                ops.spend(1)?;
                o.cluster = cluster;
            }
        }
        for i in &mut self.info[start..end] {
            i.cluster = cluster;
        }
        Ok(())
    }

    /// Replaces the input glyphs at logical positions `m.at[..m.len]`
    /// (the first is the cursor) by `ligature`; glyphs skipped between them
    /// follow the ligature. Clusters of the whole span merge to the
    /// smallest.
    pub(crate) fn ligate(
        &mut self,
        m: &Matched,
        ligature: Info,
        ops: &super::Operations,
    ) -> crate::error::Result<()> {
        let base = self.out_len();
        let span = m.last() - base + 1;
        self.merge_input_clusters(self.idx, self.idx + span, ops)?;
        self.make_separate();
        let mut lig = ligature;
        lig.cluster = self.info[self.idx].cluster;
        self.out.push(lig);
        let mut next_component = 1;
        for k in 1..span {
            let logical = base + k;
            if next_component < m.len && m.at[next_component] == logical {
                next_component += 1;
                continue;
            }
            let mut skipped = self.info[self.idx + k];
            skipped.component = Some((next_component - 1) as u16);
            self.out.push(skipped);
        }
        self.idx += span;
        Ok(())
    }

    /// Moves the cursor so that its logical index is `target`.
    pub(crate) fn move_to(
        &mut self,
        target: usize,
        ops: &super::Operations,
    ) -> crate::error::Result<()> {
        ops.spend(self.out_len().abs_diff(target))?;
        let out_len = self.out_len();
        if target > out_len {
            let n = (target - out_len).min(self.info.len() - self.idx);
            if self.separate {
                self.out
                    .extend_from_slice(&self.info[self.idx..self.idx + n]);
            }
            self.idx += n;
            return Ok(());
        }
        if target == out_len {
            return Ok(());
        }
        self.make_separate();
        let back = out_len - target;
        for _ in 0..back {
            let Some(g) = self.out.pop() else { break };
            if self.idx > 0 {
                self.idx -= 1;
                self.info[self.idx] = g;
            } else {
                ops.spend(self.info.len())?;
                self.info.insert(0, g);
            }
        }
        Ok(())
    }
}
