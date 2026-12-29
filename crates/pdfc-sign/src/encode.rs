//! Writing DER, and with it the signature container (CMS `SignedData`,
//! RFC 5652) and the timestamp request (RFC 3161) of a signature made by
//! the caller's own signer.
//!
//! This crate holds no private keys and makes no signatures. It builds
//! the bytes to be signed ([`signed_attributes`]), hands them to the
//! caller, and wraps the signature that comes back ([`signed_data`]).

use pdfc_crypto::hash::HashAlgorithm;
use pdfc_crypto::rsa::MaskGeneration;

use crate::algorithm::SignatureScheme;
use crate::x509::Certificate;
use crate::{SignError, oid};

/// The encoding of `NULL`.
const NULL: [u8; 2] = [0x05, 0x00];
/// Tag of a `SEQUENCE`.
const SEQUENCE: u8 = 0x30;
/// Tag of a `SET`.
const SET: u8 = 0x31;

/// One value: `tag`, the length of `content`, `content`.
#[must_use]
pub fn element(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 6);
    out.push(tag);
    let length = content.len();
    if length < 0x80 {
        // Below 128: fits the single length byte.
        out.push(length as u8);
    } else {
        let bytes = length.to_be_bytes();
        let skip = bytes.iter().take_while(|&&byte| byte == 0).count();
        // At most the 8 bytes of a usize.
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(content);
    out
}

/// A `SEQUENCE` of already encoded values.
#[must_use]
pub fn sequence(parts: &[&[u8]]) -> Vec<u8> {
    element(SEQUENCE, &parts.concat())
}

/// A `SET OF` already encoded values under `tag`, in the order DER
/// requires (sorted by encoding).
#[must_use]
pub fn set_of(tag: u8, mut parts: Vec<Vec<u8>>) -> Vec<u8> {
    parts.sort();
    element(tag, &parts.concat())
}

/// An `OBJECT IDENTIFIER` from its encoded content (see [`crate::oid`]).
#[must_use]
pub fn object_identifier(encoded: &[u8]) -> Vec<u8> {
    element(0x06, encoded)
}

/// A non-negative `INTEGER`.
#[must_use]
pub fn integer(value: u64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let skip = bytes
        .iter()
        .take_while(|&&byte| byte == 0)
        .count()
        .min(bytes.len() - 1);
    let mut content = Vec::with_capacity(9);
    if bytes[skip] & 0x80 != 0 {
        content.push(0);
    }
    content.extend_from_slice(&bytes[skip..]);
    element(0x02, &content)
}

/// An `OCTET STRING`.
#[must_use]
pub fn octet_string(bytes: &[u8]) -> Vec<u8> {
    element(0x04, bytes)
}

/// The algorithm identifier of a hash, as a signer names the hash of the
/// content.
///
/// # Errors
/// [`SignError::Unsupported`] for MD5 and SHA-1: this crate reads them in
/// old signatures and does not make new ones with them.
pub fn digest_identifier(hash: HashAlgorithm) -> Result<Vec<u8>, SignError> {
    let name = match hash {
        HashAlgorithm::Md5 | HashAlgorithm::Sha1 => {
            return Err(SignError::Unsupported("signing with a broken hash"));
        }
        HashAlgorithm::Sha256 => oid::SHA256,
        HashAlgorithm::Sha384 => oid::SHA384,
        HashAlgorithm::Sha512 => oid::SHA512,
        HashAlgorithm::Sha3_256 => oid::SHA3_256,
        HashAlgorithm::Sha3_384 => oid::SHA3_384,
        HashAlgorithm::Sha3_512 => oid::SHA3_512,
        HashAlgorithm::Shake256 => {
            // SHAKE256 with its output length in bits (RFC 8419).
            return Ok(sequence(&[
                &object_identifier(oid::SHAKE256_LEN),
                &integer(512),
            ]));
        }
        _ => return Err(SignError::Unsupported("digest algorithm")),
    };
    Ok(sequence(&[&object_identifier(name)]))
}

