#!/usr/bin/env python3
"""Makes the signed PDFs and certificates of tests/data.

usage: python3 tools/gen_fixtures.py tests/data

Needs the Python packages pyhanko and cryptography. Every key is made
here and thrown away: the files prove nothing about anyone. Running it
again gives different files (new keys), so the test suite reads names and
facts, not bytes.
"""
import datetime
import io
import sys
from pathlib import Path

from asn1crypto import keys as asn1_keys
from asn1crypto import x509 as asn1_x509
from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec, ed448, ed25519, padding, rsa
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID
from pyhanko.pdf_utils.incremental_writer import IncrementalPdfFileWriter
from pyhanko.sign import fields, signers, timestamps
from pyhanko.sign.timestamps.dummy_client import DummyTimeStamper
from pyhanko_certvalidator.registry import SimpleCertificateStore

OUT = Path(sys.argv[1])
NOW = datetime.datetime(2026, 12, 29, 12, 0, 0, tzinfo=datetime.timezone.utc)
DAY = datetime.timedelta(days=1)

def minimal_pdf():
    """A one-page PDF with a correct cross-reference table."""
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << >> >>",
        b"<< /Length 22 >>\nstream\n0 0 m 100 100 l S    \n\nendstream",
    ]
    out = bytearray(b"%PDF-1.7\n")
    offsets = []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    for offset in offsets:
        out += b"%010d 00000 n \n" % offset
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref)
    return bytes(out)


MINIMAL_PDF = minimal_pdf()


def name(common):
    return x509.Name([
        x509.NameAttribute(NameOID.COUNTRY_NAME, "XX"),
        x509.NameAttribute(NameOID.ORGANIZATION_NAME, "pdfc test"),
        x509.NameAttribute(NameOID.COMMON_NAME, common),
    ])


def certificate(common, key, issuer=None, issuer_key=None, ca=None, path_len=None,
                usages=None, not_before=NOW - 30 * DAY, not_after=NOW + 3650 * DAY,
                pss=False, serial=None):
    subject = name(common)
    issuer_name = issuer.subject if issuer is not None else subject
    signing_key = issuer_key if issuer_key is not None else key
    builder = (x509.CertificateBuilder()
               .subject_name(subject).issuer_name(issuer_name)
               .public_key(key.public_key())
               .serial_number(serial or x509.random_serial_number())
               .not_valid_before(not_before).not_valid_after(not_after)
               .add_extension(x509.SubjectKeyIdentifier.from_public_key(key.public_key()), critical=False))
    if issuer is not None:
        builder = builder.add_extension(
            x509.AuthorityKeyIdentifier.from_issuer_public_key(signing_key.public_key()), critical=False)
    if ca:
        builder = builder.add_extension(x509.BasicConstraints(ca=True, path_length=path_len), critical=True)
        builder = builder.add_extension(x509.KeyUsage(
            digital_signature=False, content_commitment=False, key_encipherment=False,
            data_encipherment=False, key_agreement=False, key_cert_sign=True, crl_sign=True,
            encipher_only=False, decipher_only=False), critical=True)
    else:
        builder = builder.add_extension(x509.BasicConstraints(ca=False, path_length=None), critical=True)
        builder = builder.add_extension(x509.KeyUsage(
            digital_signature=True, content_commitment=True, key_encipherment=False,
            data_encipherment=False, key_agreement=False, key_cert_sign=False, crl_sign=False,
            encipher_only=False, decipher_only=False), critical=True)
    if usages:
        builder = builder.add_extension(x509.ExtendedKeyUsage(usages), critical=True)
    if isinstance(signing_key, (ed25519.Ed25519PrivateKey, ed448.Ed448PrivateKey)):
        return builder.sign(signing_key, None)
    if pss:
        return builder.sign(signing_key, hashes.SHA256(), rsa_padding=padding.PSS(
            mgf=padding.MGF1(hashes.SHA256()), salt_length=32))
    digest = hashes.SHA384() if isinstance(signing_key, ec.EllipticCurvePrivateKey) and \
        signing_key.curve.key_size > 256 else hashes.SHA256()
    return builder.sign(signing_key, digest)


def der(cert):
    return cert.public_bytes(serialization.Encoding.DER)


def asn1(cert):
    return asn1_x509.Certificate.load(der(cert))


def asn1_key(key):
    return asn1_keys.PrivateKeyInfo.load(key.private_bytes(
        serialization.Encoding.DER, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))


