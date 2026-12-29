//! `SASLprep` against vectors produced by the reference implementation in
//! `tools/gen_saslprep.py` (Python's `stringprep` module and its Unicode
//! 3.2 database, following RFC 4013 step by step).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)]

use pdfc_encoding::{SaslprepError, saslprep_query, saslprep_stored};

const VECTORS: &str = include_str!("data/saslprep.tsv");

fn text(field: &str) -> String {
    if field == "-" {
        return String::new();
    }
    field
        .split(' ')
        .map(|code| char::from_u32(u32::from_str_radix(code, 16).unwrap()).unwrap())
        .collect()
}

fn check(result: Result<std::borrow::Cow<'_, str>, SaslprepError>, expected: &str, line: &str) {
    match (result, expected) {
        (Err(SaslprepError::Prohibited(_)), "prohibited")
        | (Err(SaslprepError::Unassigned(_)), "unassigned")
        | (Err(SaslprepError::Bidirectional), "bidi") => {}
        (Ok(prepared), expected) if !matches!(expected, "prohibited" | "unassigned" | "bidi") => {
            assert_eq!(prepared, text(expected), "{line}");
        }
        (other, _) => panic!("{line}: got {other:?}"),
    }
}

#[test]
fn matches_the_reference_implementation() {
    let mut vectors = 0;
    for line in VECTORS.lines().filter(|line| !line.starts_with('#')) {
        let fields: Vec<&str> = line.split('\t').collect();
        assert_eq!(fields.len(), 3, "{line}");
        let input = text(fields[0]);
        check(saslprep_query(&input), fields[1], line);
        check(saslprep_stored(&input), fields[2], line);
        vectors += 1;
    }
    assert!(vectors > 2000);
}

/// Preparing a prepared string changes nothing.
#[test]
fn preparation_is_idempotent() {
    for line in VECTORS.lines().filter(|line| !line.starts_with('#')) {
        let input = text(line.split('\t').next().unwrap());
        if let Ok(once) = saslprep_query(&input) {
            // A prepared string can still fail the direction check when
            // the first pass removed the characters that framed it; when
            // it passes, it is unchanged.
            if let Ok(twice) = saslprep_query(&once) {
                assert_eq!(twice, once, "{line}");
            }
        }
    }
}
