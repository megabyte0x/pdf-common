#!/usr/bin/env python3
"""Converts Wycheproof test vectors (github.com/C2SP/wycheproof, Apache-2.0)
into the compact tab-separated files that tests/public_key.rs reads.

usage: tools/gen_vectors.py <wycheproof>/testvectors_v1 [--all <folder>]

Without --all it writes the selection kept in the repository to
tests/data/. With --all it converts every file this crate has code for into
<folder>; the tests run those as well when PDFC_WYCHEPROOF_TSV names it.

One line per record, fields separated by tabs, binary values in hex ("-"
for empty):
  K rsa <modulus> <exponent>            the key for the tests that follow
  K ec <curve> <uncompressed point>
  K ed <curve> <public key>
  H <hash> [pss <mgf> <salt bytes>]     the hash (and PSS parameters)
  T <id> <result> <message> <signature> [flags]
  M <id> <result> <key> <message> <tag>               HMAC; the tag may be cut short
  D <id> <result> <secret> <salt> <info> <size> <key> HKDF
  A <id> <result> <key> <nonce> <associated> <message> <ciphertext> <tag>
                                        AES-GCM, 96-bit nonces and 128-bit tags only
  W <id> <result> <wrapping key> <key data> <wrapped>   AES key wrap (RFC 3394)
"""
import json
import pathlib
import sys

SELECTION = [
    "rsa_signature_2048_sha256_test", "rsa_signature_4096_sha512_test",
    "rsa_pss_2048_sha256_mgf1_32_test", "rsa_pss_2048_sha256_mgf1_0_test",
    "rsa_pss_4096_sha512_mgf1_64_test", "rsa_pss_2048_shake256_test", "rsa_pss_misc_test",
    "ecdsa_secp256r1_sha256_test", "ecdsa_secp384r1_sha384_test", "ecdsa_secp521r1_sha512_test",
    "ecdsa_brainpoolP256r1_sha256_test", "ecdsa_brainpoolP384r1_sha384_test",
    "ecdsa_brainpoolP512r1_sha512_test",
    "ed25519_test", "ed448_test",
    "hmac_sha1_test", "hmac_sha256_test", "hmac_sha512_test", "hmac_sha3_256_test",
    "hkdf_sha256_test", "hkdf_sha512_test",
    "aes_gcm_test", "aes_wrap_test",
]
HASHES = {"SHA-1": "sha1", "SHA-256": "sha256", "SHA-384": "sha384", "SHA-512": "sha512",
          "SHA3-256": "sha3-256", "SHA3-384": "sha3-384", "SHA3-512": "sha3-512", "SHAKE256": "shake256"}
CURVES = {"secp256r1": "p256", "secp384r1": "p384", "secp521r1": "p521",
          "brainpoolP256r1": "bp256", "brainpoolP384r1": "bp384", "brainpoolP512r1": "bp512",
          "edwards25519": "ed25519", "edwards448": "ed448"}


def hexa(value):
    return value or "-"


def convert(path):
    """The lines for one Wycheproof file, or None when it is not covered."""
    data = json.loads(path.read_text())
    lines = [f"# {path.name}, {data.get('numberOfTests')} tests; Wycheproof, Apache License 2.0"]
    for group in data["testGroups"]:
        kind = group["type"]
        if kind in ("RsassaPkcs1Verify", "RsassaPssVerify"):
            sha = HASHES.get(group["sha"])
            if sha is None:
                return None
            key = group["publicKey"]
            lines.append(f"K\trsa\t{key['modulus']}\t{key['publicExponent']}")
            if kind == "RsassaPssVerify":
                if group["mgf"] == "MGF1":
                    mgf = HASHES.get(group["mgfSha"])
                    if mgf is None:
                        return None
                    mgf = "mgf1-" + mgf
                elif group["mgf"] == "SHAKE256" and sha == "shake256":
                    mgf = "shake256"
                else:
                    return None
                lines.append(f"H\t{sha}\tpss\t{mgf}\t{group['sLen']}")
            else:
                lines.append(f"H\t{sha}")
        elif kind == "EcdsaVerify":
            key = group["publicKey"]
            curve, sha = CURVES.get(key["curve"]), HASHES.get(group["sha"])
            if curve is None or sha is None:
                return None
            lines.append(f"K\tec\t{curve}\t{key['uncompressed']}")
            lines.append(f"H\t{sha}")
        elif kind == "EddsaVerify":
            key = group["publicKey"]
            curve = CURVES.get(key["curve"])
            if curve is None:
                return None
            lines.append(f"K\ted\t{curve}\t{key['pk']}")
        elif kind == "MacTest":
            sha = HASHES.get(path.stem.removeprefix("hmac_").removesuffix("_test").upper()
                             .replace("SHA3_", "SHA3-").replace("SHA", "SHA-", 1).replace("SHA-3-", "SHA3-"))
            if sha is None:
                return None
            lines.append(f"H\t{sha}")
            for test in group["tests"]:
                lines.append(f"M\t{test['tcId']}\t{test['result']}\t{hexa(test['key'])}\t"
                             f"{hexa(test['msg'])}\t{hexa(test['tag'])}")
            continue
        elif kind == "HkdfTest":
            sha = HASHES.get("SHA-" + path.stem.removeprefix("hkdf_sha").removesuffix("_test"))
            if sha is None:
                return None
            lines.append(f"H\t{sha}")
            for test in group["tests"]:
                lines.append(f"D\t{test['tcId']}\t{test['result']}\t{hexa(test['ikm'])}\t{hexa(test['salt'])}\t"
                             f"{hexa(test['info'])}\t{test['size']}\t{hexa(test['okm'])}")
            continue
        elif kind == "KeywrapTest":
            for test in group["tests"]:
                lines.append("\t".join(["W", str(test["tcId"]), test["result"]] + [
                    hexa(test[field]) for field in ("key", "msg", "ct")]))
            continue
        elif kind == "AeadTest":
            if group["ivSize"] != 96 or group["tagSize"] != 128:
                continue
            for test in group["tests"]:
                lines.append("\t".join(["A", str(test["tcId"]), test["result"]] + [
                    hexa(test[field]) for field in ("key", "iv", "aad", "msg", "ct", "tag")]))
            continue
        else:
            return None
        for test in group["tests"]:
            flags = ",".join(test.get("flags", []))
            lines.append(f"T\t{test['tcId']}\t{test['result']}\t{hexa(test['msg'])}\t{hexa(test['sig'])}\t{flags}")
    return lines


def main():
    source = pathlib.Path(sys.argv[1])
    crate = pathlib.Path(__file__).resolve().parent.parent
    if "--all" in sys.argv:
        out = pathlib.Path(sys.argv[sys.argv.index("--all") + 1])
        names = sorted(p.stem for p in source.glob("*.json")
                       if p.stem.startswith(("rsa_signature_", "rsa_pss_", "ecdsa_", "ed25519", "ed448",
                                             "hmac_sha", "hkdf_sha", "aes_gcm_test", "aes_wrap_test"))
                       and "p1363" not in p.stem and "webcrypto" not in p.stem)
    else:
        out, names = crate / "tests" / "data", SELECTION
    out.mkdir(parents=True, exist_ok=True)
    total = 0
    for name in names:
        lines = convert(source / f"{name}.json")
        if lines is None:
            continue
        (out / f"{name.removesuffix('_test')}.tsv").write_text("\n".join(lines) + "\n")
        total += sum(line.startswith(("T\t", "M\t", "D\t", "A\t", "W\t")) for line in lines)
    print(f"{total} tests written to {out}")


if __name__ == "__main__":
    main()
