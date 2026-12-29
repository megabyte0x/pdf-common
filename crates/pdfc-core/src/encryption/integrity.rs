//! Integrity protection of encrypted documents (ISO/TS 32004): a message
//! authentication code over the whole file, keyed from the file encryption
//! key, so that anyone with a password can tell whether the file is as its
//! writer left it. PDF's own encryption does not say; AES-CBC data can be
//! changed without the password.
//!
//! The code sits in the trailer: `/AuthCode << /MACLocation /Standalone
//! /ByteRange [0 a b c] /MAC <...> >>`, where the byte range covers the
//! file except the `/MAC` string, as for a signature. `/MAC` holds a CMS
//! `AuthenticatedData` (RFC 5652 section 9) whose content is the digest of
//! those bytes. Its MAC key is random and wrapped (RFC 3394) under a key
//! derived with HKDF-SHA-256 from the file encryption key and the
//! `/KDFSalt` of the encryption dictionary.
//!
//! Only this stand-alone form is built and checked here. A code attached
//! to a signature (`/MACLocation /AttachedToSig`) is reported as such.

use pdfc_crypto::aes::Aes;
use pdfc_crypto::hash::{HashAlgorithm, hkdf, hmac};

use crate::dictionary::Dictionary;
use crate::object::Object;

/// What the integrity check of a file came to; see
/// [`Document::integrity`](crate::Document::integrity).
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Integrity {
    /// The file carries no integrity code and does not call for one.
    NotProtected,
    /// The code is there and matches: the file is byte for byte what
    /// someone with a password wrote.
    Valid,
    /// The file calls for a code (its encryption dictionary has a
    /// `/KDFSalt`, or permission bit 13 is clear) and has none. The code
    /// may have been removed to hide a change.
    Missing,
    /// The code is there and does not hold, for the reason given: the
    /// file was changed, or the code is malformed.
    Invalid(&'static str),
    /// The code is attached to a signature, a form this crate does not
    /// check.
    AttachedToSignature,
}

/// Bytes of `/KDFSalt` written.
pub(crate) const SALT_LEN: usize = 32;
/// Longest `/MAC` value read, in bytes; the tokens are a few hundred.
const TOKEN_MAX: usize = 1 << 16;

/// The key that wraps a file's MAC keys. Not printed by `Debug`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct WrappingKey([u8; 32]);

impl std::fmt::Debug for WrappingKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WrappingKey(..)")
    }
}

impl WrappingKey {
    /// HKDF-SHA-256 of the file encryption key with the file's salt and the
    /// label the specification fixes.
    pub(crate) fn derive(file_key: &[u8], salt: &[u8]) -> Option<Self> {
        let bytes = hkdf(HashAlgorithm::Sha256, file_key, salt, b"PDFMAC", 32)?;
        Some(Self(bytes.try_into().ok()?))
    }
}

/// What a decrypted document remembers for the check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IntegrityState {
    /// `None` when the encryption dictionary has no `/KDFSalt`.
    pub(crate) key: Option<WrappingKey>,
    /// The file calls for a code.
    pub(crate) required: bool,
}

// ---- DER ----------------------------------------------------------------

const OID_AUTH_DATA: &[u8] = &[
    0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x10, 0x01, 0x02,
];
/// 1.0.32004.1.0, the content type of the authenticated content.
const OID_INTEGRITY_INFO: &[u8] = &[0x28, 0x81, 0xFA, 0x04, 0x01, 0x00];
/// 1.0.32004.1.1, the derivation of the wrapping key.
const OID_WRAP_KDF: &[u8] = &[0x28, 0x81, 0xFA, 0x04, 0x01, 0x01];
const OID_AES256_WRAP: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2D];
const OID_HMAC_SHA256: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x02, 0x09];
const OID_CONTENT_TYPE: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x03];
const OID_MESSAGE_DIGEST: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x04];
const OID_ALGORITHM_PROTECTION: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x34];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];

/// The digests a code may use (ISO/TS 32004 allows the SHA-2 and SHA-3
/// families), by the last byte of their object identifier under
/// 2.16.840.1.101.3.4.2.
fn digest_of(oid: &[u8]) -> Option<HashAlgorithm> {
    let (last, prefix) = oid.split_last()?;
    if prefix != &OID_SHA256[..8] {
        return None;
    }
    Some(match last {
        1 => HashAlgorithm::Sha256,
        2 => HashAlgorithm::Sha384,
        3 => HashAlgorithm::Sha512,
        8 => HashAlgorithm::Sha3_256,
        9 => HashAlgorithm::Sha3_384,
        10 => HashAlgorithm::Sha3_512,
        12 => HashAlgorithm::Shake256,
        _ => return None,
    })
}

