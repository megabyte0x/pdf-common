//! Signature containers: CMS `SignedData` (RFC 5652), as PKCS #7 and
//! `CAdES` signatures in a PDF and RFC 3161 timestamps use it.

use pdfc_crypto::hash::HashAlgorithm;

use crate::algorithm::{AlgorithmIdentifier, SignatureScheme};
use crate::der::{Class, Reader, Value, tag};
use crate::x509::{Certificate, Name};
use crate::{SignError, oid};

/// Most certificates read from one container.
pub const CERTIFICATES_MAX: usize = 64;
/// Most signers read from one container.
pub const SIGNERS_MAX: usize = 8;
/// Most attributes read from one signer.
const ATTRIBUTES_MAX: usize = 64;

/// How a signer names its certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignerId<'a> {
    /// By issuer and serial number.
    IssuerAndSerial {
        /// The issuer of the certificate.
        issuer: Name<'a>,
        /// The serial number, as the content of its `INTEGER`.
        serial: &'a [u8],
    },
    /// By subject key identifier.
    SubjectKeyId(&'a [u8]),
}

/// One signer of a container.
#[derive(Debug, Clone)]
pub struct SignerInfo<'a> {
    /// Which certificate signed.
    pub id: SignerId<'a>,
    /// The hash of the content.
    pub digest_algorithm: AlgorithmIdentifier<'a>,
    /// The signed attributes as encoded (with their `[0]` tag), when
    /// present.
    pub signed_attributes: Option<&'a [u8]>,
    /// How the signature was made.
    pub signature_algorithm: AlgorithmIdentifier<'a>,
    /// The signature.
    pub signature: &'a [u8],
    /// The content type attribute.
    pub content_type: Option<&'a [u8]>,
    /// The message digest attribute: the hash of the content.
    pub message_digest: Option<&'a [u8]>,
    /// The signing time attribute (the signer's own claim), seconds since
    /// 1970.
    pub signing_time: Option<i64>,
    /// The hash of the signer's certificate from the signing certificate
    /// attribute (ESS, which `CAdES` requires), with its hash function.
    pub signing_certificate: Option<(HashAlgorithm, &'a [u8])>,
    /// The signature timestamp among the unsigned attributes, as encoded.
    pub timestamp_token: Option<&'a [u8]>,
    /// Adobe's revocation information among the signed attributes, as
    /// encoded.
    pub revocation_archive: Option<&'a [u8]>,
}

/// A parsed `SignedData`.
#[derive(Debug, Clone)]
pub struct SignedData<'a> {
    /// Type of the signed content, encoded.
    pub content_type: &'a [u8],
    /// The signed content, when the container carries it.
    pub content: Option<std::borrow::Cow<'a, [u8]>>,
    /// The certificates in the container.
    pub certificates: Vec<Certificate<'a>>,
    /// The revocation lists in the container, each as encoded.
    pub crls: Vec<&'a [u8]>,
    /// The signers.
    pub signers: Vec<SignerInfo<'a>>,
}

/// What a signer's signature was found to be.
#[derive(Debug, Clone)]
pub struct VerifiedSigner<'s, 'a> {
    /// The certificate whose key made the signature.
    pub certificate: &'s Certificate<'a>,
    /// The hash of the content.
    pub digest: HashAlgorithm,
    /// How the signature was made.
    pub scheme: SignatureScheme,
}

impl<'a> SignedData<'a> {
    /// Reads a `ContentInfo` that holds `SignedData`. Bytes after it (the
    /// zero padding of a PDF signature) are ignored.
    ///
    /// # Errors
    /// [`SignError::Der`] when the bytes cannot be read;
    /// [`SignError::Unsupported`] when the content is not `SignedData`;
    /// [`SignError::TooLarge`] past the limits of this module.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, SignError> {
        let mut info = Reader::new(bytes).sequence()?;
        if info.expect(tag::OID)?.oid()? != oid::SIGNED_DATA {
            return Err(SignError::Unsupported("content that is not SignedData"));
        }
        let wrapper = info.optional_context(0).ok_or(SignError::Der)?;
        let mut data = info.enter(&wrapper)?.sequence()?;
        let _version = data.expect(tag::INTEGER)?;
        let _digest_algorithms = data.expect(tag::SET)?;

        let mut encapsulated = data.sequence()?;
        let content_type = encapsulated.expect(tag::OID)?.oid()?;
        let content = match encapsulated.optional_context(0) {
            // Explicitly tagged OCTET STRING. PKCS #7 allowed other types
            // here; then the content bytes are what is signed.
            Some(wrapper) => {
                let inner = encapsulated.enter(&wrapper)?.next()?;
                Some(if inner.is(tag::OCTET_STRING) {
                    inner.octet_string()?
                } else {
                    std::borrow::Cow::Borrowed(inner.content)
                })
            }
            None => None,
        };

