//! Signatures in a PDF: finding them, checking that each one covers the
//! bytes it claims to, and verifying it (ISO 32000-2 §12.8, `PAdES`).
//!
//! ```no_run
//! use pdfc_sign::pdf::{VerifyOptions, signatures};
//!
//! let file = std::fs::read("signed.pdf").unwrap();
//! let document = pdfc_core::Document::load(&file).unwrap();
//! for signature in signatures(&document) {
//!     let report = signature.verify(&file, &VerifyOptions::default());
//!     println!("{:?}: intact = {}", signature.field_name, report.is_intact());
//! }
//! ```

use std::collections::HashSet;

use pdfc_core::{Dictionary, Document, Object, ObjectId};
use pdfc_crypto::hash::{HashAlgorithm, Hasher};

use crate::algorithm::SignatureScheme;
use crate::chain::{ChainError, build_path};
use crate::changes::{LaterChanges, later_changes};
use crate::cms::SignedData;
use crate::der::{Reader, tag};
use crate::revocation::{Crl, OcspResponse, RevocationStatus, adobe_archive};
use crate::tsp::Timestamp;
use crate::x509::Certificate;
use crate::{PdfFile, SignError, oid};

/// Most form fields walked while looking for signatures.
pub const FIELDS_MAX: usize = 100_000;
/// Most signatures returned for one document.
pub const SIGNATURES_MAX: usize = 1024;
/// Most entries of each kind taken from the document security store.
const DSS_ENTRIES_MAX: usize = 256;

/// The document security store (`/DSS`): what a PDF carries so that its
/// signatures can still be validated later (`PAdES` long-term validation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SecurityStore {
    /// Certificates, each as encoded.
    pub certificates: Vec<Vec<u8>>,
    /// Certificate revocation lists, each as encoded.
    pub crls: Vec<Vec<u8>>,
    /// OCSP responses, each as encoded.
    pub ocsp_responses: Vec<Vec<u8>>,
}

/// The format of a signature's `/Contents`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SubFilter {
    /// `adbe.pkcs7.detached`: a CMS container over the byte range.
    Pkcs7Detached,
    /// `adbe.pkcs7.sha1`: a CMS container over the SHA-1 hash of the byte
    /// range (deprecated in PDF 2.0).
    Pkcs7Sha1,
    /// `ETSI.CAdES.detached`: a `CAdES` container (`PAdES`).
    CadesDetached,
    /// `ETSI.RFC3161`: a document timestamp.
    Rfc3161,
    /// `adbe.x509.rsa_sha1`: a bare RSA signature with the certificates in
    /// `/Cert` (deprecated in PDF 2.0).
    X509RsaSha1,
    /// Anything else, as written.
    Other(Vec<u8>),
}

/// One signature of a document.
#[derive(Debug, Clone)]
pub struct Signature<'d> {
    /// The full name of the form field that holds it.
    pub field_name: Option<String>,
    /// The signature dictionary, when it is an indirect object.
    pub object: Option<ObjectId>,
    /// Whether this is a document timestamp and not a person's signature.
    pub is_timestamp: bool,
    /// The format of [`Signature::contents`].
    pub sub_filter: SubFilter,
    /// The four numbers of `/ByteRange`: two pairs of offset and length.
    pub byte_range: Option<[u64; 4]>,
    /// The decoded `/Contents`, zero padding included.
    pub contents: &'d [u8],
    /// `/Name`: the signer as the signing program wrote it. Not proof.
    pub name: Option<String>,
    /// `/Reason`.
    pub reason: Option<String>,
    /// `/Location`.
    pub location: Option<String>,
    /// `/ContactInfo`.
    pub contact_info: Option<String>,
    /// `/M`: the signing time the signing program claims, seconds since
    /// 1970. Not proof.
    pub claimed_time: Option<i64>,
    /// The permission of a certification signature (`DocMDP`): 1 allows no
    /// changes, 2 form filling and signing, 3 also annotations.
    pub certification: Option<u8>,
    /// The certificates of `/Cert`, for `adbe.x509.rsa_sha1`.
    pub certificates: Vec<&'d [u8]>,
    /// The security store of the document this signature is in.
    pub store: std::sync::Arc<SecurityStore>,
}

