//! Revocation: certificate revocation lists (RFC 5280 §5) and OCSP
//! responses (RFC 6960), read and checked, and the verdict they give on a
//! certificate.
//!
//! Nothing is fetched. The lists and responses come from the signature,
//! from the document, or from the caller, who can fetch them from the
//! addresses a certificate names ([`Certificate::crl_urls`],
//! [`Certificate::ocsp_urls`]).

use pdfc_crypto::hash::HashAlgorithm;

use crate::algorithm::{AlgorithmIdentifier, SignatureScheme};
use crate::der::{Class, Reader, Value, tag};
use crate::x509::{Certificate, Name, key_usage};
use crate::{SignError, oid};

/// Most single responses read from one OCSP response.
const RESPONSES_MAX: usize = 256;
/// Most certificates read from one OCSP response.
const RESPONDER_CERTIFICATES_MAX: usize = 16;

/// What revocation information says about one certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RevocationStatus {
    /// A list or response that holds for the time asked about says the
    /// certificate was not revoked.
    Good,
    /// The certificate was revoked at this time (seconds since 1970), at
    /// or before the time asked about.
    Revoked {
        /// When it was revoked.
        time: i64,
    },
    /// Nothing usable says either way: no list or response for this
    /// certificate, none whose signature holds, or none that covers the
    /// time asked about.
    Unknown,
}

/// A certificate revocation list.
#[derive(Debug, Clone)]
pub struct Crl<'a> {
    /// The part the issuer signed, as encoded.
    pub tbs: &'a [u8],
    /// Who issued the list.
    pub issuer: Name<'a>,
    /// When the list was issued, seconds since 1970.
    pub this_update: i64,
    /// When the next list is due.
    pub next_update: Option<i64>,
    /// How the issuer signed the list.
    pub signature_algorithm: AlgorithmIdentifier<'a>,
    /// The issuer's signature.
    pub signature: &'a [u8],
    /// Whether the list has a critical extension that this crate does not
    /// act on (a delta list, an indirect list, a partitioned list). Such a
    /// list is not used.
    pub unhandled_critical: bool,
    /// The entries, still encoded.
    revoked: Option<Value<'a>>,
}

impl<'a> Crl<'a> {
    /// Reads a list.
    ///
    /// # Errors
    /// [`SignError::Der`] when the bytes are not a revocation list.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, SignError> {
        let mut outer = Reader::new(bytes).sequence()?;
        let tbs = outer.expect(tag::SEQUENCE)?;
        let signature_algorithm = AlgorithmIdentifier::read(&mut outer)?;
        let signature = outer.expect(tag::BIT_STRING)?.bit_string()?;

