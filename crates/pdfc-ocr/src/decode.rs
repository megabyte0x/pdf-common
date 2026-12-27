//! Turning per-timestep class probabilities into characters.
//!
//! The network is trained with connectionist temporal classification
//! (A. Graves et al., ICML 2006): at each timestep it predicts one code or
//! "null"; repeated codes collapse, and nulls separate repeats. With a
//! recoder, a character is a sequence of codes, completed by walking the
//! recoder's trie.
//!
//! [`decode_beam`] runs a beam search over code prefixes in which each
//! hypothesis carries its position in the trie, so only complete, valid
//! code sequences are ever produced; it keeps the probability of every
//! hypothesis split into "ends in null" and "ends in its last code", as in
//! CTC prefix search, and merges hypotheses that reach the same prefix.

use crate::lexicon::{LexState, Lexicon};
use crate::model::recoder::{Recoder, Step};
use crate::model::unicharset::Unicharset;

/// One decoded character with the timesteps it covers.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DecodedChar {
    /// Unichar id.
    pub(crate) unichar: u32,
    /// First timestep of its first code.
    pub(crate) start: usize,
    /// One past the last timestep of its last code.
    pub(crate) end: usize,
    /// Natural log of the lowest probability among its timesteps on the
    /// best path.
    pub(crate) certainty: f32,
}

/// Probabilities below this are treated as this, to keep logs finite.
const PROBABILITY_MIN: f32 = 1e-9;
/// Classes considered per timestep by the beam search.
const TOP_CLASSES: usize = 8;
/// Classes below this probability are skipped by the beam search.
const CLASS_PROBABILITY_MIN: f32 = 1e-4;

/// Best-path decoding: the most likely class at each timestep.
pub(crate) fn decode_greedy(
    probs: &[f32],
    classes: usize,
    null: u32,
    recoder: &Recoder,
) -> Vec<DecodedChar> {
    assert!(classes > 0 && probs.len().is_multiple_of(classes));
    let path: Vec<u32> = probs
        .chunks_exact(classes)
        .map(|step| argmax(step) as u32)
        .collect();
    chars_from_path(&path, probs, classes, null, recoder)
}

/// Beam search over code sequences; `beam_width` hypotheses are kept per
/// timestep. Falls back to the greedy result when the search finds nothing
/// better.
#[cfg(test)]
pub(crate) fn decode_beam(
    probs: &[f32],
    classes: usize,
    null: u32,
    recoder: &Recoder,
    beam_width: usize,
) -> Vec<DecodedChar> {
    decode_beam_with_lexicon(probs, classes, null, recoder, beam_width, None)
}

/// Beam search over code sequences with optional lexicon-prefix scoring.
///
/// When `lexicon` is `Some`, decoded characters advance a per-hypothesis trie
/// state that rewards valid word prefixes during pruning and complete words at
/// word boundaries and end-of-line, while retaining out-of-vocabulary words.
pub(crate) fn decode_beam_with_lexicon(
    probs: &[f32],
    classes: usize,
    null: u32,
    recoder: &Recoder,
    beam_width: usize,
    lexicon: Option<(&Lexicon, &Unicharset)>,
) -> Vec<DecodedChar> {
    assert!(classes > 0 && probs.len().is_multiple_of(classes) && beam_width >= 1);
    let path = beam_path(probs, classes, null, recoder, beam_width, lexicon);
    chars_from_path(&path, probs, classes, null, recoder)
}

fn argmax(values: &[f32]) -> usize {
    let mut best = 0;
    for (i, &v) in values.iter().enumerate() {
        if v > values[best] {
            best = i;
        }
    }
    best
}