/// The hash of the content that goes with a scheme: the scheme's own, or
/// the one RFC 8419 fixes for the Edwards curves.
#[must_use]
pub fn content_digest(scheme: &SignatureScheme) -> HashAlgorithm {
    match scheme {
        SignatureScheme::RsaPkcs1(hash)
        | SignatureScheme::Ecdsa(hash)
        | SignatureScheme::RsaPss { hash, .. } => *hash,
        SignatureScheme::Ed448 => HashAlgorithm::Shake256,
        _ => HashAlgorithm::Sha512,
    }
}

/// The algorithm identifier of a signature scheme.
///
/// # Errors
/// [`SignError::Unsupported`] for a scheme this crate does not write: a
/// broken hash, or a PSS mask that is not MGF1.
pub fn signature_identifier(scheme: &SignatureScheme) -> Result<Vec<u8>, SignError> {
    Ok(match scheme {
        SignatureScheme::RsaPkcs1(hash) => {
            digest_identifier(*hash)?;
            sequence(&[&object_identifier(oid::RSA_ENCRYPTION), &NULL])
        }
        SignatureScheme::RsaPss {
            hash,
            mask,
            salt_len,
        } => {
            let MaskGeneration::Mgf1(mask_hash) = mask else {
                return Err(SignError::Unsupported("mask generation function"));
            };
            let generator = sequence(&[
                &object_identifier(oid::MGF1),
                &digest_identifier(*mask_hash)?,
            ]);
            let parameters = sequence(&[
                &element(0xa0, &digest_identifier(*hash)?),
                &element(0xa1, &generator),
                &element(0xa2, &integer(*salt_len as u64)),
            ]);
            sequence(&[&object_identifier(oid::RSASSA_PSS), &parameters])
        }
        SignatureScheme::Ecdsa(hash) => {
            let name = match hash {
                HashAlgorithm::Sha256 => oid::ECDSA_WITH_SHA256,
                HashAlgorithm::Sha384 => oid::ECDSA_WITH_SHA384,
                HashAlgorithm::Sha512 => oid::ECDSA_WITH_SHA512,
                HashAlgorithm::Sha3_256 => oid::ECDSA_WITH_SHA3_256,
                HashAlgorithm::Sha3_384 => oid::ECDSA_WITH_SHA3_384,
                HashAlgorithm::Sha3_512 => oid::ECDSA_WITH_SHA3_512,
                HashAlgorithm::Shake256 => oid::ECDSA_WITH_SHAKE256,
                _ => return Err(SignError::Unsupported("signing with a broken hash")),
            };
            sequence(&[&object_identifier(name)])
        }
        SignatureScheme::Ed25519 => sequence(&[&object_identifier(oid::ED25519)]),
        SignatureScheme::Ed448 => sequence(&[&object_identifier(oid::ED448)]),
    })
}

/// Who signs: the certificate, the certificates that lead from it to a
/// root, and how its key signs.
#[derive(Debug, Clone, Copy)]
pub struct SignerIdentity<'a> {
    /// The signer's certificate, encoded.
    pub certificate: &'a [u8],
    /// Further certificates to put in the container, each encoded: the
    /// ones a verifier needs to reach a root it trusts.
    pub chain: &'a [&'a [u8]],
    /// How the signer's key signs.
    pub scheme: SignatureScheme,
}

fn attribute(kind: &[u8], value: &[u8]) -> Vec<u8> {
    sequence(&[&object_identifier(kind), &element(SET, value)])
}

/// The signed attributes of a signature over content with the hash
/// `digest`: the content type, the hash, and the signer's certificate by
/// its SHA-256 hash (ESS signing certificate v2, which `CAdES` and
/// `PAdES` require).
///
/// These are the bytes the signer signs, as they are returned. No signing
/// time is among them: `PAdES` keeps it in the signature dictionary.
///
/// # Errors
/// [`SignError::Malformed`] when `digest` has the wrong length for the
/// scheme's hash.
pub fn signed_attributes(
    identity: &SignerIdentity<'_>,
    digest: &[u8],
) -> Result<Vec<u8>, SignError> {
    if digest.len() != content_digest(&identity.scheme).output_len() {
        return Err(SignError::Malformed("digest of the wrong length"));
    }
    let certificate_hash = HashAlgorithm::Sha256.digest(identity.certificate);
    // ESSCertIDv2 with the default hash (SHA-256) and no issuer serial.
    let signing_certificate =
        sequence(&[&sequence(&[&sequence(&[&octet_string(&certificate_hash)])])]);
    Ok(set_of(
        SET,
        vec![
            attribute(oid::CONTENT_TYPE, &object_identifier(oid::DATA)),
            attribute(oid::MESSAGE_DIGEST, &octet_string(digest)),
            attribute(oid::SIGNING_CERTIFICATE_V2, &signing_certificate),
        ],
    ))
}