def store(*certs):
    registry = SimpleCertificateStore()
    registry.register_multiple([asn1(cert) for cert in certs])
    return registry


# The authorities.
root_key = rsa.generate_private_key(65537, 2048)
root = certificate("pdfc test root", root_key, ca=True)
inter_key = ec.generate_private_key(ec.SECP256R1())
inter = certificate("pdfc test intermediate", inter_key, root, root_key, ca=True, path_len=0)
other_root_key = ec.generate_private_key(ec.SECP256R1())
other_root = certificate("pdfc other root", other_root_key, ca=True)
tsa_key = rsa.generate_private_key(65537, 2048)
tsa = certificate("pdfc test time authority", tsa_key, root, root_key,
                  usages=[ExtendedKeyUsageOID.TIME_STAMPING])

(OUT / "root.der").write_bytes(der(root))
(OUT / "other-root.der").write_bytes(der(other_root))
(OUT / "intermediate.der").write_bytes(der(inter))


def stamper(when=NOW):
    return DummyTimeStamper(asn1(tsa), asn1_key(tsa_key), store(root), fixed_dt=when)


def signer(common, key, issuer=inter, issuer_key=inter_key, pss=False, chain=(inter, root), **kwargs):
    cert = certificate(common, key, issuer, issuer_key, **kwargs)
    return signers.SimpleSigner(asn1(cert), asn1_key(key), store(*chain), prefer_pss=pss)


def sign(data, the_signer, field="Signature1", md="sha256", subfilter=fields.SigSeedSubFilter.PADES,
         timestamper=None, certify=False, permission=fields.MDPPerm.FILL_FORMS, reason=None):
    writer = IncrementalPdfFileWriter(io.BytesIO(data))
    meta = signers.PdfSignatureMetadata(
        field_name=field, md_algorithm=md, subfilter=subfilter, certify=certify,
        docmdp_permissions=permission, reason=reason, location="Test bench", name=None)
    out = io.BytesIO()
    signers.PdfSigner(meta, the_signer, timestamper=timestamper).sign_pdf(
        writer, output=out, bytes_reserved=8192 if timestamper is None else 16384)
    return out.getvalue()


def write(file, data):
    (OUT / file).write_bytes(data)
    print(f"{file}: {len(data)} bytes")


rsa_key = rsa.generate_private_key(65537, 2048)
write("rsa-pkcs1-sha256.pdf", sign(MINIMAL_PDF, signer("Alice RSA", rsa_key), reason="I approve"))
write("rsa-pss-sha256.pdf", sign(MINIMAL_PDF, signer("Alice PSS", rsa_key, pss=True)))
write("rsa-sha512-pkcs7.pdf", sign(MINIMAL_PDF, signer("Alice RSA", rsa_key), md="sha512",
                                   subfilter=fields.SigSeedSubFilter.ADOBE_PKCS7_DETACHED))
write("ecdsa-sha3-256.pdf", sign(MINIMAL_PDF, signer(
    "Bob SHA-3", ec.generate_private_key(ec.SECP256R1())), md="sha3_256"))
write("ecdsa-p256.pdf", sign(MINIMAL_PDF, signer("Bob P-256", ec.generate_private_key(ec.SECP256R1()))))
write("ecdsa-p384.pdf", sign(MINIMAL_PDF, signer("Bob P-384", ec.generate_private_key(ec.SECP384R1())),
                             md="sha384"))
write("ecdsa-brainpool256.pdf", sign(MINIMAL_PDF, signer(
    "Bob Brainpool", ec.generate_private_key(ec.BrainpoolP256R1()))))
write("ed25519.pdf", sign(MINIMAL_PDF, signer("Carol Ed25519", ed25519.Ed25519PrivateKey.generate()),
                          md="sha512"))
write("ed448.pdf", sign(MINIMAL_PDF, signer("Carol Ed448", ed448.Ed448PrivateKey.generate()),
                        md="shake256"))
write("timestamped.pdf", sign(MINIMAL_PDF, signer("Alice RSA", rsa_key), timestamper=stamper()))
write("certified.pdf", sign(MINIMAL_PDF, signer("Alice RSA", rsa_key), certify=True,
                            permission=fields.MDPPerm.NO_CHANGES))

# Two signatures: the first no longer covers the whole file.
first = sign(MINIMAL_PDF, signer("Alice RSA", rsa_key), field="First")
write("two-signatures.pdf", sign(first, signer("Bob P-256", ec.generate_private_key(ec.SECP256R1())),
                                 field="Second"))

