//! A bounded caller-built character-prefix trie for lexicon-guided beam search.
//!
//! Callers construct a [`Lexicon`] from a word list under explicit
//! [`LexiconLimits`] (word count, trie node count, and maximum word length).
//! During CTC beam search, decoded characters advance through the trie to score
//! valid prefixes and completed words while retaining unknown words such as
//! proper names and numbers.

use crate::OcrError;

/// Largest finite bonus allowed for a lexicon word or prefix score.
const BONUS_MAX: f32 = 20.0;
/// Default log-space bonus awarded for a complete word in the lexicon.
const DEFAULT_WORD_BONUS: f32 = 1.2;
/// Default provisional log-space bonus while a word prefix remains in the trie.
const DEFAULT_PREFIX_BONUS: f32 = 0.4;

/// Root node index in the packed trie (empty current word).
pub(crate) const LEX_ROOT: u32 = 0;
/// Sentinel node index indicating the current word prefix is not in the trie.
pub(crate) const LEX_DEAD: u32 = u32::MAX;

/// Resource bounds applied when building a [`Lexicon`] trie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LexiconLimits {
    /// Most distinct words accepted by the builder. Default: 200 000.
    pub words_max: u32,
    /// Most trie nodes allocated, including the root node. Default: 1 000 000.
    pub nodes_max: u32,
    /// Longest word accepted, in Unicode scalar values (after case folding
    /// when case-insensitive). Default: 64.
    pub word_chars_max: u32,
}

impl Default for LexiconLimits {
    fn default() -> Self {
        Self {
            words_max: 200_000,
            nodes_max: 1_000_000,
            word_chars_max: 64,
        }
    }
}

/// A node while building the trie.
#[derive(Clone, Debug, Default)]
struct BuildNode {
    /// Children as `(char, node_index)`, sorted by `char`.
    children: Vec<(char, u32)>,
    /// Whether a complete word ends at this node.
    is_word: bool,
}

/// Packed CSR node in a built [`Lexicon`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PackedNode {
    /// First child edge index in [`Lexicon::edges`].
    edges_start: u32,
    /// Number of outgoing child edges.
    edges_len: u32,
    /// Whether a complete word ends at this node.
    is_word: bool,
}

/// Incremental builder for a bounded [`Lexicon`] trie.
///
/// Any [`insert`](Self::insert) that exceeds [`LexiconLimits`] or rejects
/// malformed input leaves the builder state unchanged.
#[derive(Clone, Debug)]
pub struct LexiconBuilder {
    limits: LexiconLimits,
    nodes: Vec<BuildNode>,
    word_count: u32,
    case_sensitive: bool,
    word_bonus: f32,
    prefix_bonus: f32,
}

impl LexiconBuilder {
    /// Creates an empty builder enforcing `limits`.
    #[must_use]
    pub fn new(limits: LexiconLimits) -> Self {
        Self {
            limits,
            nodes: vec![BuildNode::default()],
            word_count: 0,
            case_sensitive: false,
            word_bonus: DEFAULT_WORD_BONUS,
            prefix_bonus: DEFAULT_PREFIX_BONUS,
        }
    }

    /// Sets whether word matching is case-sensitive. Default: `false`
    /// (Unicode lowercase folding).
    ///
    /// Must be configured before inserting words.
    #[must_use]
    pub fn case_sensitive(mut self, yes: bool) -> Self {
        self.case_sensitive = yes;
        self
    }

    /// Sets the log-probability bonus awarded to a complete word found in the
    /// trie. Default: `1.2`.
    ///
    /// Validated during [`build`](Self::build): must be finite and within
    /// `0.0..=20.0`, and at least [`prefix_bonus`](Self::prefix_bonus).
    #[must_use]
    pub fn word_bonus(mut self, bonus: f32) -> Self {
        self.word_bonus = bonus;
        self
    }

