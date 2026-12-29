//! Rules on the document as a whole: catalog, metadata, layers, attached
//! files, forms and encryption.

use std::collections::HashSet;

use pdfc_core::{Dictionary, Object};
use pdfc_ops::nametree::read_name_tree;
use pdfc_ops::structure::PDFUA_ID_NAMESPACE;
use pdfc_ops::xmp::read_properties;

use crate::Checker;
use crate::report::Place;
use crate::rules::Rule;
use crate::structure::has_private_use;

const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";
/// Most bookmarks looked at.
pub const BOOKMARKS_MAX: usize = 1 << 18;
/// Largest XFA packet searched, in decoded bytes.
const XFA_BYTES_MAX: usize = 16 << 20;

/// A language tag as BCP 47 and ISO 32000 write it: a primary part of
/// letters, then parts of letters and digits, each up to eight long.
pub(crate) fn is_language_tag(tag: &[u8]) -> bool {
    tag.split(|&byte| byte == b'-')
        .enumerate()
        .all(|(at, part)| {
            (1..=8).contains(&part.len())
                && part
                    .iter()
                    .all(|byte| byte.is_ascii_alphabetic() || at > 0 && byte.is_ascii_digit())
        })
}

impl<'a> Checker<'a> {
    /// Checks the value of a `/Lang` entry.
    pub(crate) fn check_language(&mut self, value: &Object<'_>, place: Place) {
        if let Ok(text) = value.as_str() {
            let tag = pdfc_encoding::pdf::decode_text_string(text).text;
            if !is_language_tag(tag.as_bytes()) {
                self.report.add(Rule::LanguageCode, place);
            }
        }
    }

    pub(crate) fn check_document(&mut self, catalog: &'a Dictionary<'a>) {
        let whole = Place::default();
        let document = self.document;
        let version = document.version.as_str();
        let declared = catalog
            .get_deref(b"Version", document)
            .and_then(Object::as_name)
            .unwrap_or_default();
        let fits = if self.is_ua2() {
            version == "2.0" || declared == b"2.0"
        } else {
            matches!(version.as_bytes(), [b'1', b'.', b'0'..=b'7'])
        };
        if !fits {
            self.report.add(Rule::HeaderVersion, whole);
        }
        let flag = |key: &[u8], entry: &[u8]| {
            catalog
                .get_deref(key, document)
                .and_then(|dict| dict.as_dict()?.get_deref(entry, document)?.as_bool())
                .unwrap_or(false)
        };
        if !flag(b"MarkInfo", b"Marked") {
            self.report.add(Rule::NotMarked, whole);
        }
        if flag(b"MarkInfo", b"Suspects") {
            self.report.add(Rule::Suspects, whole);
        }
        if !flag(b"ViewerPreferences", b"DisplayDocTitle") {
            self.report.add(Rule::TitleNotShown, whole);
        }
        if let Ok(language) = catalog.get_deref(b"Lang", document) {
            self.check_language(language, whole);
        }
        if !self.has_catalog_language {
            self.report.add(Rule::CatalogLanguage, whole);
        }
        if document
            .decryption()
            .is_some_and(|info| !info.permissions.accessibility)
        {
            self.report.add(Rule::AccessForbidden, whole);
        }
        self.check_metadata(catalog);
        self.check_layers(catalog);
        self.check_files(catalog);
        self.check_xfa(catalog);
        self.check_bookmarks(catalog);
        if self.is_ua2() {
            match catalog.get(b"OpenAction") {
                Ok(open) if document.dereference(open).as_dict().is_ok() => {
                    self.check_action(Some(open), whole);
                }
                Ok(open) => self.check_destination(Some(open), whole),
                Err(_) => {}
            }
        }
    }