/// Groups a per-timestep path of classes into characters.
fn chars_from_path(
    path: &[u32],
    probs: &[f32],
    classes: usize,
    null: u32,
    recoder: &Recoder,
) -> Vec<DecodedChar> {
    let mut out = Vec::new();
    let mut node = 0u32;
    let mut pending_start = 0usize;
    let mut previous: Option<u32> = None;
    for (t, &code) in path.iter().enumerate() {
        let p = probs[t * classes + code as usize].max(PROBABILITY_MIN).ln();
        if code == null {
            previous = None;
            continue;
        }
        if previous == Some(code) {
            if let Some(last) = out.last_mut().filter(|_| node == 0) {
                extend(last, t, p);
            }
            continue;
        }
        previous = Some(code);
        if node == 0 {
            pending_start = t;
        }
        match recoder.step(node, code) {
            Step::Complete(unichar) => {
                out.push(DecodedChar {
                    unichar,
                    start: pending_start,
                    end: t + 1,
                    certainty: p,
                });
                node = 0;
            }
            Step::Partial(next) => node = next,
            Step::Invalid => node = 0,
        }
    }
    out
}

fn extend(c: &mut DecodedChar, t: usize, log_p: f32) {
    c.end = t + 1;
    c.certainty = c.certainty.min(log_p);
}

/// A beam hypothesis: a code prefix, its position in the recoder trie and
/// its probabilities. Prefixes and best paths live in arenas shared by all
/// hypotheses, so extending one copies nothing.
#[derive(Clone, Copy, Debug)]
struct Hypothesis {
    /// Index of the code prefix in [`Prefixes`] (0 is the empty prefix).
    prefix: u32,
    /// Trie position after the last code.
    node: u32,
    /// Log probability of the paths ending in null.
    log_null: f32,
    /// Log probability of the paths ending in the last code.
    log_code: f32,
    /// Last entry of the best single path (per-timestep classes) of this
    /// hypothesis in the path arena, used to place characters in time.
    path: u32,
    /// Log probability of that best path.
    path_score: f32,
    /// Position and accumulated bonuses in the optional lexicon trie.
    lex: LexState,
}

impl Hypothesis {
    fn total(&self) -> f32 {
        log_add(self.log_null, self.log_code)
    }

    /// Combined acoustic and lexicon score used to rank beam candidates.
    fn beam_score(&self) -> f32 {
        self.total() + self.lex.committed + self.lex.pending
    }

    /// Final score at end-of-line: only completed words lock in a word bonus.
    fn final_score(&self) -> f32 {
        self.total() + self.lex.committed + self.lex.terminal
    }
}

fn log_add(a: f32, b: f32) -> f32 {
    if a == f32::NEG_INFINITY {
        return b;
    }
    if b == f32::NEG_INFINITY {
        return a;
    }
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    hi + (lo - hi).exp().ln_1p()
}

/// The code prefixes reached so far, as a tree: each entry is its parent
/// prefix plus one code. Extending a prefix by a code always gives the same
/// entry, so two hypotheses spell the same codes exactly when their prefix
/// indices are equal.
struct Prefixes {
    /// `(parent, code)` of each prefix; entry 0 is the empty prefix.
    entries: Vec<(u32, u32)>,
    children: std::collections::HashMap<(u32, u32), u32>,
}

impl Prefixes {
    fn new() -> Self {
        Self {
            entries: vec![(0, u32::MAX)],
            children: std::collections::HashMap::new(),
        }
    }

    fn last_code(&self, prefix: u32) -> Option<u32> {
        if prefix == 0 {
            None
        } else {
            Some(self.entries[prefix as usize].1)
        }
    }

    fn child(&mut self, prefix: u32, code: u32) -> u32 {
        let next = self.entries.len() as u32;
        let entry = *self.children.entry((prefix, code)).or_insert(next);
        if entry == next {
            self.entries.push((prefix, code));
        }
        entry
    }
}

/// Best paths, as linked lists: entry `i` is `(previous entry, class)`.
/// Entry 0 is the start (no timestep).
struct Paths(Vec<(u32, u32)>);

impl Paths {
    fn push(&mut self, previous: u32, class: u32) -> u32 {
        self.0.push((previous, class));
        (self.0.len() - 1) as u32
    }

    /// The class of the newest entry of the path ending at `at`.
    fn class(&self, at: u32) -> u32 {
        self.0[at as usize].1
    }

