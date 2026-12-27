//! The insertion modes around the body: "initial" through "after head",
//! "in template", "after body" and the frameset modes (sections 13.2.6.4.1
//! to 13.2.6.4.6 and 13.2.6.4.18 to 13.2.6.4.23).

use super::{Flow, Formatting, Mode, TreeBuilder, is_all_whitespace, split_leading_whitespace};
use crate::atoms::Name;
use crate::dom::{NodeId, NodeKind};
use crate::tokenizer::{Doctype, State, Tag, Token};

/// Public identifier prefixes that put a document in quirks mode
/// (section 13.2.6.4.1), compared case-insensitively.
const QUIRKY_PUBLIC_PREFIXES: [&str; 55] = [
    "+//silmaril//dtd html pro v0r11 19970101//",
    "-//as//dtd html 3.0 aswedit + extensions//",
    "-//advasoft ltd//dtd html 3.0 aswedit + extensions//",
    "-//ietf//dtd html 2.0 level 1//",
    "-//ietf//dtd html 2.0 level 2//",
    "-//ietf//dtd html 2.0 strict level 1//",
    "-//ietf//dtd html 2.0 strict level 2//",
    "-//ietf//dtd html 2.0 strict//",
    "-//ietf//dtd html 2.0//",
    "-//ietf//dtd html 2.1e//",
    "-//ietf//dtd html 3.0//",
    "-//ietf//dtd html 3.2 final//",
    "-//ietf//dtd html 3.2//",
    "-//ietf//dtd html 3//",
    "-//ietf//dtd html level 0//",
    "-//ietf//dtd html level 1//",
    "-//ietf//dtd html level 2//",
    "-//ietf//dtd html level 3//",
    "-//ietf//dtd html strict level 0//",
    "-//ietf//dtd html strict level 1//",
    "-//ietf//dtd html strict level 2//",
    "-//ietf//dtd html strict level 3//",
    "-//ietf//dtd html strict//",
    "-//ietf//dtd html//",
    "-//metrius//dtd metrius presentational//",
    "-//microsoft//dtd internet explorer 2.0 html strict//",
    "-//microsoft//dtd internet explorer 2.0 html//",
    "-//microsoft//dtd internet explorer 2.0 tables//",
    "-//microsoft//dtd internet explorer 3.0 html strict//",
    "-//microsoft//dtd internet explorer 3.0 html//",
    "-//microsoft//dtd internet explorer 3.0 tables//",
    "-//netscape comm. corp.//dtd html//",
    "-//netscape comm. corp.//dtd strict html//",
    "-//o'reilly and associates//dtd html 2.0//",
    "-//o'reilly and associates//dtd html extended 1.0//",
    "-//o'reilly and associates//dtd html extended relaxed 1.0//",
    "-//sq//dtd html 2.0 hotmetal + extensions//",
    "-//softquad software//dtd hotmetal pro 6.0::19990601::extensions to html 4.0//",
    "-//softquad//dtd hotmetal pro 4.0::19971010::extensions to html 4.0//",
    "-//spyglass//dtd html 2.0 extended//",
    "-//sun microsystems corp.//dtd hotjava html//",
    "-//sun microsystems corp.//dtd hotjava strict html//",
    "-//w3c//dtd html 3 1995-03-24//",
    "-//w3c//dtd html 3.2 draft//",
    "-//w3c//dtd html 3.2 final//",
    "-//w3c//dtd html 3.2//",
    "-//w3c//dtd html 3.2s draft//",
    "-//w3c//dtd html 4.0 frameset//",
    "-//w3c//dtd html 4.0 transitional//",
    "-//w3c//dtd html experimental 19960712//",
    "-//w3c//dtd html experimental 970421//",
    "-//w3c//dtd w3 html//",
    "-//w3o//dtd w3 html 3.0//",
    "-//webtechs//dtd mozilla html 2.0//",
    "-//webtechs//dtd mozilla html//",
];

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.len() >= prefix.len()
        && text.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
}

