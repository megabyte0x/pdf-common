//! What a signature field asks of its signer, and what a signature locks
//! (ISO 32000-2 §12.7.5.5).
//!
//! The author of a form can leave a signature field empty and state:
//!
//! - **a lock** ([`FieldLock`]): the form fields that may not change any
//!   more once this field is signed, and what may change in the document;
//! - **seed values** ([`SeedValues`]): which certificates, digests,
//!   reasons and kinds of signature are wanted. A value marked as required
//!   binds the signer, any other is a wish.
//!
//! [`crate::signing`] follows both: it writes the lock into the signature
//! and refuses to sign against a required value. After signing,
//! [`Signature::broken_locks`] names the locked fields that have changed.

use std::collections::BTreeMap;

use pdfc_core::{Dictionary, Document, Object, ObjectId, StringFormat};
use pdfc_crypto::hash::HashAlgorithm;

use crate::encode::{SignerIdentity, content_digest};
use crate::pdf::Signature;
use crate::signing::{SigningOptions, place_widget};
use crate::visible::{Place, Spot, tag_widget};
use crate::x509::{Certificate, Name};
use crate::{PdfFile, SignError};

/// Most entries read from one list of a lock or of seed values.
pub const LIST_MAX: usize = 4_096;
/// Most form fields visited.
const FIELDS_MAX: usize = 100_000;

/// Which form fields a signature locks.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Locked {
    /// Every field of the document.
    All,
    /// The fields with these full names, and the fields below them.
    Only(Vec<String>),
    /// Every field but these and the fields below them.
    AllBut(Vec<String>),
}

impl Locked {
    /// Whether the field with the full name `name` is locked.
    #[must_use]
    pub fn covers(&self, name: &str) -> bool {
        let listed = |names: &[String]| {
            names.iter().any(|listed| {
                name.strip_prefix(listed.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
        };
        match self {
            Self::All => true,
            Self::Only(names) => listed(names),
            Self::AllBut(names) => !listed(names),
        }
    }

    fn read(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<Self> {
        let names = || texts(document, dict, b"Fields").unwrap_or_default();
        Some(match name_of(document, dict, b"Action")? {
            b"All" => Self::All,
            b"Include" => Self::Only(names()),
            b"Exclude" => Self::AllBut(names()),
            _ => return None,
        })
    }

    fn write(&self, dict: &mut Dictionary<'_>) {
        let (action, names) = match self {
            Self::All => ("All", None),
            Self::Only(names) => ("Include", Some(names)),
            Self::AllBut(names) => ("Exclude", Some(names)),
        };
        dict.set("Action", Object::name(action));
        if let Some(names) = names {
            dict.set("Fields", text_array(names));
        }
    }
}

/// The lock of a signature field (`/Lock`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldLock {
    /// The fields that may not change after signing.
    pub fields: Locked,
    /// What may change in the document after signing, for a signature that
    /// does not certify it (PDF 2.0): 1 nothing, 2 form filling and
    /// signing, 3 also annotations.
    pub permission: Option<u8>,
}

/// The kind of signature that seed values ask for (`/MDP`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeedKind {
    /// An ordinary (approval) signature.
    Approval,
    /// A certification signature with this permission, 1 to 3.
    Certification(u8),
}

/// A timestamp authority that seed values name (`/TimeStamp`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeedTimestamp {
    /// Its address. Nothing here opens it.
    pub url: String,
    /// Whether the signature must have a timestamp.
    pub required: bool,
}

/// A wish of the form's author, or a rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seed<T> {
    /// What is wanted.
    pub value: T,
    /// Whether signing any other way is not allowed.
    pub required: bool,
}

/// Which certificates may sign (`/Cert`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedCertificate {
    /// The certificates that may sign, in DER.
    pub subjects: Option<Seed<Vec<Vec<u8>>>>,
    /// The certificates that must have issued the signer's, directly or
    /// through others, in DER.
    pub issuers: Option<Seed<Vec<Vec<u8>>>>,
    /// Names, one of which the signer's certificate must have: attributes
    /// such as `cn` or `o`, or object identifiers in dotted form, with
    /// their values.
    pub subject_names: Option<Seed<Vec<BTreeMap<String, String>>>>,
    /// Patterns of key usage, one of which must fit: one character for
    /// each bit from `digitalSignature` on, `1` set, `0` not set, `X`
    /// either.
    pub key_usages: Option<Seed<Vec<String>>>,
    /// Object identifiers of certificate policies.
    pub policies: Option<Seed<Vec<Vec<u8>>>>,
    /// Where a signer without a fitting certificate can get one.
    pub url: Option<String>,
    /// The policy to sign under (PDF 2.0).
    pub signature_policy: Option<SignaturePolicy>,
}

