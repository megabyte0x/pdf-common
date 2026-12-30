//! The walk: from the trailer through every object the model links to.
//!
//! Nothing here recurses. Every dictionary and array the model has a
//! definition for becomes a node in one list, and the list is worked through
//! from front to back, so a chain of a hundred thousand outline items costs
//! memory and not stack.

use std::collections::HashSet;

use pdfc_core::{Dictionary, Document, Object, ObjectId};

use crate::expr::{self, Path, Scope, Step, Value};
use crate::model::{
    self, Allowed, Default, Gate, Indirect, KeyRule, Kind as Type, Model, ObjectRule, Required,
    Shape, TypeRule, Version,
};
use crate::{Finding, Kind, Options, Report};

/// Steps of a path kept in a finding.
const PATH_STEPS_MAX: usize = 12;
/// `/Parent` links followed when looking for an inherited key.
const INHERIT_DEPTH_MAX: usize = 64;
/// What a marking key that agrees is worth against one missing or unknown key.
const MARK_WEIGHT: i32 = 64;
/// Keys of an object looked at when definitions are compared.
const SCORE_KEYS_MAX: usize = 64;
/// Nodes of one name tree or number tree that are walked.
const TREE_NODES_MAX: usize = 1 << 16;
/// Values of a closed list named in a message.
const VALUES_SHOWN_MAX: usize = 8;

#[derive(Clone, Copy)]
enum Container<'s, 'a> {
    Dict(&'s Dictionary<'a>),
    Array(&'s [Object<'a>]),
}

/// How a node was reached from its parent.
#[derive(Clone, Copy)]
enum Via<'s> {
    Root,
    Key(&'s [u8]),
    Index(usize),
}

impl Via<'_> {
    fn label(self) -> String {
        match self {
            Self::Root => "trailer".to_owned(),
            Self::Key(key) => String::from_utf8_lossy(key).into_owned(),
            Self::Index(index) => index.to_string(),
        }
    }
}

/// One dictionary or array, with the definition it is checked as.
#[derive(Clone, Copy)]
struct Node<'s, 'a> {
    container: Container<'s, 'a>,
    rule: u32,
    parent: Option<usize>,
    id: Option<ObjectId>,
    via: Via<'s>,
}

struct Pending {
    kind: Kind,
    key: String,
    message: String,
}

/// What looking at one node produced.
#[derive(Default)]
struct Outcome<'s, 'a> {
    findings: Vec<Pending>,
    nodes: Vec<Node<'s, 'a>>,
    keys: usize,
    undecided: usize,
}

impl Outcome<'_, '_> {
    fn push(&mut self, kind: Kind, key: &str, message: String) {
        self.findings.push(Pending {
            kind,
            key: key.to_owned(),
            message,
        });
    }
}

struct Walk<'s, 'a> {
    document: &'s Document<'a>,
    model: &'static Model,
    version: Version,
    /// Prefix and level of every extension the catalog declares.
    extensions: Vec<(Vec<u8>, i64)>,
    /// Strings are still encrypted, so their content is not looked at.
    encrypted: bool,
    nodes: Vec<Node<'s, 'a>>,
}

const STANDARD_14: [&[u8]; 14] = [
    b"Times-Roman",
    b"Times-Bold",
    b"Times-Italic",
    b"Times-BoldItalic",
    b"Helvetica",
    b"Helvetica-Bold",
    b"Helvetica-Oblique",
    b"Helvetica-BoldOblique",
    b"Courier",
    b"Courier-Bold",
    b"Courier-Oblique",
    b"Courier-BoldOblique",
    b"Symbol",
    b"ZapfDingbats",
];

fn as_container<'s, 'a>(value: &'s Object<'a>) -> Option<Container<'s, 'a>> {
    match value {
        Object::Dictionary(dict) => Some(Container::Dict(dict)),
        Object::Stream(stream) => Some(Container::Dict(&stream.dict)),
        Object::Array(items) => Some(Container::Array(items)),
        _ => None,
    }
}

fn version_text(version: Version) -> String {
    format!("{}.{}", version.0, version.1)
}

/// `D:YYYY`, then month, day, hour, minute and second in pairs, then an
/// optional time zone.
fn is_date(bytes: &[u8]) -> bool {
    let Some(rest) = bytes.strip_prefix(b"D:") else {
        return false;
    };
    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if !(4..=14).contains(&digits) || digits % 2 != 0 {
        return false;
    }
    match &rest[digits..] {
        [] | [b'Z'] => true,
        [b'Z' | b'+' | b'-', zone @ ..] => {
            zone.iter()
                .all(|byte| byte.is_ascii_digit() || *byte == b'\'')
                && zone.len() <= 6
        }
        _ => false,
    }
}

fn literal_matches(text: &str, value: &Object<'_>) -> bool {
    match value {
        Object::Name(name) | Object::String(name, _) => name.as_slice() == text.as_bytes(),
        #[allow(clippy::cast_precision_loss)]
        Object::Integer(number) => text
            .parse::<f64>()
            .is_ok_and(|literal| (literal - *number as f64).abs() < 1e-9),
        Object::Real(number) => text
            .parse::<f64>()
            .is_ok_and(|literal| (literal - number).abs() < 1e-9),
        Object::Boolean(flag) => text == if *flag { "true" } else { "false" },
        _ => false,
    }
}