        let mut fields = tbs.reader()?;
        fields.optional(tag::INTEGER);
        let _inner_algorithm = AlgorithmIdentifier::read(&mut fields)?;
        let issuer = Name {
            raw: fields.expect(tag::SEQUENCE)?.raw,
        };
        let this_update = fields.next()?.time()?;
        let next_update = match fields.peek() {
            Some(value) if value.is(tag::UTC_TIME) || value.is(tag::GENERALIZED_TIME) => {
                Some(fields.next()?.time()?)
            }
            _ => None,
        };
        let revoked = fields.optional(tag::SEQUENCE);
        let mut unhandled_critical = false;
        if let Some(wrapper) = fields.optional_context(0) {
            let mut extensions = fields.enter(&wrapper)?.sequence()?;
            while !extensions.is_empty() {
                let mut extension = extensions.sequence()?;
                let kind = extension.expect(tag::OID)?.oid()?;
                let critical = match extension.optional(tag::BOOLEAN) {
                    Some(flag) => flag.boolean()?,
                    None => false,
                };
                // The list number and the issuer's key identifier need no
                // action. A partitioned, indirect or delta list would.
                let harmless = kind == oid::CRL_NUMBER || kind == oid::AUTHORITY_KEY_IDENTIFIER;
                if critical && !harmless {
                    unhandled_critical = true;
                }
            }
        }
        Ok(Self {
            tbs: tbs.raw,
            issuer,
            this_update,
            next_update,
            signature_algorithm,
            signature,
            unhandled_critical,
            revoked,
        })
    }

    /// When the certificate with this serial number (the content of its
    /// `INTEGER`) was revoked according to the list; `None` when it is not
    /// on it.
    #[must_use]
    pub fn revocation_time(&self, serial: &[u8]) -> Option<i64> {
        let mut entries = self.revoked.as_ref()?.reader().ok()?;
        while !entries.is_empty() {
            let mut entry = entries.sequence().ok()?;
            let listed = entry.expect(tag::INTEGER).ok()?;
            if listed.content == serial {
                return entry.next().ok()?.time().ok();
            }
        }
        None
    }

    /// Whether `issuer` issued this list: the names match, the key may
    /// sign lists, and the signature holds.
    #[must_use]
    pub fn is_issued_by(&self, issuer: &Certificate<'_>) -> bool {
        if !self.issuer.matches(&issuer.subject)
            || issuer
                .key_usage
                .is_some_and(|usage| usage & key_usage::CRL_SIGN == 0)
        {
            return false;
        }
        let (Ok(key), Ok(scheme)) = (
            &issuer.public_key,
            SignatureScheme::from_identifier(&self.signature_algorithm, None),
        ) else {
            return false;
        };
        key.verify(&scheme, self.tbs, self.signature)
    }
}

/// What one OCSP response says about one certificate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SingleResponse<'a> {
    /// The hash function of the two hashes.
    pub hash: HashAlgorithm,
    /// Hash of the issuer's name.
    pub issuer_name_hash: &'a [u8],
    /// Hash of the issuer's key.
    pub issuer_key_hash: &'a [u8],
    /// Serial number of the certificate, as the content of its `INTEGER`.
    pub serial: &'a [u8],
    /// `Some(time)` when revoked, `None` when good.
    pub revoked_at: Option<i64>,
    /// Whether the responder does not know the certificate.
    pub unknown: bool,
    /// When this status was known to be correct.
    pub this_update: i64,
    /// When newer information is due.
    pub next_update: Option<i64>,
}

/// An OCSP response with a successful status.
#[derive(Debug, Clone)]
pub struct OcspResponse<'a> {
    /// The part the responder signed, as encoded.
    pub tbs: &'a [u8],
    /// The responder by name, when it names itself so.
    pub responder_name: Option<Name<'a>>,
    /// The responder by the SHA-1 hash of its key, when it names itself so.
    pub responder_key_hash: Option<&'a [u8]>,
    /// When the response was signed.
    pub produced_at: i64,
    /// The statuses.
    pub responses: Vec<SingleResponse<'a>>,
    /// How the responder signed.
    pub signature_algorithm: AlgorithmIdentifier<'a>,
    /// The responder's signature.
    pub signature: &'a [u8],
    /// The certificates the responder sent along.
    pub certificates: Vec<Certificate<'a>>,
}