/// The policy that a signature is made under: rules for making and
/// checking it that the parties agreed on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SignaturePolicy {
    /// Its object identifier in dotted form (`/SignaturePolicyOID`).
    pub identifier: String,
    /// The digest of the policy document (`/SignaturePolicyHashValue`).
    pub hash: Vec<u8>,
    /// The function that made the digest
    /// (`/SignaturePolicyHashAlgorithm`).
    pub hash_algorithm: Option<String>,
    /// What the signer may commit to (`/SignaturePolicyCommitmentType`),
    /// such as proof of origin or of approval.
    pub commitments: Vec<String>,
}

/// The seed values of a signature field (`/SV`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeedValues {
    /// The signature handler (`/Filter`), such as `Adobe.PPKLite`.
    pub filter: Option<Seed<String>>,
    /// The signature formats (`/SubFilter`), best first, such as
    /// `ETSI.CAdES.detached`.
    pub formats: Option<Seed<Vec<String>>>,
    /// The digests (`/DigestMethod`), such as `SHA256`.
    pub digests: Option<Seed<Vec<String>>>,
    /// The reasons to choose from. Required with an empty list, or with
    /// `"."` alone, no reason may be given.
    pub reasons: Option<Seed<Vec<String>>>,
    /// The kind of signature. It always binds.
    pub kind: Option<SeedKind>,
    /// The timestamp authority.
    pub timestamp: Option<SeedTimestamp>,
    /// The legal attestations to choose from for a certification.
    pub attestations: Option<Seed<Vec<String>>>,
    /// Whether revocation information goes into the signature
    /// (`/AddRevInfo`).
    pub revocation: Option<Seed<bool>>,
    /// Whether signing locks the whole document (`/LockDocument`, PDF
    /// 2.0). `None` inside leaves it to the signer (`auto`).
    pub lock_document: Option<Seed<Option<bool>>>,
    /// The name of an appearance to draw (`/AppearanceFilter`, PDF 2.0).
    pub appearance: Option<Seed<String>>,
    /// Which certificates may sign.
    pub certificate: Option<SeedCertificate>,
}

/// A signature field and what it asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureField {
    /// Its full name.
    pub name: String,
    /// The field dictionary.
    pub object: ObjectId,
    /// Whether it holds a signature.
    pub signed: bool,
    /// What signing it locks.
    pub lock: Option<FieldLock>,
    /// What it asks of the signer.
    pub seed: Option<SeedValues>,
}

/// A signature field to add to a form ([`add_signature_field`]).
#[derive(Debug, Clone)]
pub struct NewSignatureField<'a> {
    /// The name of the field.
    pub name: &'a str,
    /// Where it stands. `None` makes it invisible, on the first page.
    pub place: Option<Place>,
    /// What assistive technology says for it (`/TU`).
    pub tooltip: Option<&'a str>,
    /// What signing it locks.
    pub lock: Option<FieldLock>,
    /// What it asks of the signer.
    pub seed: Option<SeedValues>,
}

// ----- reading ----------------------------------------------------------------

fn name_of<'d>(
    document: &'d Document<'_>,
    dict: &'d Dictionary<'_>,
    key: &[u8],
) -> Option<&'d [u8]> {
    dict.get_deref(key, document).ok()?.as_name().ok()
}

fn name_text(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    name_of(document, dict, key).map(|name| String::from_utf8_lossy(name).into_owned())
}

fn decode(bytes: &[u8]) -> String {
    pdfc_encoding::pdf::decode_text_string(bytes).text
}

