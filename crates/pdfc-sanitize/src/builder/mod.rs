//! Tree construction: the insertion modes of the HTML Living Standard,
//! section 13.2.6, with scripting disabled (as for `DOMParser`).
//!
//! The builder pulls tokens from the tokenizer, keeps the stack of open
//! elements and the list of active formatting elements, and builds a
//! [`Dom`]. Handlers return a [`Flow`] instead of calling each other, so
//! "reprocess the token" never recurses.

mod body;
mod foreign;
mod formatting;
mod head;
mod names;
mod table;

use std::borrow::Cow;

use crate::atoms::{Interner, Name};
use crate::config::Limits;
use crate::dom::{AttrNamespace, Attribute, Dom, Element, Namespace, NodeId, NodeKind};
use crate::error::SanitizeError;
use crate::tokenizer::{State, Tag, Token, Tokenizer, normalize_newlines};

pub(crate) use names::{is_mathml_text_integration_point, is_special};

/// Insertion modes (section 13.2.4.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Initial,
    BeforeHtml,
    BeforeHead,
    InHead,
    InHeadNoscript,
    AfterHead,
    InBody,
    Text,
    InTable,
    InTableText,
    InCaption,
    InColumnGroup,
    InTableBody,
    InRow,
    InCell,
    InTemplate,
    AfterBody,
    InFrameset,
    AfterFrameset,
    AfterAfterBody,
    AfterAfterFrameset,
}

/// What to do after a handler ran.
pub(crate) enum Flow<'a> {
    Done,
    /// Reprocess the token in the (possibly changed) current mode.
    Reprocess(Token<'a>),
    /// Process the token using the rules of another mode.
    Using(Mode, Token<'a>),
    /// Continue table processing under the dispatcher's token budget.
    Foster(Token<'a>),
}

/// An entry of the list of active formatting elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Formatting {
    Marker,
    Element(NodeId),
}

/// Most reprocessing steps any token can need; a safety net.
const REPROCESS_MAX: usize = 32;

// The flags are the parser state variables of section 13.2.4.5.
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct TreeBuilder<'a> {
    pub(crate) tok: Tokenizer<'a>,
    pub(crate) dom: Dom,
    pub(crate) mode: Mode,
    original_mode: Mode,
    pub(crate) template_modes: Vec<Mode>,
    pub(crate) open: Vec<NodeId>,
    pub(crate) active: Vec<Formatting>,
    pub(crate) head: Option<NodeId>,
    pub(crate) form: Option<NodeId>,
    pub(crate) frameset_ok: bool,
    pub(crate) foster_parenting: bool,
    pending_table_text: String,
    pending_table_text_has_content: bool,
    skip_newline: bool,
    pub(crate) limits: Limits,
    error: Option<SanitizeError>,
    done: bool,
}

/// Parses a whole document, as `DOMParser` does for `text/html`.
pub(crate) fn parse_document(input: &str, limits: &Limits) -> Result<Dom, SanitizeError> {
    parse(input, limits, None)
}

/// Parses `input` as if it followed `<body>`: every node lands in the body.
/// `quirks` selects the document mode (it only changes whether `<table>`
/// closes an open `<p>`).
pub(crate) fn parse_in_body(
    input: &str,
    limits: &Limits,
    quirks: bool,
) -> Result<Dom, SanitizeError> {
    parse(input, limits, Some(quirks))
}

fn parse(input: &str, limits: &Limits, in_body: Option<bool>) -> Result<Dom, SanitizeError> {
    if input.len() > limits.input_bytes_max {
        return Err(SanitizeError::InputTooLarge);
    }
    let normalized = normalize_newlines(input);
    let mut builder = TreeBuilder::new(&normalized, limits);
    if let Some(quirks) = in_body {
        builder.start_in_body(quirks);
    }
    builder.run()?;
    Ok(builder.dom)
}

