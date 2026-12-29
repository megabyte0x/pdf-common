//! Building the path from a signer's certificate to a certificate the
//! caller trusts (RFC 5280 §6, without policies and name constraints).
//!
//! This crate ships no list of trusted roots: whom to trust is the
//! caller's decision, and the caller passes the anchors in.

use crate::x509::{Certificate, key_usage};

/// Longest path that is followed, the signer's certificate and the anchor
/// included.
pub const PATH_MAX: usize = 8;
/// Most candidate issuers tried for one path, against pools built to make
/// the search explode.
const STEPS_MAX: usize = 4096;

/// Why no valid path was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChainError {
    /// No path leads to one of the anchors.
    NoTrustedRoot,
    /// A certificate on the only paths found was outside its validity at
    /// the time asked about.
    OutsideValidity,
    /// An issuer on the path is not a certificate authority, or may not
    /// sign certificates.
    NotAnAuthority,
    /// An authority allows fewer authorities below it than the path has.
    PathLength,
    /// A certificate carries a critical extension that this crate does
    /// not act on (name constraints, policy constraints, …).
    UnhandledCriticalExtension,
    /// The search was stopped at a limit.
    TooComplex,
}

impl std::fmt::Display for ChainError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NoTrustedRoot => "no path to a trusted certificate",
            Self::OutsideValidity => "a certificate was outside its validity",
            Self::NotAnAuthority => "an issuer is not a certificate authority",
            Self::PathLength => "the path is longer than an authority allows",
            Self::UnhandledCriticalExtension => "a critical extension is not supported",
            Self::TooComplex => "too many candidate paths",
        })
    }
}

impl std::error::Error for ChainError {}

struct Search<'s, 'a> {
    pool: &'s [Certificate<'a>],
    anchors: &'s [Certificate<'a>],
    time: Option<i64>,
    steps: usize,
    /// The most telling failure met so far.
    failure: ChainError,
}

/// Finds a path from `leaf` to one of `anchors` through `pool` (the
/// certificates that came with the signature, in any order), and checks it:
/// every signature, every validity at `time` (seconds since 1970; `None`
/// skips this check), authority flags, key usage and path lengths.
///
/// Returns the path from `leaf` to the anchor, both included. An anchor is
/// trusted as it is: its own validity, signature and extensions are not
/// checked. Revocation is not looked at here.
///
/// # Errors
/// A [`ChainError`] that names the most telling reason among the paths
/// tried.
pub fn build_path<'s, 'a>(
    leaf: &'s Certificate<'a>,
    pool: &'s [Certificate<'a>],
    anchors: &'s [Certificate<'a>],
    time: Option<i64>,
) -> Result<Vec<&'s Certificate<'a>>, ChainError> {
    let mut search = Search {
        pool,
        anchors,
        time,
        steps: 0,
        failure: ChainError::NoTrustedRoot,
    };
    let mut path = vec![leaf];
    if search.extend(&mut path) {
        Ok(path)
    } else {
        Err(search.failure)
    }
}

fn same_certificate(a: &Certificate<'_>, b: &Certificate<'_>) -> bool {
    a.raw == b.raw || (a.spki == b.spki && a.subject.matches(&b.subject))
}

impl<'s, 'a> Search<'s, 'a> {
    /// Records a failure, keeping the one that tells most: a constraint
    /// broken on a path beats "no path".
    fn fail(&mut self, failure: ChainError) {
        if self.failure == ChainError::NoTrustedRoot || failure == ChainError::TooComplex {
            self.failure = failure;
        }
    }

    /// Extends `path` (leaf first) to an anchor; `true` on success.
    fn extend(&mut self, path: &mut Vec<&'s Certificate<'a>>) -> bool {
        let Some(&current) = path.last() else {
            return false;
        };
        if self
            .anchors
            .iter()
            .any(|anchor| same_certificate(anchor, current))
        {
            return true;
        }
        if let Some(time) = self.time
            && !current.is_valid_at(time)
        {
            self.fail(ChainError::OutsideValidity);
            return false;
        }
        if current.unhandled_critical.is_some() {
            self.fail(ChainError::UnhandledCriticalExtension);
            return false;
        }
        if path.len() >= PATH_MAX {
            self.fail(ChainError::TooComplex);
            return false;
        }
        // Authorities below the candidate: every certificate of the path
        // but the leaf, self-issued ones not counted (RFC 5280 §6.1.4).
        let authorities_below = path
            .iter()
            .skip(1)
            .filter(|certificate| !certificate.is_self_issued())
            .count();
        let (anchors, pool) = (self.anchors, self.pool);
        for (candidate, is_anchor) in anchors
            .iter()
            .map(|anchor| (anchor, true))
            .chain(pool.iter().map(|certificate| (certificate, false)))
        {
            if !candidate.subject.matches(&current.issuer) {
                continue;
            }
            if let (Some(wanted), Some(have)) = (current.authority_key_id, candidate.subject_key_id)
                && wanted != have
            {
                continue;
            }
            if path
                .iter()
                .any(|on_path| same_certificate(on_path, candidate))
            {
                continue;
            }
            self.steps += 1;
            if self.steps > STEPS_MAX {
                self.fail(ChainError::TooComplex);
                return false;
            }
            if !current.is_signed_by(candidate) {
                continue;
            }
            // An anchor is an authority because the caller says so; any
            // other issuer has to say so itself.
            let may_issue = (is_anchor && candidate.is_ca.is_none()
                || candidate.is_ca == Some(true))
                && candidate
                    .key_usage
                    .is_none_or(|usage| usage & key_usage::KEY_CERT_SIGN != 0);
            if !may_issue {
                self.fail(ChainError::NotAnAuthority);
                continue;
            }
            if candidate
                .path_len
                .is_some_and(|allowed| authorities_below > allowed as usize)
            {
                self.fail(ChainError::PathLength);
                continue;
            }
            path.push(candidate);
            if self.extend(path) {
                return true;
            }
            path.pop();
        }
        false
    }
}