fn text(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<String> {
    dict.get_deref(key, document)
        .ok()?
        .as_str()
        .ok()
        .map(decode)
}

/// The items of an array entry that `read` accepts.
fn list<T>(
    document: &Document<'_>,
    dict: &Dictionary<'_>,
    key: &[u8],
    read: impl Fn(&Object<'_>) -> Option<T>,
) -> Option<Vec<T>> {
    let items = dict.get_deref(key, document).ok()?.as_array().ok()?;
    let items = items.iter().take(LIST_MAX);
    Some(
        items
            .filter_map(|item| read(document.dereference(item)))
            .collect(),
    )
}

fn texts(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<Vec<String>> {
    list(document, dict, key, |item| item.as_str().ok().map(decode))
}

fn strings(document: &Document<'_>, dict: &Dictionary<'_>, key: &[u8]) -> Option<Vec<Vec<u8>>> {
    list(document, dict, key, |item| {
        item.as_str().ok().map(<[u8]>::to_vec)
    })
}

impl FieldLock {
    fn read(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<Self> {
        let permission = dict.get_deref(b"P", document).and_then(Object::as_i64).ok();
        Some(Self {
            fields: Locked::read(document, dict)?,
            permission: permission
                .and_then(|permission| u8::try_from(permission).ok())
                .filter(|permission| (1..=3).contains(permission)),
        })
    }

    pub(crate) fn dictionary(&self) -> Dictionary<'static> {
        let mut dict = Dictionary::with_capacity(4);
        dict.set("Type", Object::name("SigFieldLock"));
        self.fields.write(&mut dict);
        if let Some(permission) = self.permission {
            dict.set("P", i64::from(permission));
        }
        dict
    }

    /// The transform parameters of the signature that applies the lock.
    pub(crate) fn transform(&self) -> Dictionary<'static> {
        let mut dict = Dictionary::with_capacity(4);
        dict.set("Type", Object::name("TransformParams"));
        self.fields.write(&mut dict);
        dict.set("V", Object::name("1.2"));
        dict
    }
}

/// The bits of `/Ff` in seed values that make an entry binding. The third
/// speaks of the version of the dictionary, which nothing here depends on.
mod flag {
    pub(super) const FILTER: i64 = 1;
    pub(super) const FORMATS: i64 = 1 << 1;
    pub(super) const REASONS: i64 = 1 << 3;
    pub(super) const ATTESTATIONS: i64 = 1 << 4;
    pub(super) const REVOCATION: i64 = 1 << 5;
    pub(super) const DIGESTS: i64 = 1 << 6;
    pub(super) const LOCK_DOCUMENT: i64 = 1 << 7;
    pub(super) const APPEARANCE: i64 = 1 << 8;

    pub(super) const SUBJECTS: i64 = 1;
    pub(super) const ISSUERS: i64 = 1 << 1;
    pub(super) const POLICIES: i64 = 1 << 2;
    pub(super) const SUBJECT_NAMES: i64 = 1 << 3;
    pub(super) const KEY_USAGES: i64 = 1 << 5;
}

fn flags(document: &Document<'_>, dict: &Dictionary<'_>) -> i64 {
    let flags = dict.get_deref(b"Ff", document).and_then(Object::as_i64);
    flags.unwrap_or(0)
}

impl SeedCertificate {
    fn read(document: &Document<'_>, dict: &Dictionary<'_>) -> Self {
        let flags = flags(document, dict);
        let names = list(document, dict, b"SubjectDN", |item| {
            let item = item.as_dict().ok()?;
            let entries = item.iter().filter_map(|(key, value)| {
                let value = document.dereference(value).as_str().ok()?;
                Some((String::from_utf8_lossy(key).into_owned(), decode(value)))
            });
            Some(entries.collect())
        });
        Self {
            subjects: seed(strings(document, dict, b"Subject"), flags, flag::SUBJECTS),
            issuers: seed(strings(document, dict, b"Issuer"), flags, flag::ISSUERS),
            subject_names: seed(names, flags, flag::SUBJECT_NAMES),
            key_usages: seed(texts(document, dict, b"KeyUsage"), flags, flag::KEY_USAGES),
            policies: seed(strings(document, dict, b"OID"), flags, flag::POLICIES),
            url: text(document, dict, b"URL"),
            signature_policy: SignaturePolicy::read(document, dict),
        }
    }

    fn dictionary(&self) -> Dictionary<'static> {
        let mut dict = Dictionary::with_capacity(8);
        let mut flags = 0;
        dict.set("Type", Object::name("SVCert"));
        let mut binary = |key: &str, seed: &Option<Seed<Vec<Vec<u8>>>>, bit: i64| {
            if let Some(seed) = seed {
                let items = seed
                    .value
                    .iter()
                    .map(|bytes| Object::String(bytes.clone(), StringFormat::Hexadecimal));
                dict.set(key, Object::Array(items.collect()));
                flags |= if seed.required { bit } else { 0 };
            }
        };
        binary("Subject", &self.subjects, flag::SUBJECTS);
        binary("Issuer", &self.issuers, flag::ISSUERS);
        binary("OID", &self.policies, flag::POLICIES);
        if let Some(seed) = &self.subject_names {
            let items = seed.value.iter().map(|name| {
                let entries = name
                    .iter()
                    .map(|(key, value)| (key.as_str(), encode(value)));
                Object::Dictionary(entries.collect())
            });
            dict.set("SubjectDN", Object::Array(items.collect()));
            flags |= if seed.required {
                flag::SUBJECT_NAMES
            } else {
                0
            };
        }
        if let Some(seed) = &self.key_usages {
            dict.set("KeyUsage", text_array(&seed.value));
            flags |= if seed.required { flag::KEY_USAGES } else { 0 };
        }
        if let Some(url) = &self.url {
            dict.set("URL", encode(url));
        }
        if let Some(policy) = &self.signature_policy {
            policy.write(&mut dict);
        }
        dict.set("Ff", flags);
        dict
    }

    /// Whether `identity` fits, as far as the values bind.
    fn check(&self, identity: &SignerIdentity<'_>) -> Result<(), SignError> {
        let certificate = Certificate::parse(identity.certificate)?;
        let refused = |what| Err(SignError::SeedValue(what));
        if let Some(subjects) = binding(self.subjects.as_ref())
            && !subjects.iter().any(|subject| subject == certificate.raw)
        {
            return refused("the certificates that may sign");
        }
        if let Some(issuers) = binding(self.issuers.as_ref()) {
            // Among the certificates that come along, or named as the
            // issuer and with a signature that holds.
            let mut chain = vec![certificate.clone()];
            chain.extend(
                identity
                    .chain
                    .iter()
                    .filter_map(|raw| Certificate::parse(raw).ok()),
            );
            let issued = issuers.iter().any(|issuer| {
                let along = chain
                    .iter()
                    .skip(1)
                    .any(|member| member.raw == issuer.as_slice());
                along
                    || Certificate::parse(issuer).is_ok_and(|issuer| {
                        let mut members = chain.iter();
                        members.any(|member| {
                            member.issuer.matches(&issuer.subject) && member.is_signed_by(&issuer)
                        })
                    })
            });
            if !issued {
                return refused("the issuers of the certificate");
            }
        }
        if let Some(names) = binding(self.subject_names.as_ref())
            && !names
                .iter()
                .any(|name| has_name(&certificate.subject, name))
        {
            return refused("the name in the certificate");
        }
        if let Some(usages) = binding(self.key_usages.as_ref())
            && !usages
                .iter()
                .any(|usage| has_usage(certificate.key_usage, usage))
        {
            return refused("the usage of the key");
        }
        if binding(self.policies.as_ref()).is_some() {
            // Certificate policies are not read, so none can be confirmed.
            return refused("the policies of the certificate, which are not checked here");
        }
        if self.signature_policy.is_some() {
            // No flag says whether it binds, so it does.
            return refused("the policy to sign under, which this crate does not write");
        }
        Ok(())
    }
}

impl SignaturePolicy {
    fn read(document: &Document<'_>, dict: &Dictionary<'_>) -> Option<Self> {
        let hash = dict.get_deref(b"SignaturePolicyHashValue", document).ok();
        let hash = hash.and_then(|hash| hash.as_str().ok());
        Some(Self {
            identifier: text(document, dict, b"SignaturePolicyOID")?,
            hash: hash.unwrap_or_default().to_vec(),
            hash_algorithm: name_text(document, dict, b"SignaturePolicyHashAlgorithm"),
            commitments: texts(document, dict, b"SignaturePolicyCommitmentType")
                .unwrap_or_default(),
        })
    }

    fn write(&self, dict: &mut Dictionary<'static>) {
        dict.set("SignaturePolicyOID", encode(&self.identifier));
        if !self.hash.is_empty() {
            let hash = Object::String(self.hash.clone(), StringFormat::Hexadecimal);
            dict.set("SignaturePolicyHashValue", hash);
        }
        if let Some(name) = &self.hash_algorithm {
            dict.set("SignaturePolicyHashAlgorithm", Object::name(name.as_str()));
        }
        if !self.commitments.is_empty() {
            let commitments = text_array(&self.commitments);
            dict.set("SignaturePolicyCommitmentType", commitments);
        }
    }
}

/// `value` with its flag, when there is one.
fn seed<T>(value: Option<T>, flags: i64, bit: i64) -> Option<Seed<T>> {
    value.map(|value| Seed {
        value,
        required: flags & bit != 0,
    })
}

/// The value of a seed that binds.
fn binding<T>(seed: Option<&Seed<T>>) -> Option<&T> {
    seed.filter(|seed| seed.required).map(|seed| &seed.value)
}

/// The object identifier behind the short name of an attribute, in DER
/// without its header, or that of a dotted number.
fn attribute_identifier(name: &str) -> Option<Vec<u8>> {
    let short: &[u8] = match name.to_ascii_lowercase().as_str() {
        "cn" => &[0x55, 4, 3],
        "sn" | "surname" => &[0x55, 4, 4],
        "serialnumber" => &[0x55, 4, 5],
        "c" => &[0x55, 4, 6],
        "l" => &[0x55, 4, 7],
        "st" => &[0x55, 4, 8],
        "o" => &[0x55, 4, 10],
        "ou" => &[0x55, 4, 11],
        "title" | "t" => &[0x55, 4, 12],
        "gn" | "givenname" => &[0x55, 4, 42],
        "e" | "email" | "emailaddress" => &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 1],
        _ => &[],
    };
    if !short.is_empty() {
        return Some(short.to_vec());
    }
    let numbers: Option<Vec<u32>> = name.split('.').map(|part| part.parse().ok()).collect();
    let numbers = numbers.filter(|numbers| numbers.len() >= 2 && numbers[0] <= 2)?;
    let first = numbers[0].checked_mul(40)?.checked_add(numbers[1])?;
    let mut encoded = Vec::new();
    for number in std::iter::once(first).chain(numbers[2..].iter().copied()) {
        let digits = (1..=4)
            .filter(|&digit| number >> (7 * digit) != 0)
            .max()
            .unwrap_or(0);
        for digit in (0..=digits).rev() {
            let more = if digit > 0 { 0x80 } else { 0 };
            encoded.push((number >> (7 * digit)) as u8 & 0x7f | more);
        }
    }
    Some(encoded)
}