    /// Sets the provisional log-probability bonus held while an incomplete
    /// word prefix remains in the trie. Default: `0.4`.
    ///
    /// Validated during [`build`](Self::build): must be finite, within
    /// `0.0..=20.0`, and at most [`word_bonus`](Self::word_bonus).
    #[must_use]
    pub fn prefix_bonus(mut self, bonus: f32) -> Self {
        self.prefix_bonus = bonus;
        self
    }

    /// Number of distinct words currently in the builder.
    #[must_use]
    pub fn word_count(&self) -> usize {
        self.word_count as usize
    }

    /// Number of trie nodes currently allocated (including the root).
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Inserts one word into the trie.
    ///
    /// Duplicate words are accepted without allocating new nodes or increasing
    /// the word count. On error, no partial nodes are retained.
    ///
    /// # Errors
    /// [`OcrError::Invalid`] when `word` is empty or contains whitespace;
    /// [`OcrError::LimitExceeded`] when `limits` would be exceeded.
    pub fn insert(&mut self, word: &str) -> Result<(), OcrError> {
        OcrError::check_limit(
            "lexicon trie nodes",
            self.nodes.len() as u64,
            u64::from(self.limits.nodes_max),
        )?;
        if word.is_empty() {
            return Err(OcrError::Invalid("empty lexicon word"));
        }
        let mut folded = Vec::with_capacity(word.len().min(64));
        for ch in word.chars() {
            if ch.is_whitespace() {
                return Err(OcrError::Invalid("lexicon word contains whitespace"));
            }
            if self.case_sensitive {
                push_bounded_char(&mut folded, ch, self.limits.word_chars_max)?;
            } else {
                for lc in ch.to_lowercase() {
                    push_bounded_char(&mut folded, lc, self.limits.word_chars_max)?;
                }
            }
        }
        // Walk the existing prefix first so we can check both node and word
        // budgets before mutating anything (no partial output on error).
        let mut node = 0usize;
        let mut matched = 0usize;
        while matched < folded.len() {
            let ch = folded[matched];
            match self.nodes[node]
                .children
                .binary_search_by_key(&ch, |&(c, _)| c)
            {
                Ok(slot) => {
                    node = self.nodes[node].children[slot].1 as usize;
                    matched += 1;
                }
                Err(_) => break,
            }
        }
        let already_word = matched == folded.len() && self.nodes[node].is_word;
        if already_word {
            return Ok(());
        }
        let new_words = u64::from(self.word_count) + 1;
        OcrError::check_limit(
            "lexicon word count",
            new_words,
            u64::from(self.limits.words_max),
        )?;
        let needed_nodes = (folded.len() - matched) as u64;
        let total_nodes = self.nodes.len() as u64 + needed_nodes;
        OcrError::check_limit(
            "lexicon trie nodes",
            total_nodes,
            u64::from(self.limits.nodes_max),
        )?;
        if total_nodes >= u64::from(LEX_DEAD) {
            return Err(OcrError::LimitExceeded {
                what: "lexicon trie nodes",
                value: total_nodes,
                limit: u64::from(LEX_DEAD - 1),
            });
        }
        for &ch in &folded[matched..] {
            let new_index = self.nodes.len() as u32;
            let Err(slot) = self.nodes[node]
                .children
                .binary_search_by_key(&ch, |&(c, _)| c)
            else {
                unreachable!("unmatched suffix cannot already exist");
            };
            self.nodes[node].children.insert(slot, (ch, new_index));
            self.nodes.push(BuildNode::default());
            node = new_index as usize;
        }
        self.nodes[node].is_word = true;
        self.word_count += 1;
        Ok(())
    }