fn show(value: &Object<'_>) -> String {
    match value {
        Object::Name(name) => format!("/{}", String::from_utf8_lossy(name)),
        Object::Integer(number) => number.to_string(),
        Object::Real(number) => number.to_string(),
        Object::Boolean(flag) => flag.to_string(),
        Object::String(text, _) => {
            let shown: String = String::from_utf8_lossy(text).chars().take(32).collect();
            format!("({shown})")
        }
        other => other.type_name().to_owned(),
    }
}

impl<'s, 'a> Walk<'s, 'a> {
    /// The object behind a reference; `None` for null and for a reference to
    /// nothing, which both count as an absent key.
    fn resolve(&self, object: &'s Object<'a>) -> Option<&'s Object<'a>> {
        match self.document.dereference(object) {
            Object::Null | Object::Reference(_) => None,
            value => Some(value),
        }
    }

    fn lookup(&self, container: Container<'s, 'a>, key: &str) -> Option<&'s Object<'a>> {
        match container {
            Container::Dict(dict) => dict
                .get_optional(key.as_bytes())
                .and_then(|value| self.resolve(value)),
            Container::Array(items) => key
                .parse::<usize>()
                .ok()
                .and_then(|index| items.get(index))
                .and_then(|value| self.resolve(value)),
        }
    }

