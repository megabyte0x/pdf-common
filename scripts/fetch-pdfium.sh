#!/usr/bin/env bash
set -euo pipefail

# Downloads and verifies PDFium chromium/8244 from bblanchon/pdfium-binaries
# and unpacks the library into target/pdfium/.
#
# Usage:
#   scripts/fetch-pdfium.sh            # auto-detect current platform
#   scripts/fetch-pdfium.sh all        # fetch both mac-arm64 and linux-x64

RELEASE="chromium/8244"
BASE_URL="https://github.com/bblanchon/pdfium-binaries/releases/download/${RELEASE}"
OUT_DIR="target/pdfium"

SHA_MAC_ARM64="507d694c4da611fd9209459644ec85742db0f134baed0fd547f349fa55b334e7"
SHA_LINUX_X64="ad5d71bf468039425f6022ddcb1e4e30059dba4f5b72c65a22cd1f9b4d9aff44"

sha256_file() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{print $1}'
    else
        sha256sum "$1" | awk '{print $1}'
    fi
}

fetch_one() {
    local archive="$1"
    local expected_sha="$2"
    local dest="$3"

    mkdir -p "$dest"
    local tmp="${dest}/${archive}"
    echo "Downloading ${BASE_URL}/${archive} ..."
    curl -fsSL "${BASE_URL}/${archive}" -o "$tmp"

    local actual_sha
    actual_sha="$(sha256_file "$tmp")"
    if [[ "$actual_sha" != "$expected_sha" ]]; then
        rm -f "$tmp"
        echo "SHA-256 mismatch for ${archive}: expected ${expected_sha}, got ${actual_sha}" >&2
        exit 1
    fi
    echo "Verified SHA-256 for ${archive}: ${actual_sha}"

    tar -xzf "$tmp" -C "$dest"
    rm -f "$tmp"
    echo "Unpacked into ${dest}/lib"
}

mode="${1:-auto}"
case "$mode" in
    all)
        fetch_one "pdfium-mac-arm64.tgz" "$SHA_MAC_ARM64" "${OUT_DIR}/mac-arm64"
        fetch_one "pdfium-linux-x64.tgz" "$SHA_LINUX_X64" "${OUT_DIR}/linux-x64"
        ;;
    mac-arm64)
        fetch_one "pdfium-mac-arm64.tgz" "$SHA_MAC_ARM64" "${OUT_DIR}"
        ;;
    linux-x64)
        fetch_one "pdfium-linux-x64.tgz" "$SHA_LINUX_X64" "${OUT_DIR}"
        ;;
    auto)
        os="$(uname -s)"
        arch="$(uname -m)"
        if [[ "$os" == "Darwin" && "$arch" == "arm64" ]]; then
            fetch_one "pdfium-mac-arm64.tgz" "$SHA_MAC_ARM64" "${OUT_DIR}"
            echo "Export PDFC_PDFIUM_LIB=$(pwd)/${OUT_DIR}/lib/libpdfium.dylib"
        elif [[ "$os" == "Linux" && "$arch" == "x86_64" ]]; then
            fetch_one "pdfium-linux-x64.tgz" "$SHA_LINUX_X64" "${OUT_DIR}"
            echo "Export PDFC_PDFIUM_LIB=$(pwd)/${OUT_DIR}/lib/libpdfium.so"
        else
            echo "Unsupported platform ${os}/${arch}; pass 'mac-arm64', 'linux-x64', or 'all'." >&2
            exit 1
        fi
        ;;
    *)
        echo "Usage: $0 [auto|mac-arm64|linux-x64|all]" >&2
        exit 1
        ;;
esac
