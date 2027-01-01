//! Signing in two steps, as the browser's keys answer later: work out what
//! the key has to sign, and put its signature in. Nothing is kept in
//! between: the second step does the first one again and compares.

use pdfc_core::Document;
use pdfc_crypto::hash::HashAlgorithm;
use pdfc_crypto::rsa::MaskGeneration;
use pdfc_sign::SignError;
use pdfc_sign::algorithm::SignatureScheme;
use pdfc_sign::encode::SignerIdentity;
use pdfc_sign::signing::{Signer, SigningOptions, sign, sign_visible};
use pdfc_sign::visible::{Look, Place, Visible, description};
use pdfc_sign::x509::Certificate;

use crate::failure::Failure;
use crate::wire::Reader;

/// Most certificates in a chain.
const CHAIN_MAX: usize = 16;
/// Most lines in a visible signature.
const LINES_MAX: usize = 64;

impl From<SignError> for Failure {
    fn from(error: SignError) -> Self {
        match error {
            SignError::Unsupported(what) => Self::unsupported(what),
            SignError::Password => Self::encrypted(),
            SignError::TooLarge(_) => Self::limit(error.to_string()),
            other => Self::invalid(other.to_string()),
        }
    }
}

/// What both steps are told: `u8` scheme (see [`scheme`]), `bytes` the
/// signer's certificate, `u32` count of further certificates and each as
/// `bytes`, `text` name of the signature field, `text` the signer's name,
/// reason, place and contact (each may be empty), `f64` seconds since 1970,
/// `u8` 1 when the signature is to be seen and then `u32` page, four `f64`
/// left, bottom, right and top, and `u32` count of lines and each as `text`
/// (none for the usual ones), `rest` the PDF.
struct Request<'a> {
    scheme: SignatureScheme,
    certificate: &'a [u8],
    chain: Vec<&'a [u8]>,
    options: SigningOptions<'a>,
    shown: Option<(Place, Vec<String>)>,
    pdf: &'a [u8],
}

/// 1 to 3: RSA with PKCS #1 v1.5 padding and SHA-256, SHA-384 or SHA-512.
/// 4 to 6: RSA-PSS with the same, and a salt as long as the hash. 7 to 9:
/// ECDSA with the same. 10: Ed25519.
fn scheme(number: u8) -> Result<SignatureScheme, Failure> {
    let hash = |step: u8| {
        [
            HashAlgorithm::Sha256,
            HashAlgorithm::Sha384,
            HashAlgorithm::Sha512,
        ][usize::from(step)]
    };
    Ok(match number {
        1..=3 => SignatureScheme::RsaPkcs1(hash(number - 1)),
        4..=6 => SignatureScheme::RsaPss {
            hash: hash(number - 4),
            mask: MaskGeneration::Mgf1(hash(number - 4)),
            salt_len: hash(number - 4).output_len(),
        },
        7..=9 => SignatureScheme::Ecdsa(hash(number - 7)),
        10 => SignatureScheme::Ed25519,
        _ => return Err(Failure::unsupported("signature scheme")),
    })
}

fn place(request: &mut Reader<'_>) -> Result<Place, Failure> {
    let page = request
        .u32()?
        .checked_sub(1)
        .ok_or_else(|| Failure::invalid("pages are counted from 1"))?;
    let rect = [
        request.f64()?,
        request.f64()?,
        request.f64()?,
        request.f64()?,
    ];
    Ok(Place {
        page: page as usize,
        rect,
    })
}

impl<'a> Request<'a> {
    fn read(mut request: Reader<'a>) -> Result<Self, Failure> {
        let scheme = scheme(request.u8()?)?;
        let certificate = request.bytes()?;
        let chain = request.list(CHAIN_MAX, Reader::bytes)?;
        let field_name = request.text()?;
        let mut said = || {
            request
                .text()
                .map(|text| (!text.is_empty()).then_some(text))
        };
        let options = SigningOptions {
            field_name,
            signer_name: said()?,
            reason: said()?,
            location: said()?,
            contact_info: said()?,
            time: Some(request.f64()? as i64),
            ..SigningOptions::default()
        };
        let shown = if request.flag()? {
            let place = place(&mut request)?;
            let mut lines = request.list(LINES_MAX, |r| r.text().map(str::to_owned))?;
            if lines.is_empty() {
                lines = description(&options);
            }
            Some((place, lines))
        } else {
            None
        };
        Ok(Self {
            scheme,
            certificate,
            chain,
            options,
            shown,
            pdf: request.rest(),
        })
    }

    /// Signs with `signer`, which gets what is to be signed.
    fn sign(&self, signer: &mut Signer<'_>) -> Result<Vec<u8>, SignError> {
        let identity = SignerIdentity {
            certificate: self.certificate,
            chain: &self.chain,
            scheme: self.scheme,
        };
        match &self.shown {
            None => sign(self.pdf, &self.options, &identity, signer, None),
            Some((place, lines)) => {
                let visible = Visible {
                    place: Some(*place),
                    look: Look::Text(lines),
                    tooltip: None,
                };
                sign_visible(self.pdf, &self.options, &visible, &identity, signer, None)
            }
        }
    }
}

pub(crate) fn prepare(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let request = Request::read(Reader::new(request))?;
    let document = Document::load(request.pdf)?;
    // Another revision of an encrypted file needs fresh random numbers,
    // which the module doesn't have.
    if document.is_encrypted() || document.was_encrypted() {
        return Err(Failure::encrypted());
    }
    drop(document);
    Certificate::parse(request.certificate)
        .map_err(|error| Failure::from(error).at("the certificate"))?;
    let mut to_sign = None;
    let stopped = request.sign(&mut |bytes| {
        to_sign = Some(bytes.to_vec());
        Err(SignError::SignatureInvalid)
    });
    match (to_sign, stopped) {
        (Some(to_sign), _) => Ok(to_sign),
        (None, Err(error)) => Err(error.into()),
        (None, Ok(_)) => unreachable!("nothing is signed without the signer"),
    }
}

pub(crate) fn finish(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let (signature, signed) = (request.bytes()?, request.bytes()?);
    let request = Request::read(request)?;
    // A signature that doesn't hold would only be noticed by whoever gets
    // the file.
    let key = Certificate::parse(request.certificate)?.public_key?;
    if !key.verify(&request.scheme, signed, signature) {
        return Err(Failure::invalid(
            "the signature does not hold for the certificate: is it the key that belongs to it?",
        ));
    }
    let file = request.sign(&mut |bytes| {
        if bytes == signed {
            Ok(signature.to_vec())
        } else {
            Err(SignError::DigestMismatch)
        }
    })?;
    Ok(file)
}
