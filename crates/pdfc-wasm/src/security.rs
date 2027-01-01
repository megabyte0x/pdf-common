//! Passwords.

use pdfc_core::{Document, EncryptionSettings, Permissions};
use pdfc_ops::doc::{self, PASSWORD_BYTES_MAX};

use crate::failure::Failure;
use crate::pages::open;
use crate::wire::Reader;

/// Fewest random bytes that the host has to bring: as many as the file key
/// of AES-256 has, as the module has no randomness of its own.
const SEED_BYTES_MIN: usize = 32;

fn password<'a>(request: &mut Reader<'a>) -> Result<&'a str, Failure> {
    let password = request.text()?;
    if password.len() > PASSWORD_BYTES_MAX {
        return Err(Failure::limit("the password is too long"));
    }
    Ok(password)
}

/// The permissions are bits, from the lowest: print, change, copy, comment,
/// fill in forms, put pages together, print in full quality.
fn permissions(bits: u32) -> Permissions {
    let allowed = |bit: u32| bits >> bit & 1 == 1;
    Permissions {
        print: allowed(0),
        modify: allowed(1),
        copy: allowed(2),
        annotate: allowed(3),
        fill_forms: allowed(4),
        // PDF 2.0 always allows it.
        accessibility: true,
        assemble: allowed(5),
        print_high_quality: allowed(6),
    }
}

pub(crate) fn encrypt(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let remove_signatures = request.flag()?;
    let seed = request.bytes()?;
    if seed.len() < SEED_BYTES_MIN {
        return Err(Failure::invalid("the seed is too short"));
    }
    let (user, owner) = (password(&mut request)?, password(&mut request)?);
    if user.is_empty() && owner.is_empty() {
        return Err(Failure::invalid("there is no password"));
    }
    let settings = EncryptionSettings {
        permissions: permissions(request.u32()?),
        seed: Some(seed.to_vec()),
        ..EncryptionSettings::aes256(user.as_bytes(), owner.as_bytes())
    };
    let mut document = open(request.rest(), remove_signatures)?;
    doc::remove_unused_objects(&mut document);
    Ok(doc::save_encrypted(&document, &settings)?)
}

pub(crate) fn decrypt(request: &[u8]) -> Result<Vec<u8>, Failure> {
    let mut request = Reader::new(request);
    let password = password(&mut request)?;
    let pdf = request.rest();
    let loaded = Document::load(pdf)?;
    if !loaded.is_encrypted() && !loaded.was_encrypted() {
        return Ok(pdf.to_vec());
    }
    // Whoever may open the file without a password may also say so.
    let locked = loaded.is_encrypted();
    drop(loaded);
    let mut document = doc::open_with_password(pdf, password.as_bytes()).map_err(|error| {
        match doc::open_with_password(pdf, password.as_bytes()) {
            Err(pdfc_ops::OpsError::Unsupported("wrong password")) if locked => {
                Failure::password("the password is wrong")
            }
            _ => error.into(),
        }
    })?;
    Ok(crate::pages::save(&mut document))
}
