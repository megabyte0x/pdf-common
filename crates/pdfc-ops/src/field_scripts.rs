//! Form fields that a merge renames, and the scripts that look them up.
//!
//! All scripts of a PDF run in one scope, and they find a field by its
//! full name. When the later of two inputs gets its `Total` renamed to
//! `Total-2`, `getField("Total")` in its scripts would find the field of
//! the other input. Two things are done about it, in the scripts of that
//! input only:
//!
//! - **Names of fields.** A name written out where a function of the form
//!   takes one is replaced. A name that the script puts together while it
//!   runs, as in `getField("Row" + i)`, goes through a small function that
//!   turns old names into new ones, which is added to the document's
//!   scripts. The other way round, `field.name` gives the old name, so
//!   that comparisons with it still hold. Strings anywhere else stay as
//!   they are, whatever they say.
//! - **Names of functions and variables.** Two inputs made from one
//!   template define the same functions, and only the last definition
//!   counts. The scripts of the later input would take over those of the
//!   earlier one, so the names that both define are renamed too.
//!
//! Scripts that this cannot follow are counted: those that cannot be read,
//! that pass `getField` around instead of calling it, or that run code
//! which they put together themselves.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use pdfc_core::{DecodeOptions, Decoded, Dictionary, Object, Stream, StringFormat};
use pdfc_encoding::pdf::decode_pdf_doc;

use crate::script::{Kind, MAX_SCRIPT_BYTES, Script, in_word, is_keyword, quote, unquote};
use crate::text::{decode_text, encode_text};

/// Most bytes of scripts that are read of one merge input.
const MAX_SCRIPTS_BYTES: usize = 64 << 20;
/// Scripts inside strings of scripts are followed this deep.
const MAX_CODE_DEPTH: usize = 3;

/// Functions that take names of fields: which argument, and whether one
/// string can hold several names, separated by commas.
const LOOKUPS: [(&[u8], usize, bool); 10] = [
    (b"getField", 0, false),
    (b"removeField", 0, false),
    (b"addField", 0, false),
    (b"resetForm", 0, false),
    (b"submitForm", 3, false),
    (b"exportAsFDF", 2, false),
    (b"exportAsXFDF", 2, false),
    (b"exportAsText", 1, false),
    (b"AFSimple_Calculate", 1, true),
    (b"AFMakeArrayFromList", 0, true),
];
/// Functions that run a string as a script, and which argument it is.
const RUNNERS: [(&[u8], usize); 6] = [
    (b"eval", 0),
    (b"setTimeOut", 0),
    (b"setInterval", 0),
    (b"addScript", 1),
    (b"setAction", 1),
    (b"setPageAction", 2),
];
/// Keys of named arguments that hold a string to run as a script.
const RUN_KEYS: [&[u8]; 4] = [b"cExpr", b"cScript", b"cExec", b"cEnable"];
/// What gives a script a document other than its own.
const OTHER_DOCUMENTS: [&[u8]; 4] = [b"openDoc", b"activeDocs", b"newDoc", b"openDataObject"];
/// Names that belong to the viewer: assigning to them defines nothing.
const VIEWER_NAMES: [&[u8]; 30] = [
    b"app",
    b"author",
    b"baseURL",
    b"calculate",
    b"color",
    b"console",
    b"creator",
    b"delay",
    b"dirty",
    b"disclosed",
    b"display",
    b"event",
    b"global",
    b"hidden",
    b"info",
    b"keywords",
    b"layout",
    b"nocache",
    b"noautocomplete",
    b"pageNum",
    b"producer",
    b"spellDictionaryOrder",
    b"spellLanguageOrder",
    b"subject",
    b"title",
    b"undefined",
    b"util",
    b"viewState",
    b"zoom",
    b"zoomType",
];

/// The bytes of a script, ready to be read: those of its text string, or
/// UTF-8 when that is in UTF-16. The names a script uses are ASCII in both.
struct Source<'b> {
    bytes: Cow<'b, [u8]>,
    form: Form,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    /// `PDFDocEncoding`.
    Plain,
    /// UTF-8 behind a byte order mark.
    Utf8,
    /// UTF-16 in the file, UTF-8 here.
    Utf16,
}

const UTF8_MARK: &[u8] = &[0xEF, 0xBB, 0xBF];

impl<'b> Source<'b> {
    /// `None` when the text cannot be decoded without loss.
    fn of(text: &'b [u8]) -> Option<Self> {
        let (bytes, form) = if let Some(rest) = text.strip_prefix(UTF8_MARK) {
            (rest.into(), Form::Utf8)
        } else if text.starts_with(&[0xFE, 0xFF]) || text.starts_with(&[0xFF, 0xFE]) {
            let decoded = decode_text(text);
            if decoded.contains('\u{FFFD}') {
                return None;
            }
            (decoded.into_bytes().into(), Form::Utf16)
        } else {
            (text.into(), Form::Plain)
        };
        Some(Self { bytes, form })
    }

    const fn decoder(&self) -> fn(&[u8]) -> String {
        match self.form {
            Form::Plain => |bytes| decode_pdf_doc(bytes).0,
            Form::Utf8 | Form::Utf16 => |bytes| String::from_utf8_lossy(bytes).into_owned(),
        }
    }

    /// `script`, a changed copy of the bytes, as a text string again.
    fn encode(&self, script: Vec<u8>) -> Vec<u8> {
        match self.form {
            Form::Plain => script,
            Form::Utf8 => [UTF8_MARK, &script].concat(),
            Form::Utf16 => encode_text(&String::from_utf8_lossy(&script)),
        }
    }
}

