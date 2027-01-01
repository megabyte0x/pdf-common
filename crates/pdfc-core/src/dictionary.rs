//! Insertion-ordered PDF dictionaries (ISO 32000-1 §7.3.7).

use std::collections::{HashMap, HashSet};

use crate::document::Document;
use crate::error::{Error, Result};
use crate::key::Key;
use crate::object::Object;

/// Above this many entries, building a dictionary from parsed pairs uses a
/// hash set to drop duplicate keys instead of a quadratic scan.
const LINEAR_DEDUP_LIMIT: usize = 16;

/// A PDF dictionary. Keys are raw name bytes without the leading `/`.
///
/// Entries keep their insertion order, so a parsed dictionary is written
/// back in the order it was read. Setting an existing key replaces its
/// value in place.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Dictionary<'a> {
    entries: Vec<(Key, Object<'a>)>,
}

impl<'a> Dictionary<'a> {
    /// An empty dictionary.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    /// An empty dictionary with room for `capacity` entries.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::with_capacity(capacity),
        }
    }

    /// Builds a dictionary from parsed pairs. When a key occurs more than
    /// once the last value wins, at the position of the first occurrence.
    pub(crate) fn from_pairs(pairs: &mut Vec<(Key, Object<'a>)>, start: usize) -> Self {
        let found = &pairs[start..];
        let pairs_count = found.len();
        if pairs_count <= LINEAR_DEDUP_LIMIT {
            let unique = found
                .iter()
                .enumerate()
                .all(|(index, (key, _))| found[..index].iter().all(|(other, _)| other != key));
            if unique {
                // Exactly as long as needed: `drain` knows its length.
                let entries = pairs.drain(start..).collect();
                return Self { entries };
            }
            let mut dict = Self::with_capacity(pairs_count);
            for (key, value) in pairs.drain(start..) {
                dict.set(key, value);
            }
            debug_assert!(dict.len() < pairs_count);
            return dict;
        }
        let mut seen = HashSet::with_capacity(pairs_count);
        let has_duplicates = found.iter().any(|(key, _)| !seen.insert(key.as_slice()));
        if !has_duplicates {
            let entries = pairs.drain(start..).collect();
            return Self { entries };
        }
        // Rare slow path: the last value wins, at the first key's position.
        let mut slots: HashMap<Vec<u8>, usize> = HashMap::with_capacity(pairs_count);
        let mut entries: Vec<(Key, Object<'a>)> = Vec::with_capacity(pairs_count);
        for (key, value) in pairs.drain(start..) {
            if let Some(&slot) = slots.get(key.as_slice()) {
                if let Some(entry) = entries.get_mut(slot) {
                    entry.1 = value;
                }
            } else {
                slots.insert(key.as_slice().to_vec(), entries.len());
                entries.push((key, value));
            }
        }
        debug_assert!(entries.len() < pairs_count);
        debug_assert_eq!(slots.len(), entries.len());
        Self { entries }
    }

    /// Number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` when the dictionary has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn position(&self, key: &[u8]) -> Option<usize> {
        self.entries.iter().position(|(k, _)| k.is(key))
    }

    /// `true` when `key` is present (even if its value is `null`).
    #[must_use]
    pub fn has(&self, key: &[u8]) -> bool {
        self.position(key).is_some()
    }

    /// The value stored under `key`.
    ///
    /// # Errors
    /// [`Error::DictKey`] if the key is absent.
    pub fn get(&self, key: &[u8]) -> Result<&Object<'a>> {
        self.get_optional(key).ok_or_else(|| missing(key))
    }

    /// Looks up an optional entry without constructing an error on a miss.
    #[must_use]
    pub fn get_optional(&self, key: &[u8]) -> Option<&Object<'a>> {
        self.entries
            .iter()
            .find(|(k, _)| k.is(key))
            .map(|(_, value)| value)
    }

    /// The value stored under `key`, mutably.
    ///
    /// # Errors
    /// [`Error::DictKey`] if the key is absent.
    pub fn get_mut(&mut self, key: &[u8]) -> Result<&mut Object<'a>> {
        self.entries
            .iter_mut()
            .find(|(k, _)| k.is(key))
            .map(|(_, value)| value)
            .ok_or_else(|| missing(key))
    }

    /// The value stored under `key`, following one level of indirection
    /// through `document` if it is a reference.
    ///
    /// # Errors
    /// [`Error::DictKey`] if the key is absent, or
    /// [`Error::ObjectNotFound`] if the reference dangles.
    pub fn get_deref<'s>(
        &'s self,
        key: &[u8],
        document: &'s Document<'a>,
    ) -> Result<&'s Object<'a>> {
        match self.get(key)? {
            Object::Reference(id) => document.get_object(*id),
            value => Ok(value),
        }
    }

    /// Inserts or replaces `key`.
    pub fn set(&mut self, key: impl Into<Vec<u8>>, value: impl Into<Object<'a>>) {
        let key = key.into();
        let value = value.into();
        match self.position(&key) {
            Some(index) => {
                if let Some(entry) = self.entries.get_mut(index) {
                    entry.1 = value;
                }
            }
            None => self.entries.push((key.into(), value)),
        }
    }

    /// Removes `key`, returning its value.
    pub fn remove(&mut self, key: &[u8]) -> Option<Object<'a>> {
        let index = self.position(key)?;
        Some(self.entries.remove(index).1)
    }

    /// Keeps the entries for which `keep` is `true`, in their order.
    pub fn retain(&mut self, mut keep: impl FnMut(&[u8], &Object<'a>) -> bool) {
        self.entries
            .retain(|(key, value)| keep(key.as_slice(), value));
    }

    /// Iterates over `(key, value)` pairs in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &Object<'a>)> {
        self.entries.iter().map(|(k, v)| (k.as_slice(), v))
    }

    /// The `(key, value)` pairs in insertion order, for walks that keep a
    /// nameable iterator on an explicit stack.
    pub(crate) fn entries(&self) -> &[(Key, Object<'a>)] {
        &self.entries
    }

    /// Iterates over `(key, value)` pairs with mutable values.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&[u8], &mut Object<'a>)> {
        self.entries.iter_mut().map(|(k, v)| (k.as_slice(), v))
    }

    /// Converts every borrowed stream body inside this dictionary into an
    /// owned copy (see [`Object::into_owned`], which explains its recursion).
    #[must_use]
    pub fn into_owned(self) -> Dictionary<'static> {
        Dictionary {
            entries: self
                .entries
                .into_iter()
                .map(|(key, value)| (key, value.into_owned()))
                .collect(),
        }
    }

    /// The value of `/Type` if it is a name.
    #[must_use]
    pub fn type_name(&self) -> Option<&[u8]> {
        self.get_optional(b"Type")?.as_name().ok()
    }

    /// `true` when `/Type` is the name `type_name`.
    #[must_use]
    pub fn has_type(&self, type_name: &[u8]) -> bool {
        self.type_name() == Some(type_name)
    }
}

fn missing(key: &[u8]) -> Error {
    Error::DictKey(String::from_utf8_lossy(key).into_owned())
}

impl<'a, K: Into<Vec<u8>>, V: Into<Object<'a>>> FromIterator<(K, V)> for Dictionary<'a> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let mut dict = Self::new();
        for (key, value) in iter {
            dict.set(key, value);
        }
        dict
    }
}

impl<'a> IntoIterator for Dictionary<'a> {
    type Item = (Vec<u8>, Object<'a>);
    type IntoIter = std::vec::IntoIter<(Vec<u8>, Object<'a>)>;

    fn into_iter(self) -> Self::IntoIter {
        let named = self.entries.into_iter();
        let named = named.map(|(key, value)| (key.into(), value));
        named.collect::<Vec<_>>().into_iter()
    }
}
