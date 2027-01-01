//! How to encrypt a PDF on save.

use pdfc_core::{EncryptionAlgorithm, EncryptionSettings, Permissions};
use pyo3::prelude::*;

use crate::document::latin1;
use crate::failure::{Failure, Outcome};

/// The names of the permissions in Python, as `allow` takes them.
const PERMISSIONS: [&str; 8] = [
    "print",
    "print-high-quality",
    "modify",
    "copy",
    "annotate",
    "fill-forms",
    "accessibility",
    "assemble",
];

/// Passwords, cipher and permissions for a saved PDF.
#[pyclass(module = "pdfc", frozen)]
pub(crate) struct Encryption {
    settings: EncryptionSettings,
}

impl Encryption {
    pub(crate) fn settings(&self) -> &EncryptionSettings {
        &self.settings
    }
}

#[pymethods]
impl Encryption {
    #[new]
    #[pyo3(signature = (*, user_password="", owner_password="", algorithm="aes-256", allow=None))]
    fn new(
        user_password: &str,
        owner_password: &str,
        algorithm: &str,
        allow: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        if user_password.is_empty() && owner_password.is_empty() {
            return Err(Failure::Value("give at least one password".to_owned()).into());
        }
        let algorithm = match algorithm {
            "aes-256" => EncryptionAlgorithm::Aes256,
            "aes-128" => EncryptionAlgorithm::Aes128,
            other => {
                return Err(Failure::Value(format!(
                    "algorithm is \"aes-256\" or \"aes-128\", not {other:?}"
                ))
                .into());
            }
        };
        let settings = EncryptionSettings {
            algorithm,
            permissions: permissions(allow)?,
            ..EncryptionSettings::aes256(
                &password(user_password, algorithm)?,
                &password(owner_password, algorithm)?,
            )
        };
        Ok(Self { settings })
    }

    /// Without the passwords, which would end up in logs.
    fn __repr__(&self) -> &'static str {
        match self.settings.algorithm {
            EncryptionAlgorithm::Aes128 => "<pdfc.Encryption aes-128>",
            _ => "<pdfc.Encryption aes-256>",
        }
    }
}

/// `text` as the file stores it. A password that would be cut short, or
/// that other programs couldn't type, is refused.
fn password(text: &str, algorithm: EncryptionAlgorithm) -> Outcome<Vec<u8>> {
    let (bytes, bytes_max) = if algorithm.is_aes256() {
        if let Err(error) = pdfc_encoding::saslprep_query(text) {
            return Err(Failure::Value(format!("unusable password: {error}")));
        }
        (text.as_bytes().to_vec(), 127)
    } else {
        let bytes = latin1(text).ok_or_else(|| {
            Failure::Value("aes-128 takes passwords in Latin letters only; use aes-256".to_owned())
        })?;
        (bytes, 32)
    };
    if bytes.len() > bytes_max {
        return Err(Failure::Value(format!(
            "the password is longer than {bytes_max} bytes"
        )));
    }
    Ok(bytes)
}

fn permissions(allow: Option<&Bound<'_, PyAny>>) -> PyResult<Permissions> {
    let Some(allow) = allow else {
        return Ok(Permissions::ALL);
    };
    if allow.is_instance_of::<pyo3::types::PyString>() {
        return Err(Failure::Value("allow takes a list of permissions".to_owned()).into());
    }
    let mut permissions = Permissions::NONE;
    for name in allow.try_iter()? {
        let name: String = name?.extract()?;
        let permission = match name.as_str() {
            "print" => &mut permissions.print,
            "print-high-quality" => {
                // It says how well to print, so it needs the other one too.
                permissions.print = true;
                &mut permissions.print_high_quality
            }
            "modify" => &mut permissions.modify,
            "copy" => &mut permissions.copy,
            "annotate" => &mut permissions.annotate,
            "fill-forms" => &mut permissions.fill_forms,
            "accessibility" => &mut permissions.accessibility,
            "assemble" => &mut permissions.assemble,
            other => {
                return Err(Failure::Value(format!(
                    "no permission {other:?}; there are {}",
                    PERMISSIONS.join(", ")
                ))
                .into());
            }
        };
        *permission = true;
    }
    Ok(permissions)
}
