"""Regenerate original RGB matrix profiles and relative-colorimetric goldens.
Run with Pillow 11.3.0 and LittleCMS 2.17. No BPC or optimizer.
"""
from io import BytesIO
from pathlib import Path
from struct import pack
from PIL import Image, ImageCms

DATA = Path(__file__).parent / "data"


def word(value):
    return pack(">I", value)


def fixed(*values):
    return b"".join(pack(">i", round(v * 65536)) for v in values)


def profile(version):
    white = fixed(0.9642, 1, 0.8249)
    header = bytearray(128)
    header[8:24] = bytes([version, 0x40, 0, 0]) + b"mntrRGB XYZ "
    header[24:40] = pack(">6H", 2026, 1, 1, 0, 0, 0) + b"acsp"
    header[64:80] = word(1) + white
    # D50-adapted wide-gamut primaries with a negative red Z.
    tags = {
        b"wtpt": b"XYZ " + word(0) + white,
        b"rXYZ": b"XYZ " + word(0) + fixed(.5151, .2412, -.0011),
        b"gXYZ": b"XYZ " + word(0) + fixed(.292, .6922, .0419),
        b"bXYZ": b"XYZ " + word(0) + fixed(.1571, .0666, .7841),
    }
    label = b"pdfc RGB"
    if version == 2:
        tags[b"desc"] = b"desc" + word(0) + word(len(label)+1) + label + bytes(79)
        tags[b"cprt"] = b"text" + word(0) + b"pdfc\0"
        curve = b"curv" + word(0) + word(257) + b"".join(
            pack(">H", round((i/256)**1.8 * 65535)) for i in range(257))
        curves = [curve]*3
    else:
        text = label.decode().encode("utf-16be")
        tags[b"desc"] = tags[b"cprt"] = (b"mluc" + word(0) + word(1) +
            word(12) + b"enUS" + word(len(text)) + word(28) + text)
        # Continuous joins at 1/4 and 1/8, with different toe slopes.
        curves = [b"para" + word(0) + word(kind << 16) + fixed(*params)
                  for kind, params in [(3, (2, 1, 0, .25, .25)),
                                       (4, (2, .875, .015625, .125, .125, .01, .01)),
                                       (0, (2.2,))]]
    tags.update(zip([b"rTRC", b"gTRC", b"bTRC"], curves))
    directory = header + word(len(tags))
    base = 132 + 12*len(tags)
    offsets = {}
    payload = bytearray()
    for key, data in tags.items():
        if data not in offsets:
            offsets[data] = base + len(payload)
            payload += data + bytes(-len(data) % 4)
        directory += key + word(offsets[data]) + word(len(data))
    directory[:4] = word(base + len(payload))
    return directory + payload


levels = [round(i*255/16) for i in range(17)]
pixels = [(r,g,b) for r in levels for g in levels for b in levels]
pixels += [(x,x,x) for x in (31,32,33,63,64,65)]
image = Image.new("RGB", (len(pixels), 1))
image.putdata(pixels)
for version in (2,4):
    data = profile(version)
    (DATA / f"v{version}.icc").write_bytes(data)
    result = ImageCms.profileToProfile(image, BytesIO(data), ImageCms.createProfile("sRGB"),
                                       renderingIntent=1, flags=ImageCms.Flags.NOOPTIMIZE)
    (DATA / f"v{version}.rgb").write_bytes(result.tobytes())