/// How much of a file a signature covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Coverage {
    /// Length of the revision that was signed: the end of the second
    /// range.
    pub signed_len: u64,
    /// Whether the signature covers the whole file. If not, bytes were
    /// added after signing: further signatures at best, changed content
    /// at worst.
    pub whole_file: bool,
}

/// What the caller trusts and when.
#[derive(Debug, Clone, Default)]
pub struct VerifyOptions<'o> {
    /// The certificates the caller trusts. Empty: trust is not judged.
    pub anchors: &'o [Certificate<'o>],
    /// More certificates to build paths with, beside those in the
    /// signature and in the document.
    pub extra_certificates: &'o [Certificate<'o>],
    /// More revocation lists, each as encoded, beside those in the
    /// signature and in the document: what the caller fetched.
    pub crls: &'o [&'o [u8]],
    /// More OCSP responses, each as encoded.
    pub ocsp_responses: &'o [&'o [u8]],
    /// The time to judge certificates at when a signature has no verified
    /// timestamp, seconds since 1970. `None`: validity periods are not
    /// checked then.
    pub now: Option<i64>,
}

/// Whose certificate signed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignerSummary {
    /// The subject of the certificate, as `CN=…, O=…`.
    pub subject: String,
    /// Its issuer.
    pub issuer: String,
    /// Its serial number in hexadecimal.
    pub serial: String,
    /// Its key, such as `RSA 2048`.
    pub key: String,
    /// Start of its validity, seconds since 1970.
    pub not_before: i64,
    /// End of its validity, seconds since 1970.
    pub not_after: i64,
}

/// A timestamp as verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimestampSummary {
    /// The time the authority vouches for, seconds since 1970.
    pub time: i64,
    /// The authority's certificate.
    pub authority: SignerSummary,
    /// Whether a path from the authority to an anchor was found; `None`
    /// when no anchors were given.
    pub trust: Option<Result<Vec<String>, ChainError>>,
    /// What revocation information says about that path; `None` without
    /// one.
    pub revocation: Option<RevocationStatus>,
}

/// Everything a check of one signature found.
#[derive(Debug, Clone)]
pub struct Report {
    /// Whether the byte range is sound and how much it covers; the error
    /// says what is wrong with it.
    pub coverage: Result<Coverage, SignError>,
    /// Whether the signed bytes are unchanged and the signature holds for
    /// the signer's key. Says nothing about who the signer is.
    pub integrity: Result<(), SignError>,
    /// The certificate that signed.
    pub signer: Option<SignerSummary>,
    /// The hash of the signed bytes.
    pub digest: Option<HashAlgorithm>,
    /// How the signature was made.
    pub scheme: Option<SignatureScheme>,
    /// Whether the signature rests on something broken or too short: MD5,
    /// SHA-1, or an RSA key below 2048 bits.
    pub weak: bool,
    /// The path from the signer to an anchor (subjects, signer first), or
    /// why there is none; `None` when no anchors were given or the
    /// signature could not be read.
    pub trust: Option<Result<Vec<String>, ChainError>>,
    /// What revocation information says about the certificates of that
    /// path, the anchor excepted: revoked if any is, unknown if any is
    /// not vouched for, good otherwise. `None` without a path.
    pub revocation: Option<RevocationStatus>,
    /// The time certificates were judged at, seconds since 1970.
    pub judged_at: Option<i64>,
    /// The signing time the signer claims inside the signature.
    pub claimed_time: Option<i64>,
    /// The timestamp: that of a signature, or the document timestamp
    /// itself. `None` when there is none.
    pub timestamp: Option<Result<TimestampSummary, SignError>>,
}

impl Report {
    /// Whether the signed bytes are unchanged and the signature holds.
    /// Trust and what was added after signing are separate questions:
    /// [`Report::trust`] and [`Report::coverage`].
    #[must_use]
    pub fn is_intact(&self) -> bool {
        self.coverage.is_ok() && self.integrity.is_ok()
    }

    /// Whether the signature is intact and covers the whole file, so that
    /// nothing was added after it.
    #[must_use]
    pub fn covers_whole_file(&self) -> bool {
        self.is_intact()
            && self
                .coverage
                .as_ref()
                .is_ok_and(|coverage| coverage.whole_file)
    }
}