const INTEGER: u8 = 0x02;
const OCTET_STRING: u8 = 0x04;
const NULL: u8 = 0x05;
const OID: u8 = 0x06;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;

/// One element: tag, length, contents.
fn element(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(contents.len() + 4);
    out.push(tag);
    let length = contents.len();
    if length < 0x80 {
        out.push(length as u8);
    } else if length <= 0xFF {
        out.extend_from_slice(&[0x81, length as u8]);
    } else {
        // Tokens are a few hundred bytes; two length bytes always do.
        debug_assert!(length <= 0xFFFF);
        out.extend_from_slice(&[0x82, (length >> 8) as u8, length as u8]);
    }
    out.extend_from_slice(contents);
    out
}

fn join(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

/// A reader over the elements of one constructed value. Definite lengths
/// only, as DER has.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    /// The next element as (tag, contents, whole encoding).
    fn next(&mut self) -> Option<(u8, &'a [u8], &'a [u8])> {
        let data = self.0;
        let (&tag, &first) = (data.first()?, data.get(1)?);
        // Tag numbers above 30 use more bytes and do not occur here.
        if tag & 0x1F == 0x1F {
            return None;
        }
        let (length, header) = if first < 0x80 {
            (usize::from(first), 2)
        } else {
            let count = usize::from(first & 0x7F);
            if count == 0 || count > 3 {
                return None;
            }
            let bytes = data.get(2..2 + count)?;
            let length = bytes
                .iter()
                .fold(0usize, |sum, &byte| (sum << 8) | usize::from(byte));
            (length, 2 + count)
        };
        let end = header.checked_add(length)?;
        let whole = data.get(..end)?;
        self.0 = &data[end..];
        Some((tag, &whole[header..], whole))
    }

    /// The next element, which must have this tag.
    fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        match self.next()? {
            (found, contents, _) if found == tag => Some(contents),
            _ => None,
        }
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn peek_tag(&self) -> Option<u8> {
        self.0.first().copied()
    }
}

/// The object identifier at the start of an `AlgorithmIdentifier`'s
/// contents; parameters, if any, are not looked at.
fn algorithm(contents: &[u8]) -> Option<&[u8]> {
    Reader(contents).expect(OID)
}

// ---- Building -----------------------------------------------------------

/// The attributes that the MAC covers, as the contents of their SET, in
/// DER order (by encoding, which here is by length).
fn authenticated_attributes(content_digest: &[u8]) -> Vec<u8> {
    let attribute = |oid: &[u8], value: &[u8]| {
        element(SEQUENCE, &join(&[&element(OID, oid), &element(SET, value)]))
    };
    let sha256 = element(
        SEQUENCE,
        &join(&[&element(OID, OID_SHA256), &element(NULL, &[])]),
    );
    let protection = element(
        SEQUENCE,
        &join(&[&sha256, &element(0xA2, &element(OID, OID_HMAC_SHA256))]),
    );
    join(&[
        &attribute(OID_CONTENT_TYPE, &element(OID, OID_INTEGRITY_INFO)),
        &attribute(OID_ALGORITHM_PROTECTION, &protection),
        &attribute(OID_MESSAGE_DIGEST, &element(OCTET_STRING, content_digest)),
    ])
}