    /// The classes of the path ending at `at`, oldest first.
    fn unroll(&self, mut at: u32, steps: usize) -> Vec<u32> {
        let mut out = Vec::with_capacity(steps);
        while at != 0 && out.len() < steps {
            let (previous, class) = self.0[at as usize];
            out.push(class);
            at = previous;
        }
        out.reverse();
        out
    }
}

/// The per-timestep path of the best hypothesis.
fn beam_path(
    probs: &[f32],
    classes: usize,
    null: u32,
    recoder: &Recoder,
    beam_width: usize,
    lexicon: Option<(&Lexicon, &Unicharset)>,
) -> Vec<u32> {
    let steps = probs.len() / classes;
    let mut prefixes = Prefixes::new();
    let mut paths = Paths(Vec::with_capacity(steps * beam_width * 2 + 1));
    paths.0.push((0, null));
    let mut beam = vec![Hypothesis {
        prefix: 0,
        node: 0,
        log_null: 0.0,
        log_code: f32::NEG_INFINITY,
        path: 0,
        path_score: 0.0,
        lex: LexState::ROOT,
    }];
    let mut top = Vec::with_capacity(TOP_CLASSES);
    let mut next: Vec<Hypothesis> = Vec::with_capacity(beam_width * (TOP_CLASSES + 1));
    for t in 0..steps {
        let step = &probs[t * classes..(t + 1) * classes];
        top_classes(step, &mut top);
        next.clear();
        let mut ctx = Context {
            step,
            top: &top,
            null,
            recoder,
            lexicon,
            prefixes: &mut prefixes,
            paths: &mut paths,
        };
        for hyp in &beam {
            extend_hypothesis(hyp, &mut ctx, &mut next);
        }
        prune(&mut next, beam_width, &mut beam);
    }
    let cmp_final = |a: &&Hypothesis, b: &&Hypothesis| {
        a.final_score()
            .total_cmp(&b.final_score())
            .then_with(|| b.prefix.cmp(&a.prefix))
    };
    // Prefer hypotheses that end on a complete character.
    let best = beam
        .iter()
        .filter(|h| h.node == 0)
        .max_by(cmp_final)
        .or_else(|| beam.iter().max_by(cmp_final));
    best.map(|h| paths.unroll(h.path, steps))
        .unwrap_or_default()
}

/// What [`extend_hypothesis`] needs besides the hypothesis.
struct Context<'a> {
    step: &'a [f32],
    top: &'a [(u32, f32)],
    null: u32,
    recoder: &'a Recoder,
    lexicon: Option<(&'a Lexicon, &'a Unicharset)>,
    prefixes: &'a mut Prefixes,
    paths: &'a mut Paths,
}

/// The most probable classes of one timestep, best first.
fn top_classes(step: &[f32], top: &mut Vec<(u32, f32)>) {
    top.clear();
    for (class, &p) in step.iter().enumerate() {
        if p < CLASS_PROBABILITY_MIN {
            continue;
        }
        if top.len() < TOP_CLASSES {
            top.push((class as u32, p));
        } else if let Some(worst) = top.iter_mut().min_by(|a, b| a.1.total_cmp(&b.1))
            && p > worst.1
        {
            *worst = (class as u32, p);
        }
    }
    top.sort_by(|a, b| b.1.total_cmp(&a.1));
}

