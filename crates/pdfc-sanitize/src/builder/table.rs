//! Table insertion modes (sections 13.2.6.4.9 to 13.2.6.4.15).

use super::{Flow, Formatting, Mode, TreeBuilder, split_leading_whitespace};
use crate::atoms::Name;
use crate::tokenizer::{Tag, Token};

fn start_name(token: &Token<'_>) -> Option<Name> {
    match token {
        Token::StartTag(tag) => Some(tag.name()),
        _ => None,
    }
}

fn end_name(token: &Token<'_>) -> Option<Name> {
    match token {
        Token::EndTag(tag) => Some(tag.name()),
        _ => None,
    }
}

impl<'a> TreeBuilder<'a> {
    fn clear_to_context(&mut self, names: &[Name]) {
        while let Some(current) = self.current() {
            if self.html_name(current).is_some_and(|n| names.contains(&n)) {
                return;
            }
            self.pop();
        }
    }

    fn clear_to_table_context(&mut self) {
        self.clear_to_context(&[Name::TABLE, Name::TEMPLATE, Name::HTML]);
    }

    fn clear_to_table_body_context(&mut self) {
        self.clear_to_context(&[
            Name::TBODY,
            Name::TFOOT,
            Name::THEAD,
            Name::TEMPLATE,
            Name::HTML,
        ]);
    }

    fn clear_to_row_context(&mut self) {
        self.clear_to_context(&[Name::TR, Name::TEMPLATE, Name::HTML]);
    }

    /// "Anything else" in "in table": foster-parent through "in body".
    pub(super) fn table_anything_else(&mut self, token: Token<'a>) -> Flow<'a> {
        self.foster_parenting = true;
        let flow = self.in_body(token);
        self.foster_parenting = false;
        match flow {
            Flow::Reprocess(token) if self.mode == Mode::InTable => Flow::Foster(token),
            Flow::Using(mode, token) => {
                self.foster_parenting = true;
                let flow = self.process(mode, token);
                self.foster_parenting = false;
                flow
            }
            other => other,
        }
    }

    pub(super) fn in_table(&mut self, token: Token<'a>) -> Flow<'a> {
        let current_is_table_part =
            self.current()
                .and_then(|n| self.html_name(n))
                .is_some_and(|n| {
                    matches!(
                        n,
                        Name::TABLE
                            | Name::TBODY
                            | Name::TEMPLATE
                            | Name::TFOOT
                            | Name::THEAD
                            | Name::TR
                    )
                });
        match token {
            Token::Text(_) | Token::Null if current_is_table_part => self.begin_table_text(token),
            Token::Comment(text) => {
                self.insert_comment(text, None);
                Flow::Done
            }
            Token::Doctype(_) => Flow::Done,
            Token::StartTag(tag) => self.in_table_start(tag),
            Token::EndTag(tag) => self.in_table_end(tag),
            Token::Eof => Flow::Using(Mode::InBody, Token::Eof),
            other => self.table_anything_else(other),
        }
    }

    fn in_table_start(&mut self, tag: Tag) -> Flow<'a> {
        match tag.name() {
            Name::CAPTION => {
                self.clear_to_table_context();
                self.active.push(Formatting::Marker);
                self.insert_html(tag);
                self.mode = Mode::InCaption;
                Flow::Done
            }
            Name::COLGROUP => {
                self.clear_to_table_context();
                self.insert_html(tag);
                self.mode = Mode::InColumnGroup;
                Flow::Done
            }
            Name::COL => {
                self.clear_to_table_context();
                self.insert_html_named(Name::COLGROUP);
                self.mode = Mode::InColumnGroup;
                Flow::Reprocess(Token::StartTag(tag))
            }
            Name::TBODY | Name::TFOOT | Name::THEAD => {
                self.clear_to_table_context();
                self.insert_html(tag);
                self.mode = Mode::InTableBody;
                Flow::Done
            }
            Name::TD | Name::TH | Name::TR => {
                self.clear_to_table_context();
                self.insert_html_named(Name::TBODY);
                self.mode = Mode::InTableBody;
                Flow::Reprocess(Token::StartTag(tag))
            }
            Name::TABLE => {
                if !self.in_table_scope(Name::TABLE) {
                    return Flow::Done;
                }
                self.pop_until(&[Name::TABLE]);
                self.reset_insertion_mode();
                Flow::Reprocess(Token::StartTag(tag))
            }
            Name::STYLE | Name::SCRIPT | Name::TEMPLATE => {
                Flow::Using(Mode::InHead, Token::StartTag(tag))
            }
            Name::INPUT
                if tag
                    .attr(Name::TYPE)
                    .is_some_and(|t| t.eq_ignore_ascii_case("hidden")) =>
            {
                self.insert_html(tag);
                self.pop();
                Flow::Done
            }
            Name::FORM => {
                if self.stack_has(Name::TEMPLATE) || self.form.is_some() {
                    return Flow::Done;
                }
                let node = self.insert_html(tag);
                self.form = Some(node);
                self.pop();
                Flow::Done
            }
            _ => self.table_anything_else(Token::StartTag(tag)),
        }
    }

    fn in_table_end(&mut self, tag: Tag) -> Flow<'a> {
        match tag.name() {
            Name::TABLE => {
                if self.in_table_scope(Name::TABLE) {
                    self.pop_until(&[Name::TABLE]);
                    self.reset_insertion_mode();
                }
                Flow::Done
            }
            Name::BODY
            | Name::CAPTION
            | Name::COL
            | Name::COLGROUP
            | Name::HTML
            | Name::TBODY
            | Name::TD
            | Name::TFOOT
            | Name::TH
            | Name::THEAD
            | Name::TR => Flow::Done,
            Name::TEMPLATE => Flow::Using(Mode::InHead, Token::EndTag(tag)),
            _ => self.table_anything_else(Token::EndTag(tag)),
        }
    }