        let mut certificates = Vec::new();
        if let Some(set) = data.optional_context(0) {
            let mut choices = data.enter(&set)?;
            while !choices.is_empty() {
                let choice = choices.peek().ok_or(SignError::Der)?;
                if choice.is(tag::SEQUENCE) {
                    if certificates.len() >= CERTIFICATES_MAX {
                        return Err(SignError::TooLarge("certificates in a signature"));
                    }
                    // One certificate that cannot be read does not spoil
                    // the others.
                    if let Ok(certificate) = Certificate::parse(choice.raw) {
                        certificates.push(certificate);
                    }
                }
                choices.next()?;
            }
        }
        let mut crls = Vec::new();
        if let Some(set) = data.optional_context(1) {
            let mut choices = data.enter(&set)?;
            while !choices.is_empty() {
                let choice = choices.next()?;
                if choice.is(tag::SEQUENCE) && crls.len() < CERTIFICATES_MAX {
                    crls.push(choice.raw);
                }
            }
        }

        let mut signers = Vec::new();
        let mut infos = data.set()?;
        while !infos.is_empty() {
            if signers.len() >= SIGNERS_MAX {
                return Err(SignError::TooLarge("signers in a signature"));
            }
            signers.push(SignerInfo::read(&mut infos)?);
        }
        Ok(Self {
            content_type,
            content,
            certificates,
            crls,
            signers,
        })
    }

    /// The certificate that `signer` names, if the container holds it.
    #[must_use]
    pub fn signer_certificate(&self, signer: &SignerInfo<'_>) -> Option<&Certificate<'a>> {
        find_certificate(&self.certificates, &signer.id)
    }

    /// Checks one signer: that its certificate is `certificate`'s key, that
    /// the signed attributes name the content, and that the signature
    /// holds. `content_digest` gives the hash of the signed content for the
    /// function it is asked for (for a PDF, the hash over the byte range).
    ///
    /// This says nothing about whether the certificate is to be trusted;
    /// that is [`crate::chain`].
    ///
    /// # Errors
    /// The first check that fails: [`SignError::DigestMismatch`] when the
    /// content is not what was signed, [`SignError::SignatureInvalid`] when
    /// the signature does not hold, and [`SignError::Malformed`],
    /// [`SignError::Unsupported`] or [`SignError::SigningCertificateMismatch`]
    /// for the rest.
    pub fn verify_signer<'s>(
        &self,
        signer: &SignerInfo<'_>,
        certificate: &'s Certificate<'a>,
        content_digest: &mut dyn FnMut(HashAlgorithm) -> Vec<u8>,
    ) -> Result<VerifiedSigner<'s, 'a>, SignError> {
        let digest = signer.digest_algorithm.digest()?;
        let scheme = SignatureScheme::from_identifier(&signer.signature_algorithm, Some(digest))?;
        let key = certificate.public_key.as_ref().map_err(Clone::clone)?;
        let actual = content_digest(digest);

        if let Some(attributes) = signer.signed_attributes {
            if signer
                .content_type
                .is_some_and(|kind| kind != self.content_type)
            {
                return Err(SignError::Malformed("content type attribute"));
            }
            let claimed = signer
                .message_digest
                .ok_or(SignError::Malformed("signature without a message digest"))?;
            if claimed != actual.as_slice() {
                return Err(SignError::DigestMismatch);
            }
            if let Some((hash, expected)) = signer.signing_certificate
                && hash.digest(certificate.raw) != expected
            {
                return Err(SignError::SigningCertificateMismatch);
            }
            // The signature is over the attributes as a SET OF, not with
            // the [0] tag they carry in the container.
            let mut message = attributes.to_vec();
            if let Some(first) = message.first_mut() {
                *first = 0x31;
            }
            if !key.verify(&scheme, &message, signer.signature) {
                return Err(SignError::SignatureInvalid);
            }
        } else {
            // Without attributes the signature is over the content itself.
            let holds = match (&self.content, scheme.hash()) {
                (Some(content), _) => key.verify(&scheme, content, signer.signature),
                (None, Some(_)) => key.verify_digest(&scheme, &actual, signer.signature),
                (None, None) => {
                    return Err(SignError::Unsupported(
                        "EdDSA over detached content without signed attributes",
                    ));
                }
            };
            if !holds {
                return Err(SignError::SignatureInvalid);
            }
        }
        Ok(VerifiedSigner {
            certificate,
            digest,
            scheme,
        })
    }
}

/// The certificate among `certificates` that `id` names.
#[must_use]
pub fn find_certificate<'s, 'a>(
    certificates: &'s [Certificate<'a>],
    id: &SignerId<'_>,
) -> Option<&'s Certificate<'a>> {
    certificates.iter().find(|certificate| match id {
        SignerId::IssuerAndSerial { issuer, serial } => {
            certificate.serial == *serial && certificate.issuer.matches(issuer)
        }
        SignerId::SubjectKeyId(id) => certificate.subject_key_id == Some(*id),
    })
}

