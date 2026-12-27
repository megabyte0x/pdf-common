//! Minimal safe FFI wrappers around system `HarfBuzz` (`harfbuzz`) and
//! `HarfBuzz`-subset (`harfbuzz-subset`), linked through pkg-config in `build.rs`.

#![allow(unsafe_code, clippy::doc_markdown, clippy::struct_field_names)]

use std::ffi::{c_char, c_int, c_uint, c_void};

#[repr(C)]
struct HbBlob(c_void);
#[repr(C)]
struct HbFace(c_void);
#[repr(C)]
struct HbFont(c_void);
#[repr(C)]
struct HbBuffer(c_void);
#[repr(C)]
struct HbSet(c_void);
#[repr(C)]
struct HbSubsetInput(c_void);

/// `hb_memory_mode_t::HB_MEMORY_MODE_READONLY`.
const HB_MEMORY_MODE_READONLY: c_int = 1;

/// Text direction for HarfBuzz shaping.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    /// Left-to-right (`HB_DIRECTION_LTR`).
    Ltr = 4,
    /// Right-to-left (`HB_DIRECTION_RTL`).
    Rtl = 5,
}

/// An OpenType feature passed to `hb_shape`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Feature {
    /// Big-endian 4-byte OpenType tag.
    pub tag: u32,
    /// Feature value (0 = disable, 1 = enable).
    pub value: u32,
    /// First cluster index (`0` for global).
    pub start: c_uint,
    /// End cluster index (`u32::MAX` for global).
    pub end: c_uint,
}

impl Feature {
    /// Creates a feature applied to the whole buffer.
    #[must_use]
    pub const fn new(tag: &[u8; 4], value: u32) -> Self {
        Self {
            tag: u32::from_be_bytes(*tag),
            value,
            start: 0,
            end: c_uint::MAX,
        }
    }
}

/// `hb_glyph_info_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GlyphInfo {
    /// Glyph ID after shaping.
    pub glyph_id: u32,
    _mask: u32,
    /// Byte cluster index into the input UTF-8 string.
    pub cluster: u32,
    _var1: u32,
    _var2: u32,
}

/// `hb_glyph_position_t`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct GlyphPosition {
    /// Horizontal advance in font units.
    pub x_advance: i32,
    /// Vertical advance in font units.
    pub y_advance: i32,
    /// Horizontal offset in font units.
    pub x_offset: i32,
    /// Vertical offset in font units.
    pub y_offset: i32,
    _var: u32,
}

/// Shaped glyph output from HarfBuzz.
#[derive(Clone, Debug)]
pub struct ShapedBuffer {
    /// Glyph IDs and clusters in visual order.
    pub infos: Vec<GlyphInfo>,
    /// Glyph positions in visual order.
    pub positions: Vec<GlyphPosition>,
}

/// Encodes a 4-byte ISO 15924 script tag (e.g. `b"Latn"`, `b"Arab"`, `b"Deva"`).
#[must_use]
pub const fn script_tag(bytes: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*bytes)
}

unsafe extern "C" {
    fn hb_blob_create(
        data: *const c_char,
        length: c_uint,
        mode: c_int,
        user_data: *mut c_void,
        destroy: *const c_void,
    ) -> *mut HbBlob;
    fn hb_blob_destroy(blob: *mut HbBlob);
    fn hb_blob_get_data(blob: *mut HbBlob, length: *mut c_uint) -> *const c_char;

    fn hb_face_create(blob: *mut HbBlob, index: c_uint) -> *mut HbFace;
    fn hb_face_destroy(face: *mut HbFace);
    fn hb_face_reference_blob(face: *mut HbFace) -> *mut HbBlob;

    fn hb_font_create(face: *mut HbFace) -> *mut HbFont;
    fn hb_font_destroy(font: *mut HbFont);

    fn hb_buffer_create() -> *mut HbBuffer;
    fn hb_buffer_destroy(buffer: *mut HbBuffer);
    fn hb_buffer_add_utf8(
        buffer: *mut HbBuffer,
        text: *const c_char,
        text_length: c_int,
        item_offset: c_uint,
        item_length: c_int,
    );
    fn hb_buffer_set_direction(buffer: *mut HbBuffer, direction: Direction);
    fn hb_buffer_set_script(buffer: *mut HbBuffer, script: u32);
    fn hb_buffer_guess_segment_properties(buffer: *mut HbBuffer);
    fn hb_buffer_get_glyph_infos(buffer: *mut HbBuffer, length: *mut c_uint) -> *const GlyphInfo;
    fn hb_buffer_get_glyph_positions(
        buffer: *mut HbBuffer,
        length: *mut c_uint,
    ) -> *const GlyphPosition;

    fn hb_shape(
        font: *mut HbFont,
        buffer: *mut HbBuffer,
        features: *const Feature,
        num_features: c_uint,
    );

    fn hb_subset_input_create_or_fail() -> *mut HbSubsetInput;
    fn hb_subset_input_destroy(input: *mut HbSubsetInput);
    fn hb_subset_input_glyph_set(input: *mut HbSubsetInput) -> *mut HbSet;
    fn hb_set_add(set: *mut HbSet, codepoint: u32);
    fn hb_subset_or_fail(source: *mut HbFace, input: *mut HbSubsetInput) -> *mut HbFace;
}