    fn close_caption(&mut self) -> bool {
        if !self.in_table_scope(Name::CAPTION) {
            return false;
        }
        self.generate_implied_end_tags(None);
        self.pop_until(&[Name::CAPTION]);
        self.clear_formatting_to_marker();
        self.mode = Mode::InTable;
        true
    }

    pub(super) fn in_caption(&mut self, token: Token<'a>) -> Flow<'a> {
        let start = start_name(&token);
        let end = end_name(&token);
        if end == Some(Name::CAPTION) {
            self.close_caption();
            return Flow::Done;
        }
        let reprocess_start = start.is_some_and(|n| {
            matches!(
                n,
                Name::CAPTION
                    | Name::COL
                    | Name::COLGROUP
                    | Name::TBODY
                    | Name::TD
                    | Name::TFOOT
                    | Name::TH
                    | Name::THEAD
                    | Name::TR
            )
        });
        if reprocess_start || end == Some(Name::TABLE) {
            return if self.close_caption() {
                Flow::Reprocess(token)
            } else {
                Flow::Done
            };
        }
        let ignored_end = end.is_some_and(|n| {
            matches!(
                n,
                Name::BODY
                    | Name::COL
                    | Name::COLGROUP
                    | Name::HTML
                    | Name::TBODY
                    | Name::TD
                    | Name::TFOOT
                    | Name::TH
                    | Name::THEAD
                    | Name::TR
            )
        });
        if ignored_end {
            return Flow::Done;
        }
        self.in_body(token)
    }

    pub(super) fn in_column_group(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(text) => {
                let (space, rest) = split_leading_whitespace(&text);
                self.insert_text(space);
                if rest.is_empty() {
                    return Flow::Done;
                }
                let rest = rest.to_owned();
                self.column_group_anything_else(Token::Text(rest.into()))
            }
            Token::Comment(text) => {
                self.insert_comment(text, None);
                Flow::Done
            }
            Token::Doctype(_) => Flow::Done,
            Token::StartTag(ref tag) if tag.name() == Name::HTML => {
                Flow::Using(Mode::InBody, token)
            }
            Token::StartTag(tag) if tag.name() == Name::COL => {
                self.insert_html(tag);
                self.pop();
                Flow::Done
            }
            Token::EndTag(ref tag) if tag.name() == Name::COLGROUP => {
                if self.current_is(Name::COLGROUP) {
                    self.pop();
                    self.mode = Mode::InTable;
                }
                Flow::Done
            }
            Token::EndTag(ref tag) if tag.name() == Name::COL => Flow::Done,
            Token::StartTag(ref tag) if tag.name() == Name::TEMPLATE => {
                Flow::Using(Mode::InHead, token)
            }
            Token::EndTag(ref tag) if tag.name() == Name::TEMPLATE => {
                Flow::Using(Mode::InHead, token)
            }
            Token::Eof => Flow::Using(Mode::InBody, token),
            other => self.column_group_anything_else(other),
        }
    }

