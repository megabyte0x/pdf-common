#!/usr/bin/env python3
"""Makes the files of this folder: two test keys with certificates, and one
small PDF encrypted for them by pyHanko in many ways.

The `old-*` files have the ciphers of older writers inside the recipient
container. pyHanko reads those and does not write them, so the container is
put together here and pyHanko's own function is swapped for the time.

usage: generate.py <this folder>       (needs pyhanko and cryptography)
"""
import datetime
import io
import sys

from asn1crypto import algos, cms, core, x509 as ax509
from cryptography import x509
from cryptography.hazmat.decrepit.ciphers import algorithms as old
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import padding, rsa
from cryptography.hazmat.primitives.ciphers import Cipher, modes
from cryptography.hazmat.primitives.padding import PKCS7
from pyhanko.pdf_utils import generic, writer
from pyhanko.pdf_utils.crypt import pubkey
from pyhanko.pdf_utils.crypt.permissions import PubKeyPermissions
from pyhanko.pdf_utils.reader import PdfFileReader

OUT = sys.argv[1]
START = datetime.datetime(2026, 12, 30)


def key_and_certificate(name, usage=True):
    key = rsa.generate_private_key(65537, 2048)
    subject = x509.Name([x509.NameAttribute(x509.NameOID.COMMON_NAME, name)])
    builder = (
        x509.CertificateBuilder()
        .subject_name(subject)
        .issuer_name(subject)
        .public_key(key.public_key())
        .serial_number(x509.random_serial_number())
        .not_valid_before(START)
        .not_valid_after(START + datetime.timedelta(days=36500))
        .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), False)
        .add_extension(
            x509.KeyUsage(not usage, False, usage, False, False, False, False, False, False), True
        )
    )
    return key, builder.sign(key, hashes.SHA256())


def save(name, data):
    with open(f"{OUT}/{name}", "wb") as handle:
        handle.write(data)


def loaded(certificate):
    return ax509.Certificate.load(certificate.public_bytes(serialization.Encoding.DER))


alice_key, alice = key_and_certificate("pdfc test Alice")
bob_key, bob = key_and_certificate("pdfc test Bob")
_, signer = key_and_certificate("pdfc test for signatures only", usage=False)
for name, certificate in [("alice", alice), ("bob", bob), ("signer", signer)]:
    save(f"{name}.der", certificate.public_bytes(serialization.Encoding.DER))
for name, key in [("alice", alice_key), ("bob", bob_key)]:
    numbers = key.private_numbers()
    save(f"{name}.rsa.txt", f"{numbers.public_numbers.n:x}\n{numbers.d:x}\n".encode())


def document():
    out = writer.PdfFileWriter(stream_xrefs=False)
    out.output_version = (2, 0)
    content = out.add_object(generic.StreamObject(stream_data=b"BT /F1 12 Tf (hidden words) Tj ET"))
    page = generic.DictionaryObject({
        generic.pdf_name("/Type"): generic.pdf_name("/Page"),
        generic.pdf_name("/MediaBox"): generic.ArrayObject(map(generic.NumberObject, (0, 0, 200, 200))),
        generic.pdf_name("/Contents"): content,
        generic.pdf_name("/Note"): generic.pdf_string("a hidden note"),
    })
    out.insert_page(page)
    return out


def write(name, handler):
    out = document()
    out._assign_security_handler(handler)
    data = io.BytesIO()
    out.write(data)
    save(name, data.getvalue())


READ = PubKeyPermissions.ALLOW_PRINTING | PubKeyPermissions.ALLOW_ASSISTIVE_TECHNOLOGY
READ |= PubKeyPermissions.TOLERATE_MISSING_PDF_MAC
handler = pubkey.PubKeySecurityHandler


def build(certs, **options):
    policy = options.pop("policy", pubkey.DEFAULT_RECIPIENT_ENCRYPTION_POLICY)
    return handler.build_from_certs([loaded(c) for c in certs], policy=policy, **options)


aes128 = {"keylen_bytes": 16, "version": pubkey.SecurityHandlerVersion.RC4_OR_AES128}
aes256 = {"keylen_bytes": 32, "version": pubkey.SecurityHandlerVersion.AES256}
rc4 = {"keylen_bytes": 16, "version": pubkey.SecurityHandlerVersion.RC4_LONGER_KEYS, "use_aes": False,
       "use_crypt_filters": False}
write("rc4-128.pdf", build([alice, bob], pdf_mac=False, **rc4))
write("aes-128.pdf", build([alice, bob], pdf_mac=False, **aes128))
write("aes-256.pdf", build([alice, bob], pdf_mac=False, **aes256))
write("aes-256-clear-metadata.pdf", build([alice], pdf_mac=False, encrypt_metadata=False, **aes256))
write("aes-256-code.pdf", build([alice], pdf_mac=True, **aes256))
write("aes-gcm.pdf", build([alice], pdf_mac=False, keylen_bytes=32,
                           version=pubkey.SecurityHandlerVersion.AES_GCM))
write("oaep.pdf", build([alice], pdf_mac=False,
                        policy=pubkey.RecipientEncryptionPolicy(prefer_oaep=True), **aes256))
groups = build([alice], pdf_mac=False, **aes256)
groups.add_recipients([loaded(bob)], perms=READ)
write("two-groups.pdf", groups)


def old_container(cipher):
    """A replacement for pyHanko's function that seals with an old cipher."""

    def construct(certificates, seed, perms, policy, include_permissions=True):
        content = pubkey.construct_envelope_content(seed, perms, include_permissions)
        size = {"rc2": 16, "3des": 24, "rc4": 16}[cipher]
        key = bytes(range(1, size + 1))
        if cipher == "rc4":
            sealed = Cipher(old.ARC4(key), None).encryptor().update(content)
            algorithm = {"algorithm": "rc4"}
        else:
            vector = b"\x01\x23\x45\x67\x89\xab\xcd\xef"
            pad = PKCS7(64).padder()
            content = pad.update(content) + pad.finalize()
            kind = old.RC2 if cipher == "rc2" else old.TripleDES
            run = Cipher(kind(key), modes.CBC(vector)).encryptor()
            sealed = run.update(content) + run.finalize()
            if cipher == "rc2":
                parameters = algos.Rc2Params({"rc2_parameter_version": 58, "iv": vector})
                algorithm = {"algorithm": "rc2", "parameters": parameters}
            else:
                algorithm = {"algorithm": "tripledes_3key", "parameters": core.OctetString(vector)}
        infos = []
        for certificate in certificates:
            public = serialization.load_der_public_key(certificate.public_key.dump())
            infos.append(cms.RecipientInfo({"ktri": {
                "version": 2,
                "rid": cms.RecipientIdentifier({"subject_key_identifier": certificate.key_identifier}),
                "key_encryption_algorithm": {"algorithm": "rsaes_pkcs1v15"},
                "encrypted_key": public.encrypt(key, padding.PKCS1v15()),
            }}))
        return cms.ContentInfo({
            "content_type": "enveloped_data",
            "content": cms.EnvelopedData({
                "version": 2,
                "recipient_infos": infos,
                "encrypted_content_info": {
                    "content_type": "data",
                    "content_encryption_algorithm": algorithm,
                    "encrypted_content": sealed,
                },
            }),
        })

    return construct


original = pubkey.construct_recipient_cms
for cipher in ("rc2", "3des", "rc4"):
    pubkey.construct_recipient_cms = old_container(cipher)
    write(f"old-{cipher}.pdf", build([bob, alice], pdf_mac=False, **aes128))
pubkey.construct_recipient_cms = original
