//! Reading the properties of an XMP packet (ISO 16684-1, RDF/XML form).
//!
//! [`read_properties`] lists the properties directly under each
//! `rdf:Description`, written as attributes or as elements, with their
//! namespace URI, prefix, text and language. Items of `rdf:Alt`, `rdf:Seq`
//! and `rdf:Bag` become one entry each. Structures nested deeper than that
//! are skipped. It is a scanner for metadata checks, not an XML validator:
//! document types and custom entities are refused.

use crate::error::{OpsError, OpsResult, invalid};

/// Largest packet that is scanned, in bytes.
pub const PACKET_BYTES_MAX: usize = 4 << 20;
/// Most properties returned.
pub const PROPERTIES_MAX: usize = 4_096;
/// Deepest element nesting followed.
pub const ELEMENT_DEPTH_MAX: usize = 64;
/// Most attributes on one element.
pub const ELEMENT_ATTRIBUTES_MAX: usize = 256;

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XML: &str = "http://www.w3.org/XML/1998/namespace";

/// One property value of an XMP packet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XmpProperty {
    /// Namespace URI of the property.
    pub namespace: String,
    /// Prefix the packet uses for that namespace.
    pub prefix: String,
    /// Local name, such as `title`.
    pub name: String,
    /// Text value with surrounding white space removed.
    pub value: String,
    /// `xml:lang` of the value, when given.
    pub language: Option<String>,
}

struct Element<'a> {
    name: &'a str,
    /// Namespace declarations in scope before this element.
    scope: usize,
}

struct Attribute<'a> {
    name: &'a str,
    value: String,
}

/// Lists the properties of `packet`.
///
/// # Errors
/// [`OpsError::Invalid`] for text that is not well-formed enough to scan and
/// [`OpsError::Limit`] when a `*_MAX` limit is exceeded.
///
/// # Examples
/// ```
/// let packet = br#"<rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
///   <rdf:Description xmlns:ua="http://www.aiim.org/pdfua/ns/id/" ua:part="1"/></rdf:RDF>"#;
/// let found = pdfc_ops::xmp::read_properties(packet).unwrap();
/// assert_eq!((found[0].name.as_str(), found[0].value.as_str()), ("part", "1"));
/// ```
pub fn read_properties(packet: &[u8]) -> OpsResult<Vec<XmpProperty>> {
    if packet.len() > PACKET_BYTES_MAX {
        return Err(OpsError::Limit("XMP packet"));
    }
    let text = decode_packet(packet)?;
    Scanner::default().scan(&text)
}

fn decode_packet(packet: &[u8]) -> OpsResult<String> {
    let units: Option<Vec<u16>> = match packet {
        [0xFE, 0xFF, rest @ ..] => Some(pairs(rest, u16::from_be_bytes)),
        [0xFF, 0xFE, rest @ ..] => Some(pairs(rest, u16::from_le_bytes)),
        _ => None,
    };
    match units {
        Some(units) => String::from_utf16(&units).map_err(|_| invalid("XMP text encoding")),
        None => std::str::from_utf8(packet)
            .map(|text| text.trim_start_matches('\u{FEFF}').to_owned())
            .map_err(|_| invalid("XMP text encoding")),
    }
}

fn pairs(bytes: &[u8], read: fn([u8; 2]) -> u16) -> Vec<u16> {
    bytes.as_chunks::<2>().0.iter().copied().map(read).collect()
}

/// What the scanner is inside of.
#[derive(Default)]
struct Scanner<'t> {
    open: Vec<Element<'t>>,
    /// `(prefix, URI)` declarations, innermost last.
    namespaces: Vec<(&'t str, String)>,
    /// Depth of the `rdf:Description` whose properties are being read.
    description: Option<usize>,
    /// The property element being read: `(namespace, prefix, name)`.
    property: Option<(String, &'t str, &'t str)>,
    language: Option<String>,
    text: String,
    /// `true` once an item of the current property was emitted.
    emitted: bool,
    found: Vec<XmpProperty>,
}

