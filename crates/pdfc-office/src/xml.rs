//! Restricted UTF-8 XML for OOXML parts. No DTD, external entities or processing instructions.
use super::{Error, Result, invalid};

const HARD_MAX_DEPTH: u8 = 64;

pub(crate) struct Node {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Self>,
    pub text: String,
}

pub(crate) fn local(name: &str) -> &str {
    name.rsplit(':').next().unwrap_or(name)
}

impl Node {
    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, v)| v.as_str())
    }

    /// Looks up an attribute by exact key first, then by local name (skipping `xmlns` declarations).
    pub(crate) fn local_attr(&self, name: &str) -> Option<&str> {
        if let Some(value) = self.attr(name) {
            return Some(value);
        }
        self.attrs
            .iter()
            .find(|(key, _)| !key.starts_with("xmlns") && (key == name || local(key) == name))
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn token(&self, name: &str) -> Option<&str> {
        self.attr(name)
            .map(|value| value.trim_matches([' ', '\t', '\n', '\r']))
    }

    pub(crate) fn local_token(&self, name: &str) -> Option<&str> {
        self.local_attr(name)
            .map(|value| value.trim_matches([' ', '\t', '\n', '\r']))
    }

    pub(crate) fn boolean(&self, name: &str, default: bool) -> Result<bool> {
        parse_bool(self.token(name), default)
    }

    pub(crate) fn local_boolean(&self, name: &str, default: bool) -> Result<bool> {
        parse_bool(self.local_token(name), default)
    }

    pub(crate) fn required(&self, name: &str) -> Result<&str> {
        self.attr(name).ok_or_else(invalid)
    }

    pub(crate) fn relation(&self) -> Result<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key.ends_with(":id"))
            .map(|(_, v)| v.as_str())
            .ok_or_else(invalid)
    }

    pub(crate) fn rel_embed(&self) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == "r:embed" || key.ends_with(":embed"))
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn rel_link(&self) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == "r:link" || key.ends_with(":link"))
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn child(&self, name: &str) -> Option<&Self> {
        self.children.iter().find(|n| n.name == name)
    }

    pub(crate) fn named(&self, name: &str) -> impl Iterator<Item = &Self> {
        self.children.iter().filter(move |n| n.name == name)
    }

    pub(crate) fn descendant(&self, name: &str) -> Option<&Self> {
        if self.name == name {
            return Some(self);
        }
        for child in &self.children {
            if let Some(found) = child.descendant(name) {
                return Some(found);
            }
        }
        None
    }

    pub(crate) fn visit(&self, action: &mut impl FnMut(&Self) -> Result<()>) -> Result<()> {
        action(self)?;
        for child in &self.children {
            child.visit(action)?;
        }
        Ok(())
    }

    pub(crate) fn content(&self) -> Result<String> {
        let mut value = String::new();
        self.visit(&mut |n| {
            if n.name == "t" {
                value.push_str(&n.text);
            }
            if value.len() > 65535 {
                return Err(Error::Limit("text run"));
            }
            Ok(())
        })?;
        Ok(value)
    }
}

fn parse_bool(raw: Option<&str>, default: bool) -> Result<bool> {
    match raw {
        None => Ok(default),
        Some("1" | "true") => Ok(true),
        Some("0" | "false") => Ok(false),
        Some(_) => Err(invalid()),
    }
}

fn scalar(ch: char) -> bool {
    matches!(ch, '\t' | '\n' | '\r') || (ch >= ' ' && ch != '\u{fffe}' && ch != '\u{ffff}')
}

fn unescape(raw: &str) -> Result<String> {
    let mut text = String::with_capacity(raw.len());
    let mut parts = raw.split('&');
    text.push_str(parts.next().unwrap_or_default());
    for part in parts {
        let (code, rest) = part.split_once(';').ok_or_else(invalid)?;
        let ch = match code {
            "lt" => '<',
            "gt" => '>',
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            _ => {
                let code = code.strip_prefix('#').ok_or_else(invalid)?;
                let n = if let Some(hex) = code.strip_prefix('x') {
                    u32::from_str_radix(hex, 16)
                } else {
                    code.parse()
                };
                n.ok()
                    .and_then(char::from_u32)
                    .filter(|&c| scalar(c))
                    .ok_or_else(invalid)?
            }
        };
        text.push(ch);
        text.push_str(rest);
    }
    Ok(text)
}

struct Parser<'a> {
    rest: &'a str,
    nodes: &'a mut usize,
    max_depth: u8,
    max_attributes: usize,
}

