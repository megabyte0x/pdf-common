//! The object model, parsed from `model.tsv` on first use.

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::expr::{self, Expr};

/// A PDF version as `(major, minor)`.
pub(crate) type Version = (u8, u8);

/// The basic type a key may hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Array,
    Bitmask,
    Boolean,
    Date,
    Dictionary,
    Integer,
    Matrix,
    Name,
    NameTree,
    Null,
    Number,
    NumberTree,
    Rectangle,
    Stream,
    String,
    StringAscii,
    StringByte,
    StringText,
}

impl Kind {
    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "array" => Self::Array,
            "bitmask" => Self::Bitmask,
            "boolean" => Self::Boolean,
            "date" => Self::Date,
            "dictionary" => Self::Dictionary,
            "integer" => Self::Integer,
            "matrix" => Self::Matrix,
            "name" => Self::Name,
            "name-tree" => Self::NameTree,
            "null" => Self::Null,
            "number" => Self::Number,
            "number-tree" => Self::NumberTree,
            "rectangle" => Self::Rectangle,
            "stream" => Self::Stream,
            "string" => Self::String,
            "string-ascii" => Self::StringAscii,
            "string-byte" => Self::StringByte,
            "string-text" => Self::StringText,
            _ => return None,
        })
    }

    /// The word the model uses.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Array => "array",
            Self::Bitmask => "bitmask",
            Self::Boolean => "boolean",
            Self::Date => "date",
            Self::Dictionary => "dictionary",
            Self::Integer => "integer",
            Self::Matrix => "matrix",
            Self::Name => "name",
            Self::NameTree => "name tree",
            Self::Null => "null",
            Self::Number => "number",
            Self::NumberTree => "number tree",
            Self::Rectangle => "rectangle",
            Self::Stream => "stream",
            Self::String | Self::StringAscii | Self::StringByte | Self::StringText => "string",
        }
    }
}

/// When a type, a value or a link is valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Gate {
    Always,
    Since(Version),
    Before(Version),
    Only(Version),
    Deprecated(Version),
    Extension(&'static str),
}

/// When a key was introduced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Since {
    /// The PDF version that has the key, when one does.
    pub version: Option<Version>,
    /// The extension that has it, with the lowest version it applies to.
    pub extension: Option<(&'static str, Option<Version>)>,
}

/// Whether a key must be there.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Required {
    No,
    Yes,
    When(Expr),
}

/// Whether a value must be a reference.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Indirect {
    Either,
    Must,
    MustNot,
    MustWhen(Expr),
    MustNotWhen(Expr),
}

/// One entry of a key's list of allowed values.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Allowed {
    /// The value itself, `*` for anything.
    Literal(&'static str, Gate),
    /// A test the value must pass, with its text in the model.
    Test(Expr, &'static str),
}

/// One of the types a key may have, with what holds for that type.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TypeRule {
    pub kind: Kind,
    pub gate: Gate,
    pub indirect: Indirect,
    pub allowed: Vec<Allowed>,
    /// A rule on the key, with its text in the model.
    pub special: Option<(Expr, &'static str)>,
    /// The objects a value of this type may be: index into the model, and
    /// when the link is valid.
    pub links: Vec<(u32, Gate)>,
}

/// A simple default value.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Default {
    Bool(bool),
    Number(f64),
    Word(&'static str),
}

/// One key of an object, or one position of an array.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KeyRule {
    pub name: &'static str,
    pub types: Vec<TypeRule>,
    pub since: Since,
    pub deprecated: Option<Version>,
    pub required: Required,
    pub inheritable: bool,
    pub default: Option<Default>,
}

/// A key whose value says which object a dictionary is: it has a closed list
/// of plain values.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mark {
    /// Index of the key in the object.
    pub key: u32,
    pub required: bool,
}

/// One object of the model.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ObjectRule {
    pub name: &'static str,
    pub keys: Vec<KeyRule>,
    /// Index of the `*` key, which stands for every key not listed.
    pub wildcard: Option<u32>,
    /// Indexes of the `0*`, `1*`, … keys: a group that repeats to the end
    /// of an array.
    pub repeat: Vec<u32>,
    pub marks: Vec<Mark>,
    /// Whether the object is an array, a dictionary, or could be either.
    pub shape: Shape,
}

/// What kind of container a definition describes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    Array,
    Dictionary,
    Either,
}

impl ObjectRule {
    /// Whether the definition says anything goes inside.
    pub(crate) fn is_universal(&self) -> bool {
        self.name.starts_with("_Universal")
    }

    /// Whether a value of the key may be null.
    pub(crate) fn allows_null(key: &KeyRule) -> bool {
        key.types.iter().any(|rule| rule.kind == Kind::Null)
    }