impl<'t> Scanner<'t> {
    fn scan(mut self, text: &'t str) -> OpsResult<Vec<XmpProperty>> {
        let mut rest = text;
        // Every pass consumes at least one byte of `rest`.
        while !rest.is_empty() {
            let before = rest.len();
            let Some(start) = rest.find('<') else {
                break;
            };
            self.characters(&rest[..start])?;
            let tag = &rest[start..];
            rest = if tag.starts_with("<!--") {
                after(tag, "-->")?
            } else if tag.starts_with("<?") {
                after(tag, "?>")?
            } else if let Some(body) = tag.strip_prefix("<![CDATA[") {
                let end = body.find("]]>").ok_or_else(|| invalid("XMP markup"))?;
                if self.property.is_some() {
                    self.text.push_str(&body[..end]);
                }
                &body[end + 3..]
            } else if tag.starts_with("<!") {
                return Err(OpsError::Unsupported("XMP document type"));
            } else if let Some(body) = tag.strip_prefix("</") {
                let end = body.find('>').ok_or_else(|| invalid("XMP markup"))?;
                self.close(body[..end].trim())?;
                &body[end + 1..]
            } else {
                self.start(&tag[1..])?
            };
            debug_assert!(rest.len() < before);
        }
        if self.open.is_empty() {
            Ok(self.found)
        } else {
            Err(invalid("XMP elements are not closed"))
        }
    }

    fn characters(&mut self, raw: &str) -> OpsResult<()> {
        if self.property.is_some() {
            let decoded = unescape(raw)?;
            self.text.push_str(&decoded);
        }
        Ok(())
    }

    fn uri(&self, prefix: &str) -> &str {
        if prefix == "xml" {
            return XML;
        }
        self.namespaces
            .iter()
            .rev()
            .find(|(known, _)| *known == prefix)
            .map_or("", |(_, uri)| uri)
    }