    fn rule(&self, node: &Node<'s, 'a>) -> Option<&'static ObjectRule> {
        self.model.objects.get(node.rule as usize)
    }

    /// The scope for rules on a key of node `index`.
    fn at(&self, index: usize, current: Option<&'s Object<'a>>) -> At<'_, 's, 'a> {
        let node = self.nodes[index];
        At {
            walk: self,
            container: node.container,
            rule: self.rule(&node),
            parent: node.parent,
            current,
        }
    }

    fn declares(&self, name: &str) -> bool {
        let level = |text: &str| text.parse::<i64>().ok();
        if let Some(wanted) = name.strip_prefix("ADBE_Extn").and_then(level) {
            self.extensions
                .iter()
                .any(|(prefix, level)| prefix == b"ADBE" && *level >= wanted)
        } else if let Some(wanted) = name
            .strip_prefix("ISO_TS_")
            .or_else(|| name.strip_prefix("ISO_"))
            .and_then(level)
        {
            self.extensions
                .iter()
                .any(|(prefix, level)| prefix == b"ISO_" && *level == wanted)
        } else {
            self.extensions
                .iter()
                .any(|(prefix, _)| prefix == name.as_bytes())
        }
    }

    fn numbers(&self, value: &'s Object<'a>, count: usize) -> bool {
        match value {
            Object::Array(items) => {
                items.len() == count
                    && items.iter().all(|item| {
                        matches!(
                            self.resolve(item),
                            Some(Object::Integer(_) | Object::Real(_))
                        )
                    })
            }
            _ => false,
        }
    }

    fn fits(&self, kind: Type, value: &'s Object<'a>) -> bool {
        match kind {
            Type::Array => matches!(value, Object::Array(_)),
            Type::Rectangle => self.numbers(value, 4),
            Type::Matrix => self.numbers(value, 6),
            Type::Boolean => matches!(value, Object::Boolean(_)),
            Type::Integer | Type::Bitmask => matches!(value, Object::Integer(_)),
            Type::Number => matches!(value, Object::Integer(_) | Object::Real(_)),
            Type::Name => matches!(value, Object::Name(_)),
            Type::Null => matches!(value, Object::Null),
            Type::Dictionary | Type::NameTree | Type::NumberTree => {
                matches!(value, Object::Dictionary(_))
            }
            Type::Stream => matches!(value, Object::Stream(_)),
            Type::Date | Type::String | Type::StringAscii | Type::StringByte | Type::StringText => {
                matches!(value, Object::String(..))
            }
        }
    }

    /// The first type of the key the value fits, and whether it is a date
    /// that does not read as one.
    fn type_rule(
        &self,
        key: &'static KeyRule,
        value: &'s Object<'a>,
    ) -> Option<(&'static TypeRule, bool)> {
        let mut bad_date = None;
        for rule in &key.types {
            if !self.fits(rule.kind, value) {
                continue;
            }
            if rule.kind == Type::Date && !self.encrypted {
                let reads = matches!(value, Object::String(text, _) if is_date(text));
                if !reads {
                    bad_date.get_or_insert(rule);
                    continue;
                }
            }
            return Some((rule, false));
        }
        bad_date.map(|rule| (rule, true))
    }

    fn gate(&self, gate: Gate, what: &str, key: &str, out: &mut Outcome<'s, 'a>) {
        let file = self.version;
        match gate {
            Gate::Since(version) if file < version => out.push(
                Kind::NewerThanFile,
                key,
                format!("{what} needs PDF {}", version_text(version)),
            ),
            Gate::Before(version) if file >= version => out.push(
                Kind::Deprecated,
                key,
                format!(
                    "{what} is not part of PDF {} or later",
                    version_text(version)
                ),
            ),
            Gate::Only(version) if file != version => out.push(
                if file > version {
                    Kind::Deprecated
                } else {
                    Kind::NewerThanFile
                },
                key,
                format!("{what} is part of PDF {} only", version_text(version)),
            ),
            Gate::Deprecated(version) if file >= version => out.push(
                Kind::Deprecated,
                key,
                format!("{what} is deprecated since PDF {}", version_text(version)),
            ),
            Gate::Extension(name) if !self.declares(name) => out.push(
                Kind::FromExtension,
                key,
                format!("{what} comes from the extension {name}, which the file does not declare"),
            ),
            _ => {}
        }
    }

    /// Whether the file's version, or an extension it declares, has the key.
    fn has_key(&self, key: &KeyRule) -> bool {
        key.since
            .version
            .is_some_and(|version| self.version >= version)
            || key.since.extension.is_some_and(|(name, lowest)| {
                self.declares(name) && lowest.is_none_or(|lowest| self.version >= lowest)
            })
    }

    fn key_version(&self, key: &KeyRule, label: &str, out: &mut Outcome<'s, 'a>) {
        if !self.has_key(key) {
            match (key.since.extension, key.since.version) {
                (Some((name, _)), Some(version)) => out.push(
                    Kind::FromExtension,
                    label,
                    format!(
                        "the key is part of PDF {} and of the extension {name}, which the file does not declare",
                        version_text(version)
                    ),
                ),
                (Some((name, _)), None) => out.push(
                    Kind::FromExtension,
                    label,
                    format!("the key comes from the extension {name}, which the file does not declare"),
                ),
                (None, Some(version)) => out.push(
                    Kind::NewerThanFile,
                    label,
                    format!("the key needs PDF {}", version_text(version)),
                ),
                (None, None) => {}
            }
        }
        if let Some(version) = key.deprecated
            && self.version >= version
        {
            out.push(
                Kind::Deprecated,
                label,
                format!("the key is deprecated since PDF {}", version_text(version)),
            );
        }
    }

    fn inherits(&self, container: Container<'s, 'a>, key: &str) -> bool {
        let Container::Dict(mut dict) = container else {
            return false;
        };
        for _ in 0..INHERIT_DEPTH_MAX {
            let parent = dict
                .get_optional(b"Parent")
                .and_then(|parent| self.resolve(parent));
            let Some(Object::Dictionary(parent)) = parent else {
                return false;
            };
            if parent
                .get_optional(key.as_bytes())
                .and_then(|value| self.resolve(value))
                .is_some()
            {
                return true;
            }
            dict = parent;
        }
        false
    }

    /// The default appearance and the alignment of a field may be set once,
    /// on the form.
    fn form_has(&self, key: &str) -> bool {
        matches!(key, "DA" | "Q")
            && self
                .document
                .catalog()
                .ok()
                .and_then(|catalog| catalog.get_optional(b"AcroForm"))
                .and_then(|form| self.resolve(form))
                .and_then(as_container)
                .is_some_and(|form| self.lookup(form, key).is_some())
    }

    fn missing(&self, index: usize, key: &'static KeyRule, out: &mut Outcome<'s, 'a>) {
        let node = self.nodes[index];
        // Where null is one of the key's types, a null is a value.
        let written = || match node.container {
            Container::Dict(dict) => dict.has(key.name.as_bytes()),
            Container::Array(items) => key.name.parse::<usize>().is_ok_and(|at| at < items.len()),
        };
        if ObjectRule::allows_null(key) && written() {
            return;
        }
        let required = match &key.required {
            Required::No => Some(false),
            Required::Yes => Some(true),
            Required::When(condition) => {
                expr::evaluate(condition, &self.at(index, None), false).as_bool()
            }
        };
        match required {
            Some(true) => {}
            Some(false) => return,
            None => {
                out.undecided += 1;
                return;
            }
        }
        // A key the file's version does not have yet cannot be missing.
        let inherited =
            key.inheritable && (self.inherits(node.container, key.name) || self.form_has(key.name));
        if !self.has_key(key) || inherited {
            return;
        }
        let name = self.rule(&node).map_or("", |rule| rule.name);
        let what = if matches!(node.container, Container::Array(_)) {
            "position"
        } else {
            "key"
        };
        out.push(
            Kind::MissingKey,
            key.name,
            format!("{name} requires the {what} {}", key.name),
        );
    }

    fn allowed(
        &self,
        rule: &'static TypeRule,
        value: &'s Object<'a>,
        at: &At<'_, 's, 'a>,
        label: &str,
        out: &mut Outcome<'s, 'a>,
    ) {
        let scalar = matches!(
            value,
            Object::Boolean(_)
                | Object::Integer(_)
                | Object::Real(_)
                | Object::Name(_)
                | Object::String(..)
        );
        let mut undecided = false;
        let mut failed_test = None;
        for allowed in &rule.allowed {
            match allowed {
                Allowed::Literal(text, gate) => {
                    if *text == "*" || (scalar && literal_matches(text, value)) {
                        self.gate(*gate, &format!("the value {text}"), label, out);
                        return;
                    }
                }
                Allowed::Test(test, text) => match expr::evaluate(test, at, true).as_bool() {
                    Some(true) => return,
                    Some(false) => failed_test = Some(*text),
                    None => undecided = true,
                },
            }
        }
        let hidden = self.encrypted && matches!(value, Object::String(..));
        if undecided || hidden || (!scalar && failed_test.is_none()) {
            out.undecided += 1;
            return;
        }
        let listed: Vec<&str> = rule
            .allowed
            .iter()
            .filter_map(|allowed| match allowed {
                Allowed::Literal(text, _) => Some(*text),
                Allowed::Test(..) => None,
            })
            .collect();
        let message = if let (true, Some(text)) = (listed.is_empty(), failed_test) {
            format!("the value {} breaks the rule {text}", show(value))
        } else {
            let more = if listed.len() > VALUES_SHOWN_MAX {
                ", …"
            } else {
                ""
            };
            let shown = listed
                .iter()
                .take(VALUES_SHOWN_MAX)
                .copied()
                .collect::<Vec<_>>();
            format!(
                "the value {} is not one of {}{more}",
                show(value),
                shown.join(", ")
            )
        };
        out.push(Kind::ValueNotAllowed, label, message);
    }

    /// Whether the value of a marking key is one the definition lists.
    fn mark_fits(&self, key: &'static KeyRule, value: &'s Object<'a>) -> bool {
        key.types.iter().any(|rule| {
            self.fits(rule.kind, value)
                && rule.allowed.iter().any(
                    |allowed| matches!(allowed, Allowed::Literal(text, _) if literal_matches(text, value)),
                )
        })
    }

    /// Picks the definition a dictionary or array is, from the ones its key
    /// links to: the one whose marking keys (`Type`, `Subtype`, `S`, …) agree
    /// best with the object. `None` when every candidate is ruled out.
    fn choose(
        &self,
        links: &'static [(u32, Gate)],
        container: Container<'s, 'a>,
        parent: usize,
    ) -> Option<(u32, Gate)> {
        if let [only] = links {
            return Some(*only);
        }
        let mut best: Option<(i32, (u32, Gate))> = None;
        for link in links {
            let Some(rule) = self.model.objects.get(link.0 as usize) else {
                continue;
            };
            let Some(mut score) = self.score(rule, container, parent) else {
                continue;
            };
            // Between equal candidates, one that is valid for this version wins.
            let valid = match link.1 {
                Gate::Always | Gate::Deprecated(_) => true,
                Gate::Since(version) => self.version >= version,
                Gate::Before(version) => self.version < version,
                Gate::Only(version) => self.version == version,
                Gate::Extension(name) => self.declares(name),
            };
            score = score * 2 + i32::from(valid);
            if best.is_none_or(|(top, _)| score > top) {
                best = Some((score, *link));
            }
        }
        best.map(|(_, link)| link)
    }

    /// How well the object agrees with a definition; `None` rules it out.
    fn score(
        &self,
        rule: &'static ObjectRule,
        container: Container<'s, 'a>,
        parent: usize,
    ) -> Option<i32> {
        let mut score = 0;
        match (container, rule.shape) {
            (Container::Array(_), Shape::Dictionary) | (Container::Dict(_), Shape::Array) => {
                return None;
            }
            (Container::Array(items), _) => {
                if !items.is_empty() && rule.position(items.len() - 1).is_none() {
                    return None;
                }
                for key in &rule.keys {
                    let short = key.required == Required::Yes
                        && key
                            .name
                            .parse::<usize>()
                            .is_ok_and(|position| position >= items.len());
                    score -= i32::from(short);
                }
            }
            (Container::Dict(_), _) => {}
        }
        for mark in &rule.marks {
            let key = rule.keys.get(mark.key as usize)?;
            match self.lookup(container, key.name) {
                None => {}
                Some(value) if self.mark_fits(key, value) => score += MARK_WEIGHT,
                Some(_) if mark.required => return None,
                Some(_) => score -= MARK_WEIGHT,
            }
        }
        // Between definitions the marks do not tell apart (the root of the
        // page tree and a node inside it), the one with fewer required keys
        // missing and fewer keys it does not know wins.
        if let Container::Dict(dict) = container {
            for key in &rule.keys {
                if key.required == Required::Yes && self.lookup(container, key.name).is_none() {
                    score -= 1;
                }
            }
            for (name, raw) in dict.iter().take(SCORE_KEYS_MAX) {
                let Some(value) = self.resolve(raw) else {
                    continue;
                };
                // A key the definition does not know, a value of the wrong
                // type and a rule that does not hold each count against it:
                // only its flags tell a radio button from a push button.
                let fits = rule
                    .key(name)
                    .and_then(|key| self.type_rule(key, value))
                    .is_some_and(|(type_rule, _)| {
                        type_rule.special.as_ref().is_none_or(|(special, _)| {
                            let at = At {
                                walk: self,
                                container,
                                rule: Some(rule),
                                parent: Some(parent),
                                current: Some(value),
                            };
                            expr::evaluate(special, &at, true).as_bool() != Some(false)
                        })
                    });
                score -= i32::from(!fits);
            }
        }
        Some(score)
    }

    fn entry(
        &self,
        index: usize,
        key: &'static KeyRule,
        via: Via<'s>,
        raw: &'s Object<'a>,
        out: &mut Outcome<'s, 'a>,
    ) {
        let Some(value) = self.resolve(raw) else {
            return;
        };
        out.keys += 1;
        let label = via.label();
        let indirect = matches!(raw, Object::Reference(_));
        self.key_version(key, &label, out);
        let Some((rule, bad_date)) = self.type_rule(key, value) else {
            let mut expected: Vec<&str> = Vec::new();
            for word in key.types.iter().map(|rule| rule.kind.word()) {
                if !expected.contains(&word) {
                    expected.push(word);
                }
            }
            out.push(
                Kind::WrongType,
                &label,
                format!(
                    "the value is of type {}, expected {}",
                    value.type_name(),
                    expected.join(" or ")
                ),
            );
            return;
        };
        if bad_date {
            out.push(
                Kind::ValueNotAllowed,
                &label,
                format!(
                    "the value {} is not a date of the form D:YYYYMMDDHHmmSS",
                    show(value)
                ),
            );
        }
        self.gate(
            rule.gate,
            &format!("the type {}", rule.kind.word()),
            &label,
            out,
        );
        let at = self.at(index, Some(value));
        let (must, must_not) = match &rule.indirect {
            Indirect::Either => (Some(false), Some(false)),
            Indirect::Must => (Some(true), Some(false)),
            Indirect::MustNot => (Some(false), Some(true)),
            Indirect::MustWhen(condition) => {
                (expr::evaluate(condition, &at, false).as_bool(), Some(false))
            }
            Indirect::MustNotWhen(condition) => {
                (Some(false), expr::evaluate(condition, &at, false).as_bool())
            }
        };
        if must.is_none() || must_not.is_none() {
            out.undecided += 1;
        }
        if must == Some(true) && !indirect {
            out.push(
                Kind::MustBeIndirect,
                &label,
                "the value must be an indirect reference".to_owned(),
            );
        }
        if must_not == Some(true) && indirect {
            out.push(
                Kind::MustBeDirect,
                &label,
                "the value must be written in place, not as an indirect reference".to_owned(),
            );
        }
        if !rule.allowed.is_empty() {
            self.allowed(rule, value, &at, &label, out);
        }
        if let Some((special, text)) = &rule.special {
            match expr::evaluate(special, &at, true).as_bool() {
                Some(true) => {}
                Some(false) => {
                    out.push(Kind::RuleBroken, &label, format!("breaks the rule {text}"));
                }
                None => out.undecided += 1,
            }
        }
        if rule.links.is_empty() {
            return;
        }
        if matches!(rule.kind, Type::NameTree | Type::NumberTree) {
            if let Object::Dictionary(root) = value {
                self.tree(index, rule, via, root, out);
            }
            return;
        }
        self.link(index, rule, via, raw, value, &label, out);
    }

    /// Queues the object a key points to, as the definition that fits it.
    #[allow(clippy::too_many_arguments)]
    fn link(
        &self,
        index: usize,
        rule: &'static TypeRule,
        via: Via<'s>,
        raw: &'s Object<'a>,
        value: &'s Object<'a>,
        label: &str,
        out: &mut Outcome<'s, 'a>,
    ) {
        let Some(container) = as_container(value) else {
            return;
        };
        let Some((target, gate)) = self.choose(&rule.links, container, index) else {
            let names: Vec<&str> = rule
                .links
                .iter()
                .filter_map(|(link, _)| self.model.objects.get(*link as usize))
                .map(|object| object.name)
                .collect();
            let more = if names.len() > VALUES_SHOWN_MAX {
                ", …"
            } else {
                ""
            };
            let shown = names
                .iter()
                .take(VALUES_SHOWN_MAX)
                .copied()
                .collect::<Vec<_>>();
            out.push(
                Kind::NoDefinitionFits,
                label,
                format!("the object fits none of {}{more}", shown.join(", ")),
            );
            return;
        };
        let Some(object) = self.model.objects.get(target as usize) else {
            return;
        };
        // Where the model says anything goes, there is nothing to check, and
        // what is inside would only be measured against "any stream".
        if object.is_universal() {
            return;
        }
        self.gate(gate, &format!("the object {}", object.name), label, out);
        let id = match raw {
            Object::Reference(id) => Some(*id),
            _ => None,
        };
        out.nodes.push(Node {
            container,
            rule: target,
            parent: Some(index),
            id,
            via,
        });
    }

    /// Walks a name tree or a number tree and queues its values. The link of
    /// such a key describes the values, not the nodes of the tree.
    fn tree(
        &self,
        index: usize,
        rule: &'static TypeRule,
        via: Via<'s>,
        root: &'s Dictionary<'a>,
        out: &mut Outcome<'s, 'a>,
    ) {
        let pairs: &[u8] = if rule.kind == Type::NameTree {
            b"Names"
        } else {
            b"Nums"
        };
        let label = via.label();
        let mut seen: HashSet<ObjectId> = HashSet::new();
        let mut stack = vec![root];
        let mut walked = 0;
        while let Some(node) = stack.pop() {
            walked += 1;
            if walked > TREE_NODES_MAX {
                out.undecided += 1;
                return;
            }
            if let Some(Object::Array(kids)) = node
                .get_optional(b"Kids")
                .and_then(|kids| self.resolve(kids))
            {
                for kid in kids {
                    let fresh = match kid {
                        Object::Reference(id) => seen.insert(*id),
                        _ => true,
                    };
                    if let (true, Some(Object::Dictionary(kid))) = (fresh, self.resolve(kid)) {
                        stack.push(kid);
                    }
                }
            }
            if let Some(Object::Array(items)) = node
                .get_optional(pairs)
                .and_then(|items| self.resolve(items))
            {
                for raw in items.iter().skip(1).step_by(2) {
                    if let Some(value) = self.resolve(raw) {
                        out.keys += 1;
                        self.link(index, rule, via, raw, value, &label, out);
                    }
                }
            }
        }
    }

    /// The rule for position `position` of an array. In a group that
    /// repeats (`0*`, `1*`, …) a member that is not required may be left
    /// out: an attribute may or may not be followed by its revision number.
    fn position(
        &self,
        rule: &'static ObjectRule,
        position: usize,
        raw: &'s Object<'a>,
        slot: &mut usize,
    ) -> Option<&'static KeyRule> {
        let fixed = rule
            .keys
            .iter()
            .any(|key| key.name.parse::<usize>().is_ok_and(|at| at == position));
        if fixed || rule.repeat.is_empty() {
            return rule.position(position);
        }
        let count = rule.repeat.len();
        let member = |slot: usize| {
            rule.repeat
                .get(slot % count)
                .and_then(|key| rule.keys.get(*key as usize))
        };
        let value = self.resolve(raw);
        let mut tried = *slot;
        for _ in 0..count {
            let key = member(tried)?;
            let fits = value.is_none_or(|value| self.type_rule(key, value).is_some());
            if fits || key.required == Required::Yes {
                break;
            }
            tried += 1;
        }
        // Nothing fits: report against the member whose turn it was.
        let chosen = if tried - *slot == count { *slot } else { tried };
        *slot = (chosen + 1) % count;
        member(chosen)
    }

    /// The value of a key of a field, its own or inherited from the fields
    /// above it.
    fn field_value(&self, container: Container<'s, 'a>, key: &str) -> Option<&'s Object<'a>> {
        let Container::Dict(mut dict) = container else {
            return None;
        };
        for _ in 0..INHERIT_DEPTH_MAX {
            if let Some(value) = dict
                .get_optional(key.as_bytes())
                .and_then(|value| self.resolve(value))
            {
                return Some(value);
            }
            let parent = dict
                .get_optional(b"Parent")
                .and_then(|parent| self.resolve(parent));
            let Some(Object::Dictionary(parent)) = parent else {
                return None;
            };
            dict = parent;
        }
        None
    }

    /// A form field and its only widget may share one dictionary. Such a
    /// dictionary is checked as the definition its key links to, and the
    /// keys that definition does not know are looked up in the other one.
    /// The flag says whether the dictionary owes the other one's required
    /// keys: a widget that only hangs under a field does not.
    fn companion(
        &self,
        rule: &'static ObjectRule,
        container: Container<'s, 'a>,
    ) -> Option<(&'static ObjectRule, bool)> {
        let is_widget = matches!(self.lookup(container, "Subtype"), Some(Object::Name(name)) if name == b"Widget");
        if !is_widget {
            return None;
        }
        let name = if rule.name == "AnnotWidget" {
            let flags = match self.field_value(container, "Ff") {
                Some(Object::Integer(flags)) => *flags,
                _ => 0,
            };
            match self.field_value(container, "FT") {
                Some(Object::Name(kind)) if kind == b"Tx" => "FieldTx",
                Some(Object::Name(kind)) if kind == b"Ch" => "FieldChoice",
                Some(Object::Name(kind)) if kind == b"Sig" => "FieldSig",
                Some(Object::Name(kind)) if kind == b"Btn" && flags & (1 << 16) != 0 => {
                    "FieldBtnPush"
                }
                Some(Object::Name(kind)) if kind == b"Btn" && flags & (1 << 15) != 0 => {
                    "FieldBtnRadio"
                }
                Some(Object::Name(kind)) if kind == b"Btn" => "FieldBtnCheckbox",
                _ => "Field",
            }
        } else if rule.name.starts_with("Field") {
            "AnnotWidget"
        } else {
            return None;
        };
        let is_field =
            self.lookup(container, "T").is_some() || self.lookup(container, "FT").is_some();
        let other = self
            .model
            .index(name)
            .and_then(|other| self.model.objects.get(other as usize))?;
        Some((other, is_field))
    }

    fn visit(&self, index: usize, out: &mut Outcome<'s, 'a>) {
        let node = self.nodes[index];
        let Some(rule) = self.rule(&node) else {
            return;
        };
        match node.container {
            Container::Dict(dict) => {
                let companion = self.companion(rule, node.container);
                for (name, raw) in dict.iter() {
                    let key = rule
                        .key(name)
                        .or_else(|| companion.and_then(|(rule, _)| rule.key(name)));
                    if let Some(key) = key {
                        self.entry(index, key, Via::Key(name), raw, out);
                    } else if self.resolve(raw).is_some() {
                        let label = String::from_utf8_lossy(name);
                        out.push(
                            Kind::NotInModel,
                            &label,
                            format!("the model has no key {label} for {}", rule.name),
                        );
                    }
                }
                // A merged dictionary owes the required keys of both.
                let both = rule.keys.iter().chain(
                    companion
                        .into_iter()
                        .filter(|(_, owes)| *owes)
                        .flat_map(|(other, _)| other.keys.iter())
                        .filter(|key| !rule.keys.iter().any(|own| own.name == key.name)),
                );
                for key in both {
                    let listed = !key.name.ends_with('*') && key.required != Required::No;
                    if listed && self.lookup(node.container, key.name).is_none() {
                        self.missing(index, key, out);
                    }
                }
            }
            Container::Array(items) => {
                let mut slot = 0;
                for (position, raw) in items.iter().enumerate() {
                    if let Some(key) = self.position(rule, position, raw, &mut slot) {
                        self.entry(index, key, Via::Index(position), raw, out);
                    } else if self.resolve(raw).is_some() {
                        out.push(
                            Kind::NotInModel,
                            &position.to_string(),
                            format!("the model has no position {position} for {}", rule.name),
                        );
                    }
                }
                for key in &rule.keys {
                    let fixed = key.required != Required::No && key.name.parse::<usize>().is_ok();
                    if fixed && self.lookup(node.container, key.name).is_none() {
                        self.missing(index, key, out);
                    }
                }
            }
        }
    }

    /// The way from the trailer to node `index`, and the indirect object the
    /// node is in.
    fn place(&self, index: usize) -> (String, Option<ObjectId>) {
        let mut steps = Vec::new();
        let mut object = None;
        let mut cut = false;
        let mut at = Some(index);
        while let Some(current) = at {
            let node = &self.nodes[current];
            if object.is_none() {
                object = node.id;
            }
            if steps.len() < PATH_STEPS_MAX {
                steps.push(node.via.label());
            } else {
                cut = true;
                if object.is_some() {
                    break;
                }
            }
            at = node.parent;
        }
        steps.reverse();
        let path = steps.join("/");
        (if cut { format!("…/{path}") } else { path }, object)
    }
}

