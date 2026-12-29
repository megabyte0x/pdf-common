//! Standard structure types and which of them may contain which.

macro_rules! kinds {
    ($($name:ident)*) => {
        /// A standard structure type of PDF 1.7 (ISO 32000-1 §14.8.4) or
        /// PDF 2.0 (ISO 32000-2 §14.8.4).
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        #[repr(u8)]
        #[allow(missing_docs)] // the variants are the names the standard gives
        pub enum Kind {
            $($name,)*
        }

        const NAMES: &[&str] = &[$(stringify!($name)),*];
        const ALL: &[Kind] = &[$(Kind::$name),*];
    };
}

// `Heading` stands for H1, H2 and so on; its level is kept by the element.
kinds! {
    Annot Art Artifact Aside BibEntry BlockQuote Caption Code Div Document
    DocumentFragment Em FENote Figure Form Formula H Heading Index L LBody LI
    Lbl Link Math NonStruct Note P Part Private Quote RB RP RT Reference Ruby
    Sect Span Strong Sub TBody TD TFoot TH THead TOC TOCI TR Table Title WP WT
    Warichu
}

/// Types that PDF 2.0 adds.
const PDF_2_ONLY: &[Kind] = &[
    Kind::Artifact,
    Kind::Aside,
    Kind::DocumentFragment,
    Kind::Em,
    Kind::FENote,
    Kind::Strong,
    Kind::Sub,
    Kind::Title,
];
/// Types of PDF 1.7 that the PDF 2.0 namespace leaves out.
const PDF_17_ONLY: &[Kind] = &[
    Kind::Art,
    Kind::BibEntry,
    Kind::BlockQuote,
    Kind::Code,
    Kind::Index,
    Kind::Note,
    Kind::Private,
    Kind::Quote,
    Kind::Reference,
    Kind::TOC,
    Kind::TOCI,
];

/// The level of a heading type such as `H3`, without leading zeros.
fn heading_level(name: &[u8]) -> Option<u32> {
    let digits = name.strip_prefix(b"H")?;
    if digits.is_empty()
        || digits.len() > 6
        || digits[0] == b'0'
        || !digits.iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    std::str::from_utf8(digits).ok()?.parse().ok()
}