    fn check_metadata(&mut self, catalog: &'a Dictionary<'a>) {
        let whole = Place::default();
        let Ok(stream) = catalog
            .get_deref(b"Metadata", self.document)
            .and_then(Object::as_stream)
        else {
            self.report.add(Rule::MetadataMissing, whole);
            return;
        };
        let Ok(properties) = pdfc_content::data(stream, pdfc_ops::xmp::PACKET_BYTES_MAX)
            .map_err(|_| ())
            .and_then(|packet| read_properties(&packet).map_err(|_| ()))
        else {
            self.report.skip("metadata that cannot be read", whole);
            return;
        };
        let identity = |name: &str| {
            properties
                .iter()
                .find(|property| property.namespace == PDFUA_ID_NAMESPACE && property.name == name)
        };
        let part = identity("part");
        if part.is_none() && identity("rev").is_none() {
            self.report.add(Rule::IdentifierMissing, whole);
        } else {
            let expected = if self.is_ua2() { "2" } else { "1" };
            if part.is_none_or(|part| part.value != expected) {
                self.report.add(Rule::IdentifierPart, whole);
            }
            if identity("rev").is_none_or(|revision| revision.value != "2024") {
                self.report.add(Rule::IdentifierRevision, whole);
            }
        }
        for (name, rule) in [
            ("part", Rule::IdentifierPartPrefix),
            ("amd", Rule::IdentifierAmendmentPrefix),
            ("corr", Rule::IdentifierCorrigendumPrefix),
            ("rev", Rule::IdentifierRevisionPrefix),
        ] {
            if identity(name).is_some_and(|property| property.prefix != "pdfuaid") {
                self.report.add(rule, whole);
            }
        }
        // The title is a text in one or more languages; without one, readers
        // of the metadata do not find it.
        if !properties.iter().any(|property| {
            property.namespace == DC_NAMESPACE
                && property.name == "title"
                && property.language.is_some()
        }) {
            self.report.add(Rule::TitleMissing, whole);
        }
        if !self.has_catalog_language
            && properties
                .iter()
                .any(|property| property.language.as_deref() == Some("x-default"))
        {
            self.report.add(Rule::MetadataLanguage, whole);
        }
    }

    fn check_layers(&mut self, catalog: &'a Dictionary<'a>) {
        let document = self.document;
        let Ok(properties) = catalog
            .get_deref(b"OCProperties", document)
            .and_then(Object::as_dict)
        else {
            return;
        };
        let others = properties
            .get_deref(b"Configs", document)
            .and_then(Object::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        // PDF/UA-2 asks the only configuration of a document for no name.
        let needs_name = !self.is_ua2() || !others.is_empty();
        for config in properties.get(b"D").ok().into_iter().chain(others) {
            let place = Place {
                page: None,
                object: config.as_reference().ok(),
            };
            let Ok(dict) = document.dereference(config).as_dict() else {
                continue;
            };
            let named = dict
                .get_deref(b"Name", document)
                .and_then(Object::as_str)
                .is_ok_and(|name| !name.is_empty());
            if needs_name && !named {
                self.report.add(Rule::LayerConfigName, place);
            }
            if dict.has(b"AS") {
                self.report.add(Rule::LayerConfigAutoState, place);
            }
        }
    }

    fn check_files(&mut self, catalog: &'a Dictionary<'a>) {
        let document = self.document;
        if self.is_ua2() {
            let Ok(files) = catalog
                .get_deref(b"Names", document)
                .and_then(|names| names.as_dict()?.get_deref(b"EmbeddedFiles", document))
            else {
                return;
            };
            for (_, file) in read_name_tree(document, files) {
                if document
                    .dereference(&file)
                    .as_dict()
                    .is_ok_and(|file| !file.has(b"Desc"))
                {
                    self.report.add(
                        Rule::EmbeddedFileDescription,
                        Place {
                            page: None,
                            object: file.as_reference().ok(),
                        },
                    );
                }
            }
            return;
        }
        for (&id, object) in &document.objects {
            let Object::Dictionary(file) = object else {
                continue;
            };
            if !file.has(b"EF") {
                continue;
            }
            let named = |key: &[u8]| {
                file.get_deref(key, document)
                    .and_then(Object::as_str)
                    .is_ok_and(|name| !name.is_empty())
            };
            if !named(b"F") || !named(b"UF") {
                self.report.add(
                    Rule::EmbeddedFileNames,
                    Place {
                        page: None,
                        object: Some(id),
                    },
                );
            }
        }
    }

    fn check_xfa(&mut self, catalog: &'a Dictionary<'a>) {
        let document = self.document;
        let Ok(form) = catalog
            .get_deref(b"AcroForm", document)
            .and_then(|form| form.as_dict()?.get_deref(b"XFA", document))
        else {
            return;
        };
        let whole = Place::default();
        self.report.add(Rule::XfaForm, whole);
        if self.is_ua2() {
            return;
        }
        let parts = match form {
            Object::Array(parts) => parts.as_slice(),
            single => std::slice::from_ref(single),
        };
        for part in parts {
            let Ok(stream) = document.dereference(part).as_stream() else {
                continue;
            };
            let Ok(bytes) = pdfc_content::data(stream, XFA_BYTES_MAX) else {
                self.report
                    .skip("an XFA packet that cannot be decoded", whole);
                continue;
            };
            let required = bytes
                .windows(b"<dynamicRender>".len())
                .position(|window| window == b"<dynamicRender>")
                .is_some_and(|at| {
                    bytes[at + b"<dynamicRender>".len()..]
                        .trim_ascii_start()
                        .starts_with(b"required")
                });
            if required {
                self.report.add(Rule::DynamicForm, whole);
            }
        }
    }

    fn check_bookmarks(&mut self, catalog: &'a Dictionary<'a>) {
        let document = self.document;
        let Ok(root) = catalog.get_deref(b"Outlines", document) else {
            return;
        };
        let mut pending = Vec::new();
        let mut seen = HashSet::new();
        if let Ok(root) = root.as_dict() {
            pending.extend(root.get(b"First").and_then(Object::as_reference).ok());
        }
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            if seen.len() > BOOKMARKS_MAX {
                self.report
                    .skip("more bookmarks than are checked", Place::default());
                return;
            }
            let Ok(item) = document.get_dictionary(id) else {
                continue;
            };
            let place = Place {
                page: None,
                object: Some(id),
            };
            if !self.has_catalog_language {
                self.report.add(Rule::OutlineLanguage, place);
            }
            if self.is_ua2() {
                self.check_destination(item.get_optional(b"Dest"), place);
                self.check_action(item.get_optional(b"A"), place);
                if item
                    .get_deref(b"Title", document)
                    .and_then(Object::as_str)
                    .is_ok_and(has_private_use)
                {
                    self.report.add(Rule::OutlinePrivateUse, place);
                }
            }
            for key in [b"Next".as_slice(), b"First"] {
                pending.extend(item.get(key).and_then(Object::as_reference).ok());
            }
        }
    }