/// Where a path leads.
#[derive(Clone, Copy)]
enum Target<'s, 'a> {
    /// The object the rule is evaluated at.
    Here,
    Node(usize),
    Object(&'s Object<'a>),
}

/// The object a rule is evaluated at.
struct At<'w, 's, 'a> {
    walk: &'w Walk<'s, 'a>,
    container: Container<'s, 'a>,
    /// The definition the object is checked as.
    rule: Option<&'static ObjectRule>,
    /// The node that points to the object.
    parent: Option<usize>,
    /// The value of the key being checked.
    current: Option<&'s Object<'a>>,
}

impl<'s, 'a> At<'_, 's, 'a> {
    fn container(&self, target: Target<'s, 'a>) -> Option<Container<'s, 'a>> {
        match target {
            Target::Here => Some(self.container),
            Target::Node(node) => self.walk.nodes.get(node).map(|node| node.container),
            Target::Object(object) => as_container(object),
        }
    }

    fn follow(&self, path: &Path) -> Option<Target<'s, 'a>> {
        let mut target = Target::Here;
        for step in &path.steps {
            target = match (step, target) {
                (Step::Parent, Target::Here) => Target::Node(self.parent?),
                (Step::Parent, Target::Node(node)) => {
                    Target::Node(self.walk.nodes.get(node)?.parent?)
                }

                (Step::Trailer, _) => Target::Node(0),
                (Step::Key(key), target) => {
                    Target::Object(self.walk.lookup(self.container(target)?, key)?)
                }
                // `AP::N::*` asks whether N is a dictionary with entries; a
                // stream is not one.
                (Step::Parent, Target::Object(_))
                | (Step::Any, Target::Object(Object::Stream(_))) => return None,
                (Step::Any, target) => {
                    let first = match self.container(target)? {
                        Container::Dict(dict) => {
                            dict.iter().find_map(|(_, value)| self.walk.resolve(value))
                        }
                        Container::Array(items) => {
                            items.iter().find_map(|value| self.walk.resolve(value))
                        }
                    };
                    Target::Object(first?)
                }
            };
        }
        Some(target)
    }

    fn scalar(&self, object: &'s Object<'a>, nested: bool) -> Value {
        match object {
            Object::Boolean(flag) => Value::Bool(*flag),
            #[allow(clippy::cast_precision_loss)]
            Object::Integer(number) => Value::Number(*number as f64),
            Object::Real(number) => Value::Number(*number),
            Object::Name(text) | Object::String(text, _) => Value::Text(text.clone()),
            Object::Array(items) if !nested => Value::List(
                items
                    .iter()
                    .map(|item| {
                        self.walk
                            .resolve(item)
                            .map_or(Value::Unknown, |item| self.scalar(item, true))
                    })
                    .collect(),
            ),
            _ => Value::Unknown,
        }
    }

    /// The default the model gives a key that is not there.
    fn default(&self, path: &Path) -> Value {
        let Some((Step::Key(key), front)) = path.steps.split_last() else {
            return Value::Absent;
        };
        let mut rule = self.rule;
        let mut parent = self.parent;
        for step in front {
            let node = match step {
                Step::Parent => parent,
                Step::Trailer => Some(0),
                Step::Key(_) | Step::Any => None,
            };
            let Some(node) = node.and_then(|node| self.walk.nodes.get(node)) else {
                return Value::Absent;
            };
            rule = self.walk.rule(node);
            parent = node.parent;
        }
        let default = rule
            .and_then(|rule| rule.keys.iter().find(|rule| rule.name == key))
            .and_then(|rule| rule.default.as_ref());
        match default {
            Some(Default::Bool(flag)) => Value::Bool(*flag),
            Some(Default::Number(number)) => Value::Number(*number),
            Some(Default::Word(word)) => Value::Text(word.as_bytes().to_vec()),
            None => Value::Absent,
        }
    }
}