    /// Inserts all words from `words` in order, stopping at the first error.
    ///
    /// # Errors
    /// As [`insert`](Self::insert).
    pub fn extend<I, S>(&mut self, words: I) -> Result<(), OcrError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for word in words {
            self.insert(word.as_ref())?;
        }
        Ok(())
    }

    /// Finalises the trie into a compact, read-only [`Lexicon`].
    ///
    /// # Errors
    /// [`OcrError::Invalid`] when scoring weights are non-finite, negative,
    /// over `20.0`, or have `prefix_bonus > word_bonus`;
    /// [`OcrError::LimitExceeded`] when the root node itself exceeds
    /// `limits.nodes_max`.
    pub fn build(self) -> Result<Lexicon, OcrError> {
        OcrError::check_limit(
            "lexicon trie nodes",
            self.nodes.len() as u64,
            u64::from(self.limits.nodes_max),
        )?;
        validate_weights(self.word_bonus, self.prefix_bonus)?;
        let edge_count = self.nodes.len().saturating_sub(1);
        let mut nodes = Vec::with_capacity(self.nodes.len());
        let mut edges = Vec::with_capacity(edge_count);
        for build_node in self.nodes {
            let edges_start = edges.len() as u32;
            let edges_len = build_node.children.len() as u32;
            edges.extend_from_slice(&build_node.children);
            nodes.push(PackedNode {
                edges_start,
                edges_len,
                is_word: build_node.is_word,
            });
        }
        Ok(Lexicon {
            nodes,
            edges,
            word_count: self.word_count,
            case_sensitive: self.case_sensitive,
            word_bonus: self.word_bonus,
            prefix_bonus: self.prefix_bonus,
        })
    }
}

fn push_bounded_char(buf: &mut Vec<char>, ch: char, max_chars: u32) -> Result<(), OcrError> {
    let next_len = buf.len() as u64 + 1;
    OcrError::check_limit("lexicon word length", next_len, u64::from(max_chars))?;
    buf.push(ch);
    Ok(())
}

fn validate_weights(word_bonus: f32, prefix_bonus: f32) -> Result<(), OcrError> {
    if !word_bonus.is_finite() || !(0.0..=BONUS_MAX).contains(&word_bonus) {
        return Err(OcrError::Invalid("lexicon word bonus out of range"));
    }
    if !prefix_bonus.is_finite() || !(0.0..=BONUS_MAX).contains(&prefix_bonus) {
        return Err(OcrError::Invalid("lexicon prefix bonus out of range"));
    }
    if prefix_bonus > word_bonus {
        return Err(OcrError::Invalid("lexicon prefix bonus exceeds word bonus"));
    }
    Ok(())
}

/// A compact, bounded character-prefix trie used to guide CTC beam search.
///
/// Built by the caller with [`Lexicon::from_words`] or [`Lexicon::builder`].
/// During decoding, prefixes present in the trie receive a provisional bonus
/// and completed words lock in a word bonus; words not present in the trie are
/// still decoded normally so proper names, identifiers, and numbers are
/// retained.
#[derive(Clone, Debug, PartialEq)]
pub struct Lexicon {
    nodes: Vec<PackedNode>,
    edges: Vec<(char, u32)>,
    word_count: u32,
    case_sensitive: bool,
    word_bonus: f32,
    prefix_bonus: f32,
}

/// Per-hypothesis lexicon scoring state carried through CTC beam search.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LexState {
    /// Current node in the lexicon trie (`LEX_ROOT` at word start, `LEX_DEAD`
    /// when the current word prefix is out of vocabulary).
    pub(crate) node: u32,
    /// Cumulative bonus from all completed words before the current word.
    pub(crate) committed: f32,
    /// Provisional bonus for the current in-progress word during beam search.
    pub(crate) pending: f32,
    /// Bonus locked in if the current word ends right now (word boundary / EOL).
    pub(crate) terminal: f32,
}

impl LexState {
    /// Initial state before any character of a line is decoded.
    pub(crate) const ROOT: Self = Self {
        node: LEX_ROOT,
        committed: 0.0,
        pending: 0.0,
        terminal: 0.0,
    };
}

impl Lexicon {
    /// Starts building a lexicon under `limits`.
    #[must_use]
    pub fn builder(limits: LexiconLimits) -> LexiconBuilder {
        LexiconBuilder::new(limits)
    }

