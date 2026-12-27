//! Streaming decoders.

use crate::cjk::{
    Big5Decoder, EucJpDecoder, EucKrDecoder, Gb18030Decoder, Iso2022JpDecoder, ShiftJisDecoder,
};
use crate::encoding::{Encoding, Kind};
use crate::single_byte;
use crate::utf8::{Utf8Decoder, Utf8Sink};
use crate::utf16::Utf16Decoder;

/// What a decoder does with a byte order mark at the start of the stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BomHandling {
    /// Any BOM selects its encoding and is removed (the Standard's decode).
    Sniff,
    /// Only the decoder's own encoding's BOM is removed.
    Remove,
    /// Bytes are decoded as they are.
    None,
}

/// Decoder state for each kind of encoding.
#[derive(Clone, Debug)]
enum State {
    Utf8(Utf8Decoder),
    Utf16(Utf16Decoder),
    SingleByte,
    XUserDefined,
    Replacement { done: bool },
    Gb18030(Gb18030Decoder),
    Big5(Big5Decoder),
    EucJp(EucJpDecoder),
    Iso2022Jp(Iso2022JpDecoder),
    ShiftJis(ShiftJisDecoder),
    EucKr(EucKrDecoder),
}

impl State {
    fn new(kind: Kind) -> Self {
        match kind {
            Kind::Utf8 => Self::Utf8(Utf8Decoder::default()),
            Kind::Utf16Be => Self::Utf16(Utf16Decoder::new(true)),
            Kind::Utf16Le => Self::Utf16(Utf16Decoder::new(false)),
            Kind::SingleByte(_) => Self::SingleByte,
            Kind::XUserDefined => Self::XUserDefined,
            Kind::Replacement => Self::Replacement { done: false },
            Kind::Gbk | Kind::Gb18030 => Self::Gb18030(Gb18030Decoder::default()),
            Kind::Big5 => Self::Big5(Big5Decoder::default()),
            Kind::EucJp => Self::EucJp(EucJpDecoder::default()),
            Kind::Iso2022Jp => Self::Iso2022Jp(Iso2022JpDecoder::default()),
            Kind::ShiftJis => Self::ShiftJis(ShiftJisDecoder::default()),
            Kind::EucKr => Self::EucKr(EucKrDecoder::default()),
        }
    }
}

/// Bytes buffered while deciding whether the stream starts with a BOM.
const BOM_BYTES_MAX: usize = 3;

/// A streaming decoder. Obtain one from [`Encoding::new_decoder`] and its
/// siblings, then feed it chunks; the output does not depend on where the
/// input is split. After a call with `last` set, the decoder is back in its
/// initial state (BOM handling included) and can decode a new stream.
#[derive(Clone, Debug)]
pub struct Decoder {
    initial: &'static Encoding,
    encoding: &'static Encoding,
    bom: BomHandling,
    bom_decided: bool,
    bom_buffer: [u8; BOM_BYTES_MAX],
    bom_len: usize,
    state: State,
}

/// What the start of the stream says about a byte order mark.
enum BomCheck {
    /// A BOM of `len` bytes for `encoding`.
    Found(&'static Encoding, usize),
    /// No BOM to remove.
    Absent,
    /// The bytes so far are a prefix of a BOM.
    NeedMore,
}

impl Decoder {
    pub(crate) fn new(encoding: &'static Encoding, bom: BomHandling) -> Self {
        Self {
            initial: encoding,
            encoding,
            bom,
            bom_decided: bom == BomHandling::None,
            bom_buffer: [0; BOM_BYTES_MAX],
            bom_len: 0,
            state: State::new(encoding.kind),
        }
    }

    /// The encoding being decoded: the one the decoder was made for, or the
    /// one a byte order mark selected.
    #[must_use]
    pub fn encoding(&self) -> &'static Encoding {
        self.encoding
    }

    /// Upper bound on the UTF-8 bytes the next call writes for `src_bytes`
    /// bytes of input, or `None` on overflow.
    #[must_use]
    pub fn max_utf8_buffer_length(&self, src_bytes: usize) -> Option<usize> {
        // Every input byte (including up to three held from earlier calls)
        // yields at most one U+FFFD or three bytes of output, and four-byte
        // output needs at least two input bytes.
        src_bytes.checked_add(BOM_BYTES_MAX + 3)?.checked_mul(3)
    }