/// How many more bytes of scripts may be read of one input.
#[derive(Debug)]
struct Budget(Cell<usize>);

impl Default for Budget {
    fn default() -> Self {
        Self(Cell::new(MAX_SCRIPTS_BYTES))
    }
}

impl Budget {
    /// The text of a `/JS` entry that is a string or a stream, when it can
    /// be read and there is room for it.
    fn text<'o>(&self, value: &'o Object<'_>) -> Option<Cow<'o, [u8]>> {
        let limit = MAX_SCRIPT_BYTES.min(self.0.get());
        let text = match value {
            Object::String(text, _) => Some(Cow::from(text.as_slice())),
            // Unpacking stops at the limit.
            Object::Stream(_) if limit == 0 => None,
            Object::Stream(stream) => match stream.decode(&DecodeOptions { max_output: limit }) {
                Ok(Decoded::Data(data)) => Some(data.into()),
                _ => None,
            },
            _ => return None,
        };
        // A stream that fails can have cost as much as the largest one.
        let cost = text.as_ref().map_or(limit, |text| text.len());
        self.0.set(self.0.get().saturating_sub(cost));
        text.filter(|text| text.len() <= limit)
    }

    fn is_spent(&self) -> bool {
        self.0.get() == 0
    }
}

/// The only token of the expression `range`, when that is a string.
fn only_text(script: &Script<'_>, range: &Range<usize>) -> Option<usize> {
    let only = range.len() == 1 && script.kind(range.start) == Some(Kind::Text);
    only.then_some(range.start)
}

/// Every place of `script` where a string is run as a script.
fn runs(script: &Script<'_>) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for index in 0..script.tokens.len() {
        if script.kind(index) != Some(Kind::Word) {
            continue;
        }
        let word = script.word(index);
        if script.is(index + 1, b"(") && !script.follows(index, b"function") {
            let runner = RUNNERS.iter().find(|(name, _)| *name == word);
            found.extend(runner.and_then(|(_, place)| script.argument(index + 1, *place)));
        } else if RUN_KEYS.contains(&word) && script.is_key(index) {
            found.push(index + 2..script.expression_end(index + 2));
        }
    }
    found
}

/// What the scripts of one input define and use.
#[derive(Debug, Default)]
pub(crate) struct ScriptFacts {
    /// Functions defined outside functions.
    functions: BTreeSet<String>,
    /// Variables that last: those that the scripts of the document define,
    /// and those that a script looks at before it sets them.
    lasting: BTreeSet<String>,
    /// Variables that other scripts define and set before they use them.
    /// Unless another script uses them too, they do not outlast it.
    passing: BTreeSet<String>,
    /// Names that some script uses without defining them.
    borrowed: HashSet<String>,
    /// Every word of every script.
    words: HashSet<String>,
    /// Names of properties that the scripts give to their own objects.
    properties: HashSet<String>,
    budget: Budget,
    /// Some script looks up a field.
    looks_up: bool,
}

impl ScriptFacts {
    /// Reads the script in `value`, the `/JS` entry of an action.
    /// `document` says whether it is one of the document's own scripts,
    /// which run when it is opened.
    pub(crate) fn add(&mut self, value: &Object<'_>, document: bool) {
        let Some(text) = self.budget.text(value) else {
            return;
        };
        if let Some(source) = Source::of(&text) {
            self.read(&source.bytes, source.decoder(), document, MAX_CODE_DEPTH);
        }
    }

    fn read(&mut self, bytes: &[u8], decode: fn(&[u8]) -> String, document: bool, depth: usize) {
        let Some(script) = Script::read(bytes) else {
            return;
        };
        let mut defined: HashSet<&[u8]> = HashSet::new();
        let mut local: HashSet<&[u8]> = HashSet::new();
        let mut assigned: Vec<usize> = Vec::new();
        let mut used: HashSet<&[u8]> = HashSet::new();
        let mut kept: HashSet<&[u8]> = HashSet::new();
        let name = |word: &[u8]| String::from_utf8_lossy(word).into_owned();
        for index in 0..script.tokens.len() {
            let word = script.word(index);
            if matches!(word, b"var" | b"let" | b"const") {
                for variable in declared(&script, index) {
                    let word = script.word(variable);
                    if script.in_function(variable) {
                        local.insert(word);
                    } else {
                        defined.insert(word);
                    }
                }
                continue;
            }
            if script.kind(index) != Some(Kind::Word) || is_keyword(word) || !word.is_ascii() {
                continue;
            }
            self.looks_up |= LOOKUPS.iter().any(|(lookup, ..)| *lookup == word);
            if !self.words.contains(as_text(word)) {
                self.words.insert(name(word));
            }
            if script.follows(index, b"function") {
                if script.in_function(index) {
                    local.insert(word);
                } else {
                    self.functions.insert(name(word));
                    defined.insert(word);
                }
            } else if script.is_property(index) {
                if script.is(index + 1, b"=") {
                    // `this.name = ...` outside functions is a variable.
                    let own = index >= 2 && script.is(index - 2, b"this");
                    if own && !script.in_function(index) {
                        defined.insert(word);
                    } else {
                        self.properties.insert(name(word));
                    }
                }
            } else if script.is_key(index) {
                self.properties.insert(name(word));
            } else {
                let set = script.is(index + 1, b"=");
                let first = used.insert(word);
                if first && !set || script.in_function(index) {
                    kept.insert(word);
                }
                if set {
                    assigned.push(index);
                }
                if is_parameter(&script, index) {
                    local.insert(word);
                }
            }
        }
        // Assigning to a name that nothing declares defines a variable.
        let undeclared = assigned.into_iter().map(|index| script.word(index));
        defined.extend(undeclared.filter(|word| !local.contains(word)));
        for &word in &defined {
            let functions = &self.functions;
            if !VIEWER_NAMES.contains(&word) && !functions.contains(as_text(word)) {
                let variables = if document || kept.contains(word) {
                    &mut self.lasting
                } else {
                    &mut self.passing
                };
                variables.insert(name(word));
            }
        }
        let borrowed = used
            .iter()
            .filter(|&word| !defined.contains(word) && !local.contains(word));
        self.borrowed.extend(borrowed.map(|word| name(word)));
        if depth == 0 {
            return;
        }
        for range in runs(&script) {
            if let Some(code) = only_text(&script, &range) {
                let code = unquote(script.word(code), decode);
                self.read(code.as_bytes(), utf8, false, depth - 1);
            }
        }
    }