impl Scope for At<'_, '_, '_> {
    fn version(&self) -> (u8, u8) {
        self.walk.version
    }

    fn extension(&self, name: &str) -> bool {
        self.walk.declares(name)
    }

    fn present(&self, path: &Path) -> bool {
        self.follow(path).is_some()
    }

    fn value(&self, path: &Path) -> Value {
        match self.follow(path) {
            Some(Target::Object(object)) => self.scalar(object, false),
            Some(Target::Here | Target::Node(_)) => Value::Unknown,
            None => self.default(path),
        }
    }

    fn array_length(&self, path: &Path) -> Option<usize> {
        match self.container(self.follow(path)?)? {
            Container::Array(items) => Some(items.len()),
            Container::Dict(_) => None,
        }
    }

    fn string_length(&self, path: &Path) -> Option<usize> {
        match self.follow(path)? {
            Target::Object(Object::String(text, _)) => Some(text.len()),
            _ => None,
        }
    }

    fn rectangle(&self, path: &Path) -> Option<(f64, f64)> {
        let Container::Array(items) = self.container(self.follow(path)?)? else {
            return None;
        };
        let number = |index: usize| match self.walk.resolve(items.get(index)?)? {
            #[allow(clippy::cast_precision_loss)]
            Object::Integer(number) => Some(*number as f64),
            Object::Real(number) => Some(*number),
            _ => None,
        };
        if items.len() != 4 {
            return None;
        }
        Some((
            (number(2)? - number(0)?).abs(),
            (number(3)? - number(1)?).abs(),
        ))
    }

    fn current_integer(&self) -> Option<i64> {
        match self.current? {
            Object::Integer(number) => Some(*number),
            _ => None,
        }
    }

    fn standard_14_font(&self) -> Option<bool> {
        match self.walk.lookup(self.container, "BaseFont")? {
            Object::Name(name) => Some(STANDARD_14.contains(&name.as_slice())),
            _ => None,
        }
    }
}

