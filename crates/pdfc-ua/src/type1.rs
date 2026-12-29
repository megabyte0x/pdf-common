//! Type 1 font programs: which glyphs they have, how wide those are, and the
//! encoding they come with (Adobe Type 1 Font Format 1.1). Nothing is drawn
//! and no PostScript is run.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};

/// Most glyphs of one Type 1 program.
pub const TYPE_1_GLYPHS_MAX: usize = 1 << 16;
/// Most numbers and operators looked at in a glyph before it sets its width,
/// which is the first thing a glyph does.
const WIDTH_STEPS_MAX: usize = 64;

const EEXEC_KEY: u16 = 55_665;
const CHARSTRING_KEY: u16 = 4_330;

#[derive(Debug)]
pub(crate) struct Type1 {
    /// Widths in thousandths of the font size, by glyph name.
    widths: HashMap<Vec<u8>, Option<f32>>,
    /// The names the program itself gives to codes; `None` for the standard
    /// encoding.
    encoding: Option<BTreeMap<u8, Vec<u8>>>,
}

fn decrypt(bytes: &[u8], mut key: u16) -> impl Iterator<Item = u8> {
    bytes.iter().map(move |&byte| {
        let plain = byte ^ (key >> 8) as u8;
        key = key
            .wrapping_add(u16::from(byte))
            .wrapping_mul(52_845)
            .wrapping_add(22_719);
        plain
    })
}

fn find(bytes: &[u8], word: &[u8]) -> Option<usize> {
    bytes.windows(word.len()).position(|part| part == word)
}

/// The next token: a name with its slash, a bracket, or anything up to white
/// space.
fn token<'b>(input: &mut &'b [u8]) -> Option<&'b [u8]> {
    *input = input.trim_ascii_start();
    let special = |byte: &u8| b"/[]{}()<>".contains(byte);
    let len = match input.first()? {
        first if special(first) && *first != b'/' => 1,
        _ => {
            1 + input[1..]
                .iter()
                .position(|byte| byte.is_ascii_whitespace() || special(byte))
                .unwrap_or(input.len() - 1)
        }
    };
    let (word, rest) = input.split_at(len);
    *input = rest;
    Some(word)
}

/// A number, also as `radix#digits`.
fn integer(word: &[u8]) -> Option<i64> {
    let word = std::str::from_utf8(word).ok()?;
    match word.split_once('#') {
        Some((radix, digits)) => {
            let radix = radix
                .parse()
                .ok()
                .filter(|radix| (2..=36).contains(radix))?;
            i64::from_str_radix(digits, radix).ok()
        }
        None => word.parse().ok(),
    }
}

/// Takes the segment headers of a PFB file out.
fn without_segments(bytes: &[u8]) -> Cow<'_, [u8]> {
    if bytes.first() != Some(&0x80) {
        return Cow::Borrowed(bytes);
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut rest = bytes;
    while let [0x80, 1 | 2, a, b, c, d, body @ ..] = rest {
        let len = u32::from_le_bytes([*a, *b, *c, *d]) as usize;
        let (segment, next) = body.split_at(len.min(body.len()));
        out.extend_from_slice(segment);
        rest = next;
    }
    Cow::Owned(out)
}

/// The horizontal scale of the font matrix, times 1000.
fn scale(clear: &[u8]) -> f32 {
    find(clear, b"/FontMatrix")
        .and_then(|at| {
            let mut input = &clear[at + b"/FontMatrix".len()..];
            token(&mut input)?;
            std::str::from_utf8(token(&mut input)?)
                .ok()?
                .parse::<f32>()
                .ok()
        })
        .filter(|scale| scale.is_finite() && *scale != 0.0)
        .map_or(1.0, |scale| scale * 1000.0)
}

fn encoding(clear: &[u8]) -> Option<BTreeMap<u8, Vec<u8>>> {
    let at = find(clear, b"/Encoding")?;
    let mut input = &clear[at + b"/Encoding".len()..];
    let mut word = token(&mut input)?;
    if word == b"StandardEncoding" {
        return None;
    }
    let mut names = BTreeMap::new();
    loop {
        if matches!(word, b"def" | b"readonly") {
            break;
        }
        if word == b"dup" {
            let code = token(&mut input).and_then(integer);
            let name = token(&mut input).and_then(|name| name.strip_prefix(b"/"));
            if let (Some(code), Some(name)) = (code, name)
                && let Ok(code) = u8::try_from(code)
            {
                names.insert(code, name.to_vec());
            }
        }
        match token(&mut input) {
            Some(next) => word = next,
            None => break,
        }
    }
    Some(names)
}

