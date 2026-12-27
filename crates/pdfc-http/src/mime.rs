//! Media types by file extension, for static files.

/// Media type sent for extensions not in the table.
pub const DEFAULT_MIME_TYPE: &str = "application/octet-stream";

/// Longest extension in [`MIME_TYPES`]; longer ones cannot match.
const EXTENSION_BYTES_MAX: usize = 11;

/// Extension (lower case, without the dot) to media type. Text types carry
/// `charset=utf-8` so browsers do not guess the encoding.
const MIME_TYPES: &[(&str, &str)] = &[
    // Documents and code.
    ("html", "text/html; charset=utf-8"),
    ("htm", "text/html; charset=utf-8"),
    ("css", "text/css; charset=utf-8"),
    ("js", "text/javascript; charset=utf-8"),
    ("mjs", "text/javascript; charset=utf-8"),
    ("cjs", "text/javascript; charset=utf-8"),
    ("json", "application/json"),
    ("map", "application/json"),
    ("webmanifest", "application/manifest+json"),
    ("wasm", "application/wasm"),
    ("txt", "text/plain; charset=utf-8"),
    ("md", "text/markdown; charset=utf-8"),
    ("csv", "text/csv; charset=utf-8"),
    ("xml", "application/xml"),
    ("xhtml", "application/xhtml+xml"),
    ("pdf", "application/pdf"),
    ("epub", "application/epub+zip"),
    ("zip", "application/zip"),
    ("gz", "application/gzip"),
    ("tar", "application/x-tar"),
    ("bin", "application/octet-stream"),
    // Images.
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("avif", "image/avif"),
    ("svg", "image/svg+xml"),
    ("ico", "image/x-icon"),
    ("bmp", "image/bmp"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    // Fonts.
    ("woff", "font/woff"),
    ("woff2", "font/woff2"),
    ("ttf", "font/ttf"),
    ("otf", "font/otf"),
    ("eot", "application/vnd.ms-fontobject"),
    // Audio and video.
    ("mp3", "audio/mpeg"),
    ("wav", "audio/wav"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("m4a", "audio/mp4"),
    ("flac", "audio/flac"),
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("webm", "video/webm"),
    ("ogv", "video/ogg"),
    ("mov", "video/quicktime"),
];

const _: () = {
    let mut i = 0;
    while i < MIME_TYPES.len() {
        assert!(MIME_TYPES[i].0.len() <= EXTENSION_BYTES_MAX);
        i += 1;
    }
};

/// The media type for a file name or path, chosen by its extension
/// (case-insensitive). Unknown or missing extensions give
/// [`DEFAULT_MIME_TYPE`].
///
/// ```
/// assert_eq!(pdfc_http::mime_type_for("app.wasm"), "application/wasm");
/// assert_eq!(pdfc_http::mime_type_for("FONT.WOFF2"), "font/woff2");
/// assert_eq!(pdfc_http::mime_type_for("README"), "application/octet-stream");
/// ```
#[must_use]
pub fn mime_type_for(file_name: &str) -> &'static str {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let Some((stem, extension)) = base.rsplit_once('.') else {
        return DEFAULT_MIME_TYPE;
    };
    // A dot file such as `.json` has no extension.
    if stem.is_empty() || extension.is_empty() || extension.len() > EXTENSION_BYTES_MAX {
        return DEFAULT_MIME_TYPE;
    }
    MIME_TYPES
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(extension))
        .map_or(DEFAULT_MIME_TYPE, |(_, mime)| mime)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_app_types() {
        assert_eq!(mime_type_for("index.html"), "text/html; charset=utf-8");
        assert_eq!(
            mime_type_for("a/b/app.mjs"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(mime_type_for("data.json"), "application/json");
        assert_eq!(mime_type_for("doc.PDF"), "application/pdf");
        assert_eq!(mime_type_for("photo.jpeg"), "image/jpeg");
        assert_eq!(mime_type_for("font.ttf"), "font/ttf");
    }

    #[test]
    fn unknown_and_odd_names() {
        assert_eq!(mime_type_for(""), DEFAULT_MIME_TYPE);
        assert_eq!(mime_type_for("."), DEFAULT_MIME_TYPE);
        assert_eq!(mime_type_for(".json"), DEFAULT_MIME_TYPE);
        assert_eq!(mime_type_for("file."), DEFAULT_MIME_TYPE);
        assert_eq!(mime_type_for("dir.js/file"), DEFAULT_MIME_TYPE);
        assert_eq!(mime_type_for("x.verylongextension"), DEFAULT_MIME_TYPE);
    }
}
