//! Resource bounds applied while reading untrusted fonts.

/// Upper bounds on the work and memory a font may cause.
/// Composite, lookup and subroutine depths are capped at 64 to bound stack use.
///
/// Every parser, the outline interpreters, the layout engine and the
/// subsetter consult these; hitting one returns
/// [`FontError::LimitExceeded`](crate::FontError::LimitExceeded) rather than
/// allocating or looping without bound. The defaults accept every real-world
/// font seen in practice while keeping a hostile file to a few hundred
/// megabytes and a bounded amount of CPU per call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest container (input) size in bytes. Default: 256 MiB.
    pub max_input_bytes: usize,
    /// Largest decompressed sfnt produced from a WOFF or WOFF2 file, in
    /// bytes. Default: 256 MiB.
    pub max_decompressed_bytes: usize,
    /// Most tables in one table directory. Default: 512.
    pub max_tables: usize,
    /// Most fonts in a TrueType collection. Default: 4096.
    pub max_collection_fonts: usize,
    /// Most points in one TrueType glyph, components included. Default: 65 535.
    pub max_glyph_points: usize,
    /// Deepest nesting of composite glyphs. Default: 16.
    pub max_composite_depth: usize,
    /// Most components visited while drawing one composite glyph.
    /// Default: 4096.
    pub max_composite_components: usize,
    /// Most charstring operators executed for one CFF glyph, subroutines
    /// included. Default: 100 000.
    pub max_charstring_ops: usize,
    /// Deepest CFF subroutine nesting. Default: 10, the Type 2 limit.
    pub max_subr_depth: usize,
    /// Most characters accepted by one [`layout`](crate::Font::layout)
    /// call. Default: 16 Mi.
    pub max_layout_chars: usize,
    /// Most planning and lookup steps, including feature and lookup
    /// indices, contextual rules, records, ligature candidates and glyph
    /// scans, per input character across both tables. At least 16 384
    /// per call. Default: 1024.
    pub max_layout_ops_per_char: usize,
    /// Most work units spent decoding one GSUB or GPOS lookup list
    /// (lookups, subtables, coverage entries and 64-glyph words of the
    /// per-lookup glyph sets); a table over the bound is ignored
    /// by [`crate::Font::layout`] and rejected by [`crate::Font::layout_checked`].
    /// Default: 4 Mi.
    pub max_layout_table_work: usize,
    /// Deepest nesting of contextual lookups. Default: 8.
    pub max_lookup_depth: usize,
    /// Largest number of glyphs one layout call may produce, as a multiple
    /// of the input length (multiple substitution can grow a run).
    /// Default: 8.
    pub max_layout_growth: usize,
}

impl Limits {
    /// The defaults described on each field.
    pub const DEFAULT: Self = Self {
        max_input_bytes: 256 << 20,
        max_decompressed_bytes: 256 << 20,
        max_tables: 512,
        max_collection_fonts: 4096,
        max_glyph_points: 65_535,
        max_composite_depth: 16,
        max_composite_components: 4096,
        max_charstring_ops: 100_000,
        max_subr_depth: 10,
        max_layout_chars: 16 << 20,
        max_layout_ops_per_char: 1024,
        max_layout_table_work: 4 << 20,
        max_lookup_depth: 8,
        max_layout_growth: 8,
    };
}

impl Default for Limits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
