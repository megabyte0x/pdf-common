//! X.509 certificates (RFC 5280): reading one, and checking the signature
//! its issuer put on it.

use crate::algorithm::{AlgorithmIdentifier, PublicKey, SignatureScheme};
use crate::der::{Class, Reader, Value, oid_to_string, tag};
use crate::{SignError, oid};

/// Most attributes read from one name.
const NAME_ATTRIBUTES_MAX: usize = 64;
/// Most extensions read from one certificate.
const EXTENSIONS_MAX: usize = 64;
/// Most addresses kept from one extension.
const ADDRESSES_MAX: usize = 16;

/// Bits of the key usage extension, as [`Certificate::key_usage`] holds
/// them.
pub mod key_usage {
    #![allow(missing_docs)]
    pub const DIGITAL_SIGNATURE: u32 = 1 << 0;
    pub const NON_REPUDIATION: u32 = 1 << 1;
    pub const KEY_CERT_SIGN: u32 = 1 << 5;
    pub const CRL_SIGN: u32 = 1 << 6;
}

/// A distinguished name, kept as the bytes it was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Name<'a> {
    /// The encoded name, tag and length included.
    pub raw: &'a [u8],
}

impl<'a> Name<'a> {
    /// The attributes in order: encoded type and text. Values that are not
    /// text are skipped.
    #[must_use]
    pub fn attributes(&self) -> Vec<(&'a [u8], String)> {
        let mut out = Vec::new();
        let Ok(mut sets) = Reader::new(self.raw).sequence() else {
            return out;
        };
        while let Ok(set) = sets.set() {
            let mut set = set;
            while let Ok(mut pair) = set.sequence() {
                if out.len() >= NAME_ATTRIBUTES_MAX {
                    return out;
                }
                let (Ok(kind), Ok(value)) = (pair.expect(tag::OID), pair.next()) else {
                    continue;
                };
                if let (Ok(kind), Ok(text)) = (kind.oid(), value.text()) {
                    out.push((kind, text));
                }
            }
        }
        out
    }

    /// The first attribute of the given type, such as [`oid::COMMON_NAME`].
    #[must_use]
    pub fn get(&self, kind: &[u8]) -> Option<String> {
        self.attributes()
            .into_iter()
            .find(|(attribute, _)| *attribute == kind)
            .map(|(_, text)| text)
    }

    /// The common name, or failing that the organization.
    #[must_use]
    pub fn display_name(&self) -> Option<String> {
        self.get(oid::COMMON_NAME)
            .or_else(|| self.get(oid::ORGANIZATION))
    }

    /// Whether two names are the same: the same bytes, or the same
    /// attributes once case and runs of spaces are evened out (the
    /// comparison of RFC 5280 §7.1, without its Unicode preparation).
    #[must_use]
    pub fn matches(&self, other: &Name<'_>) -> bool {
        if self.raw == other.raw {
            return true;
        }
        let normalize = |name: &Name<'_>| -> Vec<(Vec<u8>, String)> {
            name.attributes()
                .into_iter()
                .map(|(kind, text)| {
                    let folded = text
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ")
                        .to_lowercase();
                    (kind.to_vec(), folded)
                })
                .collect()
        };
        let (mine, theirs) = (normalize(self), normalize(other));
        !mine.is_empty() && mine == theirs
    }
}

impl std::fmt::Display for Name<'_> {
    /// `CN=…, O=…, C=…` in the order of the certificate.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (index, (kind, text)) in self.attributes().iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            let label = match *kind {
                oid::COMMON_NAME => "CN".to_owned(),
                oid::ORGANIZATION => "O".to_owned(),
                oid::ORGANIZATIONAL_UNIT => "OU".to_owned(),
                oid::COUNTRY => "C".to_owned(),
                oid::LOCALITY => "L".to_owned(),
                oid::STATE => "ST".to_owned(),
                oid::EMAIL_ADDRESS => "E".to_owned(),
                oid::SERIAL_NUMBER => "SERIALNUMBER".to_owned(),
                other => oid_to_string(other),
            };
            write!(f, "{label}={text}")?;
        }
        Ok(())
    }
}