impl<'a> TreeBuilder<'a> {
    fn new(input: &'a str, limits: &Limits) -> Self {
        let tok = Tokenizer::new(
            input,
            Interner::default(),
            limits.attributes_per_element_max,
        );
        // A rough guess: one node per 24 bytes of markup.
        let capacity = (input.len() / 24).min(limits.nodes_max);
        Self {
            tok,
            dom: Dom::new(Interner::default(), capacity),
            mode: Mode::Initial,
            original_mode: Mode::InBody,
            template_modes: Vec::new(),
            open: Vec::with_capacity(64),
            active: Vec::new(),
            head: None,
            form: None,
            frameset_ok: true,
            foster_parenting: false,
            pending_table_text: String::new(),
            pending_table_text_has_content: false,
            skip_newline: false,
            limits: *limits,
            error: None,
            done: false,
        }
    }

    /// Creates `<html><head></head><body>` and switches to "in body".
    fn start_in_body(&mut self, quirks: bool) {
        self.dom.quirks = quirks;
        let html = self.create_html(Name::HTML, Vec::new());
        self.dom.append(NodeId::DOCUMENT, html);
        self.open.push(html);
        let head = self.create_html(Name::HEAD, Vec::new());
        self.dom.append(html, head);
        self.head = Some(head);
        let body = self.create_html(Name::BODY, Vec::new());
        self.dom.append(html, body);
        self.open.push(body);
        self.mode = Mode::InBody;
    }

    fn run(&mut self) -> Result<(), SanitizeError> {
        while !self.done {
            let mut token = self.tok.next_token();
            if self.skip_newline {
                self.skip_newline = false;
                token = strip_leading_newline(token);
                // A lone LF is ignored outright: it must not, for example,
                // reconstruct formatting elements.
                if token == Token::Text(Cow::Borrowed("")) {
                    continue;
                }
            }
            if let Some(limit) = self.tok.limit_hit {
                let _ = limit;
                return Err(SanitizeError::TooManyAttributes);
            }
            if token == Token::Eof {
                self.done = true;
            }
            self.dispatch(token);
            if let Some(error) = self.error {
                return Err(error);
            }
            self.tok.allow_cdata = self
                .open
                .last()
                .and_then(|&n| self.dom.element(n))
                .is_some_and(|e| e.ns != Namespace::Html);
        }
        // Move the interned names into the document.
        self.dom.interner = std::mem::take(&mut self.tok.interner);
        Ok(())
    }

    /// The tree construction dispatcher (section 13.2.6).
    fn dispatch(&mut self, token: Token<'a>) {
        let mut flow = if self.use_html_rules(&token) {
            self.process(self.mode, token)
        } else {
            self.foreign_content(token)
        };
        // Some chains (end of file inside nested templates) pop one element
        // per round, so the stack depth bounds them.
        for _ in 0..REPROCESS_MAX + self.open.len() {
            flow = match flow {
                Flow::Done => return,
                Flow::Reprocess(token) => self.process(self.mode, token),
                Flow::Using(mode, token) => self.process(mode, token),
                Flow::Foster(token) => self.table_anything_else(token),
            };
        }
        debug_assert!(false, "token reprocessed too often");
    }

    fn use_html_rules(&self, token: &Token<'_>) -> bool {
        let Some(&current) = self.open.last() else {
            return true;
        };
        let Some(element) = self.dom.element(current) else {
            return true;
        };
        if element.ns == Namespace::Html || *token == Token::Eof {
            return true;
        }
        let is_text = matches!(token, Token::Text(_) | Token::Null);
        let start_name = match token {
            Token::StartTag(tag) => Some(tag.name()),
            _ => None,
        };
        if is_mathml_text_integration_point(element) {
            if is_text {
                return true;
            }
            if let Some(name) = start_name {
                return name != Name::MGLYPH && name != Name::MALIGNMARK;
            }
        }
        if element.ns == Namespace::MathMl
            && element.name == Name::ANNOTATION_XML
            && start_name == Some(Name::SVG)
        {
            return true;
        }
        element.html_integration_point && (is_text || start_name.is_some())
    }

