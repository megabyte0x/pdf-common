//! The "in body" insertion mode (section 13.2.6.4.7) and "in select"
//! (section 13.2.6.4.16).

use super::names::{Scope, is_heading};
use super::{Flow, Formatting, Mode, TreeBuilder, is_all_whitespace};
use crate::atoms::Name;
use crate::dom::{AttrNamespace, Attribute, NodeId};
use crate::tokenizer::{State, Tag, Token};

/// Start tags that close an open `p` and insert a plain element.
fn is_block_start(name: Name) -> bool {
    matches!(
        name,
        Name::ADDRESS
            | Name::ARTICLE
            | Name::ASIDE
            | Name::BLOCKQUOTE
            | Name::CENTER
            | Name::DETAILS
            | Name::DIALOG
            | Name::DIR
            | Name::DIV
            | Name::DL
            | Name::FIELDSET
            | Name::FIGCAPTION
            | Name::FIGURE
            | Name::FOOTER
            | Name::HEADER
            | Name::HGROUP
            | Name::MAIN
            | Name::MENU
            | Name::NAV
            | Name::OL
            | Name::P
            | Name::SEARCH
            | Name::SECTION
            | Name::SUMMARY
            | Name::UL
    )
}

/// End tags handled by "generate implied end tags, pop until".
fn is_block_end(name: Name) -> bool {
    (is_block_start(name) && name != Name::P)
        || matches!(
            name,
            Name::BUTTON | Name::LISTING | Name::PRE | Name::SELECT
        )
}

pub(crate) fn is_formatting_name(name: Name) -> bool {
    matches!(
        name,
        Name::A
            | Name::B
            | Name::BIG
            | Name::CODE
            | Name::EM
            | Name::FONT
            | Name::I
            | Name::NOBR
            | Name::S
            | Name::SMALL
            | Name::STRIKE
            | Name::STRONG
            | Name::TT
            | Name::U
    )
}