fn extensions(document: &Document<'_>) -> Vec<(Vec<u8>, i64)> {
    let mut found = Vec::new();
    let declared = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get_optional(b"Extensions"))
        .map(|extensions| document.dereference(extensions));
    let Some(Object::Dictionary(declared)) = declared else {
        return found;
    };
    let level = |entry: &Object<'_>| match document.dereference(entry) {
        Object::Dictionary(entry) => Some(
            entry
                .get_optional(b"ExtensionLevel")
                .map(|level| document.dereference(level))
                .and_then(|level| level.as_i64().ok())
                .unwrap_or(0),
        ),
        _ => None,
    };
    for (prefix, entry) in declared.iter() {
        match document.dereference(entry) {
            Object::Array(entries) => {
                found.extend(
                    entries
                        .iter()
                        .filter_map(level)
                        .map(|level| (prefix.to_vec(), level)),
                );
            }
            single => found.extend(level(single).map(|level| (prefix.to_vec(), level))),
        }
    }
    found
}

pub(crate) fn run(document: &Document<'_>, options: &Options) -> Report {
    let model = model::model();
    let version = options
        .version
        .or_else(|| expr::parse_version(document.effective_version()))
        .unwrap_or((1, 4));
    let mut report = Report {
        version,
        objects_checked: 0,
        keys_checked: 0,
        rules_undecided: 0,
        findings: Vec::new(),
        counts: [0; 11],
        stopped_early: false,
        still_encrypted: document.is_encrypted(),
    };
    let Some(trailer) = model.index("FileTrailer") else {
        return report;
    };
    let mut walk = Walk {
        document,
        model,
        version,
        extensions: extensions(document),
        encrypted: document.is_encrypted(),
        nodes: vec![Node {
            container: Container::Dict(&document.trailer),
            rule: trailer,
            parent: None,
            id: None,
            via: Via::Root,
        }],
    };
    let mut seen: HashSet<(ObjectId, u32)> = HashSet::new();
    let mut out = Outcome::default();
    let mut at = 0;
    while at < walk.nodes.len() {
        if at >= options.objects_max {
            report.stopped_early = true;
            break;
        }
        walk.visit(at, &mut out);
        report.keys_checked += std::mem::take(&mut out.keys);
        report.rules_undecided += std::mem::take(&mut out.undecided);
        for pending in out.findings.drain(..) {
            report.counts[pending.kind as usize] += 1;
            if report.findings.len() < options.findings_max {
                let (path, object) = walk.place(at);
                let definition = walk
                    .nodes
                    .get(at)
                    .and_then(|node| walk.rule(node))
                    .map_or("", |rule| rule.name);
                report.findings.push(Finding {
                    kind: pending.kind,
                    object,
                    path,
                    definition,
                    key: pending.key,
                    message: pending.message,
                });
            }
        }
        for node in out.nodes.drain(..) {
            let new = node.id.is_none_or(|id| seen.insert((id, node.rule)));
            if new {
                walk.nodes.push(node);
            }
        }
        at += 1;
    }
    report.objects_checked = at;
    report
}