/// Adds the successors of `hyp` after one timestep to `next`.
fn extend_hypothesis(hyp: &Hypothesis, ctx: &mut Context<'_>, next: &mut Vec<Hypothesis>) {
    let (step, null) = (ctx.step, ctx.null);
    let total = hyp.total();
    let last = ctx.prefixes.last_code(hyp.prefix);
    let log_null = step[null as usize].max(PROBABILITY_MIN).ln();
    let repeat_score = last.map_or(f32::NEG_INFINITY, |c| {
        step[c as usize].max(PROBABILITY_MIN).ln()
    });
    // Stay on the same prefix: emit null, or repeat the last code.
    let (class, score) = if repeat_score > log_null {
        (last.unwrap_or(null), repeat_score)
    } else {
        (null, log_null)
    };
    next.push(Hypothesis {
        log_null: total + log_null,
        log_code: hyp.log_code + repeat_score,
        path: ctx.paths.push(hyp.path, class),
        path_score: hyp.path_score + score,
        ..*hyp
    });
    for &(code, p) in ctx.top {
        if code == null {
            continue;
        }
        let log_p = p.ln();
        // A repeated code only starts a new character after a null.
        let from = if Some(code) == last {
            hyp.log_null
        } else {
            total
        };
        if from == f32::NEG_INFINITY {
            continue;
        }
        let (node, lex) = match ctx.recoder.step(hyp.node, code) {
            Step::Complete(unichar) => {
                let next_lex = match ctx.lexicon {
                    Some((lexicon, charset)) => {
                        lexicon.advance(hyp.lex, charset.text(unichar as usize))
                    }
                    None => hyp.lex,
                };
                (0, next_lex)
            }
            Step::Partial(n) => (n, hyp.lex),
            Step::Invalid => continue,
        };
        // Make the collapse of a repeat explicit in the path: a null must
        // separate it from the previous step's identical code.
        let mut previous = hyp.path;
        if Some(code) == last && hyp.path != 0 && ctx.paths.class(hyp.path) == code {
            let before = ctx.paths.0[hyp.path as usize].0;
            previous = ctx.paths.push(before, null);
        }
        next.push(Hypothesis {
            prefix: ctx.prefixes.child(hyp.prefix, code),
            node,
            log_null: f32::NEG_INFINITY,
            log_code: from + log_p,
            path: ctx.paths.push(previous, code),
            path_score: hyp.path_score + log_p,
            lex,
        });
    }
}

/// Merges hypotheses with the same code prefix (keeping the best path of
/// each) and writes the best `beam_width` into `beam`.
fn prune(next: &mut [Hypothesis], beam_width: usize, beam: &mut Vec<Hypothesis>) {
    next.sort_unstable_by(|a, b| {
        a.prefix
            .cmp(&b.prefix)
            .then(b.path_score.total_cmp(&a.path_score))
    });
    beam.clear();
    for hyp in next.iter() {
        match beam.last_mut() {
            Some(m) if m.prefix == hyp.prefix => {
                debug_assert_eq!(m.lex.node, hyp.lex.node);
                m.log_null = log_add(m.log_null, hyp.log_null);
                m.log_code = log_add(m.log_code, hyp.log_code);
            }
            _ => beam.push(*hyp),
        }
    }
    beam.sort_unstable_by(|a, b| {
        b.beam_score()
            .total_cmp(&a.beam_score())
            .then(a.prefix.cmp(&b.prefix))
    });
    beam.truncate(beam_width);
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::panic
)]
mod tests {
    use super::*;

    /// Probabilities for a path: each step puts 0.9 on its class.
    fn probs_for(path: &[u32], classes: usize) -> Vec<f32> {
        let mut out = vec![0.1 / (classes - 1) as f32; path.len() * classes];
        for (t, &c) in path.iter().enumerate() {
            out[t * classes + c as usize] = 0.9;
        }
        out
    }

    #[test]
    fn greedy_collapses_repeats_and_nulls() {
        let recoder = Recoder::identity(4);
        let null = 4;
        let path = [4, 1, 1, 4, 1, 2, 2, 4, 4, 3];
        let probs = probs_for(&path, 5);
        let chars = decode_greedy(&probs, 5, null, &recoder);
        let ids: Vec<u32> = chars.iter().map(|c| c.unichar).collect();
        assert_eq!(ids, vec![1, 1, 2, 3]);
        assert_eq!((chars[0].start, chars[0].end), (1, 3));
        assert_eq!((chars[2].start, chars[2].end), (5, 7));
        assert!((chars[0].certainty - 0.9f32.ln()).abs() < 1e-6);
    }

    #[test]
    fn beam_matches_greedy_on_clear_input() {
        let recoder = Recoder::identity(4);
        let path = [4, 0, 0, 4, 0, 2, 3, 3, 4];
        let probs = probs_for(&path, 5);
        let greedy = decode_greedy(&probs, 5, 4, &recoder);
        let beam = decode_beam(&probs, 5, 4, &recoder, 8);
        assert_eq!(greedy, beam);
    }