# A signature, then a document timestamp over it.
signed = sign(MINIMAL_PDF, signer("Alice RSA", rsa_key))
writer = IncrementalPdfFileWriter(io.BytesIO(signed))
out = io.BytesIO()
signers.PdfTimeStamper(stamper(NOW + DAY)).timestamp_pdf(writer, "sha256", output=out, bytes_reserved=16384)
write("document-timestamp.pdf", out.getvalue())

# Signers that must not be trusted.
write("untrusted-root.pdf", sign(MINIMAL_PDF, signer(
    "Mallory", ec.generate_private_key(ec.SECP256R1()), other_root, other_root_key, chain=(other_root,))))
write("expired.pdf", sign(MINIMAL_PDF, signer(
    "Alice expired", rsa_key, not_before=NOW - 800 * DAY, not_after=NOW - 400 * DAY)))
# Issued by an end-entity certificate: a path that must be refused.
leaf_key = ec.generate_private_key(ec.SECP256R1())
leaf = certificate("Eve end entity", leaf_key, inter, inter_key)
write("issued-by-end-entity.pdf", sign(MINIMAL_PDF, signer(
    "Eve's child", ec.generate_private_key(ec.SECP256R1()), leaf, leaf_key, chain=(leaf, inter, root))))
# Below the intermediate, whose path length is 0: one authority too many.
sub_key = ec.generate_private_key(ec.SECP256R1())
sub = certificate("pdfc test sub-authority", sub_key, inter, inter_key, ca=True)
write("path-too-long.pdf", sign(MINIMAL_PDF, signer(
    "Dave deep", ec.generate_private_key(ec.SECP256R1()), sub, sub_key, chain=(sub, inter, root))))