impl<'a> SignerInfo<'a> {
    fn read(reader: &mut Reader<'a>) -> Result<Self, SignError> {
        let mut fields = reader.sequence()?;
        let _version = fields.expect(tag::INTEGER)?;
        let id = if let Some(key_id) = fields.optional_context(0) {
            SignerId::SubjectKeyId(key_id.content)
        } else {
            let mut pair = fields.sequence()?;
            let issuer = Name {
                raw: pair.expect(tag::SEQUENCE)?.raw,
            };
            let serial = pair.expect(tag::INTEGER)?.content;
            SignerId::IssuerAndSerial { issuer, serial }
        };
        let digest_algorithm = AlgorithmIdentifier::read(&mut fields)?;
        let signed = fields.optional_context(0);
        let signature_algorithm = AlgorithmIdentifier::read(&mut fields)?;
        let signature = fields.expect(tag::OCTET_STRING)?;
        if signature.constructed {
            return Err(SignError::Der);
        }
        let unsigned = fields.optional_context(1);

        let mut signer = Self {
            id,
            digest_algorithm,
            signed_attributes: signed.map(|value| value.raw),
            signature_algorithm,
            signature: signature.content,
            content_type: None,
            message_digest: None,
            signing_time: None,
            signing_certificate: None,
            timestamp_token: None,
            revocation_archive: None,
        };
        if let Some(signed) = signed {
            for_each_attribute(&fields, &signed, |kind, value| {
                match kind {
                    oid::CONTENT_TYPE => signer.content_type = Some(value.oid()?),
                    oid::MESSAGE_DIGEST => {
                        if !value.is(tag::OCTET_STRING) || value.constructed {
                            return Err(SignError::Der);
                        }
                        signer.message_digest = Some(value.content);
                    }
                    oid::SIGNING_TIME => signer.signing_time = value.time().ok(),
                    oid::SIGNING_CERTIFICATE => {
                        signer.signing_certificate =
                            Some((HashAlgorithm::Sha1, ess_certificate_hash(value, false)?.1));
                    }
                    oid::SIGNING_CERTIFICATE_V2 => {
                        let (hash, value) = ess_certificate_hash(value, true)?;
                        signer.signing_certificate = Some((hash, value));
                    }
                    oid::ADBE_REVOCATION_INFO_ARCHIVAL => {
                        signer.revocation_archive = Some(value.raw);
                    }
                    _ => {}
                }
                Ok(())
            })?;
        }
        if let Some(unsigned) = unsigned {
            for_each_attribute(&fields, &unsigned, |kind, value| {
                if kind == oid::TIME_STAMP_TOKEN && signer.timestamp_token.is_none() {
                    signer.timestamp_token = Some(value.raw);
                }
                Ok(())
            })?;
        }
        Ok(signer)
    }
}

/// Calls `visit` with the type and the first value of every attribute.
fn for_each_attribute<'a>(
    parent: &Reader<'a>,
    set: &Value<'a>,
    mut visit: impl FnMut(&'a [u8], &Value<'a>) -> Result<(), SignError>,
) -> Result<(), SignError> {
    let mut attributes = parent.enter(set)?;
    let mut count = 0;
    while !attributes.is_empty() {
        count += 1;
        if count > ATTRIBUTES_MAX {
            return Err(SignError::TooLarge("attributes of a signer"));
        }
        let mut attribute = attributes.sequence()?;
        let kind = attribute.expect(tag::OID)?.oid()?;
        let mut values = attribute.set()?;
        if values.is_empty() {
            continue;
        }
        let value = values.next()?;
        visit(kind, &value)?;
    }
    Ok(())
}

/// The hash of the first certificate in an ESS `SigningCertificate` or
/// `SigningCertificateV2` (RFC 5035), with the hash function of the latter.
fn ess_certificate_hash<'a>(
    value: &Value<'a>,
    v2: bool,
) -> Result<(HashAlgorithm, &'a [u8]), SignError> {
    if !value.is(tag::SEQUENCE) {
        return Err(SignError::Der);
    }
    // SigningCertificate ::= SEQUENCE { certs SEQUENCE OF ESSCertID, … }
    let mut certificate_id = value.reader()?.sequence()?.sequence()?;
    let mut hash = if v2 {
        HashAlgorithm::Sha256
    } else {
        HashAlgorithm::Sha1
    };
    if v2
        && let Some(next) = certificate_id.peek()
        && next.is(tag::SEQUENCE)
    {
        hash = AlgorithmIdentifier::read(&mut certificate_id)?.digest()?;
    }
    let digest = certificate_id.expect(tag::OCTET_STRING)?;
    if digest.constructed || digest.class != Class::Universal {
        return Err(SignError::Der);
    }
    Ok((hash, digest.content))
}