fn has_name(subject: &Name<'_>, wanted: &BTreeMap<String, String>) -> bool {
    let attributes = subject.attributes();
    wanted.iter().all(|(name, value)| {
        attribute_identifier(name).is_some_and(|kind| {
            let mut attributes = attributes.iter();
            attributes.any(|(own, text)| *own == kind.as_slice() && text == value)
        })
    })
}

/// Whether the key usage bits (`digitalSignature` lowest) fit `pattern`.
fn has_usage(usage: Option<u32>, pattern: &str) -> bool {
    // Without the extension a key may be used for everything.
    let usage = usage.unwrap_or(u32::MAX);
    pattern.bytes().take(9).enumerate().all(|(bit, wanted)| {
        let set = usage >> bit & 1 == 1;
        match wanted {
            b'0' => !set,
            b'1' => set,
            _ => true,
        }
    })
}

/// The name of `hash` in seed values.
fn digest_name(hash: HashAlgorithm) -> Option<&'static str> {
    Some(match hash {
        HashAlgorithm::Sha1 => "SHA1",
        HashAlgorithm::Sha256 => "SHA256",
        HashAlgorithm::Sha384 => "SHA384",
        HashAlgorithm::Sha512 => "SHA512",
        HashAlgorithm::Sha3_256 => "SHA3-256",
        HashAlgorithm::Sha3_384 => "SHA3-384",
        HashAlgorithm::Sha3_512 => "SHA3-512",
        HashAlgorithm::Shake256 => "SHAKE256",
        _ => return None,
    })
}

