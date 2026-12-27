//! The sanitiser: policy compilation, the tree walk, and the
//! serialise-reparse stability loop.

use std::collections::HashSet;

use crate::atoms::{Interner, Name, STATIC_NAMES};
use crate::builder::{self, is_mathml_text_integration_point};
use crate::clobber::is_clobbering;
use crate::config::{Config, Limits};
use crate::dom::{AttrNamespace, Attribute, Dom, Element, Namespace, NodeId, NodeKind};
use crate::error::SanitizeError;
use crate::policy::{self, NameSet};
use crate::serialize::{escape_into, is_raw_text_parent, serialize_children_into, serialize_node};
use crate::stable;
use crate::url::{UrlRules, srcset_allowed, style_allowed, url_allowed};

/// Serialise-reparse rounds before giving up on a stable result.
const STABILITY_ROUNDS_MAX: usize = 4;

/// Prefix added to `id` and `name` by [`Config::sanitize_named_props`].
const NAMED_PROPS_PREFIX: &str = "user-content-";

/// Raw-text element names whose end tag inside an attribute value hints at
/// a mutation-XSS attempt.
const RAW_TEXT_CLOSERS: [&str; 14] = [
    "</style",
    "</script",
    "</title",
    "</textarea",
    "</noscript",
    "</noembed",
    "</noframes",
    "</xmp",
    "</iframe",
    "</plaintext",
    "</template",
    "</select",
    "</svg",
    "</math",
];

fn ns_index(ns: Namespace) -> usize {
    match ns {
        Namespace::Html => 0,
        Namespace::Svg => 1,
        Namespace::MathMl => 2,
    }
}

/// The policy with the configuration's additions and removals applied.
#[derive(Clone, Debug)]
struct Policy {
    tags: [NameSet; 3],
    attrs: [NameSet; 3],
    custom_tags: HashSet<String>,
    forbidden_custom_tags: HashSet<String>,
    custom_attrs: HashSet<String>,
    forbidden_custom_attrs: HashSet<String>,
    schemes: Vec<String>,
}

/// Static atoms equal to `name` ignoring ASCII case.
fn static_matches(name: &str) -> impl Iterator<Item = Name> + '_ {
    STATIC_NAMES
        .iter()
        .enumerate()
        .filter(move |(_, text)| text.eq_ignore_ascii_case(name))
        .map(|(index, _)| Name(index as u32))
}

fn apply(sets: &mut [NameSet; 3], custom: &mut HashSet<String>, names: &[String], add: bool) {
    for name in names {
        let lower = name.to_ascii_lowercase();
        for atom in static_matches(&lower) {
            for set in sets.iter_mut() {
                if add {
                    set.insert(atom);
                } else {
                    set.remove(atom);
                }
            }
        }
        custom.insert(lower);
    }
}

impl Policy {
    fn compile(config: &Config) -> Self {
        let svg = |set: NameSet| {
            if config.allow_svg {
                set
            } else {
                NameSet::EMPTY
            }
        };
        let math = |set: NameSet| {
            if config.allow_mathml {
                set
            } else {
                NameSet::EMPTY
            }
        };
        let mut tags = [
            policy::HTML_TAGS,
            svg(policy::SVG_TAGS),
            math(policy::MATHML_TAGS),
        ];
        let mut attrs = [
            policy::HTML_ATTRS,
            svg(policy::SVG_ATTRS),
            math(policy::MATHML_ATTRS),
        ];
        let mut custom_tags = HashSet::new();
        let mut forbidden_custom_tags = HashSet::new();
        let mut custom_attrs = HashSet::new();
        let mut forbidden_custom_attrs = HashSet::new();
        apply(&mut tags, &mut custom_tags, &config.add_tags, true);
        apply(
            &mut tags,
            &mut forbidden_custom_tags,
            &config.forbid_tags,
            false,
        );
        apply(&mut attrs, &mut custom_attrs, &config.add_attributes, true);
        apply(
            &mut attrs,
            &mut forbidden_custom_attrs,
            &config.forbid_attributes,
            false,
        );
        let mut schemes: Vec<String> = ["http", "https", "mailto", "tel"].map(str::to_owned).into();
        schemes.extend(
            config
                .add_uri_schemes
                .iter()
                .map(|s| s.to_ascii_lowercase()),
        );
        Self {
            tags,
            attrs,
            custom_tags,
            forbidden_custom_tags,
            custom_attrs,
            forbidden_custom_attrs,
            schemes,
        }
    }
}

/// What happens to an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Keep,
    /// Replace the element by its children.
    Unwrap,
    /// Remove the element and its subtree.
    Drop,
}