    pub(crate) fn process(&mut self, mode: Mode, token: Token<'a>) -> Flow<'a> {
        match mode {
            Mode::Initial => self.initial(token),
            Mode::BeforeHtml => self.before_html(token),
            Mode::BeforeHead => self.before_head(token),
            Mode::InHead => self.in_head(token),
            Mode::InHeadNoscript => self.in_head_noscript(token),
            Mode::AfterHead => self.after_head(token),
            Mode::InBody => self.in_body(token),
            Mode::Text => self.text_mode(token),
            Mode::InTable => self.in_table(token),
            Mode::InTableText => self.in_table_text(token),
            Mode::InCaption => self.in_caption(token),
            Mode::InColumnGroup => self.in_column_group(token),
            Mode::InTableBody => self.in_table_body(token),
            Mode::InRow => self.in_row(token),
            Mode::InCell => self.in_cell(token),
            Mode::InTemplate => self.in_template(token),
            Mode::AfterBody => self.after_body(token),
            Mode::InFrameset => self.in_frameset(token),
            Mode::AfterFrameset => self.after_frameset(token),
            Mode::AfterAfterBody => self.after_after_body(token),
            Mode::AfterAfterFrameset => self.after_after_frameset(token),
        }
    }

    pub(crate) fn stop(&mut self) -> Flow<'a> {
        self.done = true;
        self.open.clear();
        Flow::Done
    }

    // ----- node creation -------------------------------------------------

    fn new_node(&mut self, kind: NodeKind) -> NodeId {
        if self.dom.node_count() >= self.limits.nodes_max {
            self.error = Some(SanitizeError::TooManyNodes);
        }
        self.dom.create(kind)
    }

    pub(crate) fn create_element(
        &mut self,
        ns: Namespace,
        name: Name,
        attrs: Vec<Attribute>,
        html_integration_point: bool,
    ) -> NodeId {
        let is_template = ns == Namespace::Html && name == Name::TEMPLATE;
        let template_contents = is_template.then(|| self.new_node(NodeKind::Fragment));
        self.new_node(NodeKind::Element(Element {
            ns,
            name,
            attrs,
            template_contents,
            html_integration_point,
        }))
    }

    pub(crate) fn create_html(&mut self, name: Name, attrs: Vec<Attribute>) -> NodeId {
        self.create_element(Namespace::Html, name, attrs, false)
    }

    // ----- the stack of open elements -------------------------------------

    pub(crate) fn current(&self) -> Option<NodeId> {
        self.open.last().copied()
    }

    pub(crate) fn current_is(&self, name: Name) -> bool {
        self.current().is_some_and(|n| self.is_html(n, name))
    }

    pub(crate) fn is_html(&self, node: NodeId, name: Name) -> bool {
        self.dom.element(node).is_some_and(|e| e.is_html(name))
    }

    pub(crate) fn html_name(&self, node: NodeId) -> Option<Name> {
        self.dom
            .element(node)
            .filter(|e| e.ns == Namespace::Html)
            .map(|e| e.name)
    }

    pub(crate) fn pop(&mut self) -> Option<NodeId> {
        self.open.pop()
    }

    /// Pops elements until an HTML element named one of `names` is popped.
    pub(crate) fn pop_until(&mut self, names: &[Name]) {
        while let Some(node) = self.open.pop() {
            if self.html_name(node).is_some_and(|n| names.contains(&n)) {
                return;
            }
        }
    }
    pub(crate) fn remove_from_stack(&mut self, target: NodeId) {
        if let Some(index) = self.open.iter().rposition(|&n| n == target) {
            self.open.remove(index);
        }
    }

    pub(crate) fn stack_has(&self, name: Name) -> bool {
        self.open.iter().any(|&n| self.is_html(n, name))
    }

    /// "Has an element in scope" with one of the scope variants.
    pub(crate) fn in_scope_any(&self, targets: &[Name], scope: names::Scope) -> bool {
        for &node in self.open.iter().rev() {
            let Some(element) = self.dom.element(node) else {
                continue;
            };
            if element.ns == Namespace::Html && targets.contains(&element.name) {
                return true;
            }
            if names::is_scope_boundary(element, scope) {
                return false;
            }
        }
        false
    }