impl SeedValues {
    fn read(document: &Document<'_>, dict: &Dictionary<'_>) -> Self {
        let flags = flags(document, dict);
        let names = |key: &[u8]| {
            list(document, dict, key, |item| {
                let name = item.as_name().or_else(|_| item.as_str()).ok()?;
                Some(String::from_utf8_lossy(name).into_owned())
            })
        };
        let kind = dict.get_deref(b"MDP", document).and_then(Object::as_dict);
        let kind = kind.and_then(|kind| kind.get_deref(b"P", document)?.as_i64());
        let kind = match kind {
            Ok(0) => Some(SeedKind::Approval),
            Ok(permission @ 1..=3) => Some(SeedKind::Certification(permission as u8)),
            _ => None,
        };
        let timestamp = dict
            .get_deref(b"TimeStamp", document)
            .and_then(Object::as_dict);
        let timestamp = timestamp.ok().and_then(|stamp| {
            Some(SeedTimestamp {
                url: text(document, stamp, b"URL")?,
                required: self::flags(document, stamp) & 1 != 0,
            })
        });
        let revocation = dict
            .get_deref(b"AddRevInfo", document)
            .and_then(Object::as_bool);
        let lock_document = name_of(document, dict, b"LockDocument").map(|value| match value {
            b"true" => Some(true),
            b"false" => Some(false),
            _ => None,
        });
        let certificate = dict.get_deref(b"Cert", document).and_then(Object::as_dict);
        Self {
            filter: seed(name_text(document, dict, b"Filter"), flags, flag::FILTER),
            formats: seed(names(b"SubFilter"), flags, flag::FORMATS),
            digests: seed(names(b"DigestMethod"), flags, flag::DIGESTS),
            reasons: seed(texts(document, dict, b"Reasons"), flags, flag::REASONS)
                // Required without a list: no reason may be given.
                .or_else(|| seed(Some(Vec::new()), flags, flag::REASONS))
                .filter(|reasons| reasons.required || !reasons.value.is_empty()),
            kind,
            timestamp,
            attestations: seed(
                texts(document, dict, b"LegalAttestation"),
                flags,
                flag::ATTESTATIONS,
            ),
            revocation: seed(revocation.ok(), flags, flag::REVOCATION),
            lock_document: seed(lock_document, flags, flag::LOCK_DOCUMENT),
            appearance: seed(
                text(document, dict, b"AppearanceFilter"),
                flags,
                flag::APPEARANCE,
            ),
            certificate: certificate
                .ok()
                .map(|certificate| SeedCertificate::read(document, certificate)),
        }
    }