    /// The rule for a dictionary key.
    pub(crate) fn key(&self, name: &[u8]) -> Option<&KeyRule> {
        self.keys
            .iter()
            .find(|key| key.name.as_bytes() == name)
            .or_else(|| {
                self.wildcard
                    .and_then(|index| self.keys.get(index as usize))
            })
    }

    /// The rule for position `index` of an array.
    pub(crate) fn position(&self, index: usize) -> Option<&KeyRule> {
        let fixed = self.keys.iter().find(|key| {
            key.name.as_bytes().first().is_some_and(u8::is_ascii_digit)
                && key
                    .name
                    .parse::<usize>()
                    .is_ok_and(|number| number == index)
        });
        if fixed.is_some() {
            return fixed;
        }
        if self.repeat.is_empty() {
            self.wildcard.and_then(|key| self.keys.get(key as usize))
        } else {
            let slot = self.repeat.get(index % self.repeat.len())?;
            self.keys.get(*slot as usize)
        }
    }
}

/// The whole model.
#[derive(Debug)]
pub(crate) struct Model {
    pub objects: Vec<ObjectRule>,
    names: HashMap<&'static str, u32>,
    /// Rules of the source the loader could not read in full; they are
    /// skipped when checking.
    #[cfg_attr(not(test), allow(dead_code))]
    pub unread: Vec<&'static str>,
}

impl Model {
    /// Index of the object with this name.
    pub(crate) fn index(&self, name: &str) -> Option<u32> {
        self.names.get(name).copied()
    }
}

const SOURCE: &str = include_str!("model.tsv");

/// The model, parsed once.
pub(crate) fn model() -> &'static Model {
    static MODEL: OnceLock<Model> = OnceLock::new();
    MODEL.get_or_init(|| load(SOURCE))
}