    /// Builds a case-insensitive lexicon from `words` with default scoring
    /// weights under `limits`.
    ///
    /// # Errors
    /// [`OcrError::Invalid`] when any word is empty or contains whitespace;
    /// [`OcrError::LimitExceeded`] when `limits` are exceeded.
    pub fn from_words<I, S>(words: I, limits: &LexiconLimits) -> Result<Self, OcrError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut builder = Self::builder(*limits);
        builder.extend(words)?;
        builder.build()
    }

    /// Number of distinct words stored in the lexicon.
    #[must_use]
    pub fn word_count(&self) -> usize {
        self.word_count as usize
    }

    /// Number of trie nodes stored (including the root).
    #[must_use]
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the lexicon contains no words.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.word_count == 0
    }

    /// Log-probability bonus awarded to a complete lexicon word.
    #[must_use]
    pub fn word_bonus(&self) -> f32 {
        self.word_bonus
    }

    /// Provisional log-probability bonus held for an in-trie word prefix.
    #[must_use]
    pub fn prefix_bonus(&self) -> f32 {
        self.prefix_bonus
    }

    /// Whether lookups are case-sensitive.
    #[must_use]
    pub fn is_case_sensitive(&self) -> bool {
        self.case_sensitive
    }

    /// Returns whether `word` is present as a complete word in the lexicon.
    #[must_use]
    pub fn contains(&self, word: &str) -> bool {
        if word.is_empty() {
            return false;
        }
        self.walk(word)
            .is_some_and(|node| self.nodes[node as usize].is_word)
    }

    /// Returns whether `prefix` is a prefix of at least one word in the
    /// lexicon.
    #[must_use]
    pub fn has_prefix(&self, prefix: &str) -> bool {
        if self.word_count == 0 {
            return false;
        }
        self.walk(prefix).is_some()
    }

    /// Advances `state` by one decoded unichar string (one or more characters).
    pub(crate) fn advance(&self, mut state: LexState, text: &str) -> LexState {
        if self.word_count == 0 {
            return state;
        }
        for raw_ch in text.chars() {
            if raw_ch.is_whitespace() {
                state.committed += state.terminal;
                state.node = LEX_ROOT;
                state.pending = 0.0;
                state.terminal = 0.0;
                continue;
            }
            let stepped = if state.node == LEX_DEAD {
                None
            } else {
                self.step_char(state.node, raw_ch)
            };
            if let Some(next) = stepped {
                state.node = next;
                if self.nodes[next as usize].is_word {
                    state.pending = self.word_bonus;
                    state.terminal = self.word_bonus;
                } else {
                    state.pending = self.prefix_bonus;
                    state.terminal = 0.0;
                }
            } else if is_word_punctuation(raw_ch) {
                state.committed += state.terminal;
                state.node = LEX_ROOT;
                state.pending = 0.0;
                state.terminal = 0.0;
            } else {
                state.node = LEX_DEAD;
                state.pending = 0.0;
                state.terminal = 0.0;
            }
        }
        state
    }

    /// Walks a string from the root, returning the destination node if every
    /// character matches.
    fn walk(&self, s: &str) -> Option<u32> {
        let mut node = LEX_ROOT;
        for ch in s.chars() {
            node = self.step_char(node, ch)?;
        }
        Some(node)
    }

    /// Steps one raw character (applying case folding when configured).
    fn step_char(&self, node: u32, raw_ch: char) -> Option<u32> {
        if self.case_sensitive {
            self.step_folded(node, raw_ch)
        } else {
            let mut cur = node;
            for lc in raw_ch.to_lowercase() {
                cur = self.step_folded(cur, lc)?;
            }
            Some(cur)
        }
    }

    /// Steps one already-folded character from `node`.
    fn step_folded(&self, node: u32, ch: char) -> Option<u32> {
        let packed = self.nodes.get(node as usize)?;
        let start = packed.edges_start as usize;
        let end = start + packed.edges_len as usize;
        let edges = &self.edges[start..end];
        let slot = edges.binary_search_by_key(&ch, |&(c, _)| c).ok()?;
        Some(edges[slot].1)
    }
}

