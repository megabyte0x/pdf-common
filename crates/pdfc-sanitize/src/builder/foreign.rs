//! Foreign content: SVG and MathML (section 13.2.6.5) and the attribute
//! adjustments of section 13.2.6.1.

use super::names::{breaks_out_of_foreign_content, svg_attribute_name, svg_tag_name};
use super::{Flow, TreeBuilder};
use crate::atoms::Name;
use crate::dom::{AttrNamespace, Attribute, Namespace};
use crate::tokenizer::{REPLACEMENT, Tag, Token};

impl<'a> TreeBuilder<'a> {
    pub(super) fn foreign_content(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Null => {
                self.insert_text(REPLACEMENT);
                Flow::Done
            }
            Token::Text(text) => {
                self.insert_text(&text);
                if !super::is_all_whitespace(&text) {
                    self.frameset_ok = false;
                }
                Flow::Done
            }
            Token::Comment(text) => {
                self.insert_comment(text, None);
                Flow::Done
            }
            Token::Doctype(_) | Token::Eof => Flow::Done,
            Token::StartTag(tag) => self.foreign_start(tag),
            Token::EndTag(tag) => self.foreign_end(tag),
        }
    }

    fn breaks_out(tag: &Tag) -> bool {
        let name = tag.name();
        breaks_out_of_foreign_content(name)
            || (name == Name::FONT
                && [Name::COLOR, Name::FACE, Name::SIZE]
                    .iter()
                    .any(|&a| tag.attr(a).is_some()))
    }

    /// Pops until the current node is a MathML text integration point, an
    /// HTML integration point or an HTML element.
    fn pop_to_html_context(&mut self) {
        while let Some(current) = self.current() {
            let Some(element) = self.dom.element(current) else {
                return;
            };
            if element.ns == Namespace::Html
                || element.html_integration_point
                || super::is_mathml_text_integration_point(element)
            {
                return;
            }
            self.pop();
        }
    }

    fn foreign_start(&mut self, tag: Tag) -> Flow<'a> {
        if Self::breaks_out(&tag) {
            self.pop_to_html_context();
            return Flow::Reprocess(Token::StartTag(tag));
        }
        let ns = self
            .current()
            .and_then(|n| self.dom.element(n))
            .map_or(Namespace::Html, |e| e.ns);
        self.insert_foreign_start(tag, Some(ns));
        Flow::Done
    }

    fn foreign_end(&mut self, tag: Tag) -> Flow<'a> {
        let name = tag.name();
        if name == Name::BR || name == Name::P {
            self.pop_to_html_context();
            return Flow::Reprocess(Token::EndTag(tag));
        }
        let token_text = self.tok.interner.text(name).to_owned();
        for index in (0..self.open.len()).rev() {
            let node = self.open[index];
            let Some(element) = self.dom.element(node) else {
                continue;
            };
            if index != self.open.len() - 1 && element.ns == Namespace::Html {
                return Flow::Reprocess(Token::EndTag(tag));
            }
            if index == 0 {
                return Flow::Done;
            }
            let element_name = element.name;
            if self
                .tok
                .interner
                .text(element_name)
                .eq_ignore_ascii_case(&token_text)
            {
                self.open.truncate(index);
                return Flow::Done;
            }
        }
        Flow::Done
    }

    /// Inserts an SVG or MathML element for a start tag. `ns` is the
    /// namespace of the adjusted current node, or `None` when the tag
    /// itself (`svg` or `math`) decides.
    pub(super) fn insert_foreign_start(&mut self, tag: Tag, ns: Option<Namespace>) {
        let ns = ns.unwrap_or(if tag.name() == Name::MATH {
            Namespace::MathMl
        } else {
            Namespace::Svg
        });
        let self_closing = tag.self_closing;
        let mut name = tag.name();
        if ns == Namespace::Svg
            && let Some(adjusted) = svg_tag_name(self.tok.interner.text(name))
        {
            name = self.tok.interner.intern(adjusted);
        }
        let html_integration_point = match ns {
            Namespace::Svg => matches!(name, Name::FOREIGN_OBJECT | Name::DESC | Name::TITLE),
            Namespace::MathMl => {
                name == Name::ANNOTATION_XML
                    && tag.attr(Name::ENCODING).is_some_and(|e| {
                        e.eq_ignore_ascii_case("text/html")
                            || e.eq_ignore_ascii_case("application/xhtml+xml")
                    })
            }
            Namespace::Html => false,
        };
        let attrs = self.adjust_foreign_attrs(tag.attrs, ns);
        let node = self.create_element(ns, name, attrs, html_integration_point);
        self.insert_created(node);
        if self_closing {
            self.pop();
        }
    }

    fn adjust_foreign_attrs(
        &mut self,
        attrs: Vec<crate::tokenizer::Attr>,
        ns: Namespace,
    ) -> Vec<Attribute> {
        let mut out = Vec::with_capacity(attrs.len());
        for attr in attrs {
            let text = self.tok.interner.text(attr.name);
            let (attr_ns, local) = match text {
                "xlink:actuate" | "xlink:arcrole" | "xlink:href" | "xlink:role" | "xlink:show"
                | "xlink:title" | "xlink:type" => {
                    (AttrNamespace::XLink, Some(text[6..].to_owned()))
                }
                "xml:lang" | "xml:space" => (AttrNamespace::Xml, Some(text[4..].to_owned())),
                "xmlns" => (AttrNamespace::Xmlns, None),
                "xmlns:xlink" => (AttrNamespace::Xmlns, Some("xlink".to_owned())),
                "definitionurl" if ns == Namespace::MathMl => {
                    (AttrNamespace::None, Some("definitionURL".to_owned()))
                }
                _ if ns == Namespace::Svg => (
                    AttrNamespace::None,
                    svg_attribute_name(text).map(str::to_owned),
                ),
                _ => (AttrNamespace::None, None),
            };
            let name = match local {
                Some(local) => self.tok.interner.intern(&local),
                None => attr.name,
            };
            // Two source attributes can map to the same adjusted name
            // (`xlink:href` is distinct from `href`, so this is rare).
            if out
                .iter()
                .any(|a: &Attribute| a.ns == attr_ns && a.name == name)
            {
                continue;
            }
            out.push(Attribute {
                ns: attr_ns,
                name,
                value: attr.value,
            });
        }
        out
    }
}