    /// Resolves `prefix:name`.
    fn resolve<'n>(&self, name: &'n str) -> (&str, &'n str, &'n str) {
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        (self.uri(prefix), prefix, local)
    }

    /// Handles a start tag; `body` begins at its name. Returns the text
    /// after the tag.
    fn start(&mut self, body: &'t str) -> OpsResult<&'t str> {
        if self.open.len() >= ELEMENT_DEPTH_MAX {
            return Err(OpsError::Limit("XMP element depth"));
        }
        let name_end = body
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'))
            .ok_or_else(|| invalid("XMP markup"))?;
        let (name, mut rest) = body.split_at(name_end);
        if name.is_empty() {
            return Err(invalid("XMP element name"));
        }
        let mut attributes: Vec<Attribute<'t>> = Vec::new();
        // Every pass consumes one attribute or returns.
        let empty = loop {
            rest = rest.trim_ascii_start();
            if let Some(after) = rest.strip_prefix("/>") {
                rest = after;
                break true;
            }
            if let Some(after) = rest.strip_prefix('>') {
                rest = after;
                break false;
            }
            if attributes.len() >= ELEMENT_ATTRIBUTES_MAX {
                return Err(OpsError::Limit("XMP attributes"));
            }
            let (attribute, after) = parse_attribute(rest)?;
            debug_assert!(after.len() < rest.len());
            attributes.push(attribute);
            rest = after;
        };
        let scope = self.namespaces.len();
        for attribute in &attributes {
            if let Some(prefix) = attribute.name.strip_prefix("xmlns:") {
                self.namespaces.push((prefix, attribute.value.clone()));
            } else if attribute.name == "xmlns" {
                self.namespaces.push(("", attribute.value.clone()));
            }
        }
        self.open.push(Element { name, scope });
        self.opened(name, &attributes)?;
        if empty {
            self.close(name)?;
        }
        Ok(rest)
    }

    fn opened(&mut self, name: &'t str, attributes: &[Attribute<'t>]) -> OpsResult<()> {
        let depth = self.open.len();
        let language = attributes
            .iter()
            .find(|a| a.name == "xml:lang")
            .map(|a| a.value.clone());
        let (uri, prefix, local) = self.resolve(name);
        match self.description {
            None => {
                if uri == RDF && local == "Description" {
                    self.description = Some(depth);
                    self.attribute_properties(attributes)?;
                }
            }
            Some(at) if depth == at + 1 => {
                self.property = Some((uri.to_owned(), prefix, local));
                self.language = language;
                self.text.clear();
                self.emitted = false;
            }
            Some(_) => {
                if uri == RDF && local == "li" {
                    self.language = language;
                    self.text.clear();
                }
            }
        }
        Ok(())
    }

    fn attribute_properties(&mut self, attributes: &[Attribute<'t>]) -> OpsResult<()> {
        for attribute in attributes {
            let (uri, prefix, local) = self.resolve(attribute.name);
            if uri.is_empty() || uri == RDF || uri == XML || prefix == "xmlns" {
                continue;
            }
            let property = XmpProperty {
                namespace: uri.to_owned(),
                prefix: prefix.to_owned(),
                name: local.to_owned(),
                value: attribute.value.trim().to_owned(),
                language: None,
            };
            self.push(property)?;
        }
        Ok(())
    }

    fn push(&mut self, property: XmpProperty) -> OpsResult<()> {
        if self.found.len() >= PROPERTIES_MAX {
            return Err(OpsError::Limit("XMP properties"));
        }
        self.found.push(property);
        Ok(())
    }

    fn close(&mut self, name: &str) -> OpsResult<()> {
        let depth = self.open.len();
        let element = self.open.pop().ok_or_else(|| invalid("XMP end tag"))?;
        if element.name != name {
            return Err(invalid("XMP end tag"));
        }
        if let Some(at) = self.description {
            if depth == at {
                self.description = None;
            } else {
                let item = depth > at + 1 && {
                    let (uri, _, local) = self.resolve(element.name);
                    uri == RDF && local == "li"
                };
                let own = depth == at + 1;
                if (item || (own && !self.emitted))
                    && let Some((namespace, prefix, local)) = &self.property
                {
                    let property = XmpProperty {
                        namespace: namespace.clone(),
                        prefix: (*prefix).to_owned(),
                        name: (*local).to_owned(),
                        value: self.text.trim().to_owned(),
                        language: self.language.take(),
                    };
                    self.push(property)?;
                    self.emitted = true;
                    self.text.clear();
                }
                if own {
                    self.property = None;
                }
            }
        }
        self.namespaces.truncate(element.scope);
        Ok(())
    }
}

fn after<'t>(text: &'t str, end: &str) -> OpsResult<&'t str> {
    text.find(end)
        .map(|at| &text[at + end.len()..])
        .ok_or_else(|| invalid("XMP markup"))
}

fn parse_attribute(text: &str) -> OpsResult<(Attribute<'_>, &str)> {
    let malformed = || invalid("XMP attribute");
    let equals = text.find('=').ok_or_else(malformed)?;
    let name = text[..equals].trim_ascii_end();
    if name.is_empty() || name.contains(|c: char| c.is_ascii_whitespace() || "<>/\"'".contains(c)) {
        return Err(malformed());
    }
    let value = text[equals + 1..].trim_ascii_start();
    let quote = value
        .chars()
        .next()
        .filter(|c| matches!(c, '"' | '\''))
        .ok_or_else(malformed)?;
    let body = &value[1..];
    let end = body.find(quote).ok_or_else(malformed)?;
    let attribute = Attribute {
        name,
        value: unescape(&body[..end])?,
    };
    Ok((attribute, &body[end + 1..]))
}