/// A certificate, borrowing from the bytes it was read from.
#[derive(Debug, Clone)]
pub struct Certificate<'a> {
    /// The whole certificate as encoded.
    pub raw: &'a [u8],
    /// The part the issuer signed (`tbsCertificate`), as encoded.
    pub tbs: &'a [u8],
    /// The serial number as the content bytes of its `INTEGER`.
    pub serial: &'a [u8],
    /// Who issued it.
    pub issuer: Name<'a>,
    /// Whom it names.
    pub subject: Name<'a>,
    /// Start of its validity, seconds since 1970.
    pub not_before: i64,
    /// End of its validity, seconds since 1970.
    pub not_after: i64,
    /// The `SubjectPublicKeyInfo` as encoded.
    pub spki: &'a [u8],
    /// The key bytes inside the `SubjectPublicKeyInfo` (what OCSP hashes).
    pub key_bytes: &'a [u8],
    /// The public key, or why it cannot be used.
    pub public_key: Result<PublicKey, SignError>,
    /// How the issuer signed it.
    pub signature_algorithm: AlgorithmIdentifier<'a>,
    /// The issuer's signature.
    pub signature: &'a [u8],
    /// `Some(true)` for a certificate authority, `Some(false)` for an end
    /// entity, `None` without the basic constraints extension.
    pub is_ca: Option<bool>,
    /// How many further authorities may follow this one.
    pub path_len: Option<u32>,
    /// The key usage bits ([`key_usage`]), when the extension is present.
    pub key_usage: Option<u32>,
    /// The extended key usages, encoded, when the extension is present.
    pub ext_key_usage: Option<Vec<&'a [u8]>>,
    /// The subject key identifier.
    pub subject_key_id: Option<&'a [u8]>,
    /// The key identifier of the issuer.
    pub authority_key_id: Option<&'a [u8]>,
    /// Addresses of OCSP responders.
    pub ocsp_urls: Vec<String>,
    /// Addresses of revocation lists.
    pub crl_urls: Vec<String>,
    /// Whether the certificate asks not to be checked for revocation
    /// (`id-pkix-ocsp-nocheck`, for OCSP responders).
    pub ocsp_no_check: bool,
    /// The first critical extension that this crate does not act on, in
    /// dotted form. A path with such a certificate is not valid.
    pub unhandled_critical: Option<String>,
}