    pub(crate) fn in_scope(&self, target: Name) -> bool {
        self.in_scope_any(&[target], names::Scope::Default)
    }

    pub(crate) fn in_button_scope(&self, target: Name) -> bool {
        self.in_scope_any(&[target], names::Scope::Button)
    }

    pub(crate) fn in_table_scope(&self, target: Name) -> bool {
        self.in_scope_any(&[target], names::Scope::Table)
    }

    pub(crate) fn node_in_scope(&self, target: NodeId) -> bool {
        for &node in self.open.iter().rev() {
            if node == target {
                return true;
            }
            if let Some(element) = self.dom.element(node)
                && names::is_scope_boundary(element, names::Scope::Default)
            {
                return false;
            }
        }
        false
    }

    /// Generates implied end tags, except for HTML elements named `except`.
    pub(crate) fn generate_implied_end_tags(&mut self, except: Option<Name>) {
        while let Some(name) = self.current().and_then(|n| self.html_name(n)) {
            if Some(name) == except || !names::has_implied_end_tag(name) {
                return;
            }
            self.open.pop();
        }
    }

    pub(crate) fn generate_all_implied_end_tags(&mut self) {
        while let Some(name) = self.current().and_then(|n| self.html_name(n)) {
            if !names::has_implied_end_tag_thorough(name) {
                return;
            }
            self.open.pop();
        }
    }

    pub(crate) fn close_p_if_in_button_scope(&mut self) {
        if self.in_button_scope(Name::P) {
            self.generate_implied_end_tags(Some(Name::P));
            self.pop_until(&[Name::P]);
        }
    }

    // ----- insertion -------------------------------------------------------

    /// The appropriate place for inserting a node (section 13.2.6.1):
    /// `(parent, insert before)`.
    pub(crate) fn insertion_place(
        &self,
        override_target: Option<NodeId>,
    ) -> (NodeId, Option<NodeId>) {
        let target = override_target
            .or_else(|| self.current())
            .unwrap_or(NodeId::DOCUMENT);
        let fosters = self.foster_parenting
            && self.dom.element(target).is_some_and(|e| {
                e.ns == Namespace::Html
                    && matches!(
                        e.name,
                        Name::TABLE | Name::TBODY | Name::TFOOT | Name::THEAD | Name::TR
                    )
            });
        let (parent, before) = if fosters {
            self.foster_place()
        } else {
            (target, None)
        };
        self.redirect_into_template(parent, before)
    }

    fn foster_place(&self) -> (NodeId, Option<NodeId>) {
        let last_template = self
            .open
            .iter()
            .rposition(|&n| self.is_html(n, Name::TEMPLATE));
        let last_table = self
            .open
            .iter()
            .rposition(|&n| self.is_html(n, Name::TABLE));
        if let Some(template) = last_template
            && last_table.is_none_or(|table| template > table)
        {
            return (self.open[template], None);
        }
        let Some(table_index) = last_table else {
            return (self.open.first().copied().unwrap_or(NodeId::DOCUMENT), None);
        };
        let table = self.open[table_index];
        if let Some(parent) = self.dom.parent(table) {
            return (parent, Some(table));
        }
        let above = table_index
            .checked_sub(1)
            .map_or(NodeId::DOCUMENT, |i| self.open[i]);
        (above, None)
    }

    fn redirect_into_template(
        &self,
        parent: NodeId,
        before: Option<NodeId>,
    ) -> (NodeId, Option<NodeId>) {
        match self.dom.element(parent).and_then(|e| e.template_contents) {
            Some(contents) => (contents, None),
            None => (parent, before),
        }
    }

    pub(crate) fn insert_node_at(&mut self, node: NodeId, place: (NodeId, Option<NodeId>)) {
        match place {
            (parent, Some(before)) => self.dom.insert_before(parent, node, before),
            (parent, None) => self.dom.append(parent, node),
        }
    }