/// An HTML sanitiser with a fixed configuration. Build it once and reuse
/// it; [`Sanitizer::sanitize`] takes `&self`.
#[derive(Clone, Debug)]
pub struct Sanitizer {
    config: Config,
    policy: Policy,
    /// Skip the reparse round when [`stable::is_reparse_stable`] proves
    /// it unnecessary. Always on outside tests.
    fast_path: bool,
}

impl Default for Sanitizer {
    fn default() -> Self {
        Self::new(Config::default())
    }
}

impl Sanitizer {
    /// Compiles `config`.
    ///
    /// # Panics
    ///
    /// If the limits are unusable (for example `depth_max` below 8).
    #[must_use]
    pub fn new(config: Config) -> Self {
        config.limits.assert_valid();
        let policy = Policy::compile(&config);
        Self {
            config,
            policy,
            fast_path: true,
        }
    }

    /// The configuration in use.
    #[must_use]
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Sanitises `input` and returns safe markup: the body's contents, or
    /// the whole `<html>` element with [`Config::whole_document`].
    ///
    /// The result is serialised, reparsed and sanitised again until it no
    /// longer changes, so what a browser builds from it is exactly the
    /// sanitised tree (mutation-XSS defence). If that does not settle
    /// within a few rounds, the text content alone is returned, escaped.
    ///
    /// # Errors
    ///
    /// Only when a [`Limits`] value is exceeded.
    pub fn sanitize(&self, input: &str) -> Result<String, SanitizeError> {
        let limits = &self.config.limits;
        let mut dom = if self.config.force_body && !self.config.whole_document {
            builder::parse_in_body(input, limits, true)?
        } else {
            builder::parse_document(input, limits)?
        };
        let leading = if self.config.whole_document || self.config.force_body {
            ""
        } else {
            leading_whitespace(input)
        };
        let mut out = self.clean_and_serialize(&mut dom, leading);
        if self.fast_path
            && !self.config.whole_document
            && let Some(root) = output_root(&dom, false)
            && stable::is_reparse_stable(&dom, root)
        {
            return Ok(out);
        }
        let reparse_limits = Limits {
            input_bytes_max: usize::MAX,
            nodes_max: limits
                .nodes_max
                .saturating_mul(2)
                .min(u32::MAX as usize / 2),
            ..*limits
        };
        for _ in 0..STABILITY_ROUNDS_MAX {
            let mut again = if self.config.whole_document {
                builder::parse_document(&out, &reparse_limits)?
            } else {
                builder::parse_in_body(&out, &reparse_limits, false)?
            };
            let next = self.clean_and_serialize(&mut again, "");
            if next == out {
                return Ok(out);
            }
            out = next;
            dom = again;
        }
        Ok(text_fallback(&dom))
    }

    fn clean_and_serialize(&self, dom: &mut Dom, leading: &str) -> String {
        let Some(root) = output_root(dom, self.config.whole_document) else {
            return String::new();
        };
        self.clean(dom, root);
        let mut out = String::with_capacity(leading.len() + dom.node_count() * 16);
        out.push_str(leading);
        if self.config.whole_document {
            out.push_str(&serialize_node(dom, root));
        } else {
            serialize_children_into(dom, root, &mut out);
        }
        out
    }

    /// Sanitises the subtree of `root` (not `root` itself) in place.
    fn clean(&self, dom: &mut Dom, root: NodeId) {
        let mut roots = vec![root];
        // Template contents are queued as further roots; each fragment is
        // visited once.
        while let Some(subtree) = roots.pop() {
            self.clean_subtree(dom, subtree, &mut roots);
        }
    }

    fn clean_subtree(&self, dom: &mut Dom, root: NodeId, roots: &mut Vec<NodeId>) {
        let mut cursor = dom.first_child(root);
        while let Some(node) = cursor {
            let skip_children = dom.next_in_subtree(root, node, true);
            cursor = match &dom.node(node).kind {
                NodeKind::Text(_) => skip_children,
                NodeKind::Comment(text) if self.comment_allowed(text) => skip_children,
                NodeKind::Element(_) => match self.decide(dom, node) {
                    Action::Keep => {
                        self.clean_attributes(dom, node);
                        if let Some(contents) = dom.element(node).and_then(|e| e.template_contents)
                        {
                            roots.push(contents);
                        }
                        dom.next_in_subtree(root, node, false)
                    }
                    Action::Unwrap => {
                        let first = dom.first_child(node);
                        dom.unwrap_node(node);
                        first.or(skip_children)
                    }
                    Action::Drop => {
                        dom.detach(node);
                        skip_children
                    }
                },
                _ => {
                    dom.detach(node);
                    skip_children
                }
            };
        }
    }

    fn comment_allowed(&self, text: &str) -> bool {
        self.config.allow_comments && !text.contains(['<', '>'])
    }