    /// The names that one script defines for others, in order.
    fn shared(&self) -> impl Iterator<Item = &String> {
        let used = self
            .passing
            .iter()
            .filter(|name| self.borrowed.contains(*name));
        self.functions.iter().chain(&self.lasting).chain(used)
    }

    /// Decides on new names for what these scripts share, given the names
    /// that scripts of earlier inputs define, and adds what they define
    /// now to `taken`. `renamed` holds the new names of the input's fields
    /// by old name, each up to the first period, and `position` is the number of the input.
    pub(crate) fn rename(
        &self,
        renamed: HashMap<String, String>,
        taken: &mut HashSet<String>,
        position: usize,
    ) -> Option<FieldScripts> {
        let mut globals: HashMap<Vec<u8>, String> = HashMap::new();
        let fresh = |name: &str, taken: &HashSet<String>| {
            let mut number = position;
            // Only finitely many names are in use.
            loop {
                let candidate = format!("{name}_{number}");
                if !taken.contains(&candidate) && !self.words.contains(&candidate) {
                    return candidate;
                }
                number += 1;
            }
        };
        if self.looks_up && !renamed.is_empty() {
            for name in self.shared() {
                if taken.contains(name) && !globals.contains_key(name.as_bytes()) {
                    let new = fresh(name, taken);
                    taken.insert(new.clone());
                    globals.insert(name.clone().into_bytes(), new);
                }
            }
        }
        let new = |name: &&String| !globals.contains_key(name.as_bytes());
        taken.extend(self.shared().filter(new).cloned());
        if renamed.is_empty() {
            return None;
        }
        Some(FieldScripts {
            helper: fresh("pdfcField", taken),
            other_documents: OTHER_DOCUMENTS
                .iter()
                .any(|name| self.words.contains(as_text(name))),
            own_properties: self.properties.clone(),
            fields: renamed,
            globals,
            budget: Budget::default(),
            helped: Cell::new(false),
            // What a script defines that was not read is not known.
            lost: Cell::new(usize::from(self.budget.is_spent())),
        })
    }
}

fn utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `word` as text, or nothing for one that is not UTF-8.
fn as_text(word: &[u8]) -> &str {
    std::str::from_utf8(word).unwrap_or("")
}

/// The variables that the declaration at token `index` declares.
fn declared(script: &Script<'_>, index: usize) -> Vec<usize> {
    let mut found = Vec::new();
    let mut expected = true;
    for at in script.top_level(index + 1..script.tokens.len()) {
        let word = script.word(at);
        if expected {
            if script.kind(at) != Some(Kind::Word) || is_keyword(word) || !word.is_ascii() {
                break;
            }
            found.push(at);
        }
        expected = word == b",";
        // The next statement starts here, whether or not a semicolon ends
        // this one.
        let statement: [&[u8]; 9] = [
            b";", b"var", b"let", b"const", b"if", b"for", b"while", b"return", b"try",
        ];
        if statement.contains(&word) || matches!(word, b")" | b"]" | b"}") {
            break;
        }
    }
    found
}

/// Whether word `index` is a parameter of a function.
fn is_parameter(script: &Script<'_>, index: usize) -> bool {
    let Some(open) = script.outer(index).filter(|&open| script.is(open, b"(")) else {
        return false;
    };
    script.follows(open, b"function") || open >= 2 && script.is(open - 2, b"function")
}

/// A change to a script: what goes in place of some of its bytes. Changes
/// at one place are made in the order of `rank`.
struct Change {
    at: Range<usize>,
    rank: u8,
    text: String,
}

/// How the names of fields, and of what scripts share, change in the
/// scripts and actions of one input.
#[derive(Debug, Default)]
pub(crate) struct FieldScripts {
    /// New names of top-level fields by old name. A full name begins with
    /// one of these, up to its first period.
    fields: HashMap<String, String>,
    /// New names of functions and variables by old name.
    globals: HashMap<Vec<u8>, String>,
    /// Names of properties that the scripts give to their own objects.
    own_properties: HashSet<String>,
    /// The function that turns old names of fields into new ones.
    helper: String,
    /// Some script opens or lists other documents.
    other_documents: bool,
    budget: Budget,
    /// Whether a script calls the function.
    helped: Cell<bool>,
    /// Scripts that could not be followed.
    lost: Cell<usize>,
}

impl FieldScripts {
    /// The new full name of the field `name`, when its top-level field is
    /// renamed.
    fn field(&self, name: &str) -> Option<String> {
        let top = name.split_once('.').map_or(name, |(top, _)| top);
        let new = self.fields.get(top)?;
        Some(format!("{new}{}", &name[top.len()..]))
    }

