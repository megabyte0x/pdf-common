//! Configuration and limits.

/// Resource limits for parsing untrusted markup. Exceeding one is an
/// error, never a panic or an unbounded allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest accepted input, in bytes. Default: 64 MiB.
    pub input_bytes_max: usize,
    /// Most nodes one parse may create. Default: 4 194 304.
    pub nodes_max: usize,
    /// Deepest nesting of open elements; past it, new elements become
    /// siblings instead of children, as in browsers. Default: 512.
    pub depth_max: usize,
    /// Most attributes on one tag. Default: 1024.
    pub attributes_per_element_max: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            input_bytes_max: 64 << 20,
            nodes_max: 1 << 22,
            depth_max: 512,
            attributes_per_element_max: 1024,
        }
    }
}

impl Limits {
    pub(crate) fn assert_valid(&self) {
        assert!(self.depth_max >= 8, "depth_max must be at least 8");
        assert!(self.nodes_max >= 8, "nodes_max must be at least 8");
        assert!(
            self.nodes_max <= u32::MAX as usize / 2,
            "nodes_max must fit node ids"
        );
    }
}

/// Sanitiser settings. [`Config::default`] is the DOMPurify-like default
/// policy described in the crate documentation.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Config {
    /// Extra element names to allow (ASCII case-insensitive), in every
    /// namespace. Default: none.
    pub add_tags: Vec<String>,
    /// Element names to remove even if allowed. Takes precedence over
    /// everything else. Default: none.
    pub forbid_tags: Vec<String>,
    /// Extra attribute names to allow, on every element. Event handler
    /// attributes (`on*`) can never be allowed. Default: none.
    pub add_attributes: Vec<String>,
    /// Attribute names to remove even if allowed. Default: none.
    pub forbid_attributes: Vec<String>,
    /// URL schemes allowed besides `http`, `https`, `mailto` and `tel`
    /// (lower-case, without `:`). Default: none.
    pub add_uri_schemes: Vec<String>,
    /// Keep `data-*` attributes with a valid name. Default: `true`.
    pub allow_data_attributes: bool,
    /// Keep `aria-*` attributes with a valid name. Default: `true`.
    pub allow_aria_attributes: bool,
    /// Allow URLs with any scheme except `data:` and `*script:`. Default:
    /// `false`.
    pub allow_unknown_protocols: bool,
    /// Keep SVG markup. Default: `true`.
    pub allow_svg: bool,
    /// Keep MathML markup. Default: `true`.
    pub allow_mathml: bool,
    /// Keep comments that contain no `<` or `>`. Default: `false`.
    pub allow_comments: bool,
    /// Replace a removed element by its children instead of dropping its
    /// subtree (elements whose content is code or hidden, such as `script`,
    /// `style` or `title`, are always dropped whole). Default: `true`.
    pub keep_content: bool,
    /// Return the whole `<html>` element instead of the body's contents.
    /// Default: `false`.
    pub whole_document: bool,
    /// Parse the input as if it followed `<body>`, so leading `<style>`,
    /// `<title>` or `<meta>` are not moved to the head. Default: `false`.
    pub force_body: bool,
    /// Remove `id` and `name` values that would clobber DOM properties.
    /// Default: `true`.
    pub sanitize_dom: bool,
    /// Prefix every `id` and `name` with `user-content-`. Default: `false`.
    pub sanitize_named_props: bool,
    /// Remove attributes holding comment or raw-text closers (`-->`,
    /// `</style` and the like), a mutation-XSS precaution. Default: `true`.
    pub safe_for_xml: bool,
    /// Parser limits.
    pub limits: Limits,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            add_tags: Vec::new(),
            forbid_tags: Vec::new(),
            add_attributes: Vec::new(),
            forbid_attributes: Vec::new(),
            add_uri_schemes: Vec::new(),
            allow_data_attributes: true,
            allow_aria_attributes: true,
            allow_unknown_protocols: false,
            allow_svg: true,
            allow_mathml: true,
            allow_comments: false,
            keep_content: true,
            whole_document: false,
            force_body: false,
            sanitize_dom: true,
            sanitize_named_props: false,
            safe_for_xml: true,
            limits: Limits::default(),
        }
    }
}
