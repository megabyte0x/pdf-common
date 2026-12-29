//! The rules that are checked, with where the standards state them.

macro_rules! rules {
    ($($name:ident $checkpoint:literal $ua1:literal $ua2:literal $summary:literal)*) => {
        /// One requirement of PDF/UA that software can check.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(u8)]
        #[allow(clippy::doc_markdown)] // the summaries are shown to readers
        pub enum Rule {
            $(#[doc = $summary] $name,)*
        }

        const INFO: &[(u8, &str, &str, &str)] = &[$(($checkpoint, $ua1, $ua2, $summary),)*];

        impl Rule {
            /// Every rule, in the order reports list them.
            pub const ALL: &'static [Rule] = &[$(Rule::$name,)*];
        }
    };
}

// Checkpoint: the one of the Matterhorn Protocol 1.1 the rule falls under.
// Codes: clause of ISO 14289-1 and of ISO 14289-2, then the number the
// veraPDF project gives the test, so that reports can be compared. An empty
// code means that part has no such rule.
rules! {
    // The document as a whole.
    HeaderVersion 6 "6.1-1" "6.1-1" "The file does not declare a PDF version that this part of PDF/UA is built on"
    IdentifierMissing 6 "5-1" "5-1" "The metadata does not say that the file follows PDF/UA"
    IdentifierPart 6 "5-2" "5-2" "The metadata names another part of PDF/UA"
    IdentifierPartPrefix 6 "5-3" "5-3" "The PDF/UA part is written with a prefix other than pdfuaid"
    IdentifierAmendmentPrefix 6 "5-4" "" "The PDF/UA amendment is written with a prefix other than pdfuaid"
    IdentifierCorrigendumPrefix 6 "5-5" "" "The PDF/UA corrigendum is written with a prefix other than pdfuaid"
    IdentifierRevisionPrefix 6 "" "5-4" "The PDF/UA revision is written with a prefix other than pdfuaid"
    IdentifierRevision 6 "" "5-5" "The metadata does not name revision 2024 of PDF/UA-2"
    MetadataMissing 6 "7.1-8" "8.11.1-2" "The document has no metadata stream"
    TitleMissing 6 "7.1-9" "8.11.1-1" "The metadata has no title"
    MetadataLanguage 11 "7.2-33" "" "The language of a metadata text is not known"
    TitleNotShown 7 "7.1-10" "8.11.2-1" "Viewers are not told to show the document title"
    NotMarked 1 "6.2-1" "6.2-1" "The document is not marked as tagged"
    Suspects 1 "7.1-4" "" "The document says that its tags are suspect"
    CatalogLanguage 11 "" "8.4.4-1" "The document has no default language"
    LanguageCode 11 "7.2-29" "8.4.4-2" "A language is not written as a language tag"
    OutlineLanguage 11 "7.2-2" "" "The language of the bookmarks is not known"
    DestinationNotStructured 27 "" "8.8-1" "A link or bookmark inside the document does not lead to a structure element"
    ActionNotStructured 27 "" "8.8-2" "A jump inside the document does not lead to a structure element"
    LayerConfigName 20 "7.10-1" "8.7-1" "An optional content configuration has no name"
    LayerConfigAutoState 20 "7.10-2" "8.7-2" "An optional content configuration switches layers by itself"
    EmbeddedFileNames 21 "7.11-1" "" "An embedded file lacks one of its two file names"
    EmbeddedFileDescription 21 "" "8.14.1-1" "An embedded file has no description"
    DynamicForm 25 "7.15-1" "" "The document holds a dynamic XFA form"
    XfaForm 25 "" "8.10.1-3" "The document holds an XFA form"
    AccessForbidden 26 "7.16-1" "" "The encryption keeps assistive technology out"

    // The structure tree.
    StructureMissing 1 "7.1-11" "8.2.1-1" "The document has no structure tree"
    ElementParent 1 "7.1-12" "8.2.1-2" "A structure element does not name its parent"
    TypeUnmapped 2 "7.1-5" "8.2.4-1" "A structure type is neither standard nor mapped to a standard one"
    TypeCircular 2 "7.1-6" "8.2.4-2" "The mapping of a structure type goes in a circle"
    TypeRemapped 2 "7.1-7" "" "A standard structure type is mapped to another one"
    TypeMappedAway 2 "" "8.2.4-4" "A standard structure type is mapped to one that is not"
    TypeSameNamespace 2 "" "8.2.4-3" "A structure type is mapped within its own namespace"
    DocumentElement 9 "" "8.2.5.2-1" "The structure tree does not start with one Document element"
    DocumentNamespace 9 "" "8.2.5.2-2" "The Document element is not in the PDF 2.0 namespace"
    Containment 9 "" "Table 5" "An element stands in one that must not hold it"
    AltLanguage 11 "7.2-22" "" "The language of an alternate description is not known"
    ActualTextLanguage 11 "7.2-21" "" "The language of a replacement text is not known"
    ExpansionLanguage 11 "7.2-23" "" "The language of an expanded abbreviation is not known"
    AltPrivateUse 10 "" "8.4.3-3" "An alternate description uses private-use characters"
    ActualTextPrivateUse 10 "" "8.4.3-2" "A replacement text uses private-use characters"
    OutlinePrivateUse 10 "" "8.6-1" "The title of a bookmark uses private-use characters"
    FigureAlt 13 "7.3-1" "8.2.5.28.2-1" "A figure has no alternate description or replacement text"
    FormulaAlt 17 "7.7-1" "" "A formula has no alternate description or replacement text"
    MathParent 17 "" "8.2.5.29-1" "A MathML element stands outside a formula"
    HeadingSkipped 14 "7.4.2-1" "" "A heading level is skipped"
    HeadingSiblings 14 "7.4.4-1" "" "An element holds more than one H"
    HeadingMixed 14 "7.4.4-2" "" "H is used together with numbered headings"
    HeadingMixedNumbered 14 "7.4.4-3" "" "Numbered headings are used together with H"
    HeadingUnnumbered 14 "" "8.2.5.12-1" "The H type is used"
    NoteId 19 "7.9-1" "" "A note has no ID"
    NoteIdRepeated 19 "7.9-2" "" "Two notes have the same ID"
    NoteType 19 "" "8.2.5.14-1" "The Note type is used"
    NoteReferenceMissing 19 "" "8.2.5.14-3" "Content that a footnote refers to does not refer back"
    NoteReferenceUnanswered 19 "" "8.2.5.14-2" "A footnote does not refer to the content that refers to it"
    NoteTypeAttribute 19 "" "8.2.5.14-4" "The type of a footnote is not one of the standard ones"
    CaptionPosition 9 "" "8.2.5.27-1" "A caption is neither the first nor the last kid"
    ContentsItemReference 9 "" "8.2.5.8-1" "An item of a table of contents does not refer to its target"
    RubyParts 9 "" "8.2.5.23-1" "A ruby assembly does not have the parts it needs"
    WarichuParts 9 "" "8.2.5.24-1" "A warichu assembly does not have the parts it needs"

    // Lists and tables of contents.
    ListKids 9 "7.2-19" "" "A list holds something other than lists, items and a caption"
    ListCaption 9 "7.2-40" "" "The caption of a list is not its first kid"
    ListItemParent 9 "7.2-17" "" "A list item stands outside a list"
    ListItemKids 9 "7.2-20" "" "A list item holds something other than labels and bodies"
    ListBodyParent 9 "7.2-18" "" "A list body stands outside a list item"
    ListNumbering 16 "" "8.2.5.25-1" "A list with labels does not say how it is numbered"
    ListItemContent 16 "" "8.2.5.25-2" "A list item holds content outside its label and body"
    ContentsParent 9 "7.2-26" "" "An item of a table of contents stands outside one"
    ContentsKids 9 "7.2-27" "" "A table of contents holds something else than its items, tables and a caption"
    ContentsCaption 9 "7.2-28" "" "The caption of a table of contents is not its first kid"

    // Tables.
    TableKids 9 "7.2-3" "" "A table holds something other than rows, row groups and a caption"
    TableCaptions 9 "7.2-39" "" "A table has more than one caption"
    TableCaptionPosition 9 "7.2-16" "" "The caption of a table is neither its first nor its last kid"
    TableHeads 9 "7.2-11" "" "A table has more than one THead"
    TableFeet 9 "7.2-12" "" "A table has more than one TFoot"
    TableFootWithoutBody 9 "7.2-13" "" "A table has a TFoot and no TBody"
    TableHeadWithoutBody 9 "7.2-14" "" "A table has a THead and no TBody"
    RowParent 9 "7.2-4" "" "A table row stands outside a table"
    RowKids 9 "7.2-10" "" "A table row holds something other than cells"
    HeadParent 9 "7.2-5" "" "A THead stands outside a table"
    BodyParent 9 "7.2-6" "" "A TBody stands outside a table"
    FootParent 9 "7.2-7" "" "A TFoot stands outside a table"
    HeadKids 9 "7.2-36" "" "A THead holds something other than rows"
    BodyKids 9 "7.2-37" "" "A TBody holds something other than rows"
    FootKids 9 "7.2-38" "" "A TFoot holds something other than rows"
    HeaderCellParent 9 "7.2-8" "" "A TH stands outside a table row"
    DataCellParent 9 "7.2-9" "" "A TD stands outside a table row"
    CellOverlap 15 "7.2-15" "8.2.5.26-1" "Two table cells cover the same place"
    ColumnLength 15 "7.2-41" "8.2.5.26-2" "The columns of a table do not have the same number of rows"
    RowLonger 15 "7.2-42" "8.2.5.26-3" "A table row has more columns than the first one"
    RowShorter 15 "7.2-43" "8.2.5.26-4" "A table row has fewer columns than the first one"
    HeaderUnknown 15 "7.5-2" "8.2.5.26-6" "A table cell names a header that does not exist"
    HeaderMissing 15 "7.5-1" "8.2.5.26-5" "A header cell does not say whether it stands for its row or its column"

    // Page content.
    ArtifactInContent 1 "7.1-1" "" "An artifact stands inside tagged content"
    ContentInArtifact 1 "7.1-2" "" "Tagged content stands inside an artifact"
    ContentUntagged 1 "7.1-3" "8.2.2-1" "Content is neither tagged nor marked as an artifact"
    TextLanguage 11 "7.2-34" "" "The language of a text is not known"
    SpanAltLanguage 11 "7.2-31" "" "The language of a description in page content is not known"
    SpanActualTextLanguage 11 "7.2-30" "" "The language of a replacement text in page content is not known"
    SpanExpansionLanguage 11 "7.2-32" "" "The language of an expansion in page content is not known"
    ReferenceForm 30 "7.20-1" "" "A form refers to a page of another file"
    FormContentReused 30 "7.20-2" "" "A form with tagged content is drawn more than once"

    // Fonts.
    FontNotEmbedded 31 "7.21.4.1-1" "8.4.5.5.1-1" "A font is not embedded"
    CollectionMismatch 31 "7.21.3.1-1" "8.4.5.3.1-1" "A font and its encoding are made for different character collections"
    GlyphMapMissing 31 "7.21.3.2-1" "8.4.5.3.2-1" "An embedded TrueType CID font has no CIDToGIDMap"
    CMapNotEmbedded 31 "7.21.3.3-1" "8.4.5.4-1" "A CMap is neither predefined nor embedded"
    CMapWritingMode 31 "7.21.3.3-2" "8.4.5.4-2" "A CMap gives two different writing modes"
    CMapReference 31 "7.21.3.3-3" "8.4.5.4-3" "A CMap builds on one that is not predefined"
    GlyphMissing 31 "7.21.4.1-2" "8.4.5.5.1-2" "An embedded font lacks a glyph that is shown"
    CharSetWrong 31 "7.21.4.2-1" "" "The list of glyph names of a font does not match the font"
    CidSetWrong 31 "7.21.4.2-2" "" "The list of CIDs of a font does not match the font"
    GlyphWidth 31 "7.21.5-1" "8.4.5.6-1" "A glyph width differs between the document and the font"
    TrueTypeCmap 31 "7.21.6-1" "8.4.5.7-1" "A non-symbolic TrueType font has no usable character map"
    TrueTypeEncoding 31 "7.21.6-2" "8.4.5.7-2" "A non-symbolic TrueType font has no standard encoding"
    SymbolicEncoding 31 "7.21.6-3" "8.4.5.7-3" "A symbolic TrueType font has an encoding"
    SymbolicCmap 31 "7.21.6-4" "8.4.5.7-4" "A symbolic TrueType font has no usable character map"
    UnicodeMissing 10 "7.21.7-1" "8.4.5.8-1" "A character has no Unicode value"
    UnicodeInvalid 10 "7.21.7-2" "8.4.5.8-2" "A character is mapped to U+0000, U+FEFF or U+FFFE"
    UnicodePrivateUse 10 "" "8.4.3-1" "A character is mapped to a private-use value and has no replacement text"
    NotdefShown 31 "7.21.8-1" "8.4.5.9-1" "The .notdef glyph is used"

    // Annotations and form fields.
    TabOrder 28 "7.18.3-1" "8.9.3.3-1" "A page with annotations does not set the tab order"
    AnnotationParent 28 "7.18.1-1" "8.9.2.3-1" "An annotation does not stand in an Annot element"
    AnnotationAlt 28 "7.18.1-2" "" "An annotation has no description"
    AnnotationAltDiffers 28 "" "8.9.4.2-1" "An annotation and its element are described differently"
    AnnotationLanguage 11 "7.2-24" "" "The language of an annotation's description is not known"
    LinkParent 28 "7.18.5-1" "8.2.5.20-1" "A link does not stand in a Link element"
    LinkContents 28 "7.18.5-2" "" "A link has no description"
    LinkTargets 28 "" "8.2.5.20-2" "Links to different places stand in one element"
    AnnotationInvisible 28 "" "8.9.2.2-1" "An annotation that viewers may not know how to show is part of the structure"
    AnnotationNoView 28 "" "8.9.2.2-2" "An annotation that is not shown is part of the structure"
    RichContentsDiffer 28 "" "8.9.2.3-2" "The rich text of an annotation says something else than its plain text"
    StampContents 28 "" "8.9.2.4.7-1" "A stamp has neither a name nor a description"
    InkContents 28 "" "8.9.2.4.8-1" "An ink annotation has no description"
    ScreenContents 28 "" "8.9.2.4.12-1" "A screen annotation has no description"
    ThreeDContents 28 "" "8.9.2.4.19-1" "A 3D annotation has no description"
    RichMediaContents 28 "" "8.9.2.4.19-2" "A rich media annotation has no description"
    AttachmentRelationship 28 "" "8.9.2.4.10-1" "An attached file does not say how it relates to the document"
    WatermarkParent 28 "" "8.9.2.4.16-1" "A watermark that is part of the structure does not stand in an Annot element"
    WidgetEmpty 28 "" "8.9.2.4.13-1" "A form field without size is part of the structure"
    WidgetActionContents 28 "" "8.10.2.3-2" "A form field with actions has no description of its own"
    RichValueDiffers 28 "" "8.10.3.3-1" "The rich text of a form field says something else than its value"
    WidgetParent 28 "7.18.4-1" "8.10.1-1" "A form field does not stand in a Form element"
    WidgetAlt 28 "7.18.1-3" "8.10.2.3-1" "A form field has no description"
    FormElementKids 28 "7.18.4-2" "" "A Form element holds something else than its one field"
    FormElementWidgets 28 "" "8.10.1-2" "A Form element holds more than one field"
    FieldLanguage 11 "7.2-25" "" "The language of a form field's description is not known"
    TrapNet 28 "7.18.2-1" "8.9.2.4.15-1" "A trap network annotation is used"
    PrinterMarkTagged 28 "7.18.8-1" "8.9.2.4.14-1" "A printer's mark is part of the structure"
    PopupTagged 28 "" "8.9.2.4.9-1" "A popup is part of the structure"
    SoundUsed 28 "" "8.9.2.4.11-1" "A sound annotation is used"
    MovieUsed 28 "" "8.9.2.4.11-2" "A movie annotation is used"
    MediaClipType 28 "7.18.6.2-1" "" "A media clip does not name its type"
    MediaClipAlt 28 "7.18.6.2-2" "" "A media clip has no description"
}

/// A part of PDF/UA.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Standard {
    /// PDF/UA-1, ISO 14289-1:2014, for PDF 1.7.
    Ua1,
    /// PDF/UA-2, ISO 14289-2:2024, for PDF 2.0.
    Ua2,
}

impl Rule {
    fn info(self) -> &'static (u8, &'static str, &'static str, &'static str) {
        &INFO[self as usize]
    }

    /// One sentence on what went wrong, without its full stop.
    #[must_use]
    pub fn summary(self) -> &'static str {
        self.info().3
    }

    /// The checkpoint of the Matterhorn Protocol 1.1 that covers the rule.
    #[must_use]
    pub fn checkpoint(self) -> u8 {
        self.info().0
    }

    /// Where `standard` states the rule: the clause, a hyphen, and the
    /// number of the test in the profiles of the veraPDF project. `None`
    /// when `standard` has no such rule.
    #[must_use]
    pub fn code(self, standard: Standard) -> Option<&'static str> {
        let info = self.info();
        let code = match standard {
            Standard::Ua1 => info.1,
            Standard::Ua2 => info.2,
        };
        (!code.is_empty()).then_some(code)
    }
}
