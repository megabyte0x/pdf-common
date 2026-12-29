//! Timestamp tokens (RFC 3161): a time authority's signature over the hash
//! of something, here the signature of a PDF or a whole revision of it.

use pdfc_crypto::hash::HashAlgorithm;

use crate::algorithm::AlgorithmIdentifier;
use crate::cms::{SignedData, VerifiedSigner};
use crate::der::{Reader, tag};
use crate::{SignError, oid};

/// A parsed timestamp token.
#[derive(Debug, Clone)]
pub struct Timestamp<'a> {
    /// The container that carries the token.
    pub signed_data: SignedData<'a>,
    /// The hash function of the imprint.
    pub imprint_algorithm: HashAlgorithm,
    /// The hash of what was stamped.
    pub imprint: Vec<u8>,
    /// The time the authority vouches for, seconds since 1970.
    pub time: i64,
    /// The authority's policy, encoded.
    pub policy: Vec<u8>,
}

impl<'a> Timestamp<'a> {
    /// Reads a token (a `ContentInfo` holding `SignedData` over a
    /// `TSTInfo`).
    ///
    /// # Errors
    /// [`SignError::Der`] or [`SignError::Malformed`] when it is not a
    /// timestamp token; [`SignError::Unsupported`] for an unknown hash.
    pub fn parse(token: &'a [u8]) -> Result<Self, SignError> {
        let signed_data = SignedData::parse(token)?;
        if signed_data.content_type != oid::TST_INFO {
            return Err(SignError::Malformed("timestamp without TSTInfo"));
        }
        let content = signed_data
            .content
            .as_deref()
            .ok_or(SignError::Malformed("timestamp without content"))?;
        let mut info = Reader::new(content).sequence()?;
        let _version = info.expect(tag::INTEGER)?;
        let policy = info.expect(tag::OID)?.oid()?.to_vec();
        let mut imprint = info.sequence()?;
        let imprint_algorithm = AlgorithmIdentifier::read(&mut imprint)?.digest()?;
        let hashed = imprint
            .expect(tag::OCTET_STRING)?
            .octet_string()?
            .into_owned();
        let _serial = info.expect(tag::INTEGER)?;
        let time = info.expect(tag::GENERALIZED_TIME)?.time()?;
        Ok(Self {
            signed_data,
            imprint_algorithm,
            imprint: hashed,
            time,
            policy,
        })
    }

    /// Checks the token: that it stamps what `stamped` hashes to, that the
    /// authority's signature holds, and that the authority's certificate
    /// is one for timestamping. Whether that certificate is trusted is
    /// [`crate::chain`].
    ///
    /// # Errors
    /// [`SignError::DigestMismatch`] when the token stamps something else,
    /// and the errors of [`SignedData::verify_signer`].
    pub fn verify<'s>(
        &'s self,
        stamped: &mut dyn FnMut(HashAlgorithm) -> Vec<u8>,
    ) -> Result<VerifiedSigner<'s, 'a>, SignError> {
        if stamped(self.imprint_algorithm) != self.imprint {
            return Err(SignError::DigestMismatch);
        }
        let [signer] = self.signed_data.signers.as_slice() else {
            return Err(SignError::Malformed("timestamp with other than one signer"));
        };
        let certificate = self
            .signed_data
            .signer_certificate(signer)
            .ok_or(SignError::SignerCertificateMissing)?;
        // RFC 3161 §2.3: the certificate is for timestamping and nothing
        // else.
        if certificate.ext_key_usage.is_none() || !certificate.allows_purpose(oid::KP_TIME_STAMPING)
        {
            return Err(SignError::Malformed(
                "timestamp signed by a certificate not for timestamping",
            ));
        }
        let content = self.signed_data.content.as_deref().unwrap_or_default();
        self.signed_data
            .verify_signer(signer, certificate, &mut |hash| hash.digest(content))
    }
}