/// The width a decrypted charstring sets with `hsbw` or `sbw`.
fn width(program: impl Iterator<Item = u8>) -> Option<f32> {
    let mut bytes = program;
    let mut stack: Vec<f32> = Vec::new();
    for _ in 0..WIDTH_STEPS_MAX {
        let first = bytes.next()?;
        let value = match first {
            32..=246 => i32::from(first) - 139,
            247..=250 => (i32::from(first) - 247) * 256 + i32::from(bytes.next()?) + 108,
            251..=254 => -(i32::from(first) - 251) * 256 - i32::from(bytes.next()?) - 108,
            255 => i32::from_be_bytes([bytes.next()?, bytes.next()?, bytes.next()?, bytes.next()?]),
            // hsbw: the side bearing and the width.
            13 => return stack.get(1).copied(),
            12 => match bytes.next()? {
                // sbw: both side bearings and both widths.
                7 => return stack.get(2).copied(),
                12 => {
                    let (by, value) = (stack.pop()?, stack.pop()?);
                    stack.push(value / by);
                    continue;
                }
                _ => return None,
            },
            _ => return None,
        };
        stack.push(value as f32);
    }
    None
}

impl Type1 {
    pub(crate) fn read(bytes: &[u8]) -> Option<Self> {
        let bytes = without_segments(bytes);
        let at = find(&bytes, b"eexec")?;
        let (clear, rest) = bytes.split_at(at);
        let rest = &rest[b"eexec".len()..];
        // One line end or space stands before the encrypted part.
        let secret = rest
            .strip_prefix(b"\r\n")
            .or_else(|| rest.get(1..))
            .unwrap_or_default();
        let binary;
        let secret = if secret.len() >= 4 && secret[..4].iter().all(u8::is_ascii_hexdigit) {
            let digits: Vec<u8> = secret
                .iter()
                .filter_map(|&byte| char::from(byte).to_digit(16).map(|digit| digit as u8))
                .collect();
            binary = digits
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[high, low]| high << 4 | low)
                .collect::<Vec<u8>>();
            binary.as_slice()
        } else {
            secret
        };
        let private: Vec<u8> = decrypt(secret, EEXEC_KEY).skip(4).collect();
        let lead = find(&private, b"/lenIV")
            .and_then(|at| integer(token(&mut &private[at + b"/lenIV".len()..])?))
            .unwrap_or(4);
        let scale = scale(clear);
        let at = find(&private, b"/CharStrings")?;
        let mut input = &private[at + b"/CharStrings".len()..];
        let mut widths = HashMap::new();
        while let Some(word) = token(&mut input) {
            if word == b"end" {
                break;
            }
            let Some(name) = word.strip_prefix(b"/") else {
                continue;
            };
            let len = usize::try_from(token(&mut input).and_then(integer)?).ok()?;
            // `RD` or `-|`, then one space.
            token(&mut input)?;
            let program = input.get(1..)?.get(..len)?;
            input = &input[1 + len..];
            if widths.len() == TYPE_1_GLYPHS_MAX {
                return None;
            }
            let width = match usize::try_from(lead) {
                Ok(lead) => width(decrypt(program, CHARSTRING_KEY).skip(lead)),
                // A negative number stands for no encryption at all.
                Err(_) => width(program.iter().copied()),
            };
            widths.insert(name.to_vec(), width.map(|width| width * scale));
        }
        (!widths.is_empty()).then(|| Self {
            widths,
            encoding: encoding(clear),
        })
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.widths.contains_key(name.as_bytes())
    }

    /// The width of a glyph, when the font has it and its program could be
    /// read.
    pub(crate) fn width(&self, name: &str) -> Option<f32> {
        *self.widths.get(name.as_bytes())?
    }

    /// Names of all glyphs but `.notdef`.
    pub(crate) fn names(&self) -> impl Iterator<Item = &[u8]> {
        self.widths
            .keys()
            .map(Vec::as_slice)
            .filter(|name| *name != b".notdef")
    }

    /// The name the program gives to a code: `None` when it uses the
    /// standard encoding.
    pub(crate) fn encoded(&self, code: u8) -> Option<&str> {
        let name = match &self.encoding {
            Some(names) => std::str::from_utf8(names.get(&code)?).ok(),
            None => pdfc_encoding::pdf::BuiltinEncoding::Standard.glyph_name(code),
        };
        Some(name.unwrap_or(".notdef"))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn encrypt(plain: &[u8], mut key: u16) -> Vec<u8> {
        plain
            .iter()
            .map(|&byte| {
                let secret = byte ^ (key >> 8) as u8;
                key = key
                    .wrapping_add(u16::from(secret))
                    .wrapping_mul(52_845)
                    .wrapping_add(22_719);
                secret
            })
            .collect()
    }

    fn sample(encoding: &str) -> (Vec<u8>, Vec<u8>) {
        let clear = format!(
            "%!PS-AdobeFont-1.0: A\n/FontMatrix [0.001 0 0 0.001 0 0] readonly def\n/Encoding {encoding}\ncurrentfile eexec\n"
        );
        let mut private = b"0000dup /Private 8 dict dup begin /RD {string} def\n2 index /CharStrings 2 dict dup begin\n".to_vec();
        for (name, program) in [
            // 0 500 hsbw endchar
            (".notdef", vec![139, 248, 136, 13, 14]),
            // 0 1201 2 div hsbw endchar
            ("A", vec![139, 251 - 1, 69 + 1, 141, 12, 12, 13, 14]),
        ] {
            let secret = encrypt(&[b"0000".as_slice(), &program].concat(), CHARSTRING_KEY);
            private.extend(format!("/{name} {} RD ", secret.len()).bytes());
            private.extend(secret);
            private.extend(b" ND\n");
        }
        private.extend(b"end end\n");
        (clear.into_bytes(), encrypt(&private, EEXEC_KEY))
    }

    #[test]
    fn glyphs_and_widths_are_read() {
        let (clear, secret) = sample("StandardEncoding def");
        let font = Type1::read(&[clear.clone(), secret.clone()].concat()).unwrap();
        assert_eq!(font.width(".notdef"), Some(500.0));
        assert_eq!(font.width("A"), Some(473.0));
        assert!(!font.has("B"));
        assert_eq!(font.names().collect::<Vec<_>>(), [b"A"]);
        assert_eq!(font.encoded(b'A'), Some("A"));

        let digits: Vec<u8> = secret
            .iter()
            .flat_map(|byte| format!("{byte:02X}").into_bytes())
            .collect();
        let hex = [clear.clone(), digits].concat();
        assert_eq!(Type1::read(&hex).unwrap().width("A"), Some(473.0));

        let mut segments = Vec::new();
        for (kind, part) in [(1, &clear), (2, &secret)] {
            segments.extend([0x80, kind]);
            segments.extend((part.len() as u32).to_le_bytes());
            segments.extend(part);
        }
        segments.extend([0x80, 3]);
        let font = Type1::read(&segments).unwrap();
        assert_eq!(font.width("A"), Some(473.0));
    }

    #[test]
    fn own_encodings_are_read() {
        let (clear, secret) = sample(
            "256 array 0 1 255 {1 index exch /.notdef put} for\ndup 66 /A put dup 8#103/A put readonly def",
        );
        let font = Type1::read(&[clear, secret].concat()).unwrap();
        assert_eq!(font.encoded(b'B'), Some("A"));
        assert_eq!(font.encoded(b'C'), Some("A"));
        assert_eq!(font.encoded(b'A'), None);
    }

    #[test]
    fn glyphs_are_limited() {
        let font = |count: usize| {
            let mut private = b"0000/lenIV -1 def /CharStrings 9 dict dup begin\n".to_vec();
            for glyph in 0..count {
                private.extend(format!("/g{glyph} 5 RD ").bytes());
                private.extend([139, 248, 136, 13, 14]);
            }
            private.extend(b" end");
            Type1::read(&[b"%! eexec ".to_vec(), encrypt(&private, EEXEC_KEY)].concat())
        };
        let full = font(TYPE_1_GLYPHS_MAX).unwrap();
        assert_eq!(full.names().count(), TYPE_1_GLYPHS_MAX);
        assert_eq!(full.width("g7"), Some(500.0));
        assert!(font(TYPE_1_GLYPHS_MAX + 1).is_none());
    }

    #[test]
    fn damaged_programs_are_refused() {
        let (clear, secret) = sample("StandardEncoding def");
        let whole = [clear, secret].concat();
        for len in 0..whole.len() {
            let _ = Type1::read(&whole[..len]);
        }
        assert!(Type1::read(b"").is_none());
        assert!(Type1::read(b"%! eexec").is_none());
        assert!(Type1::read(&[0x80, 1, 255, 255, 255, 255]).is_none());
    }
}