# The formats that pyHanko does not write are put together by hand: an
# incremental update with a signature field whose dictionary is built here.
def legacy(sub_filter, make_contents, cert_entry=b""):
    """Appends a signature in `sub_filter`; `make_contents(signed_bytes)`
    returns the bytes of /Contents."""
    base = MINIMAL_PDF
    reserved = 4096
    placeholder = b"<" + b"0" * (2 * reserved) + b">"
    range_slot = b"[0 0000000000 0000000000 0000000000]"
    update = bytearray()
    offsets = {}

    def obj(number, body):
        offsets[number] = len(base) + len(update)
        update.extend(b"%d 0 obj\n" % number + body + b"\nendobj\n")

    obj(1, b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /SigFlags 3 >> >>")
    obj(5, b"<< /FT /Sig /T (Legacy) /V 6 0 R /Type /Annot /Subtype /Widget /Rect [0 0 0 0] /F 132 /P 3 0 R >>")
    offsets[6] = len(base) + len(update)
    head = (b"6 0 obj\n<< /Type /Sig /Filter /Adobe.PPKLite /SubFilter /" + sub_filter + cert_entry
            + b" /M (D:20261229120000Z) /ByteRange " + range_slot + b" /Contents ")
    update.extend(head)
    contents_at = len(base) + len(update)
    update.extend(placeholder + b" >>\nendobj\n")
    xref_at = len(base) + len(update)
    update.extend(b"xref\n0 1\n0000000000 65535 f \n1 1\n%010d 00000 n \n5 2\n%010d 00000 n \n%010d 00000 n \n"
                  % (offsets[1], offsets[5], offsets[6]))
    startxref = base.rindex(b"startxref\n") + len(b"startxref\n")
    previous = int(base[startxref:base.index(b"\n", startxref)])
    update.extend(b"trailer\n<< /Size 7 /Root 1 0 R /Prev %d >>\nstartxref\n%d\n%%%%EOF\n" % (previous, xref_at))
    file = bytearray(base + update)
    after = contents_at + len(placeholder)
    byte_range = b"[0 %010d %010d %010d]" % (contents_at, after, len(file) - after)
    assert len(byte_range) == len(range_slot)
    slot = file.index(range_slot)
    file[slot:slot + len(range_slot)] = byte_range
    signed = bytes(file[:contents_at]) + bytes(file[after:])
    contents = make_contents(signed)
    assert len(contents) <= reserved, len(contents)
    hexed = contents.hex().encode().ljust(2 * reserved, b"0")
    file[contents_at + 1:contents_at + 1 + 2 * reserved] = hexed
    return bytes(file)


import hashlib
import subprocess
import tempfile

from cryptography.hazmat.primitives.serialization import pkcs7

legacy_key = rsa.generate_private_key(65537, 2048)
legacy_cert = certificate("Old Alice", legacy_key, inter, inter_key)


def pkcs7_sha1(signed):
    # A container that carries the SHA-1 hash of the byte range as content.
    return (pkcs7.PKCS7SignatureBuilder().set_data(hashlib.sha1(signed).digest())
            .add_signer(legacy_cert, legacy_key, hashes.SHA256())
            .add_certificate(inter).add_certificate(root)
            .sign(serialization.Encoding.DER, [pkcs7.PKCS7Options.Binary]))


write("legacy-pkcs7-sha1.pdf", legacy(b"adbe.pkcs7.sha1", pkcs7_sha1))


def bare_rsa(signed):
    signature = legacy_key.sign(signed, padding.PKCS1v15(), hashes.SHA1())
    assert len(signature) == 256
    return b"\x04\x82\x01\x00" + signature


cert_hex = b" /Cert [<" + der(legacy_cert).hex().encode() + b"> <" + der(inter).hex().encode() + b">]"
write("legacy-x509-rsa-sha1.pdf", legacy(b"adbe.x509.rsa_sha1", bare_rsa, cert_hex))


def openssl_streamed(signed):
    # OpenSSL's streaming writer gives BER: indefinite lengths throughout.
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        (folder / "data").write_bytes(signed)
        (folder / "key.pem").write_bytes(legacy_key.private_bytes(
            serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8, serialization.NoEncryption()))
        (folder / "cert.pem").write_bytes(legacy_cert.public_bytes(serialization.Encoding.PEM))
        (folder / "chain.pem").write_bytes(inter.public_bytes(serialization.Encoding.PEM))
        subprocess.run(["openssl", "cms", "-sign", "-binary", "-stream", "-indef", "-in", folder / "data",
                        "-signer", folder / "cert.pem", "-inkey", folder / "key.pem",
                        "-certfile", folder / "chain.pem", "-md", "sha256",
                        "-outform", "DER", "-out", folder / "out.der"], check=True)
        container = (folder / "out.der").read_bytes()
        assert container[1] == 0x80, "expected an indefinite length"
        return container


write("openssl-indefinite.pdf", legacy(b"adbe.pkcs7.detached", openssl_streamed))


# Revocation: lists and OCSP responses, in files for the caller to pass in
# and inside signed PDFs.
from cryptography.x509 import ocsp
from pyhanko_certvalidator import ValidationContext

HOUR = datetime.timedelta(hours=1)


def crl(issuer_cert, issuer_key, revoked, this_update, next_update):
    builder = (x509.CertificateRevocationListBuilder()
               .issuer_name(issuer_cert.subject)
               .last_update(this_update).next_update(next_update)
               .add_extension(x509.CRLNumber(1), critical=False))
    for cert, when in revoked:
        builder = builder.add_revoked_certificate(
            x509.RevokedCertificateBuilder().serial_number(cert.serial_number).revocation_date(when).build())
    digest = hashes.SHA256()
    return builder.sign(issuer_key, digest).public_bytes(serialization.Encoding.DER)


def plain_signer(cert, key, chain=(inter, root)):
    return signers.SimpleSigner(asn1(cert), asn1_key(key), store(*chain))


rita_key = ec.generate_private_key(ec.SECP256R1())
rita = certificate("Rita revoked", rita_key, inter, inter_key)
larry_key = ec.generate_private_key(ec.SECP256R1())
larry = certificate("Larry revoked later", larry_key, inter, inter_key)
olga_key = ec.generate_private_key(ec.SECP256R1())
olga = certificate("Olga OCSP", olga_key, inter, inter_key)

write("revoked.pdf", sign(MINIMAL_PDF, plain_signer(rita, rita_key)))
write("revoked-later.pdf", sign(MINIMAL_PDF, plain_signer(larry, larry_key), timestamper=stamper()))
write("ocsp.pdf", sign(MINIMAL_PDF, plain_signer(olga, olga_key)))

# Lists issued six days after the signing, as a caller would fetch them.
write("intermediate.crl", crl(inter, inter_key, [(rita, NOW - 10 * DAY), (larry, NOW + 5 * DAY)],
                              NOW + 6 * DAY, NOW + 36 * DAY))
write("root.crl", crl(root, root_key, [], NOW + 6 * DAY, NOW + 36 * DAY))

# An OCSP responder that the intermediate delegates to.
responder_key = ec.generate_private_key(ec.SECP256R1())
responder = certificate("pdfc test OCSP responder", responder_key, inter, inter_key,
                        usages=[ExtendedKeyUsageOID.OCSP_SIGNING])


def ocsp_response(cert, status, signer_cert, signer_key, revoked_at=None):
    builder = ocsp.OCSPResponseBuilder().add_response(
        cert=cert, issuer=inter, algorithm=hashes.SHA256(), cert_status=status,
        this_update=NOW + HOUR, next_update=NOW + DAY,
        revocation_time=revoked_at, revocation_reason=None,
    ).responder_id(ocsp.OCSPResponderEncoding.HASH, signer_cert).certificates([signer_cert])
    return builder.sign(signer_key, hashes.SHA256()).public_bytes(serialization.Encoding.DER)


write("olga-good.ocsp", ocsp_response(olga, ocsp.OCSPCertStatus.GOOD, responder, responder_key))
write("olga-revoked.ocsp", ocsp_response(olga, ocsp.OCSPCertStatus.REVOKED, responder, responder_key,
                                         revoked_at=NOW - DAY))
# Signed by someone the intermediate never authorized.
write("olga-good-forged.ocsp", ocsp_response(olga, ocsp.OCSPCertStatus.GOOD, other_root, other_root_key))

# Revocation information inside the file: the document security store
# (PAdES) and Adobe's signed attribute.
current_lists = [crl(inter, inter_key, [(rita, NOW - 10 * DAY)], NOW - DAY, NOW + 30 * DAY),
                 crl(root, root_key, [], NOW - DAY, NOW + 30 * DAY)]


def sign_with_validation_info(the_signer, subfilter):
    context = ValidationContext(trust_roots=[asn1(root)], other_certs=[asn1(inter)],
                                crls=current_lists, allow_fetching=False, moment=NOW + HOUR,
                                revocation_mode="hard-fail")
    writer = IncrementalPdfFileWriter(io.BytesIO(MINIMAL_PDF))
    meta = signers.PdfSignatureMetadata(
        field_name="Signature1", md_algorithm="sha256", subfilter=subfilter,
        embed_validation_info=True, validation_context=context)
    out = io.BytesIO()
    signers.PdfSigner(meta, the_signer).sign_pdf(writer, output=out, bytes_reserved=16384)
    return out.getvalue()


write("security-store.pdf", sign_with_validation_info(
    signer("Alice RSA", rsa_key), fields.SigSeedSubFilter.PADES))
write("adobe-revocation-archive.pdf", sign_with_validation_info(
    signer("Alice RSA", rsa_key), fields.SigSeedSubFilter.ADOBE_PKCS7_DETACHED))


# Changes made after signing: a certified form, then one more revision.
import re

import pikepdf


def form_pdf():
    """A one-page PDF with one text field."""
    objects = [
        b"<< /Type /Catalog /Pages 2 0 R /AcroForm << /Fields [5 0 R] /DA (/Helv 10 Tf 0 g) >> >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << >>"
        b" /Annots [5 0 R] >>",
        b"<< /Length 22 >>\nstream\n0 0 m 100 100 l S    \n\nendstream",
        b"<< /Type /Annot /Subtype /Widget /FT /Tx /T (Name) /Rect [20 150 180 170] /P 3 0 R /F 4 >>",
    ]
    out = bytearray(b"%PDF-1.7\n")
    offsets = []
    for number, body in enumerate(objects, 1):
        offsets.append(len(out))
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(objects) + 1)
    for offset in offsets:
        out += b"%010d 00000 n \n" % offset
    out += b"trailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (len(objects) + 1, xref)
    return bytes(out)