impl<'a> OcspResponse<'a> {
    /// Reads an `OCSPResponse`, or a bare `BasicOCSPResponse` as some
    /// signatures embed it.
    ///
    /// # Errors
    /// [`SignError::Der`] when the bytes are neither;
    /// [`SignError::Malformed`] for a response that reports an error
    /// instead of a status; [`SignError::Unsupported`] for a response type
    /// other than the basic one.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, SignError> {
        let mut outer = Reader::new(bytes).sequence()?;
        let mut basic_reader = match outer.peek() {
            Some(status) if status.is(tag::ENUMERATED) => {
                if outer.next()?.small()? != 0 {
                    return Err(SignError::Malformed("OCSP response that reports an error"));
                }
                let wrapper = outer.optional_context(0).ok_or(SignError::Der)?;
                let mut response_bytes = outer.enter(&wrapper)?.sequence()?;
                if response_bytes.expect(tag::OID)?.oid()? != oid::OCSP_BASIC {
                    return Err(SignError::Unsupported("OCSP response type"));
                }
                let basic = response_bytes.expect(tag::OCTET_STRING)?;
                if basic.constructed {
                    return Err(SignError::Der);
                }
                Reader::new(basic.content).sequence()?
            }
            _ => outer,
        };
        let tbs = basic_reader.expect(tag::SEQUENCE)?;
        let signature_algorithm = AlgorithmIdentifier::read(&mut basic_reader)?;
        let signature = basic_reader.expect(tag::BIT_STRING)?.bit_string()?;
        let mut certificates = Vec::new();
        if let Some(wrapper) = basic_reader.optional_context(0) {
            let mut list = basic_reader.enter(&wrapper)?.sequence()?;
            while !list.is_empty() && certificates.len() < RESPONDER_CERTIFICATES_MAX {
                let value = list.next()?;
                if let Ok(certificate) = Certificate::parse(value.raw) {
                    certificates.push(certificate);
                }
            }
        }

        let mut data = tbs.reader()?;
        data.optional_context(0);
        let responder = data.next()?;
        let (mut responder_name, mut responder_key_hash) = (None, None);
        match (responder.class, responder.number) {
            (Class::Context, 1) => {
                responder_name = Some(Name {
                    raw: data.enter(&responder)?.expect(tag::SEQUENCE)?.raw,
                });
            }
            (Class::Context, 2) => {
                responder_key_hash =
                    Some(data.enter(&responder)?.expect(tag::OCTET_STRING)?.content);
            }
            _ => return Err(SignError::Der),
        }
        let produced_at = data.expect(tag::GENERALIZED_TIME)?.time()?;
        let mut list = data.sequence()?;
        let mut responses = Vec::new();
        while !list.is_empty() {
            if responses.len() >= RESPONSES_MAX {
                return Err(SignError::TooLarge("statuses in an OCSP response"));
            }
            let mut single = list.sequence()?;
            let mut id = single.sequence()?;
            let hash = AlgorithmIdentifier::read(&mut id)?.digest()?;
            let issuer_name_hash = id.expect(tag::OCTET_STRING)?.content;
            let issuer_key_hash = id.expect(tag::OCTET_STRING)?.content;
            let serial = id.expect(tag::INTEGER)?.content;
            let status = single.next()?;
            let (revoked_at, unknown) = match (status.class, status.number) {
                (Class::Context, 0) => (None, false),
                (Class::Context, 1) => {
                    // RevokedInfo, implicitly tagged: the time comes first.
                    let time = Reader::new(status.content)
                        .expect(tag::GENERALIZED_TIME)?
                        .time()?;
                    (Some(time), false)
                }
                (Class::Context, 2) => (None, true),
                _ => return Err(SignError::Der),
            };
            let this_update = single.expect(tag::GENERALIZED_TIME)?.time()?;
            let next_update = match single.optional_context(0) {
                Some(wrapper) => Some(
                    single
                        .enter(&wrapper)?
                        .expect(tag::GENERALIZED_TIME)?
                        .time()?,
                ),
                None => None,
            };
            responses.push(SingleResponse {
                hash,
                issuer_name_hash,
                issuer_key_hash,
                serial,
                revoked_at,
                unknown,
                this_update,
                next_update,
            });
        }
        Ok(Self {
            tbs: tbs.raw,
            responder_name,
            responder_key_hash,
            produced_at,
            responses,
            signature_algorithm,
            signature,
            certificates,
        })
    }

    /// Whether the response is signed by `issuer` itself, or by a
    /// responder that `issuer` certified for OCSP signing and sent along
    /// (RFC 6960 §4.2.2.2). A delegated responder's certificate must have
    /// been valid when the response was produced.
    #[must_use]
    pub fn is_authorized_by(&self, issuer: &Certificate<'_>) -> bool {
        let Ok(scheme) = SignatureScheme::from_identifier(&self.signature_algorithm, None) else {
            return false;
        };
        let signed_by = |certificate: &Certificate<'_>| {
            certificate
                .public_key
                .as_ref()
                .is_ok_and(|key| key.verify(&scheme, self.tbs, self.signature))
        };
        if signed_by(issuer) {
            return true;
        }
        self.certificates.iter().any(|responder| {
            responder.ext_key_usage.is_some()
                && responder.allows_purpose(oid::KP_OCSP_SIGNING)
                && responder.issuer.matches(&issuer.subject)
                && responder.is_valid_at(self.produced_at)
                && responder.is_signed_by(issuer)
                && signed_by(responder)
        })
    }

    /// The status this response holds for `certificate` issued by
    /// `issuer`, if any.
    #[must_use]
    pub fn status_of(
        &self,
        certificate: &Certificate<'_>,
        issuer: &Certificate<'_>,
    ) -> Option<&SingleResponse<'a>> {
        self.responses.iter().find(|single| {
            single.serial == certificate.serial
                && single.hash.digest(issuer.subject.raw) == single.issuer_name_hash
                && single.hash.digest(issuer.key_bytes) == single.issuer_key_hash
        })
    }
}