impl Kind {
    /// The name of the type. [`Kind::Heading`] is `Hn`, whatever its level.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Heading => "Hn",
            _ => NAMES[self as usize],
        }
    }

    fn plain(name: &[u8]) -> Option<Self> {
        ALL.iter().copied().find(|kind| {
            !matches!(kind, Self::Heading | Self::Math) && NAMES[*kind as usize].as_bytes() == name
        })
    }

    /// A type of the PDF 1.7 namespace, with its heading level or 0.
    pub(crate) fn pdf_17(name: &[u8]) -> Option<(Self, u32)> {
        if let Some(level) = heading_level(name) {
            return (level <= 6).then_some((Self::Heading, level));
        }
        let kind = Self::plain(name)?;
        (!PDF_2_ONLY.contains(&kind)).then_some((kind, 0))
    }

    /// A type of the PDF 2.0 namespace, with its heading level or 0.
    pub(crate) fn pdf_2(name: &[u8]) -> Option<(Self, u32)> {
        if let Some(level) = heading_level(name) {
            return Some((Self::Heading, level));
        }
        let kind = Self::plain(name)?;
        (!PDF_17_ONLY.contains(&kind)).then_some((kind, 0))
    }

    /// Types that group others without a meaning of their own, so that rules
    /// on parents and kids look through them.
    pub(crate) const fn is_transparent(self) -> bool {
        matches!(self, Self::Div | Self::NonStruct | Self::Part)
    }

    const fn bit(self) -> u64 {
        1 << self as u8
    }

    /// Whether ISO/TS 32005 lets an element of this type hold `kid`
    /// directly.
    pub(crate) const fn may_hold(self, kid: Self) -> bool {
        KIDS[self as usize] & kid.bit() != 0
    }

    /// Whether ISO/TS 32005 allows `kid` only once in an element of this
    /// type.
    pub(crate) const fn holds_one(self, kid: Self) -> bool {
        match kid {
            Self::Caption => matches!(
                self,
                Self::Art
                    | Self::Artifact
                    | Self::Aside
                    | Self::BlockQuote
                    | Self::Code
                    | Self::Figure
                    | Self::Form
                    | Self::Formula
                    | Self::Index
                    | Self::L
                    | Self::LBody
                    | Self::Note
                    | Self::TOC
                    | Self::Table
                    | Self::Title
            ),
            Self::H => matches!(
                self,
                Self::Art
                    | Self::Artifact
                    | Self::Aside
                    | Self::BlockQuote
                    | Self::Caption
                    | Self::Document
                    | Self::DocumentFragment
                    | Self::Figure
                    | Self::Formula
                    | Self::LBody
                    | Self::Sect
                    | Self::TD
                    | Self::TH
            ),
            Self::Sect => matches!(self, Self::H | Self::Heading),
            Self::TFoot | Self::THead => matches!(self, Self::Table),
            _ => false,
        }
    }

    /// Types that hold either blocks or a piece of a line of text.
    pub(crate) const fn may_group(self) -> bool {
        matches!(
            self,
            Self::Annot
                | Self::Caption
                | Self::Code
                | Self::FENote
                | Self::Form
                | Self::Link
                | Self::Note
                | Self::Reference
        )
    }

    /// Types that only stand in a line of text.
    pub(crate) const fn is_inline(self) -> bool {
        matches!(
            self,
            Self::Span | Self::Em | Self::Strong | Self::Sub | Self::Ruby | Self::Warichu
        )
    }

    /// Whether ISO/TS 32005 lets an element of this type hold `kid` when it
    /// is a piece of a line of text; see [`Self::may_group`].
    pub(crate) const fn may_hold_as_text(self, kid: Self) -> bool {
        let blocks = match self {
            Self::Annot | Self::Link | Self::Reference => {
                HEADINGS
                    | PIECES
                    | set(&[
                        Self::Aside,
                        Self::BlockQuote,
                        Self::Caption,
                        Self::DocumentFragment,
                        Self::Form,
                        Self::Title,
                    ])
            }
            Self::Form => set(&[
                Self::Code,
                Self::Figure,
                Self::Formula,
                Self::L,
                Self::Reference,
                Self::Table,
            ]),
            Self::FENote => set(&[Self::Caption, Self::DocumentFragment]),
            Self::Caption | Self::Code | Self::Note => Self::DocumentFragment.bit(),
            _ => 0,
        };
        blocks & kid.bit() == 0
    }

    /// Whether ISO/TS 32005 lets this type hold page content directly.
    pub(crate) const fn may_hold_content(self) -> bool {
        !matches!(
            self,
            Self::Art
                | Self::Document
                | Self::DocumentFragment
                | Self::Index
                | Self::L
                | Self::Sect
                | Self::TBody
                | Self::TFoot
                | Self::THead
                | Self::TOC
                | Self::TOCI
                | Self::TR
                | Self::Table
        )
    }
}

const _: () = assert!(ALL.len() <= 64, "one bit per type");

const fn set(kinds: &[Kind]) -> u64 {
    let mut bits = 0;
    let mut i = 0;
    while i < kinds.len() {
        bits |= kinds[i].bit();
        i += 1;
    }
    bits
}