    /// Inserts a newly created element at the appropriate place and pushes
    /// it. At the depth limit the current node is closed first, so the new
    /// element becomes its sibling (browsers attach it to the grandparent)
    /// and the stack, which scope checks walk, stays bounded. When the
    /// current node cannot be closed without changing the insertion mode,
    /// the element is attached to the grandparent and pushed, as browsers
    /// do.
    pub(crate) fn insert_created(&mut self, node: NodeId) {
        if self.open.len() >= self.limits.depth_max {
            self.close_for_depth();
        }
        let mut place = self.insertion_place(None);
        if self.open.len() >= self.limits.depth_max
            && place.1.is_none()
            && let Some(grandparent) = self.dom.parent(place.0)
            && self.dom.element(grandparent).is_some()
        {
            let next = self.dom.next_sibling(place.0);
            place = (grandparent, next);
        }
        self.insert_node_at(node, place);
        self.open.push(node);
    }

    /// Closes the current node for [`Self::insert_created`] unless it
    /// defines the insertion mode.
    fn close_for_depth(&mut self) {
        let Some(current) = self.current() else {
            return;
        };
        let structural = match self.dom.element(current) {
            Some(element) if element.ns == Namespace::Html => matches!(
                element.name,
                Name::HTML
                    | Name::HEAD
                    | Name::BODY
                    | Name::FRAMESET
                    | Name::TEMPLATE
                    | Name::TABLE
                    | Name::TBODY
                    | Name::THEAD
                    | Name::TFOOT
                    | Name::TR
                    | Name::TD
                    | Name::TH
                    | Name::CAPTION
                    | Name::COLGROUP
            ),
            Some(_) => false,
            None => true,
        };
        if structural {
            return;
        }
        self.open.pop();
        // Closed for good: it must not be reconstructed later.
        if self
            .dom
            .element(current)
            .is_some_and(|e| e.ns == Namespace::Html && body::is_formatting_name(e.name))
        {
            self.remove_formatting(current);
        }
    }

    pub(crate) fn insert_html(&mut self, tag: Tag) -> NodeId {
        let name = tag.name();
        let node = self.create_html(name, plain_attrs(tag.attrs));
        self.insert_created(node);
        node
    }

    /// Inserts an HTML element for `name` with no attributes.
    pub(crate) fn insert_html_named(&mut self, name: Name) -> NodeId {
        let node = self.create_html(name, Vec::new());
        self.insert_created(node);
        node
    }

    pub(crate) fn insert_comment(&mut self, text: String, parent: Option<NodeId>) {
        let node = self.new_node(NodeKind::Comment(text));
        let place = match parent {
            Some(parent) => (parent, None),
            None => self.insertion_place(None),
        };
        self.insert_node_at(node, place);
    }