/// The verdict of the given lists and responses on `certificate`, issued
/// by `issuer`, for the time `at` (seconds since 1970; `None` asks about
/// any time, so that any revocation counts).
///
/// A list or response is used only if `issuer` signed it or authorized its
/// signer. It says "good" for `at` when it was issued at or after `at`
/// (whatever was revoked by then would be on it), or when `at` falls
/// between its issue and the time its successor is due.
#[must_use]
pub fn status(
    certificate: &Certificate<'_>,
    issuer: &Certificate<'_>,
    crls: &[Crl<'_>],
    responses: &[OcspResponse<'_>],
    at: Option<i64>,
) -> RevocationStatus {
    let covers = |this_update: i64, next_update: Option<i64>| match at {
        Some(at) => this_update >= at || next_update.is_some_and(|next| at <= next),
        None => true,
    };
    let counts = |revoked_at: i64| at.is_none_or(|at| revoked_at <= at);
    let mut good = false;
    for response in responses {
        let Some(single) = response.status_of(certificate, issuer) else {
            continue;
        };
        if single.unknown || !response.is_authorized_by(issuer) {
            continue;
        }
        match single.revoked_at {
            Some(time) if counts(time) => return RevocationStatus::Revoked { time },
            // Revoked, but after the time asked about: good at that time.
            Some(_) => good = true,
            None => good |= covers(single.this_update, single.next_update),
        }
    }
    for crl in crls {
        if crl.unhandled_critical || !crl.is_issued_by(issuer) {
            continue;
        }
        match crl.revocation_time(certificate.serial) {
            Some(time) if counts(time) => return RevocationStatus::Revoked { time },
            Some(_) => good = true,
            None => good |= covers(crl.this_update, crl.next_update),
        }
    }
    if good {
        RevocationStatus::Good
    } else {
        RevocationStatus::Unknown
    }
}

/// Encoded revocation lists and encoded OCSP responses, in that order.
pub type Archive<'a> = (Vec<&'a [u8]>, Vec<&'a [u8]>);

/// The lists and responses of Adobe's revocation information attribute
/// (`adbe-revocationInfoArchival`), each as encoded.
///
/// # Errors
/// [`SignError::Der`] when the attribute cannot be read.
pub fn adobe_archive(attribute: &[u8]) -> Result<Archive<'_>, SignError> {
    let mut fields = Reader::new(attribute).sequence()?;
    let (mut crls, mut responses) = (Vec::new(), Vec::new());
    for (number, out) in [(0, &mut crls), (1, &mut responses)] {
        if let Some(wrapper) = fields.optional_context(number) {
            let mut list = fields.enter(&wrapper)?.sequence()?;
            while !list.is_empty() && out.len() < RESPONSES_MAX {
                out.push(list.next()?.raw);
            }
        }
    }
    Ok((crls, responses))
}