    /// Changes the names in a string that holds the name of a field, or in
    /// an array of such strings.
    pub(crate) fn rename_fields(&self, value: &mut Object<'_>) {
        let strings = match value {
            Object::Array(items) => items.as_mut_slice(),
            other => std::slice::from_mut(other),
        };
        for string in strings {
            if let Object::String(name, _) = string
                && let Some(new) = self.field(&decode_text(name))
            {
                *name = encode_text(&new);
            }
        }
    }

    /// Changes the names in a script, the value of a `/JS` entry.
    pub(crate) fn rewrite(&self, value: &mut Object<'_>) {
        if !matches!(value, Object::String(..) | Object::Stream(_)) {
            return;
        }
        let text = self.budget.text(value);
        let Some(source) = text.as_deref().and_then(Source::of) else {
            return self.lose();
        };
        let mut followed = true;
        let decode = source.decoder();
        let new = self.change(&source.bytes, decode, MAX_CODE_DEPTH, &mut followed);
        if !followed {
            self.lose();
        }
        let Some(new) = new.map(|new| source.encode(new)) else {
            return;
        };
        match value {
            Object::String(text, _) => *text = new,
            Object::Stream(stream) => replace_content(stream, new),
            _ => {}
        }
    }

    fn lose(&self) {
        self.lost.set(self.lost.get() + 1);
    }

    /// Scripts that could not be followed so far.
    pub(crate) fn lost(&self) -> usize {
        self.lost.get()
    }

