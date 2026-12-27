//! The PDF object model (ISO 32000-1 §7.3).

use crate::dictionary::Dictionary;
use crate::error::{Error, Result};
use crate::stream::Stream;

/// An indirect object identifier: `(object number, generation number)`.
pub type ObjectId = (u32, u16);

/// How a string object was (or should be) written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum StringFormat {
    /// `(literal string)` syntax.
    #[default]
    Literal,
    /// `<48657820>` syntax.
    Hexadecimal,
}

/// A PDF object.
#[derive(Clone, Debug, PartialEq)]
pub enum Object<'a> {
    /// The `null` object.
    Null,
    /// `true` or `false`.
    Boolean(bool),
    /// An integer number.
    Integer(i64),
    /// A real number.
    Real(f64),
    /// A byte string together with the syntax it uses.
    String(Vec<u8>, StringFormat),
    /// A name, without the leading `/` and with `#xx` escapes decoded.
    Name(Vec<u8>),
    /// An array of objects.
    Array(Vec<Object<'a>>),
    /// A dictionary.
    Dictionary(Dictionary<'a>),
    /// A stream (only valid as an indirect object).
    Stream(Stream<'a>),
    /// A reference to an indirect object.
    Reference(ObjectId),
}

impl<'a> Object<'a> {
    /// Builds a [`Object::Name`] from anything byte-like.
    #[must_use]
    pub fn name(name: impl Into<Vec<u8>>) -> Self {
        Self::Name(name.into())
    }

    /// Builds a literal [`Object::String`] from anything byte-like.
    #[must_use]
    pub fn string_literal(text: impl Into<Vec<u8>>) -> Self {
        Self::String(text.into(), StringFormat::Literal)
    }

    /// A short, static name of this object's type, used in error messages.
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Boolean(_) => "boolean",
            Self::Integer(_) => "integer",
            Self::Real(_) => "real",
            Self::String(..) => "string",
            Self::Name(_) => "name",
            Self::Array(_) => "array",
            Self::Dictionary(_) => "dictionary",
            Self::Stream(_) => "stream",
            Self::Reference(_) => "reference",
        }
    }

    fn mismatch<T>(&self, expected: &'static str) -> Result<T> {
        Err(Error::ObjectType {
            expected,
            found: self.type_name(),
        })
    }

    /// Returns `true` for [`Object::Null`].
    #[must_use]
    pub const fn is_null(&self) -> bool {
        matches!(self, Self::Null)
    }

    /// The boolean value.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not a boolean.
    pub fn as_bool(&self) -> Result<bool> {
        match self {
            Self::Boolean(value) => Ok(*value),
            _ => self.mismatch("boolean"),
        }
    }

    /// The integer value.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not an integer.
    pub fn as_i64(&self) -> Result<i64> {
        match self {
            Self::Integer(value) => Ok(*value),
            _ => self.mismatch("integer"),
        }
    }

    /// The numeric value; integers are converted.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is neither an integer nor a real.
    pub fn as_f64(&self) -> Result<f64> {
        match self {
            Self::Integer(value) => Ok(*value as f64),
            Self::Real(value) => Ok(*value),
            _ => self.mismatch("number"),
        }
    }

    /// The name bytes (without the leading `/`).
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not a name.
    pub fn as_name(&self) -> Result<&[u8]> {
        match self {
            Self::Name(name) => Ok(name),
            _ => self.mismatch("name"),
        }
    }

    /// The string bytes.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not a string.
    pub fn as_str(&self) -> Result<&[u8]> {
        match self {
            Self::String(bytes, _) => Ok(bytes),
            _ => self.mismatch("string"),
        }
    }

    /// The referenced object id.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not a reference.
    pub fn as_reference(&self) -> Result<ObjectId> {
        match self {
            Self::Reference(id) => Ok(*id),
            _ => self.mismatch("reference"),
        }
    }

    /// The array elements.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not an array.
    pub fn as_array(&self) -> Result<&Vec<Self>> {
        match self {
            Self::Array(items) => Ok(items),
            _ => self.mismatch("array"),
        }
    }

    /// Mutable array elements.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not an array.
    pub fn as_array_mut(&mut self) -> Result<&mut Vec<Self>> {
        match self {
            Self::Array(items) => Ok(items),
            _ => self.mismatch("array"),
        }
    }

    /// The dictionary. For a stream this is the stream dictionary.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is neither a dictionary nor a stream.
    pub fn as_dict(&self) -> Result<&Dictionary<'a>> {
        match self {
            Self::Dictionary(dict) => Ok(dict),
            Self::Stream(stream) => Ok(&stream.dict),
            _ => self.mismatch("dictionary"),
        }
    }

    /// The mutable dictionary. For a stream this is the stream dictionary.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is neither a dictionary nor a stream.
    pub fn as_dict_mut(&mut self) -> Result<&mut Dictionary<'a>> {
        match self {
            Self::Dictionary(dict) => Ok(dict),
            Self::Stream(stream) => Ok(&mut stream.dict),
            _ => self.mismatch("dictionary"),
        }
    }

    /// The stream.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not a stream.
    pub fn as_stream(&self) -> Result<&Stream<'a>> {
        match self {
            Self::Stream(stream) => Ok(stream),
            _ => self.mismatch("stream"),
        }
    }

    /// Converts every borrowed stream body inside this object into an owned
    /// copy, so the object no longer borrows the input buffer.
    ///
    /// This recurses once per nesting level, as the derived `Clone`, `Drop`
    /// and `PartialEq` of `Object` do. Loaded objects nest at most
    /// `LoadOptions::max_nesting` deep; an object built by hand is as deep as
    /// its builder made it.
    #[must_use]
    pub fn into_owned(self) -> Object<'static> {
        match self {
            Self::Null => Object::Null,
            Self::Boolean(value) => Object::Boolean(value),
            Self::Integer(value) => Object::Integer(value),
            Self::Real(value) => Object::Real(value),
            Self::String(bytes, format) => Object::String(bytes, format),
            Self::Name(name) => Object::Name(name),
            Self::Array(items) => {
                Object::Array(items.into_iter().map(Object::into_owned).collect())
            }
            Self::Dictionary(dict) => Object::Dictionary(dict.into_owned()),
            Self::Stream(stream) => Object::Stream(stream.into_owned()),
            Self::Reference(id) => Object::Reference(id),
        }
    }

    /// The mutable stream.
    ///
    /// # Errors
    /// [`Error::ObjectType`] if this is not a stream.
    pub fn as_stream_mut(&mut self) -> Result<&mut Stream<'a>> {
        match self {
            Self::Stream(stream) => Ok(stream),
            _ => self.mismatch("stream"),
        }
    }
}