impl<'a> TreeBuilder<'a> {
    pub(super) fn in_body(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Null | Token::Doctype(_) => Flow::Done,
            Token::Text(text) if text.is_empty() => Flow::Done,
            Token::Text(text) => {
                self.reconstruct_formatting();
                self.insert_text(&text);
                if !is_all_whitespace(&text) {
                    self.frameset_ok = false;
                }
                Flow::Done
            }
            Token::Comment(text) => {
                self.insert_comment(text, None);
                Flow::Done
            }
            Token::StartTag(tag) => self.in_body_start(tag),
            Token::EndTag(tag) => self.in_body_end(tag),
            Token::Eof => {
                if self.template_modes.is_empty() {
                    self.stop()
                } else {
                    Flow::Using(Mode::InTemplate, Token::Eof)
                }
            }
        }
    }

    fn in_body_start(&mut self, tag: Tag) -> Flow<'a> {
        let name = tag.name();
        match name {
            Name::HTML => self.merge_attrs_into(0, tag),
            Name::BASE
            | Name::BASEFONT
            | Name::BGSOUND
            | Name::LINK
            | Name::META
            | Name::NOFRAMES
            | Name::SCRIPT
            | Name::STYLE
            | Name::TEMPLATE
            | Name::TITLE => Flow::Using(Mode::InHead, Token::StartTag(tag)),
            Name::BODY => self.start_body_again(tag),
            Name::FRAMESET => self.start_frameset_in_body(tag),
            _ if is_block_start(name) => {
                self.close_p_if_in_button_scope();
                self.insert_html(tag);
                Flow::Done
            }
            _ if is_heading(name) => {
                self.close_p_if_in_button_scope();
                if self
                    .current()
                    .and_then(|n| self.html_name(n))
                    .is_some_and(is_heading)
                {
                    self.pop();
                }
                self.insert_html(tag);
                Flow::Done
            }
            Name::PRE | Name::LISTING => {
                self.close_p_if_in_button_scope();
                self.insert_html(tag);
                self.skip_next_newline();
                self.frameset_ok = false;
                Flow::Done
            }
            Name::FORM => self.start_form(tag),
            Name::LI | Name::DD | Name::DT => self.start_list_item(tag),
            Name::PLAINTEXT => {
                self.close_p_if_in_button_scope();
                self.insert_html(tag);
                self.tok.state = State::Plaintext;
                Flow::Done
            }
            Name::BUTTON => {
                if self.in_scope(Name::BUTTON) {
                    self.generate_implied_end_tags(None);
                    self.pop_until(&[Name::BUTTON]);
                }
                self.reconstruct_formatting();
                self.insert_html(tag);
                self.frameset_ok = false;
                Flow::Done
            }
            _ => self.in_body_start_inline(tag),
        }
    }

    fn in_body_start_inline(&mut self, tag: Tag) -> Flow<'a> {
        let name = tag.name();
        match name {
            Name::A => {
                if let Some(existing) = self.formatting_after_marker(Name::A) {
                    if !self.adoption_agency(Name::A) {
                        self.any_other_end_tag(Name::A);
                    }
                    self.remove_formatting(existing);
                    self.remove_from_stack(existing);
                }
                self.reconstruct_formatting();
                let node = self.insert_html(tag);
                self.push_formatting(node);
                Flow::Done
            }
            Name::NOBR => {
                self.reconstruct_formatting();
                if self.in_scope(Name::NOBR) {
                    // With no `nobr` after the last marker the algorithm
                    // falls back to "any other end tag".
                    if !self.adoption_agency(Name::NOBR) {
                        self.any_other_end_tag(Name::NOBR);
                    }
                    self.reconstruct_formatting();
                }
                let node = self.insert_html(tag);
                self.push_formatting(node);
                Flow::Done
            }
            _ if is_formatting_name(name) => {
                self.reconstruct_formatting();
                let node = self.insert_html(tag);
                self.push_formatting(node);
                Flow::Done
            }
            Name::APPLET | Name::MARQUEE | Name::OBJECT => {
                self.reconstruct_formatting();
                self.insert_html(tag);
                self.active.push(Formatting::Marker);
                self.frameset_ok = false;
                Flow::Done
            }
            Name::TABLE => {
                if !self.dom.quirks {
                    self.close_p_if_in_button_scope();
                }
                self.insert_html(tag);
                self.frameset_ok = false;
                self.mode = Mode::InTable;
                Flow::Done
            }
            _ => self.in_body_start_void(tag),
        }
    }

    fn in_body_start_void(&mut self, mut tag: Tag) -> Flow<'a> {
        let name = tag.name();
        match name {
            Name::AREA
            | Name::BR
            | Name::EMBED
            | Name::IMG
            | Name::KEYGEN
            | Name::WBR
            | Name::INPUT => {
                if name == Name::INPUT && self.in_scope(Name::SELECT) {
                    self.pop_until(&[Name::SELECT]);
                }
                let keeps_frameset = name == Name::INPUT
                    && tag
                        .attr(Name::TYPE)
                        .is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
                self.reconstruct_formatting();
                self.insert_html(tag);
                self.pop();
                if !keeps_frameset {
                    self.frameset_ok = false;
                }
                Flow::Done
            }
            Name::PARAM | Name::SOURCE | Name::TRACK => {
                self.insert_html(tag);
                self.pop();
                Flow::Done
            }
            Name::HR => {
                self.close_p_if_in_button_scope();
                if self.in_scope(Name::SELECT) {
                    self.generate_implied_end_tags(None);
                }
                self.insert_html(tag);
                self.pop();
                self.frameset_ok = false;
                Flow::Done
            }
            Name::IMAGE => {
                tag.name = Some(Name::IMG);
                Flow::Reprocess(Token::StartTag(tag))
            }
            Name::TEXTAREA => {
                self.insert_html(tag);
                self.skip_next_newline();
                self.tok.state = State::Rcdata;
                self.set_original_mode_and_text();
                self.frameset_ok = false;
                Flow::Done
            }
            Name::XMP => {
                self.close_p_if_in_button_scope();
                self.reconstruct_formatting();
                self.frameset_ok = false;
                self.parse_raw_text(tag, State::Rawtext);
                Flow::Done
            }
            Name::IFRAME => {
                self.frameset_ok = false;
                self.parse_raw_text(tag, State::Rawtext);
                Flow::Done
            }
            Name::NOEMBED => {
                self.parse_raw_text(tag, State::Rawtext);
                Flow::Done
            }
            _ => self.in_body_start_other(tag),
        }
    }

    fn in_body_start_other(&mut self, tag: Tag) -> Flow<'a> {
        match tag.name() {
            Name::SELECT => {
                // A nested select closes the open one and is dropped.
                if self.in_scope(Name::SELECT) {
                    self.pop_until(&[Name::SELECT]);
                } else {
                    self.reconstruct_formatting();
                    self.insert_html(tag);
                    self.frameset_ok = false;
                }
            }
            Name::OPTGROUP | Name::OPTION => {
                if self.in_scope(Name::SELECT) {
                    let except = (tag.name() == Name::OPTION).then_some(Name::OPTGROUP);
                    self.generate_implied_end_tags(except);
                } else if self.current_is(Name::OPTION) {
                    self.pop();
                }
                self.reconstruct_formatting();
                self.insert_html(tag);
            }
            Name::RB | Name::RTC => {
                if self.in_scope(Name::RUBY) {
                    self.generate_implied_end_tags(None);
                }
                self.insert_html(tag);
            }
            Name::RP | Name::RT => {
                if self.in_scope(Name::RUBY) {
                    self.generate_implied_end_tags(Some(Name::RTC));
                }
                self.insert_html(tag);
            }
            Name::MATH | Name::SVG => {
                self.reconstruct_formatting();
                self.insert_foreign_start(tag, None);
            }
            Name::CAPTION
            | Name::COL
            | Name::COLGROUP
            | Name::FRAME
            | Name::HEAD
            | Name::TBODY
            | Name::TD
            | Name::TFOOT
            | Name::TH
            | Name::THEAD
            | Name::TR => {}
            _ => {
                self.reconstruct_formatting();
                self.insert_html(tag);
            }
        }
        Flow::Done
    }

    /// Start tag `html` in body: merges attributes into the root element.
    fn merge_attrs_into(&mut self, index: usize, tag: Tag) -> Flow<'a> {
        if self.stack_has(Name::TEMPLATE) {
            return Flow::Done;
        }
        if let Some(&node) = self.open.get(index) {
            self.add_missing_attrs(node, tag);
        }
        Flow::Done
    }

    /// Adds the attributes of `tag` that `node` does not have yet.
    fn add_missing_attrs(&mut self, node: NodeId, tag: Tag) {
        let attrs_max = self.limits.attributes_per_element_max;
        let Some(element) = self.dom.element_mut(node) else {
            return;
        };
        for attr in tag.attrs {
            let present = element
                .attrs
                .iter()
                .any(|a| a.ns == AttrNamespace::None && a.name == attr.name);
            if !present && element.attrs.len() < attrs_max {
                element.attrs.push(Attribute {
                    ns: AttrNamespace::None,
                    name: attr.name,
                    value: attr.value,
                });
            }
        }
    }

    fn start_body_again(&mut self, tag: Tag) -> Flow<'a> {
        let second_is_body = self
            .open
            .get(1)
            .is_some_and(|&n| self.is_html(n, Name::BODY));
        if !second_is_body || self.open.len() == 1 || self.stack_has(Name::TEMPLATE) {
            return Flow::Done;
        }
        self.frameset_ok = false;
        let body = self.open[1];
        self.add_missing_attrs(body, tag);
        Flow::Done
    }

    fn start_frameset_in_body(&mut self, tag: Tag) -> Flow<'a> {
        let second_is_body = self
            .open
            .get(1)
            .is_some_and(|&n| self.is_html(n, Name::BODY));
        if self.open.len() == 1 || !second_is_body || !self.frameset_ok {
            return Flow::Done;
        }
        let body = self.open[1];
        self.dom.detach(body);
        self.open.truncate(1);
        self.insert_html(tag);
        self.mode = Mode::InFrameset;
        Flow::Done
    }

    fn start_form(&mut self, tag: Tag) -> Flow<'a> {
        let has_template = self.stack_has(Name::TEMPLATE);
        if self.form.is_some() && !has_template {
            return Flow::Done;
        }
        self.close_p_if_in_button_scope();
        let node = self.insert_html(tag);
        if !has_template {
            self.form = Some(node);
        }
        Flow::Done
    }

    fn start_list_item(&mut self, tag: Tag) -> Flow<'a> {
        let name = tag.name();
        self.frameset_ok = false;
        let matches_item = |n: Name| {
            if name == Name::LI {
                n == Name::LI
            } else {
                n == Name::DD || n == Name::DT
            }
        };
        for index in (0..self.open.len()).rev() {
            let node = self.open[index];
            let Some(element) = self.dom.element(node) else {
                continue;
            };
            let node_name = (element.ns == crate::dom::Namespace::Html).then_some(element.name);
            if let Some(found) = node_name.filter(|&n| matches_item(n)) {
                self.generate_implied_end_tags(Some(found));
                self.pop_until(&[found]);
                break;
            }
            let special = super::is_special(element);
            if special && !matches!(node_name, Some(Name::ADDRESS | Name::DIV | Name::P)) {
                break;
            }
        }
        self.close_p_if_in_button_scope();
        self.insert_html(tag);
        Flow::Done
    }

    fn in_body_end(&mut self, tag: Tag) -> Flow<'a> {
        let name = tag.name();
        match name {
            Name::TEMPLATE => Flow::Using(Mode::InHead, Token::EndTag(tag)),
            Name::BODY | Name::HTML => {
                if !self.in_scope(Name::BODY) {
                    return Flow::Done;
                }
                self.mode = Mode::AfterBody;
                if name == Name::HTML {
                    Flow::Reprocess(Token::EndTag(tag))
                } else {
                    Flow::Done
                }
            }
            _ if is_block_end(name) => {
                if self.in_scope(name) {
                    self.generate_implied_end_tags(None);
                    self.pop_until(&[name]);
                }
                Flow::Done
            }
            Name::FORM => {
                self.end_form();
                Flow::Done
            }
            Name::P => {
                if !self.in_button_scope(Name::P) {
                    self.insert_html_named(Name::P);
                }
                self.close_p_if_in_button_scope();
                Flow::Done
            }
            Name::LI | Name::DD | Name::DT => {
                let scope = if name == Name::LI {
                    Scope::ListItem
                } else {
                    Scope::Default
                };
                if self.in_scope_any(&[name], scope) {
                    self.generate_implied_end_tags(Some(name));
                    self.pop_until(&[name]);
                }
                Flow::Done
            }
            _ if is_heading(name) => {
                let headings = [Name::H1, Name::H2, Name::H3, Name::H4, Name::H5, Name::H6];
                if self.in_scope_any(&headings, Scope::Default) {
                    self.generate_implied_end_tags(None);
                    self.pop_until(&headings);
                }
                Flow::Done
            }
            _ if is_formatting_name(name) => {
                if !self.adoption_agency(name) {
                    self.any_other_end_tag(name);
                }
                Flow::Done
            }
            Name::APPLET | Name::MARQUEE | Name::OBJECT => {
                if self.in_scope(name) {
                    self.generate_implied_end_tags(None);
                    self.pop_until(&[name]);
                    self.clear_formatting_to_marker();
                }
                Flow::Done
            }
            Name::BR => Flow::Reprocess(Token::StartTag(Tag {
                name: Some(Name::BR),
                attrs: Vec::new(),
                self_closing: false,
            })),
            _ => {
                self.any_other_end_tag(name);
                Flow::Done
            }
        }
    }

    fn end_form(&mut self) {
        if self.stack_has(Name::TEMPLATE) {
            if self.in_scope(Name::FORM) {
                self.generate_implied_end_tags(None);
                self.pop_until(&[Name::FORM]);
            }
            return;
        }
        let node = self.form.take();
        let Some(node) = node.filter(|&n| self.node_in_scope(n)) else {
            return;
        };
        self.generate_implied_end_tags(None);
        self.remove_from_stack(node);
    }

    /// "Any other end tag" in the "in body" insertion mode.
    pub(super) fn any_other_end_tag(&mut self, name: Name) {
        for index in (0..self.open.len()).rev() {
            let node = self.open[index];
            if self.is_html(node, name) {
                self.generate_implied_end_tags(Some(name));
                self.open.truncate(index);
                return;
            }
            if self.dom.element(node).is_some_and(super::is_special) {
                return;
            }
        }
    }
}