/// Splits at `separator` outside parentheses and brackets.
fn split_top(text: &'static str, separator: u8) -> Vec<&'static str> {
    let mut parts = Vec::new();
    let mut depth = 0_i32;
    let mut start = 0;
    for (at, byte) in text.bytes().enumerate() {
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            _ if byte == separator && depth == 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// `fn:Name(a,b)` as `(Name, [a, b])`.
fn function(text: &'static str) -> Option<(&'static str, Vec<&'static str>)> {
    let rest = text.strip_prefix("fn:")?;
    let open = rest.find('(')?;
    let inner = rest.get(open + 1..)?.strip_suffix(')')?;
    // The closing parenthesis must be the one that matches the opening one.
    let mut depth = 0_i32;
    for byte in inner.bytes() {
        match byte {
            b'(' => depth += 1,
            b')' => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return None;
        }
    }
    Some((
        &rest[..open],
        if inner.is_empty() {
            Vec::new()
        } else {
            split_top(inner, b',')
        },
    ))
}

/// `fn:SinceVersion(1.5,X)` as `(X, Since(1.5))`; plain `X` as `(X, Always)`.
fn gated(text: &'static str) -> Option<(&'static str, Gate)> {
    let Some((name, args)) = function(text) else {
        return (!text.starts_with("fn:")).then_some((text, Gate::Always));
    };
    let [first, inner] = args.as_slice() else {
        return None;
    };
    let gate = match name {
        "SinceVersion" => Gate::Since(expr::parse_version(first)?),
        "BeforeVersion" => Gate::Before(expr::parse_version(first)?),
        "IsPDFVersion" => Gate::Only(expr::parse_version(first)?),
        "Deprecated" => Gate::Deprecated(expr::parse_version(first)?),
        "Extension" => Gate::Extension(first),
        _ => return None,
    };
    (!inner.starts_with("fn:")).then_some((inner, gate))
}

/// The parts of a column that has one `[...]` per type, or one value for all.
fn per_type(text: &'static str, count: usize) -> Option<Vec<&'static str>> {
    if text.is_empty() {
        return Some(vec![""; count]);
    }
    let parts = split_top(text, b';');
    if parts.len() == count {
        Some(parts)
    } else if parts.len() == 1 {
        Some(vec![parts[0]; count])
    } else {
        None
    }
}

fn unbracket(text: &'static str) -> &'static str {
    text.strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(text)
}

fn parse_since(text: &'static str) -> Option<Since> {
    if let Some(version) = expr::parse_version(text) {
        return Some(Since {
            version: Some(version),
            extension: None,
        });
    }
    let (name, args) = function(text)?;
    match (name, args.as_slice()) {
        ("Extension", [extension]) => Some(Since {
            version: None,
            extension: Some((extension, None)),
        }),
        ("Extension", [extension, version]) => Some(Since {
            version: None,
            extension: Some((extension, Some(expr::parse_version(version)?))),
        }),
        // fn:Eval(fn:Extension(NAME,1.7) || 2.0)
        ("Eval", [inner]) => {
            let (left, right) = inner.split_once(" || ")?;
            let extension = parse_since(left)?;
            Some(Since {
                version: Some(expr::parse_version(right)?),
                ..extension
            })
        }
        _ => None,
    }
}

fn parse_indirect(text: &'static str) -> Option<Indirect> {
    Some(match unbracket(text) {
        "" | "FALSE" => Indirect::Either,
        "TRUE" | "fn:MustBeIndirect()" => Indirect::Must,
        "fn:MustBeDirect()" => Indirect::MustNot,
        other => {
            let (name, args) = function(other)?;
            let [condition] = args.as_slice() else {
                return None;
            };
            let condition = expr::parse(condition);
            match name {
                "MustBeDirect" => Indirect::MustNotWhen(condition),
                "MustBeIndirect" => Indirect::MustWhen(condition),
                _ => return None,
            }
        }
    })
}

fn parse_default(text: &'static str) -> Option<Default> {
    match text {
        "true" => Some(Default::Bool(true)),
        "false" => Some(Default::Bool(false)),
        _ if text.is_empty() || text.contains(['[', '(', '@', ';', ' ']) => None,
        _ => Some(
            text.parse::<f64>()
                .map_or(Default::Word(text), Default::Number),
        ),
    }
}

fn parse_allowed(text: &'static str, unread: &mut Vec<&'static str>) -> Vec<Allowed> {
    let inner = unbracket(text);
    if inner.is_empty() {
        return Vec::new();
    }
    split_top(inner, b',')
        .into_iter()
        .map(|item| {
            if let Some((value, gate)) = gated(item) {
                // Text values are written in quotes: `[':2022',':2023']`.
                let quoted = value
                    .strip_prefix('\'')
                    .and_then(|value| value.strip_suffix('\''));
                Allowed::Literal(quoted.unwrap_or(value), gate)
            } else {
                let test = expr::parse(item);
                if test == Expr::Unparsed {
                    unread.push(item);
                }
                Allowed::Test(test, item)
            }
        })
        .collect()
}

struct RawKey {
    fields: [&'static str; 11],
}

fn load(source: &'static str) -> Model {
    let mut raw: Vec<(&'static str, Vec<RawKey>)> = Vec::new();
    for line in source.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('>') {
            raw.push((name, Vec::new()));
        } else if let Some((_, keys)) = raw.last_mut() {
            let mut fields = [""; 11];
            for (slot, field) in fields.iter_mut().zip(line.split('\t')) {
                *slot = field;
            }
            keys.push(RawKey { fields });
        }
    }
    let names: HashMap<&'static str, u32> = raw
        .iter()
        .enumerate()
        .filter_map(|(index, (name, _))| Some((*name, u32::try_from(index).ok()?)))
        .collect();
    let mut unread = Vec::new();
    let objects = raw
        .iter()
        .map(|(name, keys)| {
            let keys: Vec<KeyRule> = keys
                .iter()
                .filter_map(|key| build_key(key, &names, &mut unread))
                .collect();
            object_rule(name, keys)
        })
        .collect();
    Model {
        objects,
        names,
        unread,
    }
}

fn object_rule(name: &'static str, keys: Vec<KeyRule>) -> ObjectRule {
    let mut wildcard = None;
    let mut repeat = Vec::new();
    let mut marks = Vec::new();
    for (index, key) in keys.iter().enumerate() {
        let Ok(index) = u32::try_from(index) else {
            continue;
        };
        if key.name == "*" {
            wildcard = Some(index);
        } else if key.name.len() > 1
            && key.name.ends_with('*')
            && key.name.as_bytes().first().is_some_and(u8::is_ascii_digit)
        {
            repeat.push(index);
        }
        let closed = !key.types.is_empty()
            && key.types.iter().all(|rule| {
                !rule.allowed.is_empty()
                    && rule.allowed.iter().all(
                        |allowed| matches!(allowed, Allowed::Literal(value, _) if *value != "*"),
                    )
            });
        if closed && !key.name.ends_with('*') {
            marks.push(Mark {
                key: index,
                required: key.required == Required::Yes,
            });
        }
    }
    let numbered = |key: &KeyRule| key.name.as_bytes().first().is_some_and(u8::is_ascii_digit);
    let named = keys.iter().any(|key| key.name != "*" && !numbered(key));
    let shape = if named {
        Shape::Dictionary
    } else if keys.iter().any(numbered) || name.starts_with("ArrayOf") || name.ends_with("Array") {
        Shape::Array
    } else {
        Shape::Either
    };
    ObjectRule {
        name,
        keys,
        wildcard,
        repeat,
        marks,
        shape,
    }
}

fn build_key(
    raw: &RawKey,
    names: &HashMap<&'static str, u32>,
    unread: &mut Vec<&'static str>,
) -> Option<KeyRule> {
    let [
        name,
        types,
        since,
        deprecated,
        required,
        indirect,
        inheritable,
        default,
        allowed,
        special,
        links,
    ] = raw.fields;
    let type_parts = split_top(types, b';');
    let count = type_parts.len();
    let columns = (
        per_type(indirect, count),
        per_type(allowed, count),
        per_type(special, count),
        per_type(links, count),
    );
    let (Some(indirect), Some(allowed), Some(special), Some(links)) = columns else {
        unread.push(name);
        return None;
    };
    let mut rules = Vec::with_capacity(count);
    for (index, part) in type_parts.into_iter().enumerate() {
        let Some((word, gate)) = gated(part) else {
            unread.push(part);
            continue;
        };
        // The model lists some known mistakes of writers as an "extension";
        // they stay mistakes here.
        if gate == Gate::Extension("Malforms") {
            continue;
        }
        let (Some(kind), Some(indirect)) = (Kind::parse(word), parse_indirect(indirect[index]))
        else {
            unread.push(indirect[index]);
            continue;
        };
        let special_text = unbracket(special[index]);
        let special = (!special_text.is_empty()).then(|| (expr::parse(special_text), special_text));
        if special
            .as_ref()
            .is_some_and(|(rule, _)| *rule == Expr::Unparsed)
        {
            unread.push(special_text);
        }
        let links = split_top(unbracket(links[index]), b',')
            .into_iter()
            .filter(|link| !link.is_empty())
            .filter_map(|link| {
                let (target, gate) = gated(link)?;
                Some((*names.get(target)?, gate))
            })
            .collect();
        rules.push(TypeRule {
            kind,
            gate,
            indirect,
            allowed: parse_allowed(allowed[index], unread),
            special,
            links,
        });
    }
    let Some(since_rule) = parse_since(since) else {
        unread.push(since);
        return None;
    };
    let since = since_rule;
    if since
        .extension
        .is_some_and(|(extension, _)| extension == "Malforms")
    {
        return None;
    }
    let required = match required {
        "TRUE" => Required::Yes,
        "FALSE" | "" => Required::No,
        other => {
            let condition = expr::parse(other);
            if condition == Expr::Unparsed {
                unread.push(other);
            }
            Required::When(condition)
        }
    };
    Some(KeyRule {
        name,
        types: rules,
        since,
        deprecated: expr::parse_version(deprecated),
        required,
        inheritable: inheritable == "TRUE",
        default: parse_default(default),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_whole_model_loads() {
        let model = model();
        assert_eq!(model.objects.len(), 613);
        let keys: usize = model.objects.iter().map(|object| object.keys.len()).sum();
        assert_eq!(
            model.unread,
            Vec::<&str>::new(),
            "rules the loader could not read"
        );
        // Three rows describe known mistakes and are left out.
        assert!((3955..=3964).contains(&keys), "{keys} keys");
        for name in [
            "FileTrailer",
            "XRefStream",
            "Catalog",
            "PageObject",
            "FontType1",
        ] {
            assert!(model.index(name).is_some(), "{name}");
        }
    }

    #[test]
    fn the_catalog_reads_as_written() {
        let model = model();
        let catalog = model
            .index("Catalog")
            .and_then(|index| model.objects.get(index as usize));
        let Some(catalog) = catalog else {
            unreachable!("the catalog is in the model");
        };
        let pages = catalog.key(b"Pages");
        assert!(pages.is_some_and(|key| {
            key.required == Required::Yes
                && key.types.len() == 1
                && key.types[0].kind == Kind::Dictionary
                && key.types[0].indirect == Indirect::Must
                && key.types[0].links.len() == 1
        }));
        let parts = catalog.key(b"DPartRoot");
        assert!(parts.is_some_and(|key| key.since.version == Some((2, 0))));
        let files = catalog.key(b"AF");
        assert!(files.is_some_and(|key| {
            key.since
                == Since {
                    version: Some((2, 0)),
                    extension: Some(("ISO_19005_3", Some((1, 7)))),
                }
        }));
        assert!(
            catalog
                .marks
                .iter()
                .any(|mark| catalog.keys[mark.key as usize].name == "Type")
        );
        assert!(catalog.key(b"NoSuchKey").is_none());
    }

    #[test]
    fn arrays_have_positions() {
        let model = model();
        let object = |name: &str| {
            model
                .index(name)
                .and_then(|index| model.objects.get(index as usize))
        };
        let lab = object("LabColorSpace");
        assert!(lab.is_some_and(|rule| rule.position(0).is_some() && rule.position(2).is_none()));
        let kids = object("ArrayOfPageTreeNodeKids");
        assert!(kids.is_some_and(|rule| rule.position(5000).is_some()));
    }
}