    fn dictionary(&self) -> Dictionary<'static> {
        let mut dict = Dictionary::with_capacity(12);
        let mut flags = 0;
        dict.set("Type", Object::name("SV"));
        let mut put = |key: &str, value: Option<(Object<'static>, bool)>, bit: i64| {
            if let Some((value, required)) = value {
                dict.set(key, value);
                flags |= if required { bit } else { 0 };
            }
        };
        let names = |names: &[String]| {
            Object::Array(
                names
                    .iter()
                    .map(|name| Object::name(name.as_str()))
                    .collect(),
            )
        };
        let filter = self.filter.as_ref();
        put(
            "Filter",
            filter.map(|f| (Object::name(f.value.as_str()), f.required)),
            flag::FILTER,
        );
        let formats = self.formats.as_ref();
        put(
            "SubFilter",
            formats.map(|f| (names(&f.value), f.required)),
            flag::FORMATS,
        );
        let digests = self.digests.as_ref();
        put(
            "DigestMethod",
            digests.map(|d| {
                let items = d
                    .value
                    .iter()
                    .map(|name| Object::string_literal(name.as_str()));
                (Object::Array(items.collect()), d.required)
            }),
            flag::DIGESTS,
        );
        for (key, seed, bit) in [
            ("Reasons", &self.reasons, flag::REASONS),
            ("LegalAttestation", &self.attestations, flag::ATTESTATIONS),
        ] {
            let value = seed.as_ref().map(|s| (text_array(&s.value), s.required));
            put(key, value, bit);
        }
        let revocation = self.revocation.as_ref();
        put(
            "AddRevInfo",
            revocation.map(|r| (Object::Boolean(r.value), r.required)),
            flag::REVOCATION,
        );
        let lock = self.lock_document.as_ref();
        put(
            "LockDocument",
            lock.map(|l| {
                let value = match l.value {
                    Some(true) => "true",
                    Some(false) => "false",
                    None => "auto",
                };
                (Object::name(value), l.required)
            }),
            flag::LOCK_DOCUMENT,
        );
        let appearance = self.appearance.as_ref();
        put(
            "AppearanceFilter",
            appearance.map(|a| (encode(&a.value), a.required)),
            flag::APPEARANCE,
        );
        if let Some(kind) = self.kind {
            let permission = match kind {
                SeedKind::Approval => 0,
                SeedKind::Certification(permission) => i64::from(permission),
            };
            dict.set("MDP", Dictionary::from_iter([("P", permission)]));
        }
        if let Some(stamp) = &self.timestamp {
            let entries = [
                ("URL", encode(&stamp.url)),
                ("Ff", Object::Integer(i64::from(stamp.required))),
            ];
            dict.set("TimeStamp", Dictionary::from_iter(entries));
        }
        if let Some(certificate) = &self.certificate {
            dict.set("Cert", certificate.dictionary());
        }
        dict.set("Ff", flags);
        dict
    }

    /// Whether a signature with `options` keeps to these values, as far as
    /// they bind. `identity` and `timestamped` are the signer and whether
    /// the signature gets a timestamp, where the caller knows them.
    ///
    /// # Errors
    /// [`SignError::SeedValue`] with the value that is not kept.
    pub fn check(
        &self,
        options: &SigningOptions<'_>,
        identity: Option<&SignerIdentity<'_>>,
        timestamped: Option<bool>,
    ) -> Result<(), SignError> {
        let refused = |what| Err(SignError::SeedValue(what));
        if binding(self.filter.as_ref()).is_some_and(|filter| filter != "Adobe.PPKLite") {
            return refused("the signature handler");
        }
        let format = "ETSI.CAdES.detached";
        if binding(self.formats.as_ref())
            .is_some_and(|formats| !formats.iter().any(|f| f == format))
        {
            return refused("the signature format");
        }
        if let Some(reasons) = binding(self.reasons.as_ref()) {
            let none = reasons.is_empty() || reasons.iter().all(|reason| reason == ".");
            let kept = match options.reason {
                Some(reason) => !none && reasons.iter().any(|listed| listed == reason),
                None => none,
            };
            if !kept {
                return refused("the reasons for signing");
            }
        }
        let kind = options.certification.map(SeedKind::Certification);
        if self
            .kind
            .is_some_and(|wanted| wanted != kind.unwrap_or(SeedKind::Approval))
        {
            return refused("the kind of signature");
        }
        if binding(self.revocation.as_ref()) == Some(&true) {
            // Validation data goes into the document, not the signature.
            return refused("revocation information inside the signature");
        }
        if binding(self.appearance.as_ref()).is_some() {
            return refused("a named appearance");
        }
        if options.certification.is_some() && binding(self.attestations.as_ref()).is_some() {
            return refused("a legal attestation");
        }
        if let Some(stamp) = &self.timestamp
            && stamp.required
            && timestamped == Some(false)
        {
            return refused("a timestamp");
        }
        if let Some(identity) = identity {
            if let Some(digests) = binding(self.digests.as_ref()) {
                let own = digest_name(content_digest(&identity.scheme));
                if !own.is_some_and(|own| digests.iter().any(|d| d.eq_ignore_ascii_case(own))) {
                    return refused("the digest");
                }
            }
            if let Some(certificate) = &self.certificate {
                certificate.check(identity)?;
            }
        }
        Ok(())
    }
}

// ----- fields -------------------------------------------------------------------

/// A form field met on a walk: its full name, its object and its
/// dictionary, and whether it is a signature field.
struct Visited<'d, 'a> {
    name: String,
    object: Option<ObjectId>,
    dict: &'d Dictionary<'a>,
    is_signature: bool,
}