/// Punctuation that terminates or surrounds words when not explicitly present
/// in the lexicon trie (such as trailing commas, periods, or parentheses).
pub(crate) fn is_word_punctuation(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '\u{00AB}'
                | '\u{00BB}'
                | '\u{2010}'..='\u{2027}'
                | '\u{2030}'..='\u{205E}'
                | '\u{3001}'
                | '\u{3002}'
                | '\u{FF01}'..='\u{FF0F}'
                | '\u{FF1A}'..='\u{FF20}'
                | '\u{FF3B}'..='\u{FF40}'
                | '\u{FF5B}'..='\u{FF65}'
        )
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

    #[test]
    fn builds_and_queries_case_insensitive_trie() {
        let lex = Lexicon::from_words(
            ["Cat", "catalog", "dog", "don't"],
            &LexiconLimits::default(),
        )
        .expect("valid lexicon");
        assert_eq!(lex.word_count(), 4);
        assert!(lex.contains("cat"));
        assert!(lex.contains("CAT"));
        assert!(lex.contains("Catalog"));
        assert!(lex.contains("DON'T"));
        assert!(!lex.contains("ca"));
        assert!(!lex.contains(""));
        assert!(lex.has_prefix("ca"));
        assert!(lex.has_prefix("CATA"));
        assert!(!lex.has_prefix("cz"));
    }

    #[test]
    fn case_sensitive_mode_distinguishes_case() {
        let mut builder = Lexicon::builder(LexiconLimits::default()).case_sensitive(true);
        builder.insert("London").expect("insert");
        let lex = builder.build().expect("build");
        assert!(lex.is_case_sensitive());
        assert!(lex.contains("London"));
        assert!(!lex.contains("london"));
        assert!(!lex.has_prefix("lon"));
        assert!(lex.has_prefix("Lon"));
    }

    #[test]
    fn advance_scores_prefixes_words_punctuation_and_unknowns() {
        let lex = Lexicon::builder(LexiconLimits::default())
            .word_bonus(1.2)
            .prefix_bonus(0.4)
            .build()
            .expect("empty");
        assert!(lex.is_empty());
        assert!(!lex.has_prefix(""));
        assert_eq!(lex.advance(LexState::ROOT, "abc"), LexState::ROOT);

        let mut builder = Lexicon::builder(LexiconLimits::default())
            .word_bonus(1.2)
            .prefix_bonus(0.4);
        builder.extend(["cat", "catalog", "don't"]).expect("words");
        let lex = builder.build().expect("lex");

        let s = lex.advance(LexState::ROOT, "(");
        assert_eq!(s.node, LEX_ROOT);
        let s = lex.advance(s, "C");
        assert_eq!(s.pending, 0.4);
        assert_eq!(s.terminal, 0.0);
        let s = lex.advance(s, "at");
        assert_eq!(s.pending, 1.2);
        assert_eq!(s.terminal, 1.2);
        // Trailing punctuation commits "Cat" and resets to root.
        let s = lex.advance(s, ")");
        assert_eq!(s.node, LEX_ROOT);
        assert_eq!(s.committed, 1.2);
        assert_eq!(s.pending, 0.0);
        // Unknown proper name goes dead without losing prior committed score.
        let s = lex.advance(s, " Zaphod ");
        assert_eq!(s.node, LEX_ROOT);
        assert_eq!(s.committed, 1.2);
        // Internal apostrophe matched when present in trie.
        let s = lex.advance(s, "don't");
        assert_eq!(s.committed, 1.2);
        assert_eq!(s.terminal, 1.2);
        // Alphanumeric suffix invalidates word instead of committing prefix.
        let bad = lex.advance(LexState::ROOT, "cat9");
        assert_eq!(bad.node, LEX_DEAD);
        assert_eq!(bad.terminal, 0.0);
        assert_eq!(bad.committed, 0.0);
    }
}
