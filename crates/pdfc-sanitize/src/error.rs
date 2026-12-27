//! Errors.

use std::fmt;

/// Why sanitising failed. Every variant is a configured limit; markup
/// itself never causes an error, however malformed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SanitizeError {
    /// The input is longer than [`Limits::input_bytes_max`](crate::Limits::input_bytes_max).
    InputTooLarge,
    /// Parsing would create more than [`Limits::nodes_max`](crate::Limits::nodes_max) nodes.
    TooManyNodes,
    /// A tag has more than
    /// [`Limits::attributes_per_element_max`](crate::Limits::attributes_per_element_max)
    /// attributes.
    TooManyAttributes,
}

impl fmt::Display for SanitizeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InputTooLarge => "input exceeds the configured size limit",
            Self::TooManyNodes => "document exceeds the configured node limit",
            Self::TooManyAttributes => "a tag exceeds the configured attribute limit",
        })
    }
}

impl std::error::Error for SanitizeError {}