/// An owned HarfBuzz face + font pair backed by an owned byte buffer.
pub struct Face {
    // Keep the font bytes alive for the lifetime of `blob`/`face`/`font`.
    _data: Vec<u8>,
    face: *mut HbFace,
    font: *mut HbFont,
}

impl std::fmt::Debug for Face {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Face").finish_non_exhaustive()
    }
}

impl Face {
    /// Creates a HarfBuzz face and font from raw SFNT/TTC bytes.
    #[must_use]
    pub fn from_bytes(data: Vec<u8>, index: u32) -> Option<Self> {
        let len = c_uint::try_from(data.len()).ok()?;
        // SAFETY: `_data` is moved into `Self` and never reallocated before `Drop`
        // destroys `font` and `face`, so `HB_MEMORY_MODE_READONLY` remains valid.
        unsafe {
            let blob = hb_blob_create(
                data.as_ptr().cast::<c_char>(),
                len,
                HB_MEMORY_MODE_READONLY,
                std::ptr::null_mut(),
                std::ptr::null(),
            );
            if blob.is_null() {
                return None;
            }
            let face = hb_face_create(blob, index);
            hb_blob_destroy(blob);
            if face.is_null() {
                return None;
            }
            let font = hb_font_create(face);
            if font.is_null() {
                hb_face_destroy(face);
                return None;
            }
            Some(Self {
                _data: data,
                face,
                font,
            })
        }
    }

    /// Shapes `text` with optional explicit direction/script (otherwise guesses
    /// segment properties) and OpenType `features`.
    #[must_use]
    pub fn shape(
        &self,
        text: &str,
        direction: Option<Direction>,
        script: Option<u32>,
        features: &[Feature],
    ) -> ShapedBuffer {
        // SAFETY: `self.font` is valid, and `buffer` is created and destroyed in this scope.
        unsafe {
            let buf = hb_buffer_create();
            assert!(!buf.is_null(), "hb_buffer_create failed");
            let text_len = c_int::try_from(text.len()).expect("text len fits c_int");
            hb_buffer_add_utf8(buf, text.as_ptr().cast::<c_char>(), text_len, 0, text_len);
            if let Some(dir) = direction {
                hb_buffer_set_direction(buf, dir);
            }
            if let Some(sc) = script {
                hb_buffer_set_script(buf, sc);
            }
            if direction.is_none() || script.is_none() {
                hb_buffer_guess_segment_properties(buf);
            }
            let feat_ptr = if features.is_empty() {
                std::ptr::null()
            } else {
                features.as_ptr()
            };
            hb_shape(
                self.font,
                buf,
                feat_ptr,
                c_uint::try_from(features.len()).expect("feature count"),
            );
            let mut info_len: c_uint = 0;
            let info_ptr = hb_buffer_get_glyph_infos(buf, &raw mut info_len);
            let mut pos_len: c_uint = 0;
            let pos_ptr = hb_buffer_get_glyph_positions(buf, &raw mut pos_len);
            let infos = if info_len == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(info_ptr, info_len as usize).to_vec()
            };
            let positions = if pos_len == 0 {
                Vec::new()
            } else {
                std::slice::from_raw_parts(pos_ptr, pos_len as usize).to_vec()
            };
            hb_buffer_destroy(buf);
            ShapedBuffer { infos, positions }
        }
    }

    /// Subsets this font face to `glyph_ids` using `hb_subset_or_fail`.
    #[must_use]
    pub fn subset(&self, glyph_ids: &[u16]) -> Option<Vec<u8>> {
        // SAFETY: all HarfBuzz pointers are checked for null and destroyed before returning.
        unsafe {
            let input = hb_subset_input_create_or_fail();
            if input.is_null() {
                return None;
            }
            let set = hb_subset_input_glyph_set(input);
            for &gid in glyph_ids {
                hb_set_add(set, u32::from(gid));
            }
            let sub_face = hb_subset_or_fail(self.face, input);
            hb_subset_input_destroy(input);
            if sub_face.is_null() {
                return None;
            }
            let blob = hb_face_reference_blob(sub_face);
            hb_face_destroy(sub_face);
            if blob.is_null() {
                return None;
            }
            let mut len: c_uint = 0;
            let ptr = hb_blob_get_data(blob, &raw mut len);
            let out = if ptr.is_null() || len == 0 {
                None
            } else {
                Some(std::slice::from_raw_parts(ptr.cast::<u8>(), len as usize).to_vec())
            };
            hb_blob_destroy(blob);
            out
        }
    }
}

impl Drop for Face {
    fn drop(&mut self) {
        // SAFETY: `self.font` and `self.face` were created by HarfBuzz and are dropped once.
        unsafe {
            hb_font_destroy(self.font);
            hb_face_destroy(self.face);
        }
    }
}