/// The container: `SignedData` in a `ContentInfo`, detached from its
/// content, with one signer.
///
/// `attributes` is what [`signed_attributes`] returned and `signature` is
/// the signer's signature over exactly those bytes. `timestamp_token`,
/// when given, is a timestamp over the signature (RFC 3161), added as an
/// unsigned attribute.
///
/// # Errors
/// [`SignError::Der`] when the signer's certificate cannot be read;
/// [`SignError::Unsupported`] for a scheme this crate does not write.
pub fn signed_data(
    identity: &SignerIdentity<'_>,
    attributes: &[u8],
    signature: &[u8],
    timestamp_token: Option<&[u8]>,
) -> Result<Vec<u8>, SignError> {
    let certificate = Certificate::parse(identity.certificate)?;
    let digest_algorithm = digest_identifier(content_digest(&identity.scheme))?;
    // In the container the attributes carry the tag [0]; the signature is
    // over them as a SET.
    let (first, rest) = attributes.split_first().ok_or(SignError::Der)?;
    if *first != SET {
        return Err(SignError::Der);
    }
    let mut tagged_attributes = Vec::with_capacity(attributes.len());
    tagged_attributes.push(0xa0);
    tagged_attributes.extend_from_slice(rest);

    let signer_id = sequence(&[certificate.issuer.raw, &element(0x02, certificate.serial)]);
    let mut signer = vec![
        integer(1),
        signer_id,
        digest_algorithm.clone(),
        tagged_attributes,
        signature_identifier(&identity.scheme)?,
        octet_string(signature),
    ];
    if let Some(token) = timestamp_token {
        signer.push(element(0xa1, &attribute(oid::TIME_STAMP_TOKEN, token)));
    }
    let signer = element(SEQUENCE, &signer.concat());

    let mut certificates = identity.certificate.to_vec();
    for other in identity.chain {
        if *other != identity.certificate {
            certificates.extend_from_slice(other);
        }
    }
    let signed_data = sequence(&[
        &integer(1),
        &element(SET, &digest_algorithm),
        &sequence(&[&object_identifier(oid::DATA)]),
        &element(0xa0, &certificates),
        &element(SET, &signer),
    ]);
    Ok(sequence(&[
        &object_identifier(oid::SIGNED_DATA),
        &element(0xa0, &signed_data),
    ]))
}

/// A timestamp request (RFC 3161) for the given hash, asking the
/// authority to include its certificate. Send it to a timestamp authority
/// as `application/timestamp-query`.
///
/// # Errors
/// As [`digest_identifier`].
pub fn timestamp_request(
    hash: HashAlgorithm,
    digest: &[u8],
    nonce: Option<u64>,
) -> Result<Vec<u8>, SignError> {
    let imprint = sequence(&[&digest_identifier(hash)?, &octet_string(digest)]);
    let mut parts = vec![integer(1), imprint];
    if let Some(nonce) = nonce {
        parts.push(integer(nonce));
    }
    // certReq TRUE.
    parts.push(vec![0x01, 0x01, 0xff]);
    Ok(element(SEQUENCE, &parts.concat()))
}