    pub(crate) fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let (parent, before) = self.insertion_place(None);
        if parent == NodeId::DOCUMENT {
            return;
        }
        let previous = match before {
            Some(reference) => self.dom.prev_sibling(reference),
            None => self.dom.last_child(parent),
        };
        if let Some(previous) = previous
            && let NodeKind::Text(existing) = &mut self.dom.node_mut(previous).kind
        {
            existing.push_str(text);
            return;
        }
        let node = self.new_node(NodeKind::Text(text.to_owned()));
        self.insert_node_at(node, (parent, before));
    }

    /// Generic raw text / RCDATA element parsing algorithm.
    pub(crate) fn parse_raw_text(&mut self, tag: Tag, state: State) {
        self.insert_html(tag);
        self.tok.state = state;
        self.original_mode = self.mode;
        self.mode = Mode::Text;
    }

    pub(crate) fn set_original_mode_and_text(&mut self) {
        self.original_mode = self.mode;
        self.mode = Mode::Text;
    }

    pub(crate) fn skip_next_newline(&mut self) {
        self.skip_newline = true;
    }

    /// "Text" insertion mode.
    fn text_mode(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Text(text) => self.insert_text(&text),
            Token::Null => self.insert_text(crate::tokenizer::REPLACEMENT),
            Token::Eof => {
                self.pop();
                self.mode = self.original_mode;
                return Flow::Reprocess(Token::Eof);
            }
            Token::EndTag(_) => {
                self.pop();
                self.mode = self.original_mode;
            }
            _ => {}
        }
        Flow::Done
    }

    // ----- table text ------------------------------------------------------

    pub(crate) fn begin_table_text(&mut self, token: Token<'a>) -> Flow<'a> {
        self.pending_table_text.clear();
        self.pending_table_text_has_content = false;
        self.original_mode = self.mode;
        self.mode = Mode::InTableText;
        Flow::Reprocess(token)
    }

    fn in_table_text(&mut self, token: Token<'a>) -> Flow<'a> {
        match token {
            Token::Null => Flow::Done,
            Token::Text(text) => {
                if !is_all_whitespace(&text) {
                    self.pending_table_text_has_content = true;
                }
                self.pending_table_text.push_str(&text);
                Flow::Done
            }
            other => {
                let text = std::mem::take(&mut self.pending_table_text);
                if self.pending_table_text_has_content {
                    // Foster-parent the text through "in body".
                    self.foster_parenting = true;
                    self.reconstruct_formatting();
                    self.insert_text(&text);
                    self.frameset_ok = false;
                    self.foster_parenting = false;
                } else {
                    self.insert_text(&text);
                }
                self.mode = self.original_mode;
                Flow::Reprocess(other)
            }
        }
    }

    /// Resets the insertion mode appropriately (section 13.2.4.1).
    pub(crate) fn reset_insertion_mode(&mut self) {
        for index in (0..self.open.len()).rev() {
            let last = index == 0;
            let node = self.open[index];
            let Some(name) = self.html_name(node) else {
                continue;
            };
            if let Some(mode) = self.mode_for(name, last) {
                self.mode = mode;
                return;
            }
            if last {
                break;
            }
        }
        self.mode = Mode::InBody;
    }

    fn mode_for(&self, name: Name, last: bool) -> Option<Mode> {
        Some(match name {
            Name::TD | Name::TH if !last => Mode::InCell,
            Name::TR => Mode::InRow,
            Name::TBODY | Name::THEAD | Name::TFOOT => Mode::InTableBody,
            Name::CAPTION => Mode::InCaption,
            Name::COLGROUP => Mode::InColumnGroup,
            Name::TABLE => Mode::InTable,
            Name::TEMPLATE => *self.template_modes.last().unwrap_or(&Mode::InBody),
            Name::HEAD if !last => Mode::InHead,
            Name::BODY => Mode::InBody,
            Name::FRAMESET => Mode::InFrameset,
            Name::HTML if self.head.is_none() => Mode::BeforeHead,
            Name::HTML => Mode::AfterHead,
            _ if last => Mode::InBody,
            _ => return None,
        })
    }
}

/// Attributes of an HTML start tag become no-namespace attributes.
pub(crate) fn plain_attrs(attrs: Vec<crate::tokenizer::Attr>) -> Vec<Attribute> {
    attrs
        .into_iter()
        .map(|a| Attribute {
            ns: AttrNamespace::None,
            name: a.name,
            value: a.value,
        })
        .collect()
}

pub(crate) fn is_all_whitespace(text: &str) -> bool {
    text.bytes().all(crate::tokenizer::is_whitespace)
}

/// Splits leading HTML whitespace off `text`: `(whitespace, rest)`.
pub(crate) fn split_leading_whitespace(text: &str) -> (&str, &str) {
    let index = text
        .bytes()
        .position(|b| !crate::tokenizer::is_whitespace(b))
        .unwrap_or(text.len());
    text.split_at(index)
}

fn strip_leading_newline(token: Token<'_>) -> Token<'_> {
    match token {
        Token::Text(Cow::Borrowed(text)) if text.starts_with('\n') => {
            Token::Text(Cow::Borrowed(&text[1..]))
        }
        Token::Text(Cow::Owned(text)) if text.starts_with('\n') => {
            Token::Text(Cow::Owned(text[1..].to_owned()))
        }
        other => other,
    }
}