/// Whether a DOCTYPE puts the document in quirks mode.
pub(crate) fn doctype_is_quirky(doctype: &Doctype) -> bool {
    if doctype.force_quirks || doctype.name.as_deref() != Some("html") {
        return true;
    }
    let public = doctype.public_id.as_deref().unwrap_or("");
    let exact = [
        "-//w3o//dtd w3 html strict 3.0//en//",
        "-/w3c/dtd html 4.0 transitional/en",
        "html",
    ];
    if exact.iter().any(|e| public.eq_ignore_ascii_case(e)) {
        return true;
    }
    if doctype.system_id.as_deref().is_some_and(|s| {
        s.eq_ignore_ascii_case("http://www.ibm.com/data/dtd/v11/ibmxhtml1-transitional.dtd")
    }) {
        return true;
    }
    if QUIRKY_PUBLIC_PREFIXES
        .iter()
        .any(|p| starts_with_ignore_case(public, p))
    {
        return true;
    }
    doctype.system_id.is_none()
        && (starts_with_ignore_case(public, "-//w3c//dtd html 4.01 frameset//")
            || starts_with_ignore_case(public, "-//w3c//dtd html 4.01 transitional//"))
}

impl<'a> TreeBuilder<'a> {
    pub(super) fn initial(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(text) => {
                let (_, rest) = split_leading_whitespace(&text);
                if rest.is_empty() {
                    return Flow::Done;
                }
                let rest = rest.to_owned();
                self.dom.quirks = true;
                self.mode = Mode::BeforeHtml;
                Flow::Reprocess(Token::Text(rest.into()))
            }
            Token::Comment(text) => {
                self.insert_comment(text, Some(NodeId::DOCUMENT));
                Flow::Done
            }
            Token::Doctype(doctype) => {
                self.dom.quirks = doctype_is_quirky(&doctype);
                let name = doctype.name.unwrap_or_default();
                let node = self.dom.create(NodeKind::Doctype(name));
                self.dom.append(NodeId::DOCUMENT, node);
                self.mode = Mode::BeforeHtml;
                Flow::Done
            }
            other => {
                self.dom.quirks = true;
                self.mode = Mode::BeforeHtml;
                Flow::Reprocess(other)
            }
        }
    }

    pub(super) fn before_html(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Doctype(_) => Flow::Done,
            Token::Comment(text) => {
                self.insert_comment(text, Some(NodeId::DOCUMENT));
                Flow::Done
            }
            Token::Text(text) if is_all_whitespace(&text) => Flow::Done,
            Token::Text(text) => {
                let rest = split_leading_whitespace(&text).1.to_owned();
                self.create_root(Vec::new());
                Flow::Reprocess(Token::Text(rest.into()))
            }
            Token::StartTag(tag) if tag.name() == Name::HTML => {
                self.create_root(super::plain_attrs(tag.attrs));
                Flow::Done
            }
            Token::EndTag(ref tag)
                if !matches!(tag.name(), Name::HEAD | Name::BODY | Name::HTML | Name::BR) =>
            {
                Flow::Done
            }
            other => {
                self.create_root(Vec::new());
                Flow::Reprocess(other)
            }
        }
    }

    fn create_root(&mut self, attrs: Vec<crate::dom::Attribute>) {
        let html = self.create_html(Name::HTML, attrs);
        self.dom.append(NodeId::DOCUMENT, html);
        self.open.push(html);
        self.mode = Mode::BeforeHead;
    }

    pub(super) fn before_head(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(text) if is_all_whitespace(&text) => Flow::Done,
            Token::Text(text) => {
                let rest = split_leading_whitespace(&text).1.to_owned();
                self.head = Some(self.insert_html_named(Name::HEAD));
                self.mode = Mode::InHead;
                Flow::Reprocess(Token::Text(rest.into()))
            }
            Token::Comment(text) => {
                self.insert_comment(text, None);
                Flow::Done
            }
            Token::Doctype(_) => Flow::Done,
            Token::StartTag(ref tag) if tag.name() == Name::HTML => {
                Flow::Using(Mode::InBody, token)
            }
            Token::StartTag(tag) if tag.name() == Name::HEAD => {
                self.head = Some(self.insert_html(tag));
                self.mode = Mode::InHead;
                Flow::Done
            }
            Token::EndTag(ref tag)
                if !matches!(tag.name(), Name::HEAD | Name::BODY | Name::HTML | Name::BR) =>
            {
                Flow::Done
            }
            other => {
                self.head = Some(self.insert_html_named(Name::HEAD));
                self.mode = Mode::InHead;
                Flow::Reprocess(other)
            }
        }
    }

    pub(super) fn in_head(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(text) => {
                let (space, rest) = split_leading_whitespace(&text);
                self.insert_text(space);
                if rest.is_empty() {
                    return Flow::Done;
                }
                let rest = rest.to_owned();
                self.pop();
                self.mode = Mode::AfterHead;
                Flow::Reprocess(Token::Text(rest.into()))
            }
            Token::Comment(text) => {
                self.insert_comment(text, None);
                Flow::Done
            }
            Token::Doctype(_) => Flow::Done,
            Token::StartTag(tag) => self.in_head_start(tag),
            Token::EndTag(tag) => self.in_head_end(tag),
            other => self.leave_head(other),
        }
    }

    fn leave_head(&mut self, token: Token<'a>) -> Flow<'a> {
        self.pop();
        self.mode = Mode::AfterHead;
        Flow::Reprocess(token)
    }

    fn in_head_start(&mut self, tag: Tag) -> Flow<'a> {
        match tag.name() {
            Name::HTML => Flow::Using(Mode::InBody, Token::StartTag(tag)),
            Name::BASE | Name::BASEFONT | Name::BGSOUND | Name::LINK | Name::META => {
                self.insert_html(tag);
                self.pop();
                Flow::Done
            }
            Name::TITLE => {
                self.parse_raw_text(tag, State::Rcdata);
                Flow::Done
            }
            Name::NOSCRIPT => {
                // Scripting is disabled.
                self.insert_html(tag);
                self.mode = Mode::InHeadNoscript;
                Flow::Done
            }
            Name::NOFRAMES | Name::STYLE => {
                self.parse_raw_text(tag, State::Rawtext);
                Flow::Done
            }
            Name::SCRIPT => {
                self.parse_raw_text(tag, State::ScriptData);
                Flow::Done
            }
            Name::TEMPLATE => {
                self.insert_html(tag);
                self.active.push(Formatting::Marker);
                self.frameset_ok = false;
                self.mode = Mode::InTemplate;
                self.template_modes.push(Mode::InTemplate);
                Flow::Done
            }
            Name::HEAD => Flow::Done,
            _ => self.leave_head(Token::StartTag(tag)),
        }
    }

    fn in_head_end(&mut self, tag: Tag) -> Flow<'a> {
        match tag.name() {
            Name::HEAD => {
                self.pop();
                self.mode = Mode::AfterHead;
                Flow::Done
            }
            Name::BODY | Name::HTML | Name::BR => self.leave_head(Token::EndTag(tag)),
            Name::TEMPLATE => {
                self.end_template();
                Flow::Done
            }
            _ => Flow::Done,
        }
    }

    pub(super) fn end_template(&mut self) {
        if !self.stack_has(Name::TEMPLATE) {
            return;
        }
        self.generate_all_implied_end_tags();
        self.pop_until(&[Name::TEMPLATE]);
        self.clear_formatting_to_marker();
        self.template_modes.pop();
        self.reset_insertion_mode();
    }

    pub(super) fn in_head_noscript(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Doctype(_) => Flow::Done,
            Token::StartTag(ref tag) if tag.name() == Name::HTML => {
                Flow::Using(Mode::InBody, token)
            }
            Token::EndTag(ref tag) if tag.name() == Name::NOSCRIPT => {
                self.pop();
                self.mode = Mode::InHead;
                Flow::Done
            }
            Token::Text(ref text) if is_all_whitespace(text) => Flow::Using(Mode::InHead, token),
            Token::Comment(_) => Flow::Using(Mode::InHead, token),
            Token::StartTag(ref tag)
                if matches!(
                    tag.name(),
                    Name::BASEFONT
                        | Name::BGSOUND
                        | Name::LINK
                        | Name::META
                        | Name::NOFRAMES
                        | Name::STYLE
                ) =>
            {
                Flow::Using(Mode::InHead, token)
            }
            Token::StartTag(ref tag) if matches!(tag.name(), Name::HEAD | Name::NOSCRIPT) => {
                Flow::Done
            }
            Token::EndTag(ref tag) if tag.name() != Name::BR => Flow::Done,
            Token::Text(text) => {
                let (space, rest) = split_leading_whitespace(&text);
                self.insert_text(space);
                let rest = rest.to_owned();
                self.pop();
                self.mode = Mode::InHead;
                Flow::Reprocess(Token::Text(rest.into()))
            }
            other => {
                self.pop();
                self.mode = Mode::InHead;
                Flow::Reprocess(other)
            }
        }
    }

    pub(super) fn after_head(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(text) => {
                let (space, rest) = split_leading_whitespace(&text);
                self.insert_text(space);
                if rest.is_empty() {
                    return Flow::Done;
                }
                let rest = rest.to_owned();
                self.insert_html_named(Name::BODY);
                self.mode = Mode::InBody;
                Flow::Reprocess(Token::Text(rest.into()))
            }
            Token::Comment(text) => {
                self.insert_comment(text, None);
                Flow::Done
            }
            Token::Doctype(_) => Flow::Done,
            Token::StartTag(tag) => self.after_head_start(tag),
            Token::EndTag(ref tag) if tag.name() == Name::TEMPLATE => {
                Flow::Using(Mode::InHead, token)
            }
            Token::EndTag(ref tag) if !matches!(tag.name(), Name::BODY | Name::HTML | Name::BR) => {
                Flow::Done
            }
            other => {
                self.insert_html_named(Name::BODY);
                self.mode = Mode::InBody;
                Flow::Reprocess(other)
            }
        }
    }

    fn after_head_start(&mut self, tag: Tag) -> Flow<'a> {
        match tag.name() {
            Name::HTML => Flow::Using(Mode::InBody, Token::StartTag(tag)),
            Name::BODY => {
                self.insert_html(tag);
                self.frameset_ok = false;
                self.mode = Mode::InBody;
                Flow::Done
            }
            Name::FRAMESET => {
                self.insert_html(tag);
                self.mode = Mode::InFrameset;
                Flow::Done
            }
            Name::BASE
            | Name::BASEFONT
            | Name::BGSOUND
            | Name::LINK
            | Name::META
            | Name::NOFRAMES
            | Name::SCRIPT
            | Name::STYLE
            | Name::TEMPLATE
            | Name::TITLE => {
                let Some(head) = self.head else {
                    return Flow::Done;
                };
                self.open.push(head);
                let flow = self.in_head_start(tag);
                self.remove_from_stack(head);
                flow
            }
            Name::HEAD => Flow::Done,
            _ => {
                self.insert_html_named(Name::BODY);
                self.mode = Mode::InBody;
                Flow::Reprocess(Token::StartTag(tag))
            }
        }
    }

    pub(super) fn in_template(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(_) | Token::Null | Token::Comment(_) | Token::Doctype(_) => {
                Flow::Using(Mode::InBody, token)
            }
            Token::StartTag(ref tag) => {
                let next = match tag.name() {
                    Name::BASE
                    | Name::BASEFONT
                    | Name::BGSOUND
                    | Name::LINK
                    | Name::META
                    | Name::NOFRAMES
                    | Name::SCRIPT
                    | Name::STYLE
                    | Name::TEMPLATE
                    | Name::TITLE => return Flow::Using(Mode::InHead, token),
                    Name::CAPTION | Name::COLGROUP | Name::TBODY | Name::TFOOT | Name::THEAD => {
                        Mode::InTable
                    }
                    Name::COL => Mode::InColumnGroup,
                    Name::TR => Mode::InTableBody,
                    Name::TD | Name::TH => Mode::InRow,
                    _ => Mode::InBody,
                };
                self.template_modes.pop();
                self.template_modes.push(next);
                self.mode = next;
                Flow::Reprocess(token)
            }
            Token::EndTag(ref tag) if tag.name() == Name::TEMPLATE => {
                Flow::Using(Mode::InHead, token)
            }
            Token::EndTag(_) => Flow::Done,
            Token::Eof => {
                if !self.stack_has(Name::TEMPLATE) {
                    return self.stop();
                }
                self.pop_until(&[Name::TEMPLATE]);
                self.clear_formatting_to_marker();
                self.template_modes.pop();
                self.reset_insertion_mode();
                Flow::Reprocess(Token::Eof)
            }
        }
    }

    pub(super) fn after_body(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(ref text) if is_all_whitespace(text) => Flow::Using(Mode::InBody, token),
            Token::Comment(text) => {
                let html = self.open.first().copied();
                self.insert_comment(text, html);
                Flow::Done
            }
            Token::Doctype(_) => Flow::Done,
            Token::StartTag(ref tag) if tag.name() == Name::HTML => {
                Flow::Using(Mode::InBody, token)
            }
            Token::EndTag(ref tag) if tag.name() == Name::HTML => {
                self.mode = Mode::AfterAfterBody;
                Flow::Done
            }
            Token::Eof => self.stop(),
            other => {
                self.mode = Mode::InBody;
                Flow::Reprocess(other)
            }
        }
    }

    pub(super) fn in_frameset(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(text) => {
                let spaces: String = text
                    .chars()
                    .filter(|&c| matches!(c, '\t' | '\n' | '\x0C' | ' '))
                    .collect();
                self.insert_text(&spaces);
                Flow::Done
            }
            Token::Comment(text) => {
                self.insert_comment(text, None);
                Flow::Done
            }
            Token::StartTag(ref tag) if tag.name() == Name::HTML => {
                Flow::Using(Mode::InBody, token)
            }
            Token::StartTag(tag) if tag.name() == Name::FRAMESET => {
                self.insert_html(tag);
                Flow::Done
            }
            Token::EndTag(ref tag) if tag.name() == Name::FRAMESET => {
                if self.open.len() > 1 {
                    self.pop();
                    if !self.current_is(Name::FRAMESET) {
                        self.mode = Mode::AfterFrameset;
                    }
                }
                Flow::Done
            }
            Token::StartTag(tag) if tag.name() == Name::FRAME => {
                self.insert_html(tag);
                self.pop();
                Flow::Done
            }
            Token::StartTag(ref tag) if tag.name() == Name::NOFRAMES => {
                Flow::Using(Mode::InHead, token)
            }
            Token::Eof => self.stop(),
            _ => Flow::Done,
        }
    }

    pub(super) fn after_frameset(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(_) | Token::Comment(_) => self.in_frameset(token),
            Token::StartTag(ref tag) if tag.name() == Name::HTML => {
                Flow::Using(Mode::InBody, token)
            }
            Token::EndTag(ref tag) if tag.name() == Name::HTML => {
                self.mode = Mode::AfterAfterFrameset;
                Flow::Done
            }
            Token::StartTag(ref tag) if tag.name() == Name::NOFRAMES => {
                Flow::Using(Mode::InHead, token)
            }
            Token::Eof => self.stop(),
            _ => Flow::Done,
        }
    }

    pub(super) fn after_after_body(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Comment(text) => {
                self.insert_comment(text, Some(NodeId::DOCUMENT));
                Flow::Done
            }
            Token::Doctype(_) => Flow::Using(Mode::InBody, token),
            Token::Text(ref text) if is_all_whitespace(text) => Flow::Using(Mode::InBody, token),
            Token::StartTag(ref tag) if tag.name() == Name::HTML => {
                Flow::Using(Mode::InBody, token)
            }
            Token::Eof => self.stop(),
            other => {
                self.mode = Mode::InBody;
                Flow::Reprocess(other)
            }
        }
    }

    pub(super) fn after_after_frameset(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Comment(text) => {
                self.insert_comment(text, Some(NodeId::DOCUMENT));
                Flow::Done
            }
            Token::Doctype(_) => Flow::Using(Mode::InBody, token),
            Token::Text(ref text) if is_all_whitespace(text) => Flow::Using(Mode::InBody, token),
            Token::StartTag(ref tag) if tag.name() == Name::HTML => {
                Flow::Using(Mode::InBody, token)
            }
            Token::StartTag(ref tag) if tag.name() == Name::NOFRAMES => {
                Flow::Using(Mode::InHead, token)
            }
            Token::Eof => self.stop(),
            _ => Flow::Done,
        }
    }
}