/// The timestamp token inside a timestamp authority's response
/// (`application/timestamp-reply`), as encoded.
///
/// # Errors
/// [`SignError::Der`] when the response cannot be read;
/// [`SignError::Malformed`] when the authority refused the request or
/// sent no token.
pub fn timestamp_token(response: &[u8]) -> Result<&[u8], SignError> {
    use crate::der::{Reader, tag};
    let mut fields = Reader::new(response).sequence()?;
    let mut status = fields.sequence()?;
    // 0 is granted, 1 is granted with modifications.
    if status.expect(tag::INTEGER)?.small()? > 1 {
        return Err(SignError::Malformed("timestamp request refused"));
    }
    if fields.is_empty() {
        return Err(SignError::Malformed("timestamp response without a token"));
    }
    Ok(fields.next()?.raw)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::der::{Reader, tag};

    #[test]
    fn lengths_and_integers() {
        assert_eq!(element(0x04, &[]), [0x04, 0x00]);
        assert_eq!(element(0x04, &[7; 127])[..2], [0x04, 0x7f]);
        assert_eq!(element(0x04, &[7; 128])[..3], [0x04, 0x81, 0x80]);
        assert_eq!(element(0x04, &[7; 300])[..4], [0x04, 0x82, 0x01, 0x2c]);
        assert_eq!(integer(0), [0x02, 0x01, 0x00]);
        assert_eq!(integer(127), [0x02, 0x01, 0x7f]);
        assert_eq!(integer(128), [0x02, 0x02, 0x00, 0x80]);
        assert_eq!(integer(512), [0x02, 0x02, 0x02, 0x00]);
        assert_eq!(integer(u64::MAX).len(), 2 + 9);
        // What is written reads back.
        for value in [0, 1, 127, 128, 255, 256, 65_535, 1 << 40] {
            let encoded = integer(value);
            let read = Reader::new(&encoded).expect(tag::INTEGER).unwrap();
            assert_eq!(read.small().unwrap(), value);
        }
    }

    #[test]
    fn sets_are_sorted() {
        let set = set_of(SET, vec![vec![0x04, 0x01, 0x09], vec![0x02, 0x01, 0x01]]);
        assert_eq!(set, [0x31, 0x06, 0x02, 0x01, 0x01, 0x04, 0x01, 0x09]);
    }

    #[test]
    fn identifiers_read_back_as_the_scheme() {
        use crate::algorithm::AlgorithmIdentifier;
        let schemes = [
            SignatureScheme::RsaPkcs1(HashAlgorithm::Sha256),
            SignatureScheme::RsaPss {
                hash: HashAlgorithm::Sha384,
                mask: MaskGeneration::Mgf1(HashAlgorithm::Sha384),
                salt_len: 48,
            },
            SignatureScheme::Ecdsa(HashAlgorithm::Sha3_256),
            SignatureScheme::Ed25519,
            SignatureScheme::Ed448,
        ];
        for scheme in schemes {
            let encoded = signature_identifier(&scheme).unwrap();
            let identifier = AlgorithmIdentifier::read(&mut Reader::new(&encoded)).unwrap();
            let digest = digest_identifier(content_digest(&scheme)).unwrap();
            let digest = AlgorithmIdentifier::read(&mut Reader::new(&digest)).unwrap();
            let read =
                SignatureScheme::from_identifier(&identifier, Some(digest.digest().unwrap()));
            assert_eq!(read.unwrap(), scheme);
        }
        assert!(signature_identifier(&SignatureScheme::RsaPkcs1(HashAlgorithm::Sha1)).is_err());
        assert!(digest_identifier(HashAlgorithm::Md5).is_err());
    }

    #[test]
    fn timestamp_responses() {
        let token = sequence(&[&object_identifier(oid::SIGNED_DATA)]);
        let granted = sequence(&[&sequence(&[&integer(0)]), &token]);
        assert_eq!(timestamp_token(&granted).unwrap(), token.as_slice());
        let refused = sequence(&[&sequence(&[&integer(2)])]);
        assert!(timestamp_token(&refused).is_err());
        let empty = sequence(&[&sequence(&[&integer(0)])]);
        assert!(timestamp_token(&empty).is_err());
        let request = timestamp_request(HashAlgorithm::Sha256, &[0; 32], Some(77)).unwrap();
        let mut fields = Reader::new(&request).sequence().unwrap();
        assert_eq!(fields.expect(tag::INTEGER).unwrap().small().unwrap(), 1);
    }
}