    /// Decodes `src` and appends the text to `dst`, replacing errors with
    /// U+FFFD. Pass `last` with the final chunk (it may be empty). Returns
    /// whether any error was replaced.
    pub fn decode_to_string(&mut self, src: &[u8], dst: &mut String, last: bool) -> bool {
        self.decode_into(src, dst, last)
    }

    /// Like [`Decoder::decode_to_string`], appending UTF-8 bytes to a
    /// `Vec<u8>`. What is appended is always well-formed UTF-8.
    pub fn decode_to_utf8(&mut self, src: &[u8], dst: &mut Vec<u8>, last: bool) -> bool {
        self.decode_into(src, dst, last)
    }

    fn decode_into<S: Utf8Sink>(&mut self, src: &[u8], dst: &mut S, last: bool) -> bool {
        let mut src = src;
        let mut errors = false;
        if !self.bom_decided {
            let held = self.bom_len;
            let take = (BOM_BYTES_MAX - held).min(src.len());
            self.bom_buffer[held..held + take].copy_from_slice(&src[..take]);
            let seen = &self.bom_buffer[..held + take];
            match self.check_bom(seen) {
                BomCheck::NeedMore if !last => {
                    self.bom_len = held + take;
                    return false;
                }
                BomCheck::Found(encoding, len) => {
                    debug_assert!(len >= held);
                    self.switch_to(encoding);
                    src = &src[len - held..];
                }
                BomCheck::NeedMore | BomCheck::Absent => {
                    // Decode the bytes held from earlier calls, then `src`.
                    let pending = self.bom_buffer;
                    errors |= self.decode_body(&pending[..held], dst, false);
                }
            }
            self.bom_decided = true;
            self.bom_len = 0;
        }
        errors |= self.decode_body(src, dst, last);
        if last {
            self.reset();
        }
        errors
    }

    fn check_bom(&self, seen: &[u8]) -> BomCheck {
        let candidates: &[(&'static Encoding, &[u8])] = &[
            (crate::UTF_8, &[0xEF, 0xBB, 0xBF]),
            (crate::UTF_16BE, &[0xFE, 0xFF]),
            (crate::UTF_16LE, &[0xFF, 0xFE]),
        ];
        let mut need_more = false;
        for &(encoding, bom) in candidates {
            if self.bom == BomHandling::Remove && encoding != self.encoding {
                continue;
            }
            if seen.starts_with(bom) {
                return BomCheck::Found(encoding, bom.len());
            }
            if bom.starts_with(seen) {
                need_more = true;
            }
        }
        if need_more {
            BomCheck::NeedMore
        } else {
            BomCheck::Absent
        }
    }

    fn switch_to(&mut self, encoding: &'static Encoding) {
        if encoding != self.encoding {
            self.encoding = encoding;
            self.state = State::new(encoding.kind);
        }
    }

    fn reset(&mut self) {
        *self = Self::new(self.initial, self.bom);
    }

    fn decode_body<S: Utf8Sink>(&mut self, src: &[u8], dst: &mut S, last: bool) -> bool {
        match &mut self.state {
            State::Utf8(decoder) => decoder.decode(src, dst, last),
            State::Utf16(decoder) => decoder.decode(src, dst, last),
            State::SingleByte => match self.encoding.kind {
                Kind::SingleByte(index) => single_byte::decode(index, src, dst),
                _ => unreachable_kind(dst),
            },
            State::XUserDefined => {
                single_byte::decode_x_user_defined(src, dst);
                false
            }
            State::Replacement { done } => {
                if src.is_empty() || *done {
                    return false;
                }
                *done = true;
                dst.push_replacement();
                true
            }
            State::Gb18030(decoder) => decoder.decode(src, dst, last),
            State::Big5(decoder) => decoder.decode(src, dst, last),
            State::EucJp(decoder) => decoder.decode(src, dst, last),
            State::Iso2022Jp(decoder) => decoder.decode(src, dst, last),
            State::ShiftJis(decoder) => decoder.decode(src, dst, last),
            State::EucKr(decoder) => decoder.decode(src, dst, last),
        }
    }
}

/// State and kind always agree; this keeps the match total without a panic.
fn unreachable_kind<S: Utf8Sink>(dst: &mut S) -> bool {
    debug_assert!(false, "decoder state does not match its encoding");
    dst.push_replacement();
    true
}
