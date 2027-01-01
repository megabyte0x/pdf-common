"""Passwords and permissions, checked by PDFium and qpdf."""

from __future__ import annotations

import io

import pdfc
import pypdfium2
import pytest
from conftest import WORDS, read_pages


@pytest.mark.parametrize("algorithm", ["aes-256", "aes-128"])
@pytest.mark.parametrize("password", ["secret", "pässwörd", "x" * 32])
def test_round_trip(five_pages: bytes, algorithm: str, password: str) -> None:
    encryption = pdfc.Encryption(
        user_password=password,
        owner_password="boss",
        algorithm=algorithm,  # type: ignore[arg-type]
    )
    assert password not in repr(encryption)
    locked = pdfc.open(five_pages).to_bytes(encryption=encryption)
    assert b"Alpha" not in locked
    with pytest.raises(pypdfium2.PdfiumError, match="(?i)password"):
        read_pages(locked)
    assert read_pages(locked, "boss") == WORDS
    assert read_pages(locked, password) == WORDS

    with pytest.raises(pdfc.PasswordError, match="needs a password"):
        pdfc.open(locked)
    with pytest.raises(pdfc.PasswordError, match="incorrect"):
        pdfc.open(locked, password="wrong")
    for right in (password, "boss"):
        document = pdfc.open(locked, password=right)
        assert document.is_encrypted
        assert document[0].text().strip() == "Alpha"
        assert document[0].render(dpi=20).size == (165, 234)
        # Saving takes the encryption off.
        assert read_pages(document.to_bytes()) == WORDS
        assert read_pages(document.extract([1])) == ["Bravo"]
        assert read_pages(pdfc.merge([document, five_pages])) == WORDS * 2


def test_a_user_password_alone_protects(five_pages: bytes) -> None:
    locked = pdfc.open(five_pages).to_bytes(encryption=pdfc.Encryption(user_password="only"))
    with pytest.raises(pypdfium2.PdfiumError, match="(?i)password"):
        read_pages(locked, "")
    with pytest.raises(pdfc.PasswordError):
        pdfc.open(locked, password="")


def test_permissions(five_pages: bytes) -> None:
    pikepdf = pytest.importorskip("pikepdf")
    encryption = pdfc.Encryption(owner_password="boss", allow=["print-high-quality", "copy"])
    locked = pdfc.open(five_pages).to_bytes(encryption=encryption)
    with pikepdf.open(io.BytesIO(locked)) as document:
        allow = document.allow
        assert allow.extract and allow.print_highres and allow.print_lowres
        assert not (allow.modify_other or allow.modify_form or allow.modify_annotation)
        assert not allow.modify_assembly
        assert document.encryption.bits == 256


def test_wrong_settings() -> None:
    with pytest.raises(ValueError, match="at least one password"):
        pdfc.Encryption()
    with pytest.raises(ValueError, match="aes-256"):
        pdfc.Encryption(user_password="x", algorithm="rc4")  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="no permission"):
        pdfc.Encryption(user_password="x", allow=["fly"])  # type: ignore[list-item]
    with pytest.raises(ValueError, match="list"):
        pdfc.Encryption(user_password="x", allow="print")  # type: ignore[arg-type]
    with pytest.raises(ValueError, match="Latin"):
        pdfc.Encryption(user_password="пароль", algorithm="aes-128")
    pdfc.Encryption(user_password="x" * 127)
    with pytest.raises(ValueError, match="longer than 127"):
        pdfc.Encryption(user_password="x" * 128)
    with pytest.raises(ValueError, match="longer than 32"):
        pdfc.Encryption(user_password="x" * 33, algorithm="aes-128")