    #[test]
    fn beam_sums_paths_of_the_same_text() {
        // Null is the best class at both steps (0.36 for the empty text),
        // but the three paths that spell "0" add up to 0.64.
        let recoder = Recoder::identity(2);
        let probs = vec![0.4, 0.0, 0.6, 0.4, 0.0, 0.6];
        assert_eq!(decode_greedy(&probs, 3, 2, &recoder).len(), 0);
        let beam: Vec<u32> = decode_beam(&probs, 3, 2, &recoder, 8)
            .iter()
            .map(|c| c.unichar)
            .collect();
        assert_eq!(beam, vec![0]);
    }

    #[test]
    fn empty_input_gives_no_characters() {
        let recoder = Recoder::identity(2);
        assert_eq!(decode_greedy(&[], 3, 2, &recoder).len(), 0);
        assert_eq!(decode_beam(&[], 3, 2, &recoder, 4).len(), 0);
    }

    fn test_charset(entries: &[&str]) -> Unicharset {
        let mut raw = format!("{}\n", entries.len());
        for entry in entries {
            raw.push_str(entry);
            raw.push_str(" 0 0,255 Common 0\n");
        }
        Unicharset::parse(raw.as_bytes(), 128).expect("valid charset")
    }

    fn decode_text(
        probs: &[f32],
        charset: &Unicharset,
        recoder: &Recoder,
        beam_width: usize,
        lexicon: Option<&Lexicon>,
    ) -> String {
        let classes = recoder.code_range() as usize;
        let null = (classes - 1) as u32;
        decode_beam_with_lexicon(
            probs,
            classes,
            null,
            recoder,
            beam_width,
            lexicon.map(|l| (l, charset)),
        )
        .into_iter()
        .map(|c| charset.text(c.unichar as usize))
        .collect()
    }

    fn step_dist(classes: usize, entries: &[(usize, f32)]) -> Vec<f32> {
        let mut out = vec![1e-6f32; classes];
        for &(idx, p) in entries {
            out[idx] = p;
        }
        let sum: f32 = out.iter().sum();
        for p in &mut out {
            *p /= sum;
        }
        out
    }

    #[test]
    fn lexicon_disambiguates_ambiguous_logits_and_retains_names() {
        // Charset: 0=" ", 1="c", 2="a", 3="o", 4="t", 5="z", 6="x", null=7
        let charset = test_charset(&["NULL", "c", "a", "o", "t", "z", "x"]);
        let mut recoder = Recoder::identity(7);
        recoder.set_code_range(8);
        let classes = 8;

        // "c" + ambiguous ("o" 0.54 vs "a" 0.44) + "t" + " " + clear "zox"
        let mut probs = Vec::new();
        probs.extend(step_dist(classes, &[(1, 0.92), (7, 0.05)])); // c
        probs.extend(step_dist(classes, &[(3, 0.54), (2, 0.44), (7, 0.02)])); // o vs a
        probs.extend(step_dist(classes, &[(4, 0.92), (7, 0.05)])); // t
        probs.extend(step_dist(classes, &[(0, 0.92), (7, 0.05)])); // space
        probs.extend(step_dist(classes, &[(5, 0.95), (7, 0.03)])); // z
        probs.extend(step_dist(classes, &[(3, 0.95), (7, 0.03)])); // o
        probs.extend(step_dist(classes, &[(6, 0.95), (7, 0.03)])); // x

        let lex = Lexicon::from_words(["cat"], &crate::lexicon::LexiconLimits::default())
            .expect("lexicon");

        assert_eq!(decode_text(&probs, &charset, &recoder, 8, None), "cot zox");
        assert_eq!(
            decode_text(&probs, &charset, &recoder, 8, Some(&lex)),
            "cat zox"
        );
    }