/// The signatures and document timestamps of `document`, in the order they
/// were applied (by the end of their byte range).
#[must_use]
pub fn signatures<'d>(document: &'d Document<'_>) -> Vec<Signature<'d>> {
    let mut found: Vec<Signature<'d>> = Vec::new();
    let store = std::sync::Arc::new(security_store(document));
    let Some(fields) = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get_optional(b"AcroForm"))
        .map(|form| document.dereference(form))
        .and_then(|form| form.as_dict().ok())
        .and_then(|form| form.get_optional(b"Fields"))
        .map(|fields| document.dereference(fields))
        .and_then(|fields| fields.as_array().ok())
    else {
        return found;
    };
    // Each entry: a field, whether an ancestor made it a signature field
    // (`/FT` is inheritable) and the name so far.
    let mut stack: Vec<(&Object<'_>, bool, Option<String>)> = fields
        .iter()
        .rev()
        .map(|field| (field, false, None))
        .collect();
    let mut visited = HashSet::new();
    let mut seen_values = HashSet::new();
    let mut steps = 0usize;
    while let Some((field, inherited, parent_name)) = stack.pop() {
        steps += 1;
        if steps > FIELDS_MAX || found.len() >= SIGNATURES_MAX {
            break;
        }
        if let Object::Reference(id) = field
            && !visited.insert(*id)
        {
            continue;
        }
        let Ok(dict) = document.dereference(field).as_dict() else {
            continue;
        };
        let name = match (text(document, dict, b"T"), parent_name) {
            (Some(own), Some(parent)) => Some(format!("{parent}.{own}")),
            (Some(own), None) => Some(own),
            (None, parent) => parent,
        };
        let is_signature = match dict
            .get_optional(b"FT")
            .map(|kind| document.dereference(kind))
            .and_then(|kind| kind.as_name().ok())
        {
            Some(kind) => kind == b"Sig",
            None => inherited,
        };
        if is_signature && let Some(value) = dict.get_optional(b"V") {
            let object = value.as_reference().ok();
            let fresh = object.is_none_or(|id| seen_values.insert(id));
            if fresh && let Ok(value) = document.dereference(value).as_dict() {
                let mut signature = read_signature(document, value, object, name.clone());
                signature.store = std::sync::Arc::clone(&store);
                found.push(signature);
            }
        }
        if let Some(kids) = dict
            .get_optional(b"Kids")
            .map(|kids| document.dereference(kids))
            .and_then(|kids| kids.as_array().ok())
        {
            stack.extend(
                kids.iter()
                    .rev()
                    .map(|kid| (kid, is_signature, name.clone())),
            );
        }
    }
    found.sort_by_key(|signature| {
        signature
            .byte_range
            .map_or(u64::MAX, |[_, _, start, length]| {
                start.saturating_add(length)
            })
    });
    found
}

fn text(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    dict.get_optional(key)
        .map(|value| document.dereference(value))
        .and_then(|value| value.as_str().ok())
        .map(|bytes| pdfc_encoding::pdf::decode_text_string(bytes).text)
}