/// Calls `visit` for every form field that has a name.
fn walk<'d, 'a>(document: &'d Document<'a>, mut visit: impl FnMut(Visited<'d, 'a>)) {
    let fields = document
        .catalog()
        .and_then(|catalog| catalog.get_deref(b"AcroForm", document)?.as_dict())
        .and_then(|form| form.get_deref(b"Fields", document)?.as_array());
    let Ok(fields) = fields else {
        return;
    };
    let mut stack: Vec<(&'d Object<'a>, String, bool)> = fields
        .iter()
        .rev()
        .map(|field| (field, String::new(), false))
        .collect();
    let mut seen = std::collections::HashSet::new();
    let mut steps = 0_usize;
    while let Some((field, above, inherited)) = stack.pop() {
        steps += 1;
        let object = field.as_reference().ok();
        if steps > FIELDS_MAX || object.is_some_and(|id| !seen.insert(id)) {
            continue;
        }
        let Ok(dict) = document.dereference(field).as_dict() else {
            continue;
        };
        let own = text(document, dict, b"T");
        let name = match &own {
            Some(own) if above.is_empty() => own.clone(),
            Some(own) => format!("{above}.{own}"),
            None => above,
        };
        let is_signature = name_of(document, dict, b"FT").map_or(inherited, |kind| kind == b"Sig");
        if let Ok(kids) = dict.get_deref(b"Kids", document).and_then(Object::as_array) {
            let kids = kids.iter().rev();
            stack.extend(kids.map(|kid| (kid, name.clone(), is_signature)));
        }
        if own.is_some() {
            visit(Visited {
                name,
                object,
                dict,
                is_signature,
            });
        }
    }
}

/// The signature fields of `document`, signed or not, in the order of the
/// form.
#[must_use]
pub fn signature_fields(document: &Document<'_>) -> Vec<SignatureField> {
    let mut found = Vec::new();
    walk(document, |field| {
        let Some(object) = field.object.filter(|_| field.is_signature) else {
            return;
        };
        let sub = |key: &[u8]| field.dict.get_deref(key, document).ok()?.as_dict().ok();
        let value = field.dict.get_deref(b"V", document);
        found.push(SignatureField {
            name: field.name,
            object,
            signed: value.is_ok_and(|value| !value.is_null()),
            lock: sub(b"Lock").and_then(|lock| FieldLock::read(document, lock)),
            seed: sub(b"SV").map(|seed| SeedValues::read(document, seed)),
        });
    });
    found
}

impl Signature<'_> {
    /// The fields this signature locks: what its own `FieldMDP` transform
    /// says, with the permission of the lock of its field.
    #[must_use]
    pub fn field_lock(&self, document: &Document<'_>) -> Option<FieldLock> {
        let own = document.get_dictionary(self.object?).ok()?;
        let references = own
            .get_deref(b"Reference", document)
            .ok()?
            .as_array()
            .ok()?;
        let fields = references.iter().take(LIST_MAX).find_map(|reference| {
            let reference = document.dereference(reference).as_dict().ok()?;
            if name_of(document, reference, b"TransformMethod")? != b"FieldMDP" {
                return None;
            }
            let parameters = reference.get_deref(b"TransformParams", document).ok()?;
            Locked::read(document, parameters.as_dict().ok()?)
        })?;
        let lock = signature_fields(document)
            .into_iter()
            .find(|field| Some(&field.name) == self.field_name.as_ref())
            .and_then(|field| field.lock);
        Some(FieldLock {
            fields,
            permission: lock.and_then(|lock| lock.permission),
        })
    }

    /// The names of the fields that this signature locks and that hold
    /// another value now than when it was made, or that came or went since.
    /// `document` is the whole `file` as loaded by the caller, and `file`
    /// carries the password of an encrypted one ([`PdfFile`]).
    ///
    /// Empty for a signature without a lock. A signature whose signed
    /// revision cannot be read on its own yields every locked field.
    #[must_use]
    pub fn broken_locks<'f>(
        &self,
        file: impl Into<PdfFile<'f>>,
        document: &Document<'_>,
    ) -> Vec<String> {
        let file = file.into();
        let Some(lock) = self.field_lock(document) else {
            return Vec::new();
        };
        let values = |document: &Document<'_>| {
            let mut values: BTreeMap<String, Option<String>> = BTreeMap::new();
            walk(document, |field| {
                if lock.fields.covers(&field.name) {
                    let value = field.dict.get_deref(b"V", document).ok();
                    let value = value.filter(|value| !value.is_null());
                    values.insert(field.name, value.map(|value| spelled(document, value)));
                }
            });
            values
        };
        let now = values(document);
        let covered = self.coverage(file.bytes).ok();
        let signed = covered.and_then(|covered| file.revision(covered.signed_len));
        let Some(signed) = signed.and_then(|signed| signed.load().ok()) else {
            return now.into_keys().collect();
        };
        let then = values(&signed);
        let mut names: Vec<String> = now
            .iter()
            .filter(|(name, value)| then.get(*name) != Some(value))
            .map(|(name, _)| name.clone())
            .collect();
        names.extend(then.into_keys().filter(|name| !now.contains_key(name)));
        names
    }
}

