#!/usr/bin/env python3
"""Writes src/oid.rs: the object identifiers of X.509, CMS and their
algorithms as encoded bytes.

usage: python3 tools/gen_oids.py > src/oid.rs
"""

OIDS = [
    ("Digests", [
        ("MD5", "1.2.840.113549.2.5"),
        ("SHA1", "1.3.14.3.2.26"),
        ("SHA256", "2.16.840.1.101.3.4.2.1"),
        ("SHA384", "2.16.840.1.101.3.4.2.2"),
        ("SHA512", "2.16.840.1.101.3.4.2.3"),
        ("SHA3_256", "2.16.840.1.101.3.4.2.8"),
        ("SHA3_384", "2.16.840.1.101.3.4.2.9"),
        ("SHA3_512", "2.16.840.1.101.3.4.2.10"),
        ("SHAKE256", "2.16.840.1.101.3.4.2.12"),
        ("SHAKE256_LEN", "2.16.840.1.101.3.4.2.18"),
    ]),
    ("Signature algorithms and key types", [
        ("RSA_ENCRYPTION", "1.2.840.113549.1.1.1"),
        ("MD5_WITH_RSA", "1.2.840.113549.1.1.4"),
        ("SHA1_WITH_RSA", "1.2.840.113549.1.1.5"),
        ("SHA1_WITH_RSA_OIW", "1.3.14.3.2.29"),
        ("MGF1", "1.2.840.113549.1.1.8"),
        ("RSASSA_PSS", "1.2.840.113549.1.1.10"),
        ("SHA256_WITH_RSA", "1.2.840.113549.1.1.11"),
        ("SHA384_WITH_RSA", "1.2.840.113549.1.1.12"),
        ("SHA512_WITH_RSA", "1.2.840.113549.1.1.13"),
        ("SHA3_256_WITH_RSA", "2.16.840.1.101.3.4.3.14"),
        ("SHA3_384_WITH_RSA", "2.16.840.1.101.3.4.3.15"),
        ("SHA3_512_WITH_RSA", "2.16.840.1.101.3.4.3.16"),
        ("RSASSA_PSS_SHAKE256", "1.3.6.1.5.5.7.6.31"),
        ("EC_PUBLIC_KEY", "1.2.840.10045.2.1"),
        ("ECDSA_WITH_SHA1", "1.2.840.10045.4.1"),
        ("ECDSA_WITH_SHA256", "1.2.840.10045.4.3.2"),
        ("ECDSA_WITH_SHA384", "1.2.840.10045.4.3.3"),
        ("ECDSA_WITH_SHA512", "1.2.840.10045.4.3.4"),
        ("ECDSA_WITH_SHA3_256", "2.16.840.1.101.3.4.3.10"),
        ("ECDSA_WITH_SHA3_384", "2.16.840.1.101.3.4.3.11"),
        ("ECDSA_WITH_SHA3_512", "2.16.840.1.101.3.4.3.12"),
        ("ECDSA_WITH_SHAKE256", "1.3.6.1.5.5.7.6.33"),
        ("ED25519", "1.3.101.112"),
        ("ED448", "1.3.101.113"),
    ]),
    ("Named curves", [
        ("PRIME256V1", "1.2.840.10045.3.1.7"),
        ("SECP384R1", "1.3.132.0.34"),
        ("SECP521R1", "1.3.132.0.35"),
        ("BRAINPOOL_P256R1", "1.3.36.3.3.2.8.1.1.7"),
        ("BRAINPOOL_P384R1", "1.3.36.3.3.2.8.1.1.11"),
        ("BRAINPOOL_P512R1", "1.3.36.3.3.2.8.1.1.13"),
    ]),
    ("CMS content types and attributes", [
        ("DATA", "1.2.840.113549.1.7.1"),
        ("SIGNED_DATA", "1.2.840.113549.1.7.2"),
        ("TST_INFO", "1.2.840.113549.1.9.16.1.4"),
        ("CONTENT_TYPE", "1.2.840.113549.1.9.3"),
        ("MESSAGE_DIGEST", "1.2.840.113549.1.9.4"),
        ("SIGNING_TIME", "1.2.840.113549.1.9.5"),
        ("SIGNING_CERTIFICATE", "1.2.840.113549.1.9.16.2.12"),
        ("SIGNING_CERTIFICATE_V2", "1.2.840.113549.1.9.16.2.47"),
        ("TIME_STAMP_TOKEN", "1.2.840.113549.1.9.16.2.14"),
        ("CMS_ALGORITHM_PROTECTION", "1.2.840.113549.1.9.52"),
        ("ADBE_REVOCATION_INFO_ARCHIVAL", "1.2.840.113583.1.1.8"),
    ]),
    ("Certificate extensions", [
        ("SUBJECT_KEY_IDENTIFIER", "2.5.29.14"),
        ("KEY_USAGE", "2.5.29.15"),
        ("SUBJECT_ALT_NAME", "2.5.29.17"),
        ("BASIC_CONSTRAINTS", "2.5.29.19"),
        ("NAME_CONSTRAINTS", "2.5.29.30"),
        ("CRL_DISTRIBUTION_POINTS", "2.5.29.31"),
        ("CERTIFICATE_POLICIES", "2.5.29.32"),
        ("POLICY_MAPPINGS", "2.5.29.33"),
        ("AUTHORITY_KEY_IDENTIFIER", "2.5.29.35"),
        ("POLICY_CONSTRAINTS", "2.5.29.36"),
        ("EXT_KEY_USAGE", "2.5.29.37"),
        ("FRESHEST_CRL", "2.5.29.46"),
        ("INHIBIT_ANY_POLICY", "2.5.29.54"),
        ("AUTHORITY_INFO_ACCESS", "1.3.6.1.5.5.7.1.1"),
        ("QC_STATEMENTS", "1.3.6.1.5.5.7.1.3"),
        ("ADBE_TIME_STAMP", "1.2.840.113583.1.1.9.1"),
        ("ADBE_ARCHIVE_REV_INFO", "1.2.840.113583.1.1.9.2"),
        ("OCSP_NO_CHECK", "1.3.6.1.5.5.7.48.1.5"),
    ]),
    ("Extended key usages and access methods", [
        ("ANY_EXTENDED_KEY_USAGE", "2.5.29.37.0"),
        ("KP_TIME_STAMPING", "1.3.6.1.5.5.7.3.8"),
        ("KP_OCSP_SIGNING", "1.3.6.1.5.5.7.3.9"),
        ("AD_OCSP", "1.3.6.1.5.5.7.48.1"),
        ("AD_CA_ISSUERS", "1.3.6.1.5.5.7.48.2"),
        ("OCSP_BASIC", "1.3.6.1.5.5.7.48.1.1"),
    ]),
    ("Revocation list extensions", [
        ("CRL_NUMBER", "2.5.29.20"),
        ("CRL_REASON", "2.5.29.21"),
        ("ISSUING_DISTRIBUTION_POINT", "2.5.29.28"),
        ("DELTA_CRL_INDICATOR", "2.5.29.27"),
        ("CERTIFICATE_ISSUER", "2.5.29.29"),
    ]),
    ("Name attributes", [
        ("COMMON_NAME", "2.5.4.3"),
        ("SERIAL_NUMBER", "2.5.4.5"),
        ("COUNTRY", "2.5.4.6"),
        ("LOCALITY", "2.5.4.7"),
        ("STATE", "2.5.4.8"),
        ("ORGANIZATION", "2.5.4.10"),
        ("ORGANIZATIONAL_UNIT", "2.5.4.11"),
        ("EMAIL_ADDRESS", "1.2.840.113549.1.9.1"),
    ]),
]


def encode(dotted):
    parts = [int(part) for part in dotted.split(".")]
    out = []
    for value in [parts[0] * 40 + parts[1]] + parts[2:]:
        chunk = [value & 0x7F]
        value >>= 7
        while value:
            chunk.append(0x80 | (value & 0x7F))
            value >>= 7
        out.extend(reversed(chunk))
    return out


print("//! Object identifiers of X.509, CMS and their algorithms, encoded.")
print("//!")
print("//! Generated by `tools/gen_oids.py`; do not edit by hand.")
for title, group in OIDS:
    print()
    print(f"// {title}.")
    for name, dotted in group:
        body = ", ".join(f"0x{byte:02x}" for byte in encode(dotted))
        print(f"/// `{dotted}`")
        print(f"pub const {name}: &[u8] = &[{body}];")