def certify(data, permission):
    writer = IncrementalPdfFileWriter(io.BytesIO(data))
    meta = signers.PdfSignatureMetadata(
        field_name="Signature1", md_algorithm="sha256", subfilter=fields.SigSeedSubFilter.PADES,
        certify=True, docmdp_permissions=permission)
    out = io.BytesIO()
    signers.PdfSigner(meta, signer("Alice RSA", rsa_key)).sign_pdf(writer, output=out)
    return out.getvalue()


def revise(data, edit):
    """Appends a revision: `edit(pdf)` returns {number: object} to write."""
    with pikepdf.open(io.BytesIO(data)) as pdf:
        size = int(pdf.trailer.Size)
        root = pdf.trailer.Root.objgen[0]
        changed = {number: obj.unparse(resolved=True) if not isinstance(obj, bytes) else obj
                   for number, obj in edit(pdf, size).items()}
    previous = int(re.findall(rb"startxref\s+(\d+)", data)[-1])
    assert data[previous:previous + 4] == b"xref", "the fixture generator writes classic tables"
    out = bytearray(data)
    if not out.endswith(b"\n"):
        out += b"\n"
    offsets = {}
    for number, body in sorted(changed.items()):
        offsets[number] = len(out)
        out += b"%d 0 obj\n" % number + body + b"\nendobj\n"
    xref = len(out)
    out += b"xref\n"
    for number, offset in sorted(offsets.items()):
        out += b"%d 1\n%010d 00000 n \n" % (number, offset)
    new_size = max(size, max(offsets) + 1)
    out += b"trailer\n<< /Size %d /Root %d 0 R /Prev %d >>\nstartxref\n%d\n%%%%EOF\n" % (
        new_size, root, previous, xref)
    return bytes(out)