    #[test]
    fn prefix_scoring_guides_narrow_beam_before_word_end() {
        // Charset: 0=" ", 1="c", 2="a", 3="o", 4="t", null=5
        let charset = test_charset(&["NULL", "c", "a", "o", "t"]);
        let mut recoder = Recoder::identity(5);
        recoder.set_code_range(6);
        let classes = 6;

        // With beam_width=1, only prefix scoring at step 1 can keep "ca" ahead
        // of "co" so "cat" survives to step 2.
        let mut probs = Vec::new();
        probs.extend(step_dist(classes, &[(1, 0.90), (5, 0.05)])); // c
        probs.extend(step_dist(classes, &[(3, 0.53), (2, 0.45), (5, 0.02)])); // o vs a
        probs.extend(step_dist(classes, &[(4, 0.90), (5, 0.05)])); // t

        let lex = Lexicon::from_words(["cat"], &crate::lexicon::LexiconLimits::default())
            .expect("lexicon");

        assert_eq!(decode_text(&probs, &charset, &recoder, 1, None), "cot");
        assert_eq!(
            decode_text(&probs, &charset, &recoder, 1, Some(&lex)),
            "cat"
        );
    }

    #[test]
    fn incomplete_prefix_does_not_beat_complete_word_at_eol() {
        // Charset: 0=" ", 1="c", 2="a", 3="t", null=4
        let charset = test_charset(&["NULL", "c", "a", "t"]);
        let mut recoder = Recoder::identity(4);
        recoder.set_code_range(5);
        let classes = 5;

        // Lexicon has "cat" only (not "ca"). Step 2 is ambiguous between null (0.55)
        // and "t" (0.43): complete word bonus lets "cat" beat incomplete prefix "ca".
        let mut probs = Vec::new();
        probs.extend(step_dist(classes, &[(1, 0.92), (4, 0.05)])); // c
        probs.extend(step_dist(classes, &[(2, 0.92), (4, 0.05)])); // a
        probs.extend(step_dist(classes, &[(4, 0.55), (3, 0.43)])); // null vs t

        let lex = Lexicon::from_words(["cat"], &crate::lexicon::LexiconLimits::default())
            .expect("lexicon");

        assert_eq!(decode_text(&probs, &charset, &recoder, 8, None), "ca");
        assert_eq!(
            decode_text(&probs, &charset, &recoder, 8, Some(&lex)),
            "cat"
        );
    }

    #[test]
    fn lexicon_works_with_multi_code_recoder() {
        // Unichars: 0=" ", 1="c" (code [0]), 2="a" (codes [1, 2]), 3="o" (codes [1, 3]), 4="t" (code [4]); null=5.
        let charset = test_charset(&["NULL", "c", "a", "o", "t"]);
        let mut raw = 5u32.to_le_bytes().to_vec();
        for seq in [
            &[5i32][..], // space mapped to null -> skipped; wait, map space to 6? Use 5=space, 6=null.
            &[0][..],
            &[1, 2][..],
            &[1, 3][..],
            &[4][..],
        ] {
            raw.push(1);
            raw.extend_from_slice(&(seq.len() as i32).to_le_bytes());
            for &c in seq {
                raw.extend_from_slice(&c.to_le_bytes());
            }
        }
        let mut recoder = Recoder::parse(&raw, 5, 7, 6).expect("recoder");
        recoder.set_code_range(7);
        let classes = 7;

        // "c" ([0]), then shared prefix code [1], then ambiguous [3] (0.54 -> "o") vs [2] (0.44 -> "a"), then "t" ([4]).
        let mut probs = Vec::new();
        probs.extend(step_dist(classes, &[(0, 0.92), (6, 0.05)])); // c
        probs.extend(step_dist(classes, &[(1, 0.92), (6, 0.05)])); // shared prefix
        probs.extend(step_dist(classes, &[(3, 0.54), (2, 0.44), (6, 0.02)])); // o vs a
        probs.extend(step_dist(classes, &[(4, 0.92), (6, 0.05)])); // t

        let lex = Lexicon::from_words(["cat"], &crate::lexicon::LexiconLimits::default())
            .expect("lexicon");

        assert_eq!(decode_text(&probs, &charset, &recoder, 8, None), "cot");
        assert_eq!(
            decode_text(&probs, &charset, &recoder, 8, Some(&lex)),
            "cat"
        );
    }
}