    fn element_allowed(&self, dom: &Dom, element: &Element) -> bool {
        if element.name.is_static() {
            return self.policy.tags[ns_index(element.ns)].contains(element.name);
        }
        let lower = dom.name_text(element.name).to_ascii_lowercase();
        self.policy.custom_tags.contains(&lower)
            && !self.policy.forbidden_custom_tags.contains(&lower)
    }

    fn decide(&self, dom: &Dom, node: NodeId) -> Action {
        let Some(element) = dom.element(node) else {
            return Action::Drop;
        };
        if !self.element_allowed(dom, element) {
            let drops_content = if element.ns == Namespace::Html {
                policy::HTML_DROP_CONTENT.contains(element.name)
            } else {
                policy::FOREIGN_DROP_CONTENT.contains(element.name)
            };
            return if self.config.keep_content && !drops_content {
                Action::Unwrap
            } else {
                Action::Drop
            };
        }
        if !namespace_ok(dom, node, element) {
            return Action::Drop;
        }
        if is_raw_text_parent(element) && has_markup_like_text(&dom.text_content(node)) {
            return Action::Drop;
        }
        Action::Keep
    }

    fn clean_attributes(&self, dom: &mut Dom, node: NodeId) {
        let Some(element) = dom.element_mut(node) else {
            return;
        };
        let (ns, name) = (element.ns, element.name);
        let mut attrs = std::mem::take(&mut element.attrs);
        attrs.retain_mut(|attr| self.attribute_allowed(&dom.interner, ns, name, attr));
        if let Some(element) = dom.element_mut(node) {
            element.attrs = attrs;
        }
    }

    fn url_rules(&self, data_images: bool) -> UrlRules<'_> {
        UrlRules {
            schemes: &self.policy.schemes,
            data_images,
            unknown_protocols: self.config.allow_unknown_protocols,
        }
    }

    /// Whether `attr` may stay on element `element_name` in `ns`; may
    /// rewrite its value (named-property prefixing).
    fn attribute_allowed(
        &self,
        interner: &Interner,
        ns: Namespace,
        element_name: Name,
        attr: &mut Attribute,
    ) -> bool {
        let text = interner.text(attr.name);
        if text.len() >= 2 && text.as_bytes()[..2].eq_ignore_ascii_case(b"on") {
            return false;
        }
        if self.config.safe_for_xml && has_xml_closer(&attr.value) {
            return false;
        }
        match attr.ns {
            AttrNamespace::None => {}
            AttrNamespace::XLink if ns == Namespace::Svg && attr.name == Name::HREF => {
                let data = policy::data_uri_allowed(ns, element_name, Name::HREF);
                return url_allowed(&attr.value, self.url_rules(data));
            }
            AttrNamespace::XLink => return ns == Namespace::Svg && attr.name == Name::TITLE,
            AttrNamespace::Xml => return matches!(attr.name, Name::LANG | Name::SPACE),
            AttrNamespace::Xmlns => return false,
        }
        let listed = if attr.name.is_static() {
            self.policy.attrs[ns_index(ns)].contains(attr.name)
        } else {
            let lower = text.to_ascii_lowercase();
            self.policy.custom_attrs.contains(&lower)
                && !self.policy.forbidden_custom_attrs.contains(&lower)
        };
        if !listed {
            return self.generic_attribute_allowed(text);
        }
        self.value_allowed(ns, element_name, attr)
    }

    /// `data-*` and `aria-*` attributes, which carry no URL.
    fn generic_attribute_allowed(&self, text: &str) -> bool {
        if self.policy.forbidden_custom_attrs.contains(text) {
            return false;
        }
        if let Some(rest) = text.strip_prefix("data-") {
            return self.config.allow_data_attributes && valid_data_suffix(rest);
        }
        if let Some(rest) = text.strip_prefix("aria-") {
            return self.config.allow_aria_attributes
                && !rest.is_empty()
                && rest.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'
                });
        }
        false
    }

    fn value_allowed(&self, ns: Namespace, element_name: Name, attr: &mut Attribute) -> bool {
        match attr.name {
            Name::ID | Name::NAME => {
                if self.config.sanitize_dom && is_clobbering(&attr.value) {
                    return false;
                }
                if self.config.sanitize_named_props && !attr.value.starts_with(NAMED_PROPS_PREFIX) {
                    attr.value.insert_str(0, NAMED_PROPS_PREFIX);
                }
                true
            }
            Name::STYLE => style_allowed(&attr.value, self.url_rules(false)),
            Name::SRCSET => {
                let data = policy::data_uri_allowed(ns, element_name, Name::SRCSET);
                srcset_allowed(&attr.value, self.url_rules(data))
            }
            name if policy::URI_SAFE_ATTRS.contains(name) => true,
            name => {
                let data = policy::data_uri_allowed(ns, element_name, name);
                url_allowed(&attr.value, self.url_rules(data))
            }
        }
    }
}

