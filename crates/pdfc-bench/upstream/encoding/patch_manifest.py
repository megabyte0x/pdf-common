#!/usr/bin/env python3
"""Edits encoding_bench's Cargo.toml so it builds offline against the pinned
crates: encoding_rs =0.8.44 from crates.io instead of a sibling checkout,
no optional comparison libraries (ICU, iconv, rust-encoding, ...), and an
optional path dependency on pdfc-encoding behind feature "pdfc".
Usage: patch_manifest.py REPO_ROOT (run inside the encoding_bench checkout)."""
import re
import sys

repo = sys.argv[1]
path = "Cargo.toml"
s = open(path).read()
s = re.sub(r'^encoding_rs = \{ path = "\.\./encoding_rs/" \}$', 'encoding_rs = "=0.8.44"', s, flags=re.M)
for dep in ["utf_types", "utf8_iter", "utf16_iter", "safe_encoding_rs_mem", "encoding", "libc", "bstr"]:
    s = re.sub(r"^%s = \{.*\}\n" % re.escape(dep), "", s, flags=re.M)
for feature in ["uconv", "iconv", "icu", "rust-encoding", "win32", "bstr", "utf8_iter", "utf8_iter_str",
                "utf16_iter", "safe_mem", "simd-accel", "std"]:
    s = re.sub(r"^%s = \[.*\]\n" % re.escape(feature), "", s, flags=re.M)
if "pdfc-encoding" not in s:
    s = s.replace("[features]\n", '[features]\npdfc = ["dep:pdfc-encoding"]\n', 1)
    s = s.replace("[dependencies]\n", '[dependencies]\npdfc-encoding = { path = "%s/crates/pdfc-encoding", optional = true }\n' % repo, 1)
open(path, "w").write(s)