    fn column_group_anything_else(&mut self, token: Token<'a>) -> Flow<'a> {
        if !self.current_is(Name::COLGROUP) {
            return Flow::Done;
        }
        self.pop();
        self.mode = Mode::InTable;
        Flow::Reprocess(token)
    }

    pub(super) fn in_table_body(&mut self, token: Token<'a>) -> Flow<'a> {
        let start = start_name(&token);
        let end = end_name(&token);
        match (start, end) {
            (Some(Name::TR), _) => {
                self.clear_to_table_body_context();
                if let Token::StartTag(tag) = token {
                    self.insert_html(tag);
                }
                self.mode = Mode::InRow;
                Flow::Done
            }
            (Some(Name::TH | Name::TD), _) => {
                self.clear_to_table_body_context();
                self.insert_html_named(Name::TR);
                self.mode = Mode::InRow;
                Flow::Reprocess(token)
            }
            (_, Some(name @ (Name::TBODY | Name::TFOOT | Name::THEAD))) => {
                if self.in_table_scope(name) {
                    self.clear_to_table_body_context();
                    self.pop();
                    self.mode = Mode::InTable;
                }
                Flow::Done
            }
            (
                Some(
                    Name::CAPTION
                    | Name::COL
                    | Name::COLGROUP
                    | Name::TBODY
                    | Name::TFOOT
                    | Name::THEAD,
                ),
                _,
            )
            | (_, Some(Name::TABLE)) => {
                let any = self.in_scope_any(
                    &[Name::TBODY, Name::THEAD, Name::TFOOT],
                    super::names::Scope::Table,
                );
                if !any {
                    return Flow::Done;
                }
                self.clear_to_table_body_context();
                self.pop();
                self.mode = Mode::InTable;
                Flow::Reprocess(token)
            }
            (
                _,
                Some(
                    Name::BODY
                    | Name::CAPTION
                    | Name::COL
                    | Name::COLGROUP
                    | Name::HTML
                    | Name::TD
                    | Name::TH
                    | Name::TR,
                ),
            ) => Flow::Done,
            _ => self.in_table(token),
        }
    }

    fn close_row(&mut self) -> bool {
        if !self.in_table_scope(Name::TR) {
            return false;
        }
        self.clear_to_row_context();
        self.pop();
        self.mode = Mode::InTableBody;
        true
    }

    pub(super) fn in_row(&mut self, token: Token<'a>) -> Flow<'a> {
        let start = start_name(&token);
        let end = end_name(&token);
        match (start, end) {
            (Some(Name::TH | Name::TD), _) => {
                self.clear_to_row_context();
                if let Token::StartTag(tag) = token {
                    self.insert_html(tag);
                }
                self.mode = Mode::InCell;
                self.active.push(Formatting::Marker);
                Flow::Done
            }
            (_, Some(Name::TR)) => {
                self.close_row();
                Flow::Done
            }
            (
                Some(
                    Name::CAPTION
                    | Name::COL
                    | Name::COLGROUP
                    | Name::TBODY
                    | Name::TFOOT
                    | Name::THEAD
                    | Name::TR,
                ),
                _,
            )
            | (_, Some(Name::TABLE)) => {
                if self.close_row() {
                    Flow::Reprocess(token)
                } else {
                    Flow::Done
                }
            }
            (_, Some(name @ (Name::TBODY | Name::TFOOT | Name::THEAD))) => {
                if !self.in_table_scope(name) || !self.close_row() {
                    return Flow::Done;
                }
                Flow::Reprocess(token)
            }
            (
                _,
                Some(
                    Name::BODY
                    | Name::CAPTION
                    | Name::COL
                    | Name::COLGROUP
                    | Name::HTML
                    | Name::TD
                    | Name::TH,
                ),
            ) => Flow::Done,
            _ => self.in_table(token),
        }
    }

    fn close_cell(&mut self) {
        self.generate_implied_end_tags(None);
        self.pop_until(&[Name::TD, Name::TH]);
        self.clear_formatting_to_marker();
        self.mode = Mode::InRow;
    }

    pub(super) fn in_cell(&mut self, token: Token<'a>) -> Flow<'a> {
        let start = start_name(&token);
        let end = end_name(&token);
        match (start, end) {
            (_, Some(name @ (Name::TD | Name::TH))) => {
                if self.in_table_scope(name) {
                    self.generate_implied_end_tags(None);
                    self.pop_until(&[name]);
                    self.clear_formatting_to_marker();
                    self.mode = Mode::InRow;
                }
                Flow::Done
            }
            (
                Some(
                    Name::CAPTION
                    | Name::COL
                    | Name::COLGROUP
                    | Name::TBODY
                    | Name::TD
                    | Name::TFOOT
                    | Name::TH
                    | Name::THEAD
                    | Name::TR,
                ),
                _,
            ) => {
                if !self.in_scope_any(&[Name::TD, Name::TH], super::names::Scope::Table) {
                    return Flow::Done;
                }
                self.close_cell();
                Flow::Reprocess(token)
            }
            (_, Some(Name::BODY | Name::CAPTION | Name::COL | Name::COLGROUP | Name::HTML)) => {
                Flow::Done
            }
            (
                _,
                Some(name @ (Name::TABLE | Name::TBODY | Name::TFOOT | Name::THEAD | Name::TR)),
            ) => {
                if !self.in_table_scope(name) {
                    return Flow::Done;
                }
                self.close_cell();
                Flow::Reprocess(token)
            }
            _ => self.in_body(token),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_names() {
        assert_eq!(start_name(&Token::Eof), None);
        assert_eq!(end_name(&Token::Null), None);
    }
}