fn read_signature<'d>(
    document: &'d Document<'_>,
    dict: &'d Dictionary<'_>,
    object: Option<ObjectId>,
    field_name: Option<String>,
) -> Signature<'d> {
    let get = |key: &[u8]| {
        dict.get_optional(key)
            .map(|value| document.dereference(value))
    };
    let sub_filter = match get(b"SubFilter").and_then(|name| name.as_name().ok()) {
        Some(b"adbe.pkcs7.detached") => SubFilter::Pkcs7Detached,
        Some(b"adbe.pkcs7.sha1") => SubFilter::Pkcs7Sha1,
        Some(b"ETSI.CAdES.detached") => SubFilter::CadesDetached,
        Some(b"ETSI.RFC3161") => SubFilter::Rfc3161,
        Some(b"adbe.x509.rsa_sha1") => SubFilter::X509RsaSha1,
        Some(other) => SubFilter::Other(other.to_vec()),
        None => SubFilter::Other(Vec::new()),
    };
    let byte_range = get(b"ByteRange")
        .and_then(|range| range.as_array().ok())
        .and_then(|range| {
            let numbers: Vec<u64> = range
                .iter()
                .filter_map(|number| document.dereference(number).as_i64().ok())
                .filter_map(|number| u64::try_from(number).ok())
                .collect();
            (range.len() == 4)
                .then(|| <[u64; 4]>::try_from(numbers).ok())
                .flatten()
        });
    let certificates = match get(b"Cert") {
        Some(Object::Array(list)) => list
            .iter()
            .filter_map(|item| document.dereference(item).as_str().ok())
            .take(crate::cms::CERTIFICATES_MAX)
            .collect(),
        Some(single) => single.as_str().ok().into_iter().collect(),
        None => Vec::new(),
    };
    // A certification signature names the DocMDP transform; its
    // permission defaults to 2.
    let certification = get(b"Reference")
        .and_then(|references| references.as_array().ok())
        .and_then(|references| {
            references.iter().find_map(|reference| {
                let reference = document.dereference(reference).as_dict().ok()?;
                let method = reference.get_optional(b"TransformMethod")?;
                if document.dereference(method).as_name().ok()? != b"DocMDP" {
                    return None;
                }
                let permission = reference
                    .get_optional(b"TransformParams")
                    .map(|parameters| document.dereference(parameters))
                    .and_then(|parameters| parameters.as_dict().ok())
                    .and_then(|parameters| parameters.get_optional(b"P"))
                    .and_then(|permission| document.dereference(permission).as_i64().ok())
                    .unwrap_or(2);
                Some(
                    u8::try_from(permission)
                        .ok()
                        .filter(|p| (1..=3).contains(p))
                        .unwrap_or(2),
                )
            })
        });
    Signature {
        field_name,
        object,
        is_timestamp: dict.has_type(b"DocTimeStamp") || sub_filter == SubFilter::Rfc3161,
        sub_filter,
        byte_range,
        contents: get(b"Contents")
            .and_then(|contents| contents.as_str().ok())
            .unwrap_or_default(),
        name: text(document, dict, b"Name"),
        reason: text(document, dict, b"Reason"),
        location: text(document, dict, b"Location"),
        contact_info: text(document, dict, b"ContactInfo"),
        claimed_time: get(b"M")
            .and_then(|date| date.as_str().ok())
            .and_then(parse_pdf_date),
        certification,
        certificates,
        store: std::sync::Arc::default(),
    }
}

