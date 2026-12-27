//! Entry-name validation against path traversal ("zip slip").

/// Returns `true` if `name` is a relative path that stays inside the
/// directory an archive is extracted to.
///
/// Rejected: empty names, absolute paths (`/x`), drive letters (`C:x`),
/// backslashes (Windows separators, which some tools honour), NUL bytes and
/// any `..` path segment. Use this before writing extracted entries to disk.
///
/// # Examples
///
/// ```
/// use pdfc_zip::is_safe_path;
///
/// assert!(is_safe_path("OEBPS/content.opf"));
/// assert!(!is_safe_path("../etc/passwd"));
/// assert!(!is_safe_path("/etc/passwd"));
/// assert!(!is_safe_path("C:evil.txt"));
/// assert!(!is_safe_path("a\\..\\b"));
/// ```
#[must_use]
pub fn is_safe_path(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains(['\\', '\0']) {
        return false;
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    !name.split('/').any(|segment| segment == "..")
}