    /// The changed script, or `None` when nothing in it changes.
    /// `followed` becomes `false` when the script can still use an old
    /// name.
    fn change(
        &self,
        bytes: &[u8],
        decode: fn(&[u8]) -> String,
        depth: usize,
        followed: &mut bool,
    ) -> Option<Vec<u8>> {
        let Some(script) = Script::read(bytes) else {
            *followed &= !self.mentions(bytes);
            return None;
        };
        let mut changes: Vec<Change> = Vec::new();
        for index in 0..script.tokens.len() {
            match script.kind(index) {
                Some(Kind::Template) => *followed &= !self.mentions(script.word(index)),
                Some(Kind::Word) => {
                    self.look_up(&script, index, decode, followed, &mut changes);
                    self.name_of_field(&script, index, &mut changes);
                    if let Some(new) = self.global(&script, index) {
                        let at = script.tokens[index].at.clone();
                        changes.push(Change {
                            at,
                            rank: 3,
                            text: new.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
        for range in runs(&script) {
            self.run(&script, range, decode, depth, followed, &mut changes);
        }
        if changes.is_empty() {
            return None;
        }
        changes.sort_by_key(|change| (change.at.start, change.rank));
        let mut out = Vec::with_capacity(bytes.len() + changes.len() * 16);
        let mut at = 0;
        for change in changes {
            if change.at.start < at {
                // A string that is a name and a piece of code: the name
                // came first.
                continue;
            }
            out.extend_from_slice(&bytes[at..change.at.start]);
            out.extend_from_slice(change.text.as_bytes());
            at = change.at.end;
        }
        out.extend_from_slice(&bytes[at..]);
        Some(out)
    }

    /// Whether `code` holds a word that this changes the use of.
    fn mentions(&self, code: &[u8]) -> bool {
        let mut words = code
            .split(|&byte| !in_word(byte))
            .filter(|word| !word.is_empty());
        words.any(|word| {
            word == b"aFields"
                || LOOKUPS.iter().any(|(lookup, ..)| *lookup == word)
                || self.globals.contains_key(word)
        })
    }

    /// The new name of word `index`, when it is a function or variable
    /// that is renamed.
    fn global(&self, script: &Script<'_>, index: usize) -> Option<&String> {
        let word = script.word(index);
        let new = self.globals.get(word)?;
        if script.is_key(index) {
            return None;
        }
        if script.is_property(index) {
            // Outside functions, and in functions that are not
            // constructors, `this` is the document.
            let own = index >= 2 && script.is(index - 2, b"this");
            let free = !script.in_function(index) || !self.own_properties.contains(as_text(word));
            return (own && free).then_some(new);
        }
        Some(new)
    }

    /// Changes the names given to a function that looks up fields, when
    /// word `index` is one.
    fn look_up(
        &self,
        script: &Script<'_>,
        index: usize,
        decode: fn(&[u8]) -> String,
        followed: &mut bool,
        changes: &mut Vec<Change>,
    ) {
        let word = script.word(index);
        if word == b"aFields" && script.is_key(index) {
            let value = index + 2..script.expression_end(index + 2);
            self.names(script, value, false, decode, changes);
            return;
        }
        let Some((_, place, list)) = LOOKUPS.iter().find(|(lookup, ..)| *lookup == word) else {
            return;
        };
        if script.follows(index, b"function") || script.is_key(index) {
            return;
        }
        if !script.is(index + 1, b"(") {
            // Passed around under another name. Asking whether it exists
            // does no harm.
            let start = index - usize::from(index > 0 && script.is_property(index));
            let asked = start
                .checked_sub(1)
                .is_some_and(|before| script.is(before, b"typeof"));
            *followed &= asked;
            return;
        }
        if self.other_documents && script.is_property(index) {
            let own = index >= 2 && script.is(index - 2, b"this");
            if !own {
                // It may be a field of another file.
                *followed = false;
                return;
            }
        }
        let open = index + 1;
        if script.is(open + 1, b"{") {
            // Named arguments; `aFields` is found by itself.
            let close = script.partner(open + 1);
            let mut keys = script.top_level(open + 2..close);
            if let Some(key) = keys.find(|&key| script.is(key, b"cName") && script.is_key(key)) {
                let value = key + 2..script.expression_end(key + 2);
                self.names(script, value, false, decode, changes);
            }
            return;
        }
        if let Some(argument) = script.argument(open, *place) {
            self.names(script, argument, *list, decode, changes);
        }
    }

    /// Changes the names in the tokens `range`, an expression that gives a
    /// name or an array of names.
    fn names(
        &self,
        script: &Script<'_>,
        range: Range<usize>,
        list: bool,
        decode: fn(&[u8]) -> String,
        changes: &mut Vec<Change>,
    ) {
        if range.is_empty() {
            return;
        }
        let array = script.is(range.start, b"[") || script.is(range.start, b"new");
        let written_out = range.clone().all(|index| match script.kind(index) {
            Some(Kind::Text) => array || range.len() == 1,
            _ => {
                array
                    && matches!(
                        script.word(index),
                        b"[" | b"]" | b"," | b"new" | b"Array" | b"(" | b")"
                    )
            }
        });
        if !written_out {
            self.wrap(
                script,
                range,
                if list { ", \"list\")" } else { ")" },
                1,
                changes,
            );
            return;
        }
        for index in range {
            if script.kind(index) != Some(Kind::Text) {
                continue;
            }
            let name = unquote(script.word(index), decode);
            let new = if list && !array {
                self.list(&name)
            } else {
                self.field(&name)
            };
            if let Some(new) = new {
                changes.push(replaced(script, index, &new));
            }
        }
    }

    /// The names of a list separated by commas, changed.
    fn list(&self, names: &str) -> Option<String> {
        let mut changed = false;
        let mut new = String::with_capacity(names.len() + 16);
        for (index, name) in names.split(',').enumerate() {
            if index > 0 {
                new.push(',');
            }
            let bare = name.trim_start();
            new.push_str(&name[..name.len() - bare.len()]);
            let field = self.field(bare);
            changed |= field.is_some();
            new.push_str(field.as_deref().unwrap_or(bare));
        }
        changed.then_some(new)
    }

    /// Puts a call of the function that changes names around the tokens
    /// `range`. `rank` orders calls that end at the same place.
    fn wrap(
        &self,
        script: &Script<'_>,
        range: Range<usize>,
        end: &str,
        rank: u8,
        changes: &mut Vec<Change>,
    ) {
        let (first, last) = (
            &script.tokens[range.start].at,
            &script.tokens[range.end - 1].at,
        );
        self.helped.set(true);
        let text = format!("{}(", self.helper);
        changes.push(Change {
            at: first.start..first.start,
            rank: 2,
            text,
        });
        changes.push(Change {
            at: last.end..last.end,
            rank,
            text: end.to_string(),
        });
    }

    /// Makes `field.name` give the old name, when word `index` is such a
    /// `name`. Anything else that has a name keeps it, unless that is the
    /// new name of a field.
    fn name_of_field(&self, script: &Script<'_>, index: usize, changes: &mut Vec<Change>) {
        if !matches!(script.word(index), b"name" | b"targetName")
            || !script.is_property(index)
            || script.is_assigned(index)
            || matches!(script.word(index + 1), b"(" | b"++" | b"--")
        {
            return;
        }
        let Some(start) = script.chain_start(index - 1) else {
            return;
        };
        let alone = start + 2 == index;
        let not_a_field = alone
            && (script.is(start, b"this")
                || script.is(start, b"event") && script.is(index, b"name"));
        let before = start
            .checked_sub(1)
            .map_or(b"".as_slice(), |before| script.word(before));
        if not_a_field || matches!(before, b"new" | b"delete" | b"++" | b"--") {
            return;
        }
        self.wrap(script, start..index + 1, ", \"back\")", 0, changes);
    }

    /// Changes the script in the string that the tokens `range` give.
    fn run(
        &self,
        script: &Script<'_>,
        range: Range<usize>,
        decode: fn(&[u8]) -> String,
        depth: usize,
        followed: &mut bool,
        changes: &mut Vec<Change>,
    ) {
        if let Some(index) = only_text(script, &range) {
            let code = unquote(script.word(index), decode);
            if depth == 0 {
                *followed &= !self.mentions(code.as_bytes());
            } else if let Some(new) = self.change(code.as_bytes(), utf8, depth - 1, followed) {
                changes.push(replaced(script, index, &utf8(&new)));
            }
            return;
        }
        for index in script.top_level(range) {
            // Numbers and signs alone name nothing.
            let mark = script.kind(index) == Some(Kind::Mark) && !script.is(index, b"(");
            *followed &= mark || script.kind(index) == Some(Kind::Number);
            if script.kind(index) == Some(Kind::Text) {
                // A piece such as `next(` in `"next(" + i + ")"`.
                let code = unquote(script.word(index), decode);
                if let Some(new) = self.change_piece(code.as_bytes()) {
                    changes.push(replaced(script, index, &utf8(&new)));
                }
            }
        }
    }

    /// Changes the functions and variables named in a piece of a script.
    fn change_piece(&self, code: &[u8]) -> Option<Vec<u8>> {
        let mut out = Vec::with_capacity(code.len() + 8);
        let mut changed = false;
        for (index, piece) in code.chunk_by(|&a, &b| in_word(a) == in_word(b)).enumerate() {
            let property = index > 0 && out.ends_with(b".");
            let new = self.globals.get(piece).filter(|_| !property);
            changed |= new.is_some();
            out.extend_from_slice(new.map_or(piece, String::as_bytes));
        }
        changed.then_some(out)
    }

    /// The script that defines the function the changed scripts call, when
    /// one does: a dictionary for the document's scripts.
    pub(crate) fn helper(&self) -> Option<Dictionary<'static>> {
        if !self.helped.get() {
            return None;
        }
        let mut names: Vec<(&String, &String)> = self.fields.iter().collect();
        names.sort_unstable();
        let table = |pairs: &mut dyn Iterator<Item = (&String, &String)>| {
            let pairs =
                pairs.map(|(from, to)| format!("\"{}\": \"{}\"", quote(from, '"'), quote(to, '"')));
            pairs.collect::<Vec<_>>().join(", ")
        };
        let forth = table(&mut names.iter().copied());
        let back = table(&mut names.iter().map(|&(old, new)| (new, old)));
        let helper = &self.helper;
        let mut script = HELPER.replace("HELPER", helper);
        for (table, pairs) in [("forth", forth), ("back", back)] {
            script.extend([helper, ".", table, " = {", &pairs, "};\n"]);
        }
        Some(Dictionary::from_iter([
            ("S", Object::name("JavaScript")),
            (
                "JS",
                Object::String(script.into_bytes(), StringFormat::Literal),
            ),
        ]))
    }
}

/// The function that turns old names of fields into new ones, or back. It
/// takes one name, an array of names or, as a list, names with commas.
const HELPER: &str = r#"// Added when this file was merged: fields of it have new names, because
// an earlier file uses the old ones. This turns an old name into the new one.
function HELPER(name, how) {
  if (name instanceof String || typeof name == "number") name = String(name);
  if (how == "list" && typeof name == "string") name = name.split(/, */);
  if (name && typeof name == "object" && typeof name.length == "number") {
    var all = [];
    for (var i = 0; i < name.length; i++) all[i] = HELPER(name[i]);
    return all;
  }
  if (typeof name != "string") return name;
  var names = how == "back" ? HELPER.back : HELPER.forth;
  var end = name.indexOf(".");
  var top = end < 0 ? name : name.substring(0, end);
  if (Object.prototype.hasOwnProperty.call(names, top)) return names[top] + name.substring(top.length);
  return name;
}
"#;

/// String literal `index` with another text, in the same quotes.
fn replaced(script: &Script<'_>, index: usize, text: &str) -> Change {
    let at = script.tokens[index].at.clone();
    let mark = if script.word(index).starts_with(b"'") {
        '\''
    } else {
        '"'
    };
    let text = quote(text, mark);
    Change {
        at: at.start + 1..at.end - 1,
        rank: 3,
        text,
    }
}

/// Gives a script stream another content, packed when it was.
fn replace_content(stream: &mut Stream<'_>, content: Vec<u8>) {
    let packed = stream.dict.remove(b"Filter").is_some();
    for key in [
        b"DecodeParms".as_slice(),
        b"DL",
        b"F",
        b"FFilter",
        b"FDecodeParms",
    ] {
        stream.dict.remove(key);
    }
    stream.set_content(content);
    if packed {
        stream.compress(6);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// The scripts of an input after one that defines `taken`, whose fields
    /// `Name`, `Row1` and `quiz` are renamed.
    fn second(scripts: &[&str], taken: &[&str]) -> FieldScripts {
        let mut facts = ScriptFacts::default();
        for script in scripts {
            facts.add(&Object::string_literal(*script), true);
        }
        let mut taken = taken.iter().map(ToString::to_string).collect();
        let names = ["Name", "Row1", "quiz", "Prénom"];
        let renamed = names.map(|name| (name.to_string(), format!("{name}-2")));
        facts.rename(renamed.into(), &mut taken, 2).unwrap()
    }

    fn rewritten(scripts: &FieldScripts, script: &[u8]) -> Vec<u8> {
        let mut value = Object::string_literal(script);
        scripts.rewrite(&mut value);
        value.as_str().unwrap().to_vec()
    }

    /// Checks what becomes of each script, and whether it was followed.
    fn check(taken: &[&str], cases: &[(&str, &str, bool)]) {
        for (script, expected, followed) in cases {
            let scripts = second(&[script], taken);
            let new = String::from_utf8(rewritten(&scripts, script.as_bytes())).unwrap();
            assert_eq!(new, *expected, "{script}");
            assert_eq!(scripts.lost(), usize::from(!followed), "{script}");
            assert_eq!(
                scripts.helper().is_some(),
                new.contains("pdfcField_2("),
                "{script}"
            );
            // Changing a script again changes nothing.
            if *followed && !new.contains("pdfcField_2(") {
                assert_eq!(rewritten(&scripts, new.as_bytes()), new.as_bytes(), "{new}");
            }
        }
    }

    #[test]
    fn names_that_are_written_out_are_replaced() {
        check(
            &[],
            &[
                (
                    r#"this.getField("Name").value"#,
                    r#"this.getField("Name-2").value"#,
                    true,
                ),
                (
                    "getField ( 'Name.first' )",
                    "getField ( 'Name-2.first' )",
                    true,
                ),
                (r#"getField("quiz.1.a")"#, r#"getField("quiz-2.1.a")"#, true),
                (r#"getField("N\x61me")"#, r#"getField("Name-2")"#, true),
                (
                    r#"getField({cName: "Name"})"#,
                    r#"getField({cName: "Name-2"})"#,
                    true,
                ),
                (
                    r#"resetForm(["Name", "Other", 'Row1'])"#,
                    r#"resetForm(["Name-2", "Other", 'Row1-2'])"#,
                    true,
                ),
                (
                    r#"AFSimple_Calculate("SUM", new Array ("Row1", "Row2"))"#,
                    r#"AFSimple_Calculate("SUM", new Array ("Row1-2", "Row2"))"#,
                    true,
                ),
                (
                    r#"AFSimple_Calculate("SUM", "Row1, Row2,Name")"#,
                    r#"AFSimple_Calculate("SUM", "Row1-2, Row2,Name-2")"#,
                    true,
                ),
                (
                    r#"submitForm("Name", true, false, ["Name"])"#,
                    r#"submitForm("Name", true, false, ["Name-2"])"#,
                    true,
                ),
                (
                    r#"submitForm({cURL: "Name", aFields: ["Name"]})"#,
                    r#"submitForm({cURL: "Name", aFields: ["Name-2"]})"#,
                    true,
                ),
                (
                    r#"app.setTimeOut("getField('Name')", 9)"#,
                    r#"app.setTimeOut("getField('Name-2')", 9)"#,
                    true,
                ),
                (
                    r#"f.setAction("Calculate", "getField(\"Name\")")"#,
                    r#"f.setAction("Calculate", "getField(\"Name-2\")")"#,
                    true,
                ),
            ],
        );
    }

    #[test]
    fn names_that_are_put_together_are_looked_up() {
        check(
            &[],
            &[
                (
                    r#"getField("Row" + i).value"#,
                    r#"getField(pdfcField_2("Row" + i)).value"#,
                    true,
                ),
                (
                    "getField(names[i], 1)",
                    "getField(pdfcField_2(names[i]), 1)",
                    true,
                ),
                (
                    "getField(n // Name\n)",
                    "getField(pdfcField_2(n) // Name\n)",
                    true,
                ),
                (
                    "getField(getField(a).value)",
                    "getField(pdfcField_2(getField(pdfcField_2(a)).value))",
                    true,
                ),
                (
                    r#"resetForm(["Name", a])"#,
                    r#"resetForm(pdfcField_2(["Name", a]))"#,
                    true,
                ),
                (
                    r#"AFSimple_Calculate("SUM", list)"#,
                    r#"AFSimple_Calculate("SUM", pdfcField_2(list, "list"))"#,
                    true,
                ),
            ],
        );
    }

    #[test]
    fn the_name_of_a_field_is_the_old_one() {
        check(
            &[],
            &[
                (
                    r#"event.target.name == "Name""#,
                    r#"pdfcField_2(event.target.name, "back") == "Name""#,
                    true,
                ),
                (
                    "event.targetName",
                    r#"pdfcField_2(event.targetName, "back")"#,
                    true,
                ),
                (
                    "getField(f.name)",
                    r#"getField(pdfcField_2(pdfcField_2(f.name, "back")))"#,
                    true,
                ),
                (
                    "a[i].b().name.length",
                    r#"pdfcField_2(a[i].b().name, "back").length"#,
                    true,
                ),
                (
                    "event.name; this.name; o.name = 1; o.name(); new A.name",
                    "event.name; this.name; o.name = 1; o.name(); new A.name",
                    true,
                ),
            ],
        );
    }

    #[test]
    fn what_only_looks_like_a_name_stays() {
        let same = [
            r#"app.alert("Name"); var Name = "Name"; // getField("Name")"#,
            r#"/* getField("Name") */ "getField(\"Name\")""#,
            r#"/getField("Name")/.test(a)"#,
            r#"getField("Names"); getField("name"); getField("First.Name")"#,
            "function getField(Name) {} o = {getField: 1}",
            "getField(); getField",
            r#"if (typeof getField == "undefined") a"#,
            r#"submitForm("Name")"#,
        ];
        for script in same {
            let scripts = second(&[script], &[]);
            assert_eq!(rewritten(&scripts, script.as_bytes()), script.as_bytes());
            assert!(scripts.helper().is_none());
        }
    }

    #[test]
    fn scripts_that_cannot_be_followed_are_counted() {
        check(
            &["go"],
            &[
                (
                    "var g = this.getField; g(a)",
                    "var g = this.getField; g(a)",
                    false,
                ),
                ("eval(code)", "eval(code)", false),
                ("eval(20) + eval(-1)", "eval(20) + eval(-1)", true),
                (
                    r#"app.setTimeOut("go(" + i + ")", 1); function go() { getField("Name") }"#,
                    r#"app.setTimeOut("go_2(" + i + ")", 1); function go_2() { getField("Name-2") }"#,
                    false,
                ),
                (r#"getField("Name"#, r#"getField("Name"#, false),
                (r#"alert("Name"#, r#"alert("Name"#, true),
                (
                    "a = `${getField('Name')}`",
                    "a = `${getField('Name')}`",
                    false,
                ),
                (
                    r#"app.openDoc("b.pdf").getField("Name"); this.getField("Name")"#,
                    r#"app.openDoc("b.pdf").getField("Name"); this.getField("Name-2")"#,
                    false,
                ),
            ],
        );
        // A stream that cannot be unpacked.
        let scripts = second(&[], &[]);
        let filter = Dictionary::from_iter([("Filter", Object::name("FlateDecode"))]);
        scripts.rewrite(&mut Object::Stream(Stream::new(filter, b"no".to_vec())));
        assert_eq!(scripts.lost(), 1);
    }

    #[test]
    fn functions_and_variables_that_clash_are_renamed() {
        check(
            &["sum", "count", "i", "Total"],
            &[
                (
                    r#"function sum(n) { return getField("Name" + n) } sum(1)"#,
                    r#"function sum_2(n) { return getField(pdfcField_2("Name" + n)) } sum_2(1)"#,
                    true,
                ),
                // Properties, keys and strings are not the variable.
                (
                    r#"var count = 1; o.count = {count: count}; a = "count"; getField("Name")"#,
                    r#"var count_2 = 1; o.count = {count: count_2}; a = "count"; getField("Name-2")"#,
                    true,
                ),
                // Outside functions, `this` holds the variables.
                (
                    r#"this.sum = function () { getField("Name") }; this.sum()"#,
                    r#"this.sum_2 = function () { getField("Name-2") }; this.sum_2()"#,
                    true,
                ),
                (
                    r#"function other() { getField("Name") }"#,
                    r#"function other() { getField("Name-2") }"#,
                    true,
                ),
                // Nothing looks up a field, so nothing depends on it.
                ("function sum() {}", "function sum() {}", true),
            ],
        );
        // The new name is one that no script uses.
        let script = r#"function sum() { getField("Name") } var sum_2;"#;
        let new = rewritten(&second(&[script], &["sum", "sum_3"]), script.as_bytes());
        assert_eq!(
            new,
            br#"function sum_4() { getField("Name-2") } var sum_2;"#
        );
    }

    #[test]
    fn only_variables_that_last_are_shared() {
        let shared = |scripts: &[(&str, bool)]| -> Vec<String> {
            let mut facts = ScriptFacts::default();
            for &(script, document) in scripts {
                facts.add(&Object::string_literal(script), document);
            }
            facts.shared().cloned().collect()
        };
        assert_eq!(
            shared(&[("var a = 1, b = [c, d], e; f = 2; zoom = 3", true)]),
            ["a", "b", "e", "f"]
        );
        // Set and used up at once.
        assert_eq!(shared(&[("var a = 1; use(a)", false)]), [""; 0]);
        // Looked at by another script, before it is set, or in a function.
        assert_eq!(shared(&[("var a = 1", false), ("use(a)", false)]), ["a"]);
        assert_eq!(shared(&[("if (!a) a = 1", false)]), ["a"]);
        assert_eq!(
            shared(&[("var a = 1; b = function () { a++ }", false)]),
            ["a"]
        );
        assert_eq!(
            shared(&[("function f(a) { var b = a; c = b }", false)]),
            ["f", "c"]
        );
    }

    #[test]
    fn the_encoding_of_a_script_is_kept() {
        let scripts = second(&[], &[]);
        // Bytes outside ASCII stay, whatever they stand for.
        let plain =
            [b"a = '\x80\xE9'; getField('Name'); getField('Pr\xE9nom')".as_slice()].concat();
        let expected = b"a = '\x80\xE9'; getField('Name-2'); getField('Pr\\u00e9nom-2')";
        assert_eq!(rewritten(&scripts, &plain), expected);
        let marked = [UTF8_MARK, "a = 'é'; getField('Prénom')".as_bytes()].concat();
        let expected = [UTF8_MARK, "a = 'é'; getField('Pr\\u00e9nom-2')".as_bytes()].concat();
        assert_eq!(rewritten(&scripts, &marked), expected);
        let wide = encode_text("a = '日本'; getField('Name')");
        assert_eq!(
            decode_text(&rewritten(&scripts, &wide)),
            "a = '日本'; getField('Name-2')"
        );
        // Half a character is not guessed at.
        let broken = [0xFE, 0xFF, 0, b'a', 0xD8, 0];
        assert_eq!(rewritten(&scripts, &broken), broken);
        assert_eq!(scripts.lost(), 1);
    }

    #[test]
    fn only_so_many_bytes_of_scripts_are_read() {
        let packed = |length: usize| {
            let mut stream = Stream::new(Dictionary::new(), vec![b' '; length]);
            stream.compress(6);
            Object::Stream(stream)
        };
        let budget = Budget::default();
        assert!(budget.text(&packed(MAX_SCRIPT_BYTES + 1)).is_none());
        for _ in 0..MAX_SCRIPTS_BYTES / MAX_SCRIPT_BYTES - 1 {
            assert!(!budget.is_spent());
            assert!(budget.text(&packed(MAX_SCRIPT_BYTES)).is_some());
        }
        assert!(budget.is_spent());
        assert!(budget.text(&packed(1)).is_none());
        assert!(budget.text(&Object::string_literal("a")).is_none());
        let mut facts = ScriptFacts {
            budget,
            ..ScriptFacts::default()
        };
        facts.add(&Object::string_literal("var a"), true);
        let renamed = HashMap::from([("a".to_string(), "a-2".to_string())]);
        let scripts = facts.rename(renamed, &mut HashSet::new(), 2).unwrap();
        assert_eq!(scripts.lost(), 1);
    }

    #[test]
    fn large_and_deeply_nested_scripts_take_no_long_time() {
        let repeated = |unit: &str| unit.repeat((1 << 18) / unit.len());
        let nested = |open: &str, close: &str| {
            let depth = (1 << 18) / (open.len() + close.len());
            format!("{}{}", open.repeat(depth), close.repeat(depth))
        };
        for script in [
            repeated("var a\n"),
            repeated("a.name.b"),
            repeated("a.name(b)[c]"),
            format!("f({}a)", repeated("a,")),
            format!("getField('{}')", repeated("a.")),
            format!("resetForm([{}])", repeated("'Name',")),
            nested("getField(", ")"),
            nested("eval(a+", ")"),
            nested("function a(){", "}"),
            nested("{cExpr:", "}"),
        ] {
            let start = std::time::Instant::now();
            let scripts = second(&[&script], &["a"]);
            rewritten(&scripts, script.as_bytes());
            assert!(start.elapsed().as_secs() < 20, "{}", &script[..20]);
        }
    }
}