    /// PDF/UA-2: a destination inside the document names a structure
    /// element. Named destinations are resolved first.
    pub(crate) fn check_destination(&mut self, value: Option<&'a Object<'a>>, place: Place) {
        if value.is_some_and(|value| !self.is_structure_destination(value)) {
            self.report.add(Rule::DestinationNotStructured, place);
        }
    }

    fn is_structure_destination(&self, value: &Object<'_>) -> bool {
        let document = self.document;
        let to_element = |value: &Object<'_>| {
            let value = match value {
                Object::Dictionary(dict) => dict.get_deref(b"SD", document).ok()?,
                other => other,
            };
            let first = value.as_array().ok()?.first()?;
            Some(document.dereference(first).as_dict().ok()?.has(b"S"))
        };
        match document.dereference(value) {
            // A name leads into the catalog; what it leads to is checked
            // where it is found.
            name @ (Object::Name(_) | Object::String(..)) => {
                let key = name
                    .as_name()
                    .or_else(|_| name.as_str())
                    .unwrap_or_default();
                self.destinations
                    .get(key)
                    .is_some_and(|target| to_element(document.dereference(target)) == Some(true))
            }
            other => to_element(other) == Some(true),
        }
    }

    /// PDF/UA-2: a `GoTo` action names its structure destination.
    pub(crate) fn check_action(&mut self, action: Option<&'a Object<'a>>, place: Place) {
        let Some(Ok(action)) = action.map(|action| self.document.dereference(action).as_dict())
        else {
            return;
        };
        let jumps = action
            .get_deref(b"S", self.document)
            .and_then(Object::as_name)
            .is_ok_and(|kind| kind == b"GoTo");
        if jumps
            && !action.has(b"SD")
            && !action
                .get(b"D")
                .is_ok_and(|target| self.is_structure_destination(target))
        {
            self.report.add(Rule::ActionNotStructured, place);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_language_tag;

    #[test]
    fn language_tags() {
        for good in [
            "en",
            "en-US",
            "x-klingon",
            "zh-Hans-CN",
            "abcdefgh-12345678",
        ] {
            assert!(is_language_tag(good.as_bytes()), "{good}");
        }
        for bad in [
            "",
            "en_US",
            "english99",
            "abcdefghi",
            "en-",
            "e1",
            "en-123456789",
        ] {
            assert!(!is_language_tag(bad.as_bytes()), "{bad}");
        }
    }
}
