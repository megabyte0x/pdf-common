//! The object model: small, cheap to clone and shared between threads.
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

/// A PDF name without its slash, with escapes already decoded.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Name(Arc<[u8]>);

impl Name {
    /// Wraps the decoded bytes of a name.
    #[must_use]
    pub(crate) fn new(bytes: &[u8]) -> Self {
        Self(Arc::from(bytes))
    }
    /// The decoded bytes.
    #[must_use]
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/{}", String::from_utf8_lossy(&self.0))
    }
}

/// Any PDF object.
#[derive(Clone, Debug, Default)]
pub(crate) enum Obj {
    /// `null`, and whatever could not be read.
    #[default]
    Null,
    /// `true` or `false`.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A real number.
    Real(f64),
    /// A name.
    Name(Name),
    /// A string, decoded and decrypted.
    Str(Arc<[u8]>),
    /// An array.
    Arr(Arc<Vec<Obj>>),
    /// A dictionary.
    Dict(Arc<Dict>),
    /// A stream: its dictionary and where its data lies.
    Stream(Arc<Stream>),
    /// An indirect reference.
    Ref(u32),
}

impl Obj {
    /// The number, whether integer or real.
    #[must_use]
    pub(crate) fn num(&self) -> Option<f64> {
        match self {
            Self::Int(v) => Some(*v as f64),
            Self::Real(v) => Some(*v),
            _ => None,
        }
    }
    /// The number as an integer.
    #[must_use]
    pub(crate) fn int(&self) -> Option<i64> {
        match self {
            Self::Int(v) => Some(*v),
            Self::Real(v) => Some(*v as i64),
            _ => None,
        }
    }
    /// The bytes of a name.
    #[must_use]
    pub(crate) fn name(&self) -> Option<&[u8]> {
        match self {
            Self::Name(n) => Some(n.bytes()),
            _ => None,
        }
    }
    /// The dictionary, also of a stream.
    #[must_use]
    pub(crate) fn dict(&self) -> Option<&Arc<Dict>> {
        match self {
            Self::Dict(d) => Some(d),
            Self::Stream(s) => Some(&s.dict),
            _ => None,
        }
    }
    /// The array.
    #[must_use]
    pub(crate) fn arr(&self) -> Option<&Arc<Vec<Self>>> {
        match self {
            Self::Arr(a) => Some(a),
            _ => None,
        }
    }
    /// The stream.
    #[must_use]
    pub(crate) fn stream(&self) -> Option<&Arc<Stream>> {
        match self {
            Self::Stream(s) => Some(s),
            _ => None,
        }
    }
    /// Whether this is `null`.
    #[must_use]
    pub(crate) const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }
}

/// Dictionaries with more keys than this are searched through an index.
const LINEAR_SEARCH_KEYS_MAX: usize = 24;

/// A dictionary. The last of several equal keys counts.
#[derive(Debug, Default)]
pub(crate) struct Dict {
    entries: Vec<(Name, Obj)>,
    index: OnceLock<HashMap<Name, u32>>,
}

impl Dict {
    /// Builds a dictionary from its entries in file order.
    #[must_use]
    pub(crate) const fn new(entries: Vec<(Name, Obj)>) -> Self {
        Self {
            entries,
            index: OnceLock::new(),
        }
    }
    /// The entries in file order.
    #[must_use]
    pub(crate) fn entries(&self) -> &[(Name, Obj)] {
        &self.entries
    }
    /// The raw value of a key: possibly a reference.
    #[must_use]
    pub(crate) fn raw(&self, key: &[u8]) -> Option<&Obj> {
        if self.entries.len() <= LINEAR_SEARCH_KEYS_MAX {
            return self
                .entries
                .iter()
                .rev()
                .find(|(k, _)| k.bytes() == key)
                .map(|(_, v)| v);
        }
        let index = self.index.get_or_init(|| {
            let mut map = HashMap::with_capacity(self.entries.len());
            for (i, (k, _)) in self.entries.iter().enumerate() {
                map.insert(k.clone(), i as u32);
            }
            map
        });
        index
            .get(&Name::new(key))
            .map(|&i| &self.entries[i as usize].1)
    }
}

/// Where the encoded bytes of a stream are.
#[derive(Clone, Debug)]
pub(crate) enum Data {
    /// A range of the file.
    File(usize, usize),
    /// Bytes of their own (inline images, streams made by the reader).
    Own(Arc<[u8]>),
}

impl Data {
    /// How many bytes it is.
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::File(a, b) => b.saturating_sub(*a),
            Self::Own(d) => d.len(),
        }
    }
}

/// A stream object.
#[derive(Debug)]
pub(crate) struct Stream {
    /// Its dictionary.
    pub dict: Arc<Dict>,
    /// Its encoded data.
    pub data: Data,
    /// Object number and generation, for decryption; zero when there is none.
    pub id: (u32, u16),
}