impl<'a> Certificate<'a> {
    /// Reads a certificate from the start of `bytes`.
    ///
    /// # Errors
    /// [`SignError::Der`] when the bytes are not a certificate. A key or an
    /// algorithm that is not supported is not an error here; it shows when
    /// the key is used.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, SignError> {
        Self::read(&mut Reader::new(bytes))
    }

    /// Reads the next value of `reader` as a certificate.
    ///
    /// # Errors
    /// As [`Certificate::parse`].
    pub fn read(reader: &mut Reader<'a>) -> Result<Self, SignError> {
        let whole = reader.expect(tag::SEQUENCE)?;
        let mut outer = whole.reader()?;
        let tbs = outer.expect(tag::SEQUENCE)?;
        let signature_algorithm = AlgorithmIdentifier::read(&mut outer)?;
        let signature = outer.expect(tag::BIT_STRING)?.bit_string()?;

        let mut fields = tbs.reader()?;
        if let Some(version) = fields.optional_context(0) {
            // v1 is 0, v3 is 2.
            if fields.enter(&version)?.expect(tag::INTEGER)?.small()? > 2 {
                return Err(SignError::Malformed("certificate version"));
            }
        }
        let serial = fields.expect(tag::INTEGER)?.content;
        let _inner_algorithm = AlgorithmIdentifier::read(&mut fields)?;
        let issuer = Name {
            raw: fields.expect(tag::SEQUENCE)?.raw,
        };
        let mut validity = fields.sequence()?;
        let not_before = validity.next()?.time()?;
        let not_after = validity.next()?.time()?;
        let subject = Name {
            raw: fields.expect(tag::SEQUENCE)?.raw,
        };
        let spki = fields.expect(tag::SEQUENCE)?;
        let key_bytes = {
            let mut parts = spki.reader()?;
            parts.next()?;
            parts.expect(tag::BIT_STRING)?.bit_string()?
        };
        let mut certificate = Self {
            raw: whole.raw,
            tbs: tbs.raw,
            serial,
            issuer,
            subject,
            not_before,
            not_after,
            spki: spki.raw,
            key_bytes,
            public_key: PublicKey::from_spki(&spki),
            signature_algorithm,
            signature,
            is_ca: None,
            path_len: None,
            key_usage: None,
            ext_key_usage: None,
            subject_key_id: None,
            authority_key_id: None,
            ocsp_urls: Vec::new(),
            crl_urls: Vec::new(),
            ocsp_no_check: false,
            unhandled_critical: None,
        };
        // issuerUniqueID [1] and subjectUniqueID [2] are skipped.
        fields.optional_context(1);
        fields.optional_context(2);
        if let Some(wrapper) = fields.optional_context(3) {
            let mut extensions = fields.enter(&wrapper)?.sequence()?;
            let mut count = 0;
            while !extensions.is_empty() {
                count += 1;
                if count > EXTENSIONS_MAX {
                    return Err(SignError::TooLarge("certificate extensions"));
                }
                let mut extension = extensions.sequence()?;
                let kind = extension.expect(tag::OID)?.oid()?;
                let critical = match extension.optional(tag::BOOLEAN) {
                    Some(flag) => flag.boolean()?,
                    None => false,
                };
                let value = extension.expect(tag::OCTET_STRING)?.content;
                let handled = certificate.read_extension(kind, value)?;
                if critical && !handled && certificate.unhandled_critical.is_none() {
                    certificate.unhandled_critical = Some(oid_to_string(kind));
                }
            }
        }
        Ok(certificate)
    }

    /// Reads one extension; `Ok(false)` when this crate does not act on it.
    fn read_extension(&mut self, kind: &'a [u8], value: &'a [u8]) -> Result<bool, SignError> {
        let mut reader = Reader::new(value);
        match kind {
            oid::BASIC_CONSTRAINTS => {
                let mut fields = reader.sequence()?;
                let is_ca = match fields.optional(tag::BOOLEAN) {
                    Some(flag) => flag.boolean()?,
                    None => false,
                };
                self.is_ca = Some(is_ca);
                if let Some(length) = fields.optional(tag::INTEGER) {
                    self.path_len = Some(u32::try_from(length.small()?).unwrap_or(u32::MAX));
                }
            }
            oid::KEY_USAGE => self.key_usage = Some(reader.expect(tag::BIT_STRING)?.bit_flags()?),
            oid::EXT_KEY_USAGE => {
                let mut usages = reader.sequence()?;
                let mut list = Vec::new();
                while !usages.is_empty() && list.len() < EXTENSIONS_MAX {
                    list.push(usages.expect(tag::OID)?.oid()?);
                }
                self.ext_key_usage = Some(list);
            }
            oid::SUBJECT_KEY_IDENTIFIER => {
                self.subject_key_id = Some(reader.expect(tag::OCTET_STRING)?.content);
            }
            oid::AUTHORITY_KEY_IDENTIFIER => {
                let mut fields = reader.sequence()?;
                if let Some(id) = fields.optional_context(0) {
                    self.authority_key_id = Some(id.content);
                }
            }
            oid::AUTHORITY_INFO_ACCESS => {
                let mut descriptions = reader.sequence()?;
                while !descriptions.is_empty() {
                    let mut description = descriptions.sequence()?;
                    let method = description.expect(tag::OID)?.oid()?;
                    let location = description.next()?;
                    if method == oid::AD_OCSP && self.ocsp_urls.len() < ADDRESSES_MAX {
                        self.ocsp_urls.extend(uri(&location));
                    }
                }
            }
            oid::CRL_DISTRIBUTION_POINTS => {
                let mut points = reader.sequence()?;
                while !points.is_empty() {
                    let mut point = points.sequence()?;
                    // distributionPoint [0] { fullName [0] GeneralNames }
                    let Some(name) = point.optional_context(0) else {
                        continue;
                    };
                    let mut name = point.enter(&name)?;
                    let Some(full) = name.optional_context(0) else {
                        continue;
                    };
                    let mut names = name.enter(&full)?;
                    while !names.is_empty() {
                        let general = names.next()?;
                        if self.crl_urls.len() < ADDRESSES_MAX {
                            self.crl_urls.extend(uri(&general));
                        }
                    }
                }
            }
            oid::OCSP_NO_CHECK => self.ocsp_no_check = true,
            // Read by nothing here, and harmless to a signature check:
            // alternative names, policies as information, qualified
            // statements, Adobe's hints.
            oid::SUBJECT_ALT_NAME
            | oid::CERTIFICATE_POLICIES
            | oid::QC_STATEMENTS
            | oid::ADBE_TIME_STAMP
            | oid::ADBE_ARCHIVE_REV_INFO
            | oid::FRESHEST_CRL => {}
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Whether issuer and subject are the same name.
    #[must_use]
    pub fn is_self_issued(&self) -> bool {
        self.subject.matches(&self.issuer)
    }

    /// Whether the certificate is within its validity at `time` (seconds
    /// since 1970).
    #[must_use]
    pub fn is_valid_at(&self, time: i64) -> bool {
        self.not_before <= time && time <= self.not_after
    }

    /// Whether `issuer`'s key made the signature on this certificate.
    /// Names and constraints are not looked at: that is path building
    /// ([`crate::chain`]).
    #[must_use]
    pub fn is_signed_by(&self, issuer: &Certificate<'_>) -> bool {
        let Ok(key) = &issuer.public_key else {
            return false;
        };
        let Ok(scheme) = SignatureScheme::from_identifier(&self.signature_algorithm, None) else {
            return false;
        };
        key.verify(&scheme, self.tbs, self.signature)
    }

    /// Whether the extended key usage allows `purpose` (an encoded object
    /// identifier such as [`oid::KP_TIME_STAMPING`]). A certificate
    /// without the extension allows everything.
    #[must_use]
    pub fn allows_purpose(&self, purpose: &[u8]) -> bool {
        self.ext_key_usage.as_ref().is_none_or(|usages| {
            usages
                .iter()
                .any(|usage| *usage == purpose || *usage == oid::ANY_EXTENDED_KEY_USAGE)
        })
    }
}

/// The address of a `GeneralName` that is a URI (`[6] IA5String`).
fn uri(name: &Value<'_>) -> Option<String> {
    (name.class == Class::Context && name.number == 6 && !name.constructed)
        .then(|| std::str::from_utf8(name.content).ok().map(str::to_owned))
        .flatten()
}