/// Replaces the five predefined entities and character references.
fn unescape(raw: &str) -> OpsResult<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    // Every pass consumes one entity.
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let body = &rest[at + 1..];
        let end = body.find(';').ok_or_else(|| invalid("XMP entity"))?;
        let c = match &body[..end] {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            entity => {
                let code = if let Some(hex) = entity.strip_prefix("#x") {
                    u32::from_str_radix(hex, 16).ok()
                } else {
                    entity.strip_prefix('#').and_then(|d| d.parse().ok())
                };
                code.and_then(char::from_u32)
                    .ok_or_else(|| invalid("XMP entity"))?
            }
        };
        out.push(c);
        rest = &body[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn packet(body: &str) -> String {
        format!(
            "<?xpacket begin='\u{FEFF}'?><x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='{RDF}'>\
             {body}</rdf:RDF></x:xmpmeta><?xpacket end='w'?>"
        )
    }

    #[test]
    fn reads_attributes_elements_and_language_alternatives() {
        let text = packet(
            "<rdf:Description rdf:about='' xmlns:p='urn:p' p:a='1'><p:b>two &amp; &#x33;</p:b></rdf:Description>\
             <rdf:Description xmlns:dc='urn:dc'><dc:title><rdf:Alt><rdf:li xml:lang='x-default'>T</rdf:li>\
             <rdf:li xml:lang='de'><![CDATA[<U>]]></rdf:li></rdf:Alt></dc:title><dc:none/></rdf:Description>",
        );
        let found = read_properties(text.as_bytes()).unwrap();
        let view: Vec<_> = found
            .iter()
            .map(|p| {
                (
                    p.namespace.as_str(),
                    p.name.as_str(),
                    p.value.as_str(),
                    p.language.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            view,
            [
                ("urn:p", "a", "1", None),
                ("urn:p", "b", "two & 3", None),
                ("urn:dc", "title", "T", Some("x-default")),
                ("urn:dc", "title", "<U>", Some("de")),
                ("urn:dc", "none", "", None),
            ]
        );
        let wide: Vec<u8> = std::iter::once(0xFEFF)
            .chain(text.encode_utf16())
            .flat_map(u16::to_be_bytes)
            .collect();
        assert_eq!(read_properties(&wide).unwrap(), found);
    }

    #[test]
    fn malformed_packets_fail_without_panicking() {
        let good =
            packet("<rdf:Description xmlns:p='urn:p' p:a='&lt;'><p:b>x</p:b></rdf:Description>");
        for end in 0..good.len() {
            let _ = read_properties(&good.as_bytes()[..end]);
        }
        for bad in [
            "<a",
            "<a b>",
            "<a b=c>",
            "<a></b>",
            "</a>",
            "<a>",
            "<!DOCTYPE x><a/>",
            "<a b='&zz;'/>",
            "<a b='&#xD800;'/>",
            "< >",
            "<a b='",
        ] {
            assert!(read_properties(bad.as_bytes()).is_err(), "{bad}");
        }
        assert!(read_properties(&[0xFF; 9]).is_err());
    }

    #[test]
    fn limits_accept_the_last_value_and_reject_the_next() {
        let nested = |n: usize| "<a>".repeat(n) + &"</a>".repeat(n);
        assert!(read_properties(nested(ELEMENT_DEPTH_MAX).as_bytes()).is_ok());
        assert!(matches!(
            read_properties(nested(ELEMENT_DEPTH_MAX + 1).as_bytes()),
            Err(OpsError::Limit(_))
        ));
        let many = |n: usize| {
            packet(&format!(
                "<rdf:Description xmlns:p='u'>{}</rdf:Description>",
                "<p:x/>".repeat(n)
            ))
        };
        assert_eq!(
            read_properties(many(PROPERTIES_MAX).as_bytes())
                .unwrap()
                .len(),
            PROPERTIES_MAX
        );
        assert!(read_properties(many(PROPERTIES_MAX + 1).as_bytes()).is_err());
        let wide = |n: usize| format!("<a{}/>", " b='c'".repeat(n));
        assert!(read_properties(wide(ELEMENT_ATTRIBUTES_MAX).as_bytes()).is_ok());
        assert!(read_properties(wide(ELEMENT_ATTRIBUTES_MAX + 1).as_bytes()).is_err());
        assert!(read_properties(&vec![b' '; PACKET_BYTES_MAX]).is_ok());
        assert!(read_properties(&vec![b' '; PACKET_BYTES_MAX + 1]).is_err());
    }
}