impl<'a> Parser<'a> {
    fn take(&mut self, prefix: &str) -> bool {
        if let Some(rest) = self.rest.strip_prefix(prefix) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn space(&mut self) {
        self.rest = self.rest.trim_start_matches([' ', '\t', '\r', '\n']);
    }

    fn until(&mut self, delimiter: &str) -> Result<&'a str> {
        let (value, rest) = self.rest.split_once(delimiter).ok_or_else(invalid)?;
        self.rest = rest;
        Ok(value)
    }

    fn name(&mut self) -> Result<&'a str> {
        let len = self
            .rest
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || b"_.:-".contains(b))
            .count();
        if len == 0 || len > 128 {
            return Err(invalid());
        }
        let (key, rest) = self.rest.split_at(len);
        if !key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            || key.ends_with(':')
            || key.matches(':').count() > 1
        {
            return Err(invalid());
        }
        self.rest = rest;
        Ok(key)
    }

    fn attributes(&mut self) -> Result<Vec<(String, String)>> {
        let mut attrs = Vec::with_capacity(2);
        while !self.rest.is_empty() {
            let before = self.rest.len();
            self.space();
            if self.rest.starts_with(['>', '/']) {
                return Ok(attrs);
            }
            if before == self.rest.len() {
                return Err(invalid());
            }
            if attrs.len() >= self.max_attributes {
                return Err(Error::Limit("XML attributes"));
            }
            let key = self.name()?;
            if attrs.iter().any(|(k, _)| k == key) {
                return Err(invalid());
            }
            self.space();
            if !self.take("=") {
                return Err(invalid());
            }
            self.space();
            let quote = if self.take("\"") {
                "\""
            } else if self.take("'") {
                "'"
            } else {
                return Err(invalid());
            };
            let value = self.until(quote)?;
            if value.len() > 8192 || value.contains('<') {
                return Err(invalid());
            }
            attrs.push((key.to_owned(), unescape(value)?));
        }
        Err(invalid())
    }

    fn element(&mut self, depth: u8) -> Result<Node> {
        if depth >= self.max_depth {
            return Err(Error::Limit("XML depth"));
        }
        *self.nodes = self.nodes.checked_sub(1).ok_or(Error::Limit("XML nodes"))?;
        if !self.take("<") {
            return Err(invalid());
        }
        let tag = self.name()?;
        let mut node = Node {
            name: local(tag).to_owned(),
            attrs: self.attributes()?,
            children: Vec::new(),
            text: String::new(),
        };
        if self.take("/>") {
            return Ok(node);
        }
        if !self.take(">") {
            return Err(invalid());
        }
        while !self.rest.is_empty() {
            let before = self.rest.len();
            if self.take("</") {
                if self.name()? != tag {
                    return Err(invalid());
                }
                self.space();
                if !self.take(">") {
                    return Err(invalid());
                }
                if !node.children.is_empty() && !node.text.trim().is_empty() {
                    return Err(Error::Unsupported("mixed XML content"));
                }
                return Ok(node);
            } else if self.take("<!--") {
                if self.until("-->")?.contains("--") {
                    return Err(invalid());
                }
            } else if self.take("<![CDATA[") {
                node.text.push_str(self.until("]]>")?);
            } else if self.rest.starts_with('<') {
                node.children.push(self.element(depth + 1)?);
            } else {
                let len = self.rest.find('<').ok_or_else(invalid)?;
                node.text.push_str(&unescape(&self.rest[..len])?);
                self.rest = &self.rest[len..];
            }
            if node.text.len() > 65535 {
                return Err(Error::Limit("XML text"));
            }
            debug_assert!(before > self.rest.len());
        }
        Err(invalid())
    }
}

pub(crate) fn parse_with(
    data: &[u8],
    nodes: &mut usize,
    max_depth: u8,
    max_attributes: usize,
) -> Result<Node> {
    let raw = std::str::from_utf8(data).map_err(|_| Error::Unsupported("XML encoding"))?;
    if !raw.chars().all(scalar) {
        return Err(invalid());
    }
    let mut p = Parser {
        rest: raw.strip_prefix('\u{feff}').unwrap_or(raw),
        nodes,
        max_depth: max_depth.min(HARD_MAX_DEPTH),
        max_attributes: max_attributes.min(256),
    };
    p.space();
    if p.take("<?xml ") {
        let declaration = p.until("?>")?.to_ascii_lowercase();
        if declaration.contains("encoding") && !declaration.contains("utf-8") {
            return Err(Error::Unsupported("XML encoding"));
        }
    }
    p.space();
    let root = p.element(0)?;
    p.space();
    if !p.rest.is_empty() {
        return Err(invalid());
    }
    Ok(root)
}