/// Types that may stand anywhere in the tree.
const ANYWHERE: u64 = set(&[Kind::NonStruct, Kind::Private, Kind::Artifact, Kind::Math]);
/// Notes, references, links, annotations and graphics.
const ATTACHED: u64 = set(&[
    Kind::Note,
    Kind::Reference,
    Kind::Code,
    Kind::Link,
    Kind::Annot,
    Kind::Figure,
    Kind::Formula,
    Kind::Form,
    Kind::FENote,
]);
/// Pieces of a line of text.
const INLINE: u64 = ATTACHED
    | set(&[
        Kind::Span,
        Kind::Quote,
        Kind::BibEntry,
        Kind::Ruby,
        Kind::Warichu,
        Kind::Em,
        Kind::Strong,
    ]);
const HEADINGS: u64 = set(&[Kind::H, Kind::Heading]);
const DIVISIONS: u64 = set(&[
    Kind::Part,
    Kind::Art,
    Kind::Sect,
    Kind::Div,
    Kind::BlockQuote,
]);
const PIECES: u64 = set(&[Kind::P, Kind::L, Kind::Table]);
/// What the grouping types share.
const GROUPED: u64 = ATTACHED
    | HEADINGS
    | PIECES
    | set(&[
        Kind::DocumentFragment,
        Kind::Part,
        Kind::Sect,
        Kind::Div,
        Kind::BlockQuote,
        Kind::TOC,
        Kind::Index,
    ]);
/// What block types that also hold text share.
const MIXED: u64 = INLINE | DIVISIONS | PIECES | set(&[Kind::Lbl, Kind::Sub]);
const RUBY_PART: u64 = set(&[
    Kind::Span,
    Kind::Quote,
    Kind::Reference,
    Kind::Link,
    Kind::Annot,
    Kind::Form,
    Kind::Sub,
    Kind::Em,
    Kind::Strong,
]);

/// The types each type may hold directly, by [`Kind`] (ISO/TS 32005).
const KIDS: [u64; ALL.len()] = {
    let mut table = [0; ALL.len()];
    let mut i = 0;
    while i < ALL.len() {
        table[i] = ANYWHERE | kids_of(ALL[i]);
        i += 1;
    }
    // Ruby and warichu assemblies hold nothing but their parts.
    table[Kind::Ruby as usize] &= !Kind::Artifact.bit();
    table[Kind::Warichu as usize] &= !Kind::Artifact.bit();
    table
};