impl From<bool> for Object<'_> {
    fn from(value: bool) -> Self {
        Self::Boolean(value)
    }
}

impl From<i64> for Object<'_> {
    fn from(value: i64) -> Self {
        Self::Integer(value)
    }
}

impl From<i32> for Object<'_> {
    fn from(value: i32) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<u32> for Object<'_> {
    fn from(value: u32) -> Self {
        Self::Integer(i64::from(value))
    }
}

impl From<usize> for Object<'_> {
    fn from(value: usize) -> Self {
        Self::Integer(i64::try_from(value).unwrap_or(i64::MAX))
    }
}

impl From<f64> for Object<'_> {
    fn from(value: f64) -> Self {
        Self::Real(value)
    }
}

impl From<f32> for Object<'_> {
    fn from(value: f32) -> Self {
        Self::Real(f64::from(value))
    }
}

impl From<ObjectId> for Object<'_> {
    fn from(id: ObjectId) -> Self {
        Self::Reference(id)
    }
}

impl<'a> From<Vec<Object<'a>>> for Object<'a> {
    fn from(items: Vec<Object<'a>>) -> Self {
        Self::Array(items)
    }
}

impl<'a> From<Dictionary<'a>> for Object<'a> {
    fn from(dict: Dictionary<'a>) -> Self {
        Self::Dictionary(dict)
    }
}

impl<'a> From<Stream<'a>> for Object<'a> {
    fn from(stream: Stream<'a>) -> Self {
        Self::Stream(stream)
    }
}