/// The token for a file whose covered bytes hash to `document_digest`
/// (SHA-256), with `mac_key` as its fresh MAC key.
pub(crate) fn build_token(
    key: &WrappingKey,
    mac_key: &[u8; 32],
    document_digest: &[u8; 32],
) -> Vec<u8> {
    // Key sizes are fixed, so neither call can fail.
    let wrapped = Aes::new(&key.0)
        .and_then(|cipher| cipher.key_wrap(mac_key))
        .unwrap_or_else(|_| unreachable!("a 32-byte key wraps a 32-byte key"));
    let recipient = element(
        0xA3,
        &join(&[
            &element(INTEGER, &[0]),
            &element(0xA0, &element(OID, OID_WRAP_KDF)),
            &element(SEQUENCE, &element(OID, OID_AES256_WRAP)),
            &element(OCTET_STRING, &wrapped),
        ]),
    );
    let content = element(
        SEQUENCE,
        &join(&[
            &element(INTEGER, &[0]),
            &element(OCTET_STRING, document_digest),
        ]),
    );
    let attributes = authenticated_attributes(&HashAlgorithm::Sha256.digest(&content));
    let mac = hmac(HashAlgorithm::Sha256, mac_key, &element(SET, &attributes));
    let authenticated = element(
        SEQUENCE,
        &join(&[
            &element(INTEGER, &[0]),
            &element(SET, &recipient),
            &element(SEQUENCE, &element(OID, OID_HMAC_SHA256)),
            &element(
                0xA1,
                &join(&[&element(OID, OID_SHA256), &element(NULL, &[])]),
            ),
            &element(
                SEQUENCE,
                &join(&[
                    &element(OID, OID_INTEGRITY_INFO),
                    &element(0xA0, &element(OCTET_STRING, &content)),
                ]),
            ),
            &element(0xA2, &attributes),
            &element(OCTET_STRING, &mac),
        ]),
    );
    element(
        SEQUENCE,
        &join(&[&element(OID, OID_AUTH_DATA), &element(0xA0, &authenticated)]),
    )
}

/// Bytes of a token built by [`build_token`]; every part has a fixed size.
pub(crate) fn token_len() -> usize {
    build_token(&WrappingKey([0; 32]), &[0; 32], &[0; 32]).len()
}

/// The `/AuthCode` dictionary as it is first written, with room for the
/// byte range and the token. [`fill`] replaces it in the finished file.
pub(crate) fn placeholder() -> Dictionary<'static> {
    let mut dict = Dictionary::with_capacity(3);
    dict.set("MACLocation", Object::name("Standalone"));
    // Ten digits each: enough for any file this crate can hold in memory
    // on a 32-bit target, and for files below 10 GB elsewhere.
    let wide = Object::Integer(9_999_999_999);
    dict.set(
        "ByteRange",
        Object::Array(vec![Object::Integer(0), wide.clone(), wide.clone(), wide]),
    );
    dict.set(
        "MAC",
        Object::String(
            vec![0; token_len()],
            crate::object::StringFormat::Hexadecimal,
        ),
    );
    dict
}

/// Replaces the placeholder in a finished file with the real byte range
/// and token. `needle` is the placeholder as the writer serialised it.
/// Returns `false`, leaving the file as it is, when the placeholder is not
/// found or the file is too large for it.
pub(crate) fn fill(file: &mut [u8], needle: &[u8], key: &WrappingKey, mac_key: &[u8; 32]) -> bool {
    let Some(at) = file
        .windows(needle.len())
        .rposition(|window| window == needle)
    else {
        return false;
    };
    let hex_len = token_len() * 2;
    // The dictionary ends with the string and its own `>>`.
    let tail_len = "/MAC<".len() + hex_len + ">>>".len();
    let string_start = at + needle.len() - (hex_len + ">>>".len()) - 1;
    let string_end = string_start + hex_len + 2;
    let mut text = format!(
        "<</MACLocation/Standalone/ByteRange[0 {string_start} {string_end} {}]",
        file.len() - string_end
    )
    .into_bytes();
    let Some(padding) = needle.len().checked_sub(text.len() + tail_len) else {
        return false;
    };
    text.resize(text.len() + padding, b' ');
    text.extend_from_slice(b"/MAC<");
    debug_assert_eq!(at + text.len(), string_start + 1);
    file[at..at + text.len()].copy_from_slice(&text);
    file[string_end - 1..string_end + 2].copy_from_slice(b">>>");

    let mut hasher = pdfc_crypto::sha2::Sha256::new();
    hasher.update(&file[..string_start]);
    hasher.update(&file[string_end..]);
    let token = build_token(key, mac_key, &hasher.finalize());
    debug_assert_eq!(token.len() * 2, hex_len);
    let (pairs, _) = file[string_start + 1..string_end - 1].as_chunks_mut::<2>();
    for (pair, byte) in pairs.iter_mut().zip(&token) {
        pair[0] = b"0123456789abcdef"[usize::from(byte >> 4)];
        pair[1] = b"0123456789abcdef"[usize::from(byte & 15)];
    }
    true
}

// ---- Checking -----------------------------------------------------------