const fn kids_of(kind: Kind) -> u64 {
    use Kind as K;
    let block_text = MIXED | set(&[K::Caption, K::Index, K::Aside]);
    match kind {
        K::Part | K::Div | K::NonStruct | K::Private | K::Artifact | K::Math => u64::MAX,
        K::Document | K::DocumentFragment => {
            GROUPED & !K::Reference.bit() | set(&[K::Document, K::Art, K::Aside, K::Title])
        }
        K::Art => GROUPED | set(&[K::Caption, K::Lbl, K::Aside, K::Title]),
        K::Sect => GROUPED | set(&[K::Art, K::Caption, K::Lbl, K::Aside, K::Title]),
        K::BlockQuote | K::Aside => GROUPED | set(&[K::Document, K::Art, K::Caption, K::Lbl]),
        K::Caption => MIXED | HEADINGS | set(&[K::DocumentFragment, K::Index, K::Aside]),
        K::TOC => set(&[K::Part, K::Caption, K::TOC, K::TOCI]),
        K::TOCI => set(&[K::Div, K::TOC, K::P, K::Lbl, K::Reference, K::Annot]),
        K::Index => {
            HEADINGS
                | PIECES
                | ATTACHED & !set(&[K::Code, K::Link, K::Form])
                | set(&[K::Part, K::Sect, K::Div, K::Caption])
        }
        K::P => INLINE | set(&[K::L, K::Lbl, K::Table, K::Sub]),
        K::H | K::Heading => INLINE | set(&[K::Sect, K::Lbl, K::Sub]),
        K::L => set(&[K::Caption, K::L, K::LI]),
        K::LI => set(&[K::Div, K::Lbl, K::LBody]),
        K::Lbl => INLINE | set(&[K::Sub]),
        K::LBody => block_text & !K::Lbl.bit() | HEADINGS,
        K::Table => set(&[K::Caption, K::TR, K::THead, K::TBody, K::TFoot]),
        K::TR => set(&[K::TH, K::TD]),
        K::TH | K::TD => {
            INLINE | HEADINGS | PIECES | set(&[K::Art, K::Sect, K::Div, K::Index, K::Lbl])
        }
        K::THead | K::TBody | K::TFoot => set(&[K::TR]),
        K::Span | K::Em | K::Strong => INLINE | set(&[K::Lbl, K::Sub]),
        K::Quote => INLINE | set(&[K::Div, K::Lbl, K::Sub]),
        K::Note | K::Code | K::FENote => block_text | K::DocumentFragment.bit(),
        K::Reference | K::Link | K::Annot => {
            block_text & !K::Index.bit() | HEADINGS | set(&[K::DocumentFragment, K::Title])
        }
        K::BibEntry => INLINE & !K::Code.bit() | set(&[K::Part, K::Div, K::P, K::Lbl, K::Sub]),
        K::Ruby => set(&[K::RB, K::RT, K::RP]),
        K::RB | K::RT | K::RP | K::WT | K::WP => RUBY_PART,
        K::Warichu => set(&[K::WT, K::WP]),
        // A figure with a Sub counts as text, which may not hold one.
        K::Figure => block_text & !K::Sub.bit() | HEADINGS,
        K::Formula => block_text & !set(&[K::Art, K::Sect]) | HEADINGS,
        K::Form => {
            ATTACHED & !set(&[K::Link, K::Annot, K::Form])
                | set(&[
                    K::Part,
                    K::Div,
                    K::Caption,
                    K::L,
                    K::Lbl,
                    K::Table,
                    K::BibEntry,
                ])
        }
        K::Title => INLINE | PIECES | set(&[K::Part, K::Div, K::Caption, K::Lbl, K::Aside]),
        K::Sub => INLINE | set(&[K::L, K::Lbl]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_belong_to_their_namespaces() {
        assert_eq!(Kind::pdf_17(b"H6"), Some((Kind::Heading, 6)));
        assert_eq!(Kind::pdf_17(b"H7"), None);
        assert_eq!(Kind::pdf_2(b"H7"), Some((Kind::Heading, 7)));
        assert_eq!(Kind::pdf_2(b"H07"), None);
        assert_eq!(Kind::pdf_2(b"H1234567"), None);
        assert_eq!(Kind::pdf_17(b"H"), Some((Kind::H, 0)));
        assert_eq!(Kind::pdf_17(b"Title"), None);
        assert_eq!(Kind::pdf_2(b"Note"), None);
        assert_eq!(Kind::pdf_17(b"Heading"), None);
        assert_eq!(Kind::Heading.name(), "Hn");
        for &kind in ALL {
            assert_eq!(ALL[kind as usize], kind);
        }
    }

    #[test]
    fn every_standard_type_of_pdf_17_is_known_to_both_crates() {
        for &kind in ALL {
            let name = kind.name().as_bytes();
            if kind != Kind::Heading {
                assert_eq!(
                    Kind::pdf_17(name).is_some(),
                    pdfc_ops::structure::is_standard_type(name),
                    "{}",
                    kind.name()
                );
            }
        }
    }

    #[test]
    fn containment_follows_the_table() {
        assert!(Kind::Table.may_hold(Kind::TR));
        assert!(!Kind::Table.may_hold(Kind::TD));
        assert!(Kind::LI.may_hold(Kind::LBody));
        assert!(!Kind::LI.may_hold(Kind::P));
        assert!(!Kind::P.may_hold(Kind::P));
        assert!(!Kind::Ruby.may_hold(Kind::Artifact));
        assert!(Kind::TR.may_hold(Kind::Artifact));
        assert!(!Kind::Table.may_hold_content());
        assert!(Kind::P.may_hold_content());
    }
}