/// `[A-Za-z0-9._-]` and anything from U+00B7 up, at least one character.
fn valid_data_suffix(rest: &str) -> bool {
    !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') || c >= '\u{B7}')
}

/// Comment closers or a raw-text end tag inside an attribute value.
fn has_xml_closer(value: &str) -> bool {
    if !value.contains(['<', '>']) {
        return false;
    }
    if value.contains("-->") || value.contains("--!>") || value.contains("]]>") {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    RAW_TEXT_CLOSERS.iter().any(|closer| lower.contains(closer))
}

/// `<` followed by `/`, `!` or a letter: text that would be markup if
/// the element were parsed differently.
fn has_markup_like_text(text: &str) -> bool {
    text.as_bytes()
        .windows(2)
        .any(|w| w[0] == b'<' && (w[1] == b'/' || w[1] == b'!' || w[1].is_ascii_alphabetic()))
}

/// Whether `node` sits where the HTML parser could have put an element of
/// its namespace (the namespace confusion check).
fn namespace_ok(dom: &Dom, node: NodeId, element: &Element) -> bool {
    let Some(parent) = dom.parent(node).and_then(|p| dom.element(p)) else {
        return match element.ns {
            Namespace::Html => true,
            Namespace::Svg => element.name == Name::SVG,
            Namespace::MathMl => element.name == Name::MATH,
        };
    };
    let text_point = is_mathml_text_integration_point(parent);
    match element.ns {
        Namespace::Html => {
            parent.ns == Namespace::Html || parent.html_integration_point || text_point
        }
        Namespace::Svg => match parent.ns {
            Namespace::Html => element.name == Name::SVG,
            Namespace::MathMl => {
                element.name == Name::SVG
                    && (text_point
                        || (parent.name == Name::ANNOTATION_XML && !parent.html_integration_point))
            }
            Namespace::Svg => !parent.html_integration_point || element.name == Name::SVG,
        },
        Namespace::MathMl => match parent.ns {
            Namespace::Html => element.name == Name::MATH,
            Namespace::Svg => parent.html_integration_point && element.name == Name::MATH,
            Namespace::MathMl if text_point => {
                matches!(element.name, Name::MGLYPH | Name::MALIGNMARK | Name::MATH)
            }
            Namespace::MathMl => !parent.html_integration_point || element.name == Name::MATH,
        },
    }
}

/// The `<body>` (or `<html>`) element of a parsed document.
fn output_root(dom: &Dom, whole_document: bool) -> Option<NodeId> {
    let html = dom.child_element(NodeId::DOCUMENT, Name::HTML)?;
    if whole_document {
        return Some(html);
    }
    dom.children(html)
        .find(|&child| dom.element(child).is_some_and(|e| e.is_html(Name::BODY)))
}

fn leading_whitespace(input: &str) -> &str {
    let end = input
        .bytes()
        .position(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        .unwrap_or(input.len());
    &input[..end]
}

/// The escaped text of the output root: the last resort when the markup
/// never settles.
fn text_fallback(dom: &Dom) -> String {
    let mut out = String::new();
    if let Some(root) = output_root(dom, false).or_else(|| output_root(dom, true)) {
        escape_into(&mut out, &dom.text_content(root), false);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert!(valid_data_suffix("foo-bar.baz"));
        assert!(!valid_data_suffix(""));
        assert!(!valid_data_suffix("a\"b"));
        assert!(has_xml_closer("x</STYLE>"));
        assert!(has_xml_closer("a-->b"));
        assert!(!has_xml_closer("a > b"));
        assert!(has_markup_like_text("a</b"));
        assert!(!has_markup_like_text("a < b"));
        assert_eq!(leading_whitespace("  \nx "), "  \n");
    }

    #[test]
    fn fast_path_matches_full_loop() {
        let fast = Sanitizer::default();
        let slow = Sanitizer {
            fast_path: false,
            ..Sanitizer::default()
        };
        let parts = [
            "<p>",
            "</p>",
            "<b>",
            "<a href=x onclick=y>",
            "</a>",
            "<table>",
            "<tr>",
            "<td>",
            "<div>",
            "<li>",
            "<ul>",
            "<h2>",
            "<object>",
            "<img src=x>",
            "<pre>\n",
            "x",
            "&#13;",
            "<form>",
            "<svg>",
            "<x-y>",
            "<caption>",
            "<dd>",
            "<select>",
            "<i>",
            "</i>",
            "<span id=a>",
        ];
        let mut seed = 0x9e37_79b9_u64;
        for _ in 0..2000 {
            let mut input = String::new();
            for _ in 0..10 {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                input.push_str(parts[(seed % parts.len() as u64) as usize]);
            }
            assert_eq!(
                fast.sanitize(&input).ok(),
                slow.sanitize(&input).ok(),
                "input {input:?}"
            );
        }
    }
}