/// The parts of a token that the check needs.
struct Token<'a> {
    wrapped_key: &'a [u8],
    digest: HashAlgorithm,
    content: &'a [u8],
    /// The authenticated attributes: contents of their SET.
    attributes: &'a [u8],
    mac: &'a [u8],
}

fn parse_token(token: &[u8]) -> Option<Token<'_>> {
    let mut outer = Reader(token);
    let mut info = Reader(outer.expect(SEQUENCE)?);
    if !outer.is_empty() || info.expect(OID)? != OID_AUTH_DATA {
        return None;
    }
    let mut data = Reader(Reader(info.expect(0xA0)?).expect(SEQUENCE)?);
    data.expect(INTEGER)?;
    if data.peek_tag() == Some(0xA0) {
        // Originator information: certificates, which a password-based
        // code has no use for.
        data.next()?;
    }
    // Exactly one recipient, of the password kind.
    let mut recipients = Reader(data.expect(SET)?);
    let mut recipient = Reader(recipients.expect(0xA3)?);
    if !recipients.is_empty() {
        return None;
    }
    recipient.expect(INTEGER)?;
    if algorithm(recipient.expect(0xA0)?)? != OID_WRAP_KDF
        || algorithm(recipient.expect(SEQUENCE)?)? != OID_AES256_WRAP
    {
        return None;
    }
    let wrapped_key = recipient.expect(OCTET_STRING)?;
    if algorithm(data.expect(SEQUENCE)?)? != OID_HMAC_SHA256 {
        return None;
    }
    let digest_oid = algorithm(data.expect(0xA1)?)?;
    let digest = digest_of(digest_oid)?;
    let mut encapsulated = Reader(data.expect(SEQUENCE)?);
    if encapsulated.expect(OID)? != OID_INTEGRITY_INFO {
        return None;
    }
    let content = Reader(encapsulated.expect(0xA0)?).expect(OCTET_STRING)?;
    let attributes = data.expect(0xA2)?;
    let mac = data.expect(OCTET_STRING)?;
    // Unauthenticated attributes are not allowed.
    if !data.is_empty() {
        return None;
    }
    // The attributes repeat the content type, the digest of the content
    // and both algorithms, so that none of them can be swapped.
    let (mut content_type, mut message_digest, mut protected) = (None, None, None);
    let mut list = Reader(attributes);
    while !list.is_empty() {
        let mut attribute = Reader(list.expect(SEQUENCE)?);
        let oid = attribute.expect(OID)?;
        let mut values = Reader(attribute.expect(SET)?);
        let (tag, value, _) = values.next()?;
        if !values.is_empty() {
            return None;
        }
        let slot = match oid {
            OID_CONTENT_TYPE if tag == OID => &mut content_type,
            OID_MESSAGE_DIGEST if tag == OCTET_STRING => &mut message_digest,
            OID_ALGORITHM_PROTECTION if tag == SEQUENCE => &mut protected,
            _ => continue,
        };
        if slot.replace(value).is_some() {
            return None;
        }
    }
    let mut protected = Reader(protected?);
    let same_algorithms = algorithm(protected.expect(SEQUENCE)?)? == digest_oid
        && algorithm(protected.expect(0xA2)?)? == OID_HMAC_SHA256;
    if content_type? != OID_INTEGRITY_INFO
        || !same_algorithms
        || !pdfc_crypto::constant_time_eq(message_digest?, &digest.digest(content))
    {
        return None;
    }
    Some(Token {
        wrapped_key,
        digest,
        content,
        attributes,
        mac,
    })
}

/// The four numbers of a `/ByteRange` that covers `file` except one string
/// of `token_len` bytes written in hexadecimal: (start, end) of that string
/// with its angle brackets.
fn string_span(dict: &Dictionary<'_>, file_len: usize, token_len: usize) -> Option<(usize, usize)> {
    let Ok(Object::Array(range)) = dict.get(b"ByteRange") else {
        return None;
    };
    let [first, before, after, rest] = range.as_slice() else {
        return None;
    };
    let number = |object: &Object<'_>| object.as_i64().ok().and_then(|n| usize::try_from(n).ok());
    let (first, before, after, rest) = (
        number(first)?,
        number(before)?,
        number(after)?,
        number(rest)?,
    );
    let literal = token_len.checked_mul(2)?.checked_add(2)?;
    (first == 0 && before.checked_add(literal)? == after && after.checked_add(rest)? == file_len)
        .then_some((before, after))
}