def fill_field(pdf, size):
    field = pdf.get_object(5, 0)
    field.V = pikepdf.String("Ada")
    return {5: field}


def with_reference(holder, key, number):
    """The object that holds the array under `key`, with one more reference."""
    array = holder["/" + key]
    if array.is_indirect:
        body = array.unparse(resolved=True)
        assert body.rstrip().endswith(b"]")
        return array.objgen[0], body.rstrip()[:-1] + b" %d 0 R ]" % number
    body, count = re.subn(rb"/%s\s*\[" % key.encode(), b"/%s [ %d 0 R " % (key.encode(), number),
                          holder.unparse(resolved=True))
    assert count == 1 and holder.is_indirect
    return holder.objgen[0], body


def add_note(pdf, size):
    number, body = with_reference(pdf.pages[0].obj, "Annots", size)
    note = b"<< /Type /Annot /Subtype /Text /Rect [10 10 30 30] /Contents (A note) /P 3 0 R >>"
    return {number: body, size: note}


def change_content(pdf, size):
    return {4: b"<< /Length 23 >>\nstream\n0 0 m 200 200 l S     \n\nendstream"}


def add_open_action(pdf, size):
    catalog = pdf.trailer.Root
    catalog.OpenAction = pikepdf.Array([pdf.pages[0].obj, pikepdf.Name.Fit])
    return {catalog.objgen[0]: catalog}


def add_text_field(pdf, size):
    form = pdf.trailer.Root.AcroForm
    assert form.is_indirect or not form.Fields.is_indirect or True
    if form.is_indirect or form.Fields.is_indirect:
        number, body = with_reference(form, "Fields", size)
    else:
        body, count = re.subn(rb"/Fields\s*\[", b"/Fields [ %d 0 R " % size,
                              pdf.trailer.Root.unparse(resolved=True))
        assert count == 1
        number = pdf.trailer.Root.objgen[0]
    return {number: body, size: b"<< /FT /Tx /T (Extra) /V (sneaked in) >>"}


certified = certify(form_pdf(), fields.MDPPerm.FILL_FORMS)
write("certified-form.pdf", certified)
write("after-filled-field.pdf", revise(certified, fill_field))
write("after-note.pdf", revise(certified, add_note))
write("after-content.pdf", revise(certified, change_content))
write("after-open-action.pdf", revise(certified, add_open_action))
write("after-new-field.pdf", revise(certified, add_text_field))


# For the signing tests, which sign with a signer of their own: an
# unsigned file, a form with an empty signature field, and two test
# identities with the numbers of their RSA keys (modulus, then private
# exponent, in hex). The keys exist for these tests only.
def rsa_numbers(key):
    numbers = key.private_numbers()
    return f"{numbers.public_numbers.n:x}\n{numbers.d:x}\n".encode()


sam_key = rsa.generate_private_key(65537, 2048)
sam = certificate("Sam Signer", sam_key, inter, inter_key)
write("signer.der", der(sam))
write("signer.rsa.txt", rsa_numbers(sam_key))
write("time-authority.der", der(tsa))
write("time-authority.rsa.txt", rsa_numbers(tsa_key))
write("unsigned.pdf", MINIMAL_PDF)

empty_field = IncrementalPdfFileWriter(io.BytesIO(form_pdf()))
fields.append_signature_field(empty_field, fields.SigFieldSpec("Approval", box=(20, 20, 120, 60)))
out = io.BytesIO()
empty_field.write(out)
write("empty-signature-field.pdf", out.getvalue())
