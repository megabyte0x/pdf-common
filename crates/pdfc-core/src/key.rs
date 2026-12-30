//! Dictionary keys, stored without an allocation of their own.

/// The longest name that is stored inside a [`Key`]. Every key that ISO
/// 32000-2 defines is shorter.
const INLINE_BYTES_MAX: usize = 23;

/// The length of a name that is stored in place. An enum and not a number:
/// the values it leaves unused tell the variants of [`Key`] apart, so that
/// one byte says both where a name is and how long it is.
#[derive(Clone, Copy)]
#[rustfmt::skip]
pub(crate) enum Length {
    L0, L1, L2, L3, L4, L5, L6, L7, L8, L9, L10, L11,
    L12, L13, L14, L15, L16, L17, L18, L19, L20, L21, L22, L23,
}

impl Length {
    #[rustfmt::skip]
    const ALL: [Self; INLINE_BYTES_MAX + 1] = [
        Self::L0, Self::L1, Self::L2, Self::L3, Self::L4, Self::L5, Self::L6, Self::L7,
        Self::L8, Self::L9, Self::L10, Self::L11, Self::L12, Self::L13, Self::L14, Self::L15,
        Self::L16, Self::L17, Self::L18, Self::L19, Self::L20, Self::L21, Self::L22, Self::L23,
    ];

    /// The length `bytes`, unless a name that long is not stored in place.
    fn of(bytes: usize) -> Option<Self> {
        Self::ALL.get(bytes).copied()
    }
}

/// A name used as a dictionary key. Nearly all keys are a few bytes long
/// and a document holds hundreds of thousands of them, so a short key is
/// stored in place, in the room that a `Vec` takes on 64-bit targets.
#[derive(Clone)]
pub(crate) enum Key {
    Inline {
        length: Length,
        bytes: [u8; INLINE_BYTES_MAX],
    },
    Heap(Box<[u8]>),
}

// The size of a `Vec` on 64-bit targets. On 32-bit ones a `Vec` takes 12
// bytes, and with the allocation it points to about as much as a key.
const _: () = assert!(size_of::<Key>() == 24);

impl Key {
    pub(crate) fn new(name: &[u8]) -> Self {
        match Length::of(name.len()) {
            Some(length) => {
                let mut bytes = [0; INLINE_BYTES_MAX];
                bytes[..name.len()].copy_from_slice(name);
                Self::Inline { length, bytes }
            }
            None => Self::Heap(name.into()),
        }
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        match self {
            Self::Inline { length, bytes } => &bytes[..*length as usize],
            Self::Heap(name) => name,
        }
    }

    /// Whether this is the key `name`. Most keys that a lookup passes have
    /// another length, so that is all it reads of them.
    pub(crate) fn is(&self, name: &[u8]) -> bool {
        match self {
            Self::Inline { length, bytes } => {
                *length as usize == name.len()
                    && bytes.iter().zip(name).all(|(own, other)| own == other)
            }
            Self::Heap(own) => **own == *name,
        }
    }
}

impl From<Vec<u8>> for Key {
    fn from(name: Vec<u8>) -> Self {
        if name.len() <= INLINE_BYTES_MAX {
            Self::new(&name)
        } else {
            Self::Heap(name.into_boxed_slice())
        }
    }
}

impl From<Key> for Vec<u8> {
    fn from(key: Key) -> Self {
        match key {
            Key::Inline { .. } => key.as_slice().to_vec(),
            Key::Heap(name) => name.into_vec(),
        }
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.as_slice().fmt(f)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn names_of_every_length_come_back() {
        for length in 0..=INLINE_BYTES_MAX + 2 {
            let name: Vec<u8> = (0..length).map(|n| b'a' + (n % 26) as u8).collect();
            let key = Key::new(&name);
            assert_eq!(key.as_slice(), name);
            assert_eq!(
                matches!(key, Key::Inline { .. }),
                length <= INLINE_BYTES_MAX
            );
            assert_eq!(Key::from(name.clone()), key);
            assert_eq!(Vec::from(key.clone()), name);
        }
    }

    #[test]
    fn keys_compare_by_name() {
        assert_eq!(Key::new(b"Type"), Key::new(b"Type"));
        assert_ne!(Key::new(b"Type"), Key::new(b"Typ"));
        assert_ne!(Key::new(b"a"), Key::new(b"a\0"));
    }
}