/// A value as text, to compare two revisions. Signatures compare by their
/// reference, since the object itself is compared by
/// [`Signature::later_changes`].
fn spelled(document: &Document<'_>, value: &Object<'_>) -> String {
    match value {
        Object::String(bytes, _) => decode(bytes),
        Object::Array(items) => {
            let items = items.iter().take(LIST_MAX);
            let items = items.map(|item| match document.dereference(item) {
                Object::String(bytes, _) => decode(bytes),
                other => format!("{other:?}"),
            });
            items.collect::<Vec<_>>().join("\u{0}")
        }
        Object::Dictionary(_) | Object::Stream(_) => "signed".to_owned(),
        other => format!("{other:?}"),
    }
}

// ----- writing ------------------------------------------------------------------

/// Adds an empty signature field to the form of `document`, which gets a
/// form when it has none. A visible field in a tagged document gets a tag
/// after everything else in the reading order. Returns the field.
///
/// This changes the document itself: save it whole, before anyone signs.
///
/// # Errors
/// [`SignError::Malformed`] for a name that is empty, has a period in it
/// or is in use, for a permission or a certification outside 1 to 3, for a
/// place outside the document or without an area, and when the form cannot
/// take the field.
///
/// # Examples
/// ```
/// # use pdfc_core::{Dictionary, Document, Object};
/// use pdfc_sign::field::{FieldLock, Locked, NewSignatureField, add_signature_field};
/// use pdfc_sign::field::signature_fields;
/// # let mut document = Document::with_version("2.0");
/// # let root = document.new_object_id();
/// # let page = Dictionary::from_iter([("Type", Object::name("Page")), ("Parent", root.into())]);
/// # let page = document.add_object(page);
/// # let mut pages = Dictionary::from_iter([("Type", Object::name("Pages"))]);
/// # pages.set("Kids", Object::Array(vec![page.into()]));
/// # pages.set("Count", 1);
/// # document.objects.insert(root, pages.into());
/// # let mut catalog = Dictionary::from_iter([("Type", Object::name("Catalog"))]);
/// # catalog.set("Pages", root);
/// # let catalog = document.add_object(catalog);
/// # document.trailer.set("Root", catalog);
/// let field = NewSignatureField {
///     name: "Approval",
///     place: None,
///     tooltip: Some("Signature of the head of department"),
///     lock: Some(FieldLock { fields: Locked::All, permission: Some(2) }),
///     seed: None,
/// };
/// add_signature_field(&mut document, &field).unwrap();
/// assert_eq!(signature_fields(&document)[0].name, "Approval");
/// ```
pub fn add_signature_field(
    document: &mut Document<'_>,
    field: &NewSignatureField<'_>,
) -> Result<ObjectId, SignError> {
    if field.name.is_empty() || field.name.contains('.') {
        return Err(SignError::Malformed("name of a signature field"));
    }
    let allowed = |permission: u8| (1..=3).contains(&permission);
    let lock = field.lock.as_ref().and_then(|lock| lock.permission);
    let certified = field.seed.as_ref().and_then(|seed| match seed.kind {
        Some(SeedKind::Certification(permission)) => Some(permission),
        _ => None,
    });
    if lock
        .into_iter()
        .chain(certified)
        .any(|permission| !allowed(permission))
    {
        return Err(SignError::Malformed(
            "permission after signing outside 1 to 3",
        ));
    }
    let mut taken = false;
    walk(document, |known| taken |= known.name == field.name);
    if taken {
        return Err(SignError::Malformed("name of a field that exists"));
    }
    let place = field
        .place
        .map(|place| Spot::at(document, place))
        .transpose()?;
    let page = match &place {
        Some((page, _)) => *page,
        None => *document
            .page_ids()
            .first()
            .ok_or(SignError::Malformed("document without pages"))?,
    };
    let mut dict = Dictionary::with_capacity(12);
    dict.set("Type", Object::name("Annot"));
    dict.set("Subtype", Object::name("Widget"));
    dict.set("FT", Object::name("Sig"));
    dict.set("T", encode(field.name));
    if let Some(tooltip) = field.tooltip {
        dict.set("TU", encode(tooltip));
    }
    let rect = match &place {
        Some((_, spot)) => spot.rect_object(),
        None => Object::Array(vec![Object::Integer(0); 4]),
    };
    dict.set("Rect", rect);
    dict.set("F", 132);
    dict.set("P", page);
    if let Some(lock) = &field.lock {
        let lock = document.add_object(lock.dictionary());
        dict.set("Lock", lock);
    }
    if let Some(seed) = &field.seed {
        let seed = document.add_object(seed.dictionary());
        dict.set("SV", seed);
    }
    let widget = document.add_object(dict);
    place_widget(document, page, widget)?;
    if place.is_some() {
        tag_widget(document, page, widget);
    }
    Ok(widget)
}

fn encode(value: &str) -> Object<'static> {
    let bytes = pdfc_encoding::pdf::encode_text_string(value);
    Object::String(bytes, StringFormat::Literal)
}

fn text_array(values: &[String]) -> Object<'static> {
    Object::Array(values.iter().map(|value| encode(value)).collect())
}