/// A PDF date (`D:YYYYMMDDHHmmSSOHH'mm'`, ISO 32000-2 §7.9.4) in seconds
/// since 1970.
fn parse_pdf_date(date: &[u8]) -> Option<i64> {
    let date = date.strip_prefix(b"D:").unwrap_or(date);
    let number = |range: std::ops::Range<usize>, default: i64| -> Option<i64> {
        match date.get(range) {
            Some(digits) if digits.iter().all(u8::is_ascii_digit) => Some(
                digits
                    .iter()
                    .fold(0, |value, &digit| value * 10 + i64::from(digit - b'0')),
            ),
            Some(_) => None,
            None => Some(default),
        }
    };
    let year = number(0..4, -1).filter(|&year| year >= 0)?;
    // Each further field is optional, but only from the end.
    let lengths = [4usize, 6, 8, 10, 12, 14];
    let digits = date.iter().take_while(|byte| byte.is_ascii_digit()).count();
    if !lengths.contains(&digits) {
        return None;
    }
    let month = if digits >= 6 { number(4..6, 1)? } else { 1 };
    let day = if digits >= 8 { number(6..8, 1)? } else { 1 };
    let hour = if digits >= 10 { number(8..10, 0)? } else { 0 };
    let minute = if digits >= 12 { number(10..12, 0)? } else { 0 };
    let second = if digits >= 14 { number(12..14, 0)? } else { 0 };
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    // Offset from UTC: Z, or + or - with hours and optional minutes.
    let zone = &date[digits..];
    let offset = match zone.split_first() {
        None | Some((b'Z', _)) => 0,
        Some((sign @ (b'+' | b'-'), rest)) => {
            let field = |text: &[u8]| -> Option<i64> {
                (text.len() == 2 && text.iter().all(u8::is_ascii_digit))
                    .then(|| i64::from(text[0] - b'0') * 10 + i64::from(text[1] - b'0'))
            };
            let hours = field(rest.get(..2)?)?;
            let rest = rest.get(2..).unwrap_or_default();
            let rest = rest.strip_prefix(b"'").unwrap_or(rest);
            let minutes = rest.get(..2).and_then(field).unwrap_or(0);
            let seconds = hours * 3600 + minutes * 60;
            if *sign == b'+' { seconds } else { -seconds }
        }
        Some(_) => return None,
    };
    // Days from 1970-01-01 (Howard Hinnant's `days_from_civil`).
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let day_of_year = (153 * m + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

fn summary(certificate: &Certificate<'_>) -> SignerSummary {
    SignerSummary {
        subject: certificate.subject.to_string(),
        issuer: certificate.issuer.to_string(),
        serial: certificate
            .serial
            .iter()
            .fold(String::new(), |mut text, byte| {
                use std::fmt::Write as _;
                // Writing to a String cannot fail.
                let _ = write!(text, "{byte:02x}");
                text
            }),
        key: certificate.public_key.as_ref().map_or_else(
            |_| "unsupported key".to_owned(),
            crate::algorithm::PublicKey::describe,
        ),
        not_before: certificate.not_before,
        not_after: certificate.not_after,
    }
}

fn is_weak(digest: HashAlgorithm, certificate: &Certificate<'_>) -> bool {
    digest.is_broken()
        || certificate
            .public_key
            .as_ref()
            .is_ok_and(|key| key.rsa_bits().is_some_and(|bits| bits < 2048))
}

/// Reads the document security store (`/DSS`) of `document`.
#[must_use]
pub fn security_store(document: &Document<'_>) -> SecurityStore {
    let mut store = SecurityStore::default();
    let Some(dss) = document
        .catalog()
        .ok()
        .and_then(|catalog| catalog.get_optional(b"DSS"))
        .map(|dss| document.dereference(dss))
        .and_then(|dss| dss.as_dict().ok())
    else {
        return store;
    };
    let streams = |key: &[u8]| -> Vec<Vec<u8>> {
        dss.get_optional(key)
            .map(|list| document.dereference(list))
            .and_then(|list| list.as_array().ok())
            .map(|list| {
                list.iter()
                    .take(DSS_ENTRIES_MAX)
                    .filter_map(|item| document.dereference(item).as_stream().ok())
                    .filter_map(|stream| match stream.decoded_content() {
                        Ok(pdfc_core::Decoded::Data(data)) => Some(data),
                        _ => None,
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    store.certificates = streams(b"Certs");
    store.crls = streams(b"CRLs");
    store.ocsp_responses = streams(b"OCSPs");
    store
}

impl Signature<'_> {
    /// Checks the byte range against the file: two ranges that start at
    /// the beginning, leave out exactly the `/Contents` string of this
    /// signature and nothing else, and end inside the file.
    ///
    /// The gap must be this signature's own hexadecimal string, or
    /// content could hide in it unsigned (signature wrapping).
    ///
    /// # Errors
    /// [`SignError::Malformed`] naming what is wrong.
    pub fn coverage(&self, file: &[u8]) -> Result<Coverage, SignError> {
        let [first_start, first_len, second_start, second_len] = self
            .byte_range
            .ok_or(SignError::Malformed("signature without a byte range"))?;
        let file_len = file.len() as u64;
        let signed_len = second_start
            .checked_add(second_len)
            .filter(|&end| end <= file_len)
            .ok_or(SignError::Malformed("byte range beyond the file"))?;
        if first_start != 0 || first_len == 0 || second_start <= first_len {
            return Err(SignError::Malformed(
                "byte range that is not two ascending ranges from the start",
            ));
        }
        // Both fit in usize: they are below the file's length.
        let gap = &file[first_len as usize..second_start as usize];
        let hex = gap
            .strip_prefix(b"<")
            .and_then(|gap| gap.strip_suffix(b">"))
            .ok_or(SignError::Malformed(
                "byte range gap that is not the signature string",
            ))?;
        let mut decoded = Vec::with_capacity(hex.len() / 2);
        let mut high: Option<u8> = None;
        for &byte in hex {
            let digit = match byte {
                b'0'..=b'9' => byte - b'0',
                b'a'..=b'f' => byte - b'a' + 10,
                b'A'..=b'F' => byte - b'A' + 10,
                b' ' | b'\t' | b'\r' | b'\n' | 0x0c | 0 => continue,
                _ => {
                    return Err(SignError::Malformed(
                        "byte range gap that is not the signature string",
                    ));
                }
            };
            match high.take() {
                Some(first) => decoded.push((first << 4) | digit),
                None => high = Some(digit),
            }
        }
        if let Some(first) = high {
            decoded.push(first << 4);
        }
        if decoded != self.contents {
            return Err(SignError::Malformed(
                "byte range gap that is not this signature's string",
            ));
        }
        // What follows a signed revision is at most the end of a line.
        let whole_file = file[signed_len as usize..]
            .iter()
            .all(|byte| matches!(byte, b'\r' | b'\n'))
            && file_len - signed_len <= 2;
        Ok(Coverage {
            signed_len,
            whole_file,
        })
    }

    /// What was changed after this signature, by comparing the revision it
    /// covers with `document`, the whole file as loaded by the caller. An
    /// encrypted file is given as a [`PdfFile`] that can open it.
    ///
    /// `None` when the signature has no usable byte range. A signed
    /// revision that does not load on its own counts as
    /// [`LaterChanges::Other`]. For a certification signature, pass the
    /// result to [`LaterChanges::allowed_by`] with
    /// [`Signature::certification`].
    #[must_use]
    pub fn later_changes<'f>(
        &self,
        file: impl Into<PdfFile<'f>>,
        document: &Document<'_>,
    ) -> Option<LaterChanges> {
        let file = file.into();
        let coverage = self.coverage(file.bytes).ok()?;
        if coverage.whole_file {
            return Some(LaterChanges::None);
        }
        let signed = file.revision(coverage.signed_len)?.load();
        Some(match signed {
            Ok(signed) => later_changes(&signed, document),
            Err(_) => LaterChanges::Other,
        })
    }

    /// The hash of the signed bytes. Call after [`Signature::coverage`]
    /// succeeded; an unsound byte range hashes as empty.
    #[must_use]
    pub fn digest(&self, file: &[u8], hash: HashAlgorithm) -> Vec<u8> {
        let mut hasher = Hasher::new(hash);
        if let Some([first_start, first_len, second_start, second_len]) = self.byte_range {
            let range = |start: u64, length: u64| {
                let start = usize::try_from(start).ok()?;
                let end = start.checked_add(usize::try_from(length).ok()?)?;
                file.get(start..end)
            };
            if let (Some(first), Some(second)) = (
                range(first_start, first_len),
                range(second_start, second_len),
            ) {
                hasher.update(first);
                hasher.update(second);
            }
        }
        hasher.finalize()
    }

    /// Verifies the signature against the bytes of the file it was read
    /// from.
    ///
    /// The report keeps apart what a signature can prove: that the signed
    /// bytes are unchanged ([`Report::integrity`]), how much of the file
    /// they are ([`Report::coverage`]), and whether the signer leads to a
    /// certificate the caller trusts ([`Report::trust`]). Revocation is not
    /// checked.
    #[must_use]
    pub fn verify(&self, file: &[u8], options: &VerifyOptions<'_>) -> Report {
        let mut report = Report {
            coverage: self.coverage(file),
            integrity: Err(SignError::Malformed("signature not checked")),
            signer: None,
            digest: None,
            scheme: None,
            weak: false,
            trust: None,
            revocation: None,
            judged_at: None,
            claimed_time: self.claimed_time,
            timestamp: None,
        };
        if let Err(error) = report.coverage {
            report.integrity = Err(error);
            return report;
        }
        match self.sub_filter {
            SubFilter::Rfc3161 => self.verify_timestamp(file, options, &mut report),
            SubFilter::X509RsaSha1 => self.verify_bare_rsa(file, options, &mut report),
            SubFilter::Pkcs7Detached | SubFilter::CadesDetached | SubFilter::Pkcs7Sha1 => {
                self.verify_container(file, options, &mut report);
            }
            SubFilter::Other(_) => {
                report.integrity = Err(SignError::Unsupported("signature format"));
            }
        }
        report
    }

    fn verify_container(&self, file: &[u8], options: &VerifyOptions<'_>, report: &mut Report) {
        let container = match SignedData::parse(self.contents) {
            Ok(container) => container,
            Err(error) => {
                report.integrity = Err(error);
                return;
            }
        };
        let [signer] = container.signers.as_slice() else {
            report.integrity = Err(SignError::Malformed("signature with other than one signer"));
            return;
        };
        let Some(certificate) = container.signer_certificate(signer) else {
            report.integrity = Err(SignError::SignerCertificateMissing);
            return;
        };
        report.signer = Some(summary(certificate));
        if let Some(time) = signer.signing_time {
            report.claimed_time = Some(time);
        }
        // adbe.pkcs7.sha1 signs the SHA-1 hash of the byte range, carried
        // as the content of the container.
        let sha1_content =
            (self.sub_filter == SubFilter::Pkcs7Sha1).then(|| container.content.clone());
        let verified = match &sha1_content {
            Some(Some(content)) if **content == self.digest(file, HashAlgorithm::Sha1)[..] => {
                container.verify_signer(signer, certificate, &mut |hash| hash.digest(content))
            }
            Some(_) => Err(SignError::DigestMismatch),
            None => {
                container.verify_signer(signer, certificate, &mut |hash| self.digest(file, hash))
            }
        };
        match verified {
            Ok(verified) => {
                report.integrity = Ok(());
                report.digest = Some(verified.digest);
                report.scheme = Some(verified.scheme);
                report.weak = is_weak(verified.digest, certificate) || sha1_content.is_some();
            }
            Err(error) => {
                report.integrity = Err(error);
                return;
            }
        }

        // Revocation information that came with the signature.
        let mut evidence = Evidence::new(&self.store, options);
        evidence.crls.extend(container.crls.iter().copied());
        if let Some((crls, responses)) = signer
            .revocation_archive
            .and_then(|bytes| adobe_archive(bytes).ok())
        {
            evidence.crls.extend(crls);
            evidence.responses.extend(responses);
        }

        // The signature timestamp stamps the signature value.
        let mut stamped_time = None;
        if let Some(token) = signer.timestamp_token {
            let outcome = Timestamp::parse(token).and_then(|timestamp| {
                let authority = timestamp.verify(&mut |hash| hash.digest(signer.signature))?;
                let (trust, revocation) = evidence.judge(
                    authority.certificate,
                    &timestamp.signed_data.certificates,
                    Some(timestamp.time),
                );
                Ok(TimestampSummary {
                    time: timestamp.time,
                    authority: summary(authority.certificate),
                    trust,
                    revocation,
                })
            });
            if let Ok(timestamp) = &outcome {
                stamped_time = Some(timestamp.time);
            }
            report.timestamp = Some(outcome);
        }

        // Certificates are judged at the proven signing time when there
        // is one, and at the caller's time otherwise.
        report.judged_at = stamped_time.or(options.now);
        (report.trust, report.revocation) =
            evidence.judge(certificate, &container.certificates, report.judged_at);
    }

    fn verify_timestamp(&self, file: &[u8], options: &VerifyOptions<'_>, report: &mut Report) {
        let outcome = Timestamp::parse(self.contents).and_then(|timestamp| {
            let authority = timestamp.verify(&mut |hash| self.digest(file, hash))?;
            report.digest = Some(authority.digest);
            report.scheme = Some(authority.scheme);
            report.weak = is_weak(authority.digest, authority.certificate)
                || timestamp.imprint_algorithm.is_broken();
            report.signer = Some(summary(authority.certificate));
            report.judged_at = Some(timestamp.time);
            let (trust, revocation) = Evidence::new(&self.store, options).judge(
                authority.certificate,
                &timestamp.signed_data.certificates,
                Some(timestamp.time),
            );
            report.trust.clone_from(&trust);
            report.revocation = revocation;
            Ok(TimestampSummary {
                time: timestamp.time,
                authority: summary(authority.certificate),
                trust,
                revocation,
            })
        });
        report.integrity = outcome.as_ref().map(|_| ()).map_err(|error| *error);
        report.timestamp = Some(outcome);
    }

    fn verify_bare_rsa(&self, file: &[u8], options: &VerifyOptions<'_>, report: &mut Report) {
        let certificates: Vec<Certificate<'_>> = self
            .certificates
            .iter()
            .filter_map(|bytes| Certificate::parse(bytes).ok())
            .collect();
        let Some(certificate) = certificates.first() else {
            report.integrity = Err(SignError::SignerCertificateMissing);
            return;
        };
        report.signer = Some(summary(certificate));
        // /Contents is a DER OCTET STRING around the PKCS #1 signature.
        let signature = Reader::new(self.contents)
            .expect(tag::OCTET_STRING)
            .map(|value| value.content);
        let scheme = SignatureScheme::RsaPkcs1(HashAlgorithm::Sha1);
        report.integrity = match (signature, &certificate.public_key) {
            (Ok(signature), Ok(key)) => {
                if key.verify_digest(&scheme, &self.digest(file, HashAlgorithm::Sha1), signature) {
                    Ok(())
                } else {
                    Err(SignError::SignatureInvalid)
                }
            }
            (Err(error), _) => Err(error),
            (_, Err(error)) => Err(*error),
        };
        if report.integrity.is_ok() {
            report.digest = Some(HashAlgorithm::Sha1);
            report.scheme = Some(scheme);
            report.weak = true;
            report.judged_at = options.now;
            (report.trust, report.revocation) =
                Evidence::new(&self.store, options).judge(certificate, &certificates, options.now);
        }
    }
}

/// What a path can be built from and judged by: the certificates and the
/// revocation information of the document and of the caller.
struct Evidence<'e> {
    options: &'e VerifyOptions<'e>,
    store: &'e SecurityStore,
    crls: Vec<&'e [u8]>,
    responses: Vec<&'e [u8]>,
}

impl<'e> Evidence<'e> {
    fn new(store: &'e SecurityStore, options: &'e VerifyOptions<'e>) -> Self {
        let mut crls: Vec<&[u8]> = store.crls.iter().map(Vec::as_slice).collect();
        crls.extend(options.crls.iter().copied());
        let mut responses: Vec<&[u8]> = store.ocsp_responses.iter().map(Vec::as_slice).collect();
        responses.extend(options.ocsp_responses.iter().copied());
        Self {
            options,
            store,
            crls,
            responses,
        }
    }

    /// The path from `leaf` to an anchor as subjects, or why there is
    /// none, and what revocation information says about it. Both `None`
    /// when the caller gave no anchors.
    fn judge(
        &self,
        leaf: &Certificate<'_>,
        pool: &[Certificate<'_>],
        time: Option<i64>,
    ) -> (
        Option<Result<Vec<String>, ChainError>>,
        Option<RevocationStatus>,
    ) {
        if self.options.anchors.is_empty() {
            return (None, None);
        }
        // One pool: what came with the signature, what the document
        // stores, what the caller added.
        let mut all: Vec<Certificate<'_>> = pool.to_vec();
        all.extend(
            self.store
                .certificates
                .iter()
                .filter_map(|bytes| Certificate::parse(bytes).ok()),
        );
        all.extend(self.options.extra_certificates.iter().cloned());
        let leaf = leaf.clone();
        let path = match build_path(&leaf, &all, self.options.anchors, time) {
            Ok(path) => path,
            Err(error) => return (Some(Err(error)), None),
        };
        let crls: Vec<Crl<'_>> = self
            .crls
            .iter()
            .filter_map(|bytes| Crl::parse(bytes).ok())
            .collect();
        let responses: Vec<OcspResponse<'_>> = self
            .responses
            .iter()
            .filter_map(|bytes| OcspResponse::parse(bytes).ok())
            .collect();
        // Every certificate but the anchor, each against its issuer.
        let mut verdict = RevocationStatus::Good;
        for pair in path.windows(2) {
            let (certificate, issuer) = (pair[0], pair[1]);
            match crate::revocation::status(certificate, issuer, &crls, &responses, time) {
                revoked @ RevocationStatus::Revoked { .. } => {
                    verdict = revoked;
                    break;
                }
                RevocationStatus::Good => {}
                _ => verdict = RevocationStatus::Unknown,
            }
        }
        let subjects = path
            .iter()
            .map(|certificate| certificate.subject.to_string())
            .collect();
        (Some(Ok(subjects)), Some(verdict))
    }
}

/// Whether a certificate is one for timestamping: for callers that sort
/// the certificates of a document.
#[must_use]
pub fn is_timestamp_authority(certificate: &Certificate<'_>) -> bool {
    certificate.ext_key_usage.is_some() && certificate.allows_purpose(oid::KP_TIME_STAMPING)
}