/// Checks the stand-alone code of `auth_code` (the trailer's `/AuthCode`)
/// against `file`.
pub(crate) fn check(auth_code: &Dictionary<'_>, key: &WrappingKey, file: &[u8]) -> Integrity {
    match auth_code.get(b"MACLocation").and_then(Object::as_name).ok() {
        Some(b"Standalone") => {}
        Some(b"AttachedToSig") => return Integrity::AttachedToSignature,
        _ => return Integrity::Invalid("the code does not say where it is"),
    }
    let Ok(token) = auth_code.get(b"MAC").and_then(Object::as_str) else {
        return Integrity::Invalid("the code has no value");
    };
    if token.len() > TOKEN_MAX {
        return Integrity::Invalid("the code is too long");
    }
    // The bytes left out of the digest must be exactly the code itself.
    let Some((start, end)) = string_span(auth_code, file.len(), token.len()) else {
        return Integrity::Invalid("the code does not cover the whole file");
    };
    let stored = &file[start..end];
    let is_the_token = stored.first() == Some(&b'<')
        && stored.last() == Some(&b'>')
        && stored[1..stored.len() - 1]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| Some((hex_digit(pair[0])? << 4) | hex_digit(pair[1])?))
            .eq(token.iter().map(|&byte| Some(byte)));
    if !is_the_token {
        return Integrity::Invalid("the code does not cover the whole file");
    }
    let Some(parsed) = parse_token(token) else {
        return Integrity::Invalid("the code is malformed");
    };
    let Ok(mac_key) = Aes::new(&key.0).and_then(|cipher| cipher.key_unwrap(parsed.wrapped_key))
    else {
        return Integrity::Invalid("the code was made with another key");
    };
    let expected = hmac(
        HashAlgorithm::Sha256,
        &mac_key,
        &element(SET, parsed.attributes),
    );
    if !pdfc_crypto::constant_time_eq(&expected, parsed.mac) {
        return Integrity::Invalid("the code does not match its own content");
    }
    // The content: version, digest of the file, and no signature digest in
    // the stand-alone form.
    let Some(claimed) = file_digest_of(parsed.content) else {
        return Integrity::Invalid("the code is malformed");
    };
    let mut hasher = pdfc_crypto::hash::Hasher::new(parsed.digest);
    hasher.update(&file[..start]);
    hasher.update(&file[end..]);
    if pdfc_crypto::constant_time_eq(claimed, &hasher.finalize()) {
        Integrity::Valid
    } else {
        Integrity::Invalid("the file was changed after the code was made")
    }
}

/// The digest of the file in a token's content, when the content is of
/// the stand-alone form.
fn file_digest_of(content: &[u8]) -> Option<&[u8]> {
    let mut outer = Reader(content);
    let mut fields = Reader(outer.expect(SEQUENCE)?);
    fields.expect(INTEGER)?;
    let digest = fields.expect(OCTET_STRING)?;
    (fields.is_empty() && outer.is_empty()).then_some(digest)
}

const fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_built_token_parses_and_has_the_fixed_size() {
        let key = WrappingKey::derive(&[5; 32], &[6; 32]).unwrap();
        let token = build_token(&key, &[7; 32], &[8; 32]);
        assert_eq!(token.len(), token_len());
        assert_eq!(token.len(), 332);
        let parsed = parse_token(&token).unwrap();
        assert_eq!(parsed.digest, HashAlgorithm::Sha256);
        assert_eq!(parsed.wrapped_key.len(), 40);
        assert_eq!(parsed.mac.len(), 32);
        // Any changed byte breaks the structure, a repeated value or the MAC.
        let mac_key = Aes::new(&key.0)
            .unwrap()
            .key_unwrap(parsed.wrapped_key)
            .unwrap();
        assert_eq!(mac_key, [7; 32]);
    }

    #[test]
    fn truncated_tokens_do_not_parse() {
        let key = WrappingKey::derive(&[5; 32], &[6; 32]).unwrap();
        let token = build_token(&key, &[7; 32], &[8; 32]);
        for length in 0..token.len() {
            assert!(parse_token(&token[..length]).is_none(), "{length}");
        }
        let mut longer = token.clone();
        longer.push(0);
        assert!(parse_token(&longer).is_none());
    }
}
