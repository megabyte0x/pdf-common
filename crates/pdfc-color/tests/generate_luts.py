"""Generate original ICC Gray/RGB/CMYK LUT8/LUT16/mAB profiles and LittleCMS reference goldens.
Run with /tmp/pdfc-ref-codecs/bin/python (Pillow 11.3.0 / LittleCMS 2.17).
"""
from io import BytesIO
from pathlib import Path
from struct import pack
from PIL import Image, ImageCms

DATA = Path(__file__).parent / "data"
D50 = (0.964202880859375, 1.0, 0.8249053955078125)
D65 = (0.95047, 1.0, 1.08883)


def word(value):
    return pack(">I", value)


def fixed(*values):
    return b"".join(pack(">i", round(v * 65536)) for v in values)


def build_profile(version, dev_class, space, pcs, tags, wtpt=D50):
    header = bytearray(128)
    header[8:24] = bytes([version, 0x40 if version == 4 else 0x10, 0, 0]) + dev_class + space + pcs
    header[24:40] = pack(">6H", 2026, 1, 1, 0, 0, 0) + b"acsp"
    header[64:80] = word(1) + fixed(*D50)
    full_tags = {b"wtpt": b"XYZ " + word(0) + fixed(*wtpt)}
    full_tags.update(tags)
    base = 132 + 12 * len(full_tags)
    directory = header + word(len(full_tags))
    payload = bytearray()
    offsets = {}
    for key, data in full_tags.items():
        if data not in offsets:
            offsets[data] = base + len(payload)
            payload += data + bytes(-len(data) % 4)
        directory += key + word(offsets[data]) + word(len(data))
    directory[:4] = word(base + len(payload))
    return bytes(directory + payload)


def srgb_to_xyz_d50(r, g, b):
    # Linear sRGB -> XYZ D65 -> Bradford D65 to D50
    def lin(c):
        return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4

    rl, gl, bl = lin(r), lin(g), lin(b)
    x65 = 0.4124564 * rl + 0.3575761 * gl + 0.1804375 * bl
    y65 = 0.2126729 * rl + 0.7151522 * gl + 0.0721750 * bl
    z65 = 0.0193339 * rl + 0.1191920 * gl + 0.9503041 * bl
    # Bradford D65 -> D50
    x50 = 1.0478112 * x65 + 0.0228866 * y65 - 0.0501270 * z65
    y50 = 0.0295424 * x65 + 0.9904844 * y65 - 0.0170491 * z65
    z50 = -0.0092345 * x65 + 0.0150436 * y65 + 0.7521316 * z65
    return (max(0.0, x50), max(0.0, y50), max(0.0, z50))


def xyz_d50_to_lab(x, y, z):
    def f(t):
        return t ** (1.0 / 3.0) if t > (6.0 / 29.0) ** 3 else (841.0 / 108.0) * t + 4.0 / 29.0

    fx, fy, fz = f(x / D50[0]), f(y / D50[1]), f(z / D50[2])
    l = 116.0 * fy - 16.0
    a = 500.0 * (fx - fy)
    b = 200.0 * (fy - fz)
    return (l, a, b)


def cmyk_model_to_xyz_d50(c, m, y, k):
    # Smooth synthetic press model (nonlinear ink transmittance) for testing 4D CLUTs.
    r = (1.0 - 0.85 * c) * (1.0 - 0.12 * m) * (1.0 - 0.03 * y) * (1.0 - k)
    g = (1.0 - 0.22 * c) * (1.0 - 0.86 * m) * (1.0 - 0.08 * y) * (1.0 - k)
    b = (1.0 - 0.08 * c) * (1.0 - 0.35 * m) * (1.0 - 0.88 * y) * (1.0 - k)
    return srgb_to_xyz_d50(r, g, b)


def encode_xyz_u8(xyz):
    return bytes(max(0, min(255, round(v * (32768.0 / 65535.0) * 255.0))) for v in xyz)


def encode_xyz_u16(xyz):
    return pack(">3H", *(max(0, min(65535, round(v * 32768.0))) for v in xyz))


def encode_lab_u8(lab):
    l, a, b = lab
    return bytes([
        max(0, min(255, round(l * 255.0 / 100.0))),
        max(0, min(255, round(a + 128.0))),
        max(0, min(255, round(b + 128.0))),
    ])


def encode_lab_v2_u16(lab):
    l, a, b = lab
    return pack(
        ">3H",
        max(0, min(65535, round(l * 65280.0 / 100.0))),
        max(0, min(65535, round((a + 128.0) * 256.0))),
        max(0, min(65535, round((b + 128.0) * 256.0))),
    )


def encode_lab_v4_u16(lab):
    l, a, b = lab
    return pack(
        ">3H",
        max(0, min(65535, round(l * 65535.0 / 100.0))),
        max(0, min(65535, round((a + 128.0) * 65535.0 / 255.0))),
        max(0, min(65535, round((b + 128.0) * 65535.0 / 255.0))),
    )


def lcms_convert(mode, pixels, profile_bytes, intent=1):
    img = Image.new(mode, (len(pixels), 1))
    img.putdata(pixels)
    res = ImageCms.profileToProfile(
        img,
        BytesIO(profile_bytes),
        ImageCms.createProfile("sRGB"),
        outputMode="RGB",
        renderingIntent=intent,
        flags=ImageCms.Flags.NOOPTIMIZE,
    )
    return res.tobytes()


# Fixed test patch sets (kept compact and deterministic; matching Rust test inputs)
GRAY_PATCHES = [round(i * 255 / 16) for i in range(17)]
RGB_LEVELS = [0, 64, 128, 192, 255]
RGB_PATCHES = [(r, g, b) for r in RGB_LEVELS for g in RGB_LEVELS for b in RGB_LEVELS]
CMYK_LEVELS = [0, 85, 170, 255]
CMYK_PATCHES = [
    (c, m, y, k)
    for c in CMYK_LEVELS
    for m in CMYK_LEVELS
    for y in CMYK_LEVELS
    for k in CMYK_LEVELS
]

# 1. Gray v2 kTRC (gamma 2.2, prtr with warm paper white for AbsCol test)
gray_v2 = build_profile(
    2,
    b"prtr",
    b"GRAY",
    b"XYZ ",
    {b"kTRC": b"curv" + word(0) + word(1) + pack(">H", round(2.2 * 256))},
    wtpt=(0.88, 0.90, 0.68),
)
(DATA / "gray_v2.icc").write_bytes(gray_v2)
(DATA / "gray_v2_rel.rgb").write_bytes(lcms_convert("L", GRAY_PATCHES, gray_v2, intent=1))
(DATA / "gray_v2_abs.rgb").write_bytes(lcms_convert("L", GRAY_PATCHES, gray_v2, intent=3))

# 2. Gray v4 kTRC (parametric sRGB-like curve)
gray_v4 = build_profile(
    4,
    b"mntr",
    b"GRAY",
    b"XYZ ",
    {
        b"kTRC": b"para"
        + word(0)
        + word(3 << 16)
        + fixed(2.4, 1.0 / 1.055, 0.055 / 1.055, 1.0 / 12.92, 0.04045)
    },
)
(DATA / "gray_v4.icc").write_bytes(gray_v4)
(DATA / "gray_v4_rel.rgb").write_bytes(lcms_convert("L", GRAY_PATCHES, gray_v4, intent=1))

# 3. RGB v2 mft1 (LUT8) with XYZ PCS (9x9x9)
g = 9
mat_id = fixed(1, 0, 0, 0, 1, 0, 0, 0, 1)
in_u8 = bytes(range(256)) * 3
out_u8 = bytes(range(256)) * 3
clut_rgb_xyz = bytearray()
for ri in range(g):
    for gi in range(g):
        for bi in range(g):
            # Apply slight warm artistic tint so output differs from plain sRGB
            r, gr, b = ri / (g - 1), gi / (g - 1), bi / (g - 1)
            xyz = srgb_to_xyz_d50(r ** 0.92, gr ** 1.05, b ** 1.12)
            clut_rgb_xyz += encode_xyz_u8(xyz)
mft1_rgb = b"mft1" + word(0) + bytes([3, 3, g, 0]) + mat_id + in_u8 + bytes(clut_rgb_xyz) + out_u8
rgb_lut8 = build_profile(2, b"mntr", b"RGB ", b"XYZ ", {b"A2B0": mft1_rgb, b"A2B1": mft1_rgb})
(DATA / "rgb_lut8_xyz.icc").write_bytes(rgb_lut8)
(DATA / "rgb_lut8_xyz.rgb").write_bytes(lcms_convert("RGB", RGB_PATCHES, rgb_lut8, intent=1))

# 4. RGB v2 mft2 (LUT16) with Lab PCS (legacy v2 Lab encoding, 9x9x9 + non-identity input curve)
in_tbl16 = b"".join(pack(">H", round(((i / 64) ** 1.1) * 65535)) for i in range(65)) * 3
out_tbl16 = pack(">2H", 0, 65535) * 3
clut_rgb_lab16 = bytearray()
for ri in range(g):
    for gi in range(g):
        for bi in range(g):
            r, gr, b = ri / (g - 1), gi / (g - 1), bi / (g - 1)
            lab = xyz_d50_to_lab(*srgb_to_xyz_d50(r, gr, b))
            clut_rgb_lab16 += encode_lab_v2_u16(lab)
mft2_rgb = (
    b"mft2"
    + word(0)
    + bytes([3, 3, g, 0])
    + mat_id
    + pack(">2H", 65, 2)
    + in_tbl16
    + bytes(clut_rgb_lab16)
    + out_tbl16
)
rgb_lut16 = build_profile(2, b"scnr", b"RGB ", b"Lab ", {b"A2B1": mft2_rgb})
(DATA / "rgb_lut16_lab.icc").write_bytes(rgb_lut16)
(DATA / "rgb_lut16_lab.rgb").write_bytes(lcms_convert("RGB", RGB_PATCHES, rgb_lut16, intent=1))

# 5. RGB v4 mAB with non-uniform 3D CLUT [5, 7, 5], A-curves, M-curves, Matrix+offset, B-curves, Lab PCS
def pad4(buf):
    return buf + bytes(-len(buf) % 4)


b_curves = (b"curv" + word(0) + word(0)) * 3
m_curves = (b"para" + word(0) + word(0 << 16) + fixed(1.0)) * 3
mab_matrix = fixed(
    0.96, 0.02, 0.00,
    0.00, 0.98, 0.01,
    0.00, 0.00, 0.97,
    0.02, 0.01, 0.015,
)
a_curves = (b"para" + word(0) + word(0 << 16) + fixed(1.15)) * 3
grid_dims = (5, 7, 5)
clut_mab_rgb = bytearray(list(grid_dims) + [0] * 13 + [2, 0, 0, 0])
for ri in range(grid_dims[0]):
    for gi in range(grid_dims[1]):
        for bi in range(grid_dims[2]):
            r = ri / (grid_dims[0] - 1)
            gr = gi / (grid_dims[1] - 1)
            b = bi / (grid_dims[2] - 1)
            lab = xyz_d50_to_lab(*srgb_to_xyz_d50(r, gr, b))
            clut_mab_rgb += encode_lab_v4_u16(lab)

b_off = 32
m_off = b_off + len(pad4(b_curves))
mat_off = m_off + len(pad4(m_curves))
a_off = mat_off + len(pad4(mab_matrix))
clut_off = a_off + len(pad4(a_curves))
mab_rgb_tag = (
    b"mAB "
    + word(0)
    + bytes([3, 3, 0, 0])
    + word(b_off)
    + word(mat_off)
    + word(m_off)
    + word(clut_off)
    + word(a_off)
    + pad4(b_curves)
    + pad4(m_curves)
    + pad4(mab_matrix)
    + pad4(a_curves)
    + bytes(clut_mab_rgb)
)
rgb_mab_lab = build_profile(4, b"mntr", b"RGB ", b"Lab ", {b"A2B0": mab_rgb_tag, b"A2B1": mab_rgb_tag})
(DATA / "rgb_mab_lab.icc").write_bytes(rgb_mab_lab)
(DATA / "rgb_mab_lab.rgb").write_bytes(lcms_convert("RGB", RGB_PATCHES, rgb_mab_lab, intent=1))
(DATA / "rgb_mab_perc.rgb").write_bytes(lcms_convert("RGB", RGB_PATCHES, rgb_mab_lab, intent=0))

# 6. CMYK v2 mft1 (LUT8) with Lab PCS (5x5x5x5)
g4 = 5
in4_u8 = bytes(range(256)) * 4
clut_cmyk_u8 = bytearray()
for ci in range(g4):
    for mi in range(g4):
        for yi in range(g4):
            for ki in range(g4):
                xyz = cmyk_model_to_xyz_d50(ci / (g4 - 1), mi / (g4 - 1), yi / (g4 - 1), ki / (g4 - 1))
                clut_cmyk_u8 += encode_lab_u8(xyz_d50_to_lab(*xyz))
mft1_cmyk = b"mft1" + word(0) + bytes([4, 3, g4, 0]) + mat_id + in4_u8 + bytes(clut_cmyk_u8) + out_u8
cmyk_lut8 = build_profile(2, b"prtr", b"CMYK", b"Lab ", {b"A2B0": mft1_cmyk, b"A2B1": mft1_cmyk})
(DATA / "cmyk_lut8_lab.icc").write_bytes(cmyk_lut8)
(DATA / "cmyk_lut8_lab.rgb").write_bytes(lcms_convert("CMYK", CMYK_PATCHES, cmyk_lut8, intent=1))

# 7. CMYK v2 mft2 (LUT16) with Lab PCS (5x5x5x5) + multi-intent (A2B0 vs A2B1 vs A2B2)
in4_u16 = pack(">2H", 0, 65535) * 4
clut_cmyk_lab16 = bytearray()
clut_cmyk_perc16 = bytearray()
clut_cmyk_sat16 = bytearray()
for ci in range(g4):
    for mi in range(g4):
        for yi in range(g4):
            for ki in range(g4):
                c, m, y, k = ci / (g4 - 1), mi / (g4 - 1), yi / (g4 - 1), ki / (g4 - 1)
                l, a, b = xyz_d50_to_lab(*cmyk_model_to_xyz_d50(c, m, y, k))
                clut_cmyk_lab16 += encode_lab_v2_u16((l, a, b))
                # Distinct perceptual (midtone gamma + gamut compression) and saturation (boosted chroma)
                l_perc = 100.0 * ((max(0.0, l) / 100.0) ** 0.85)
                clut_cmyk_perc16 += encode_lab_v2_u16((l_perc, a * 0.85, b * 0.85))
                clut_cmyk_sat16 += encode_lab_v2_u16((l, max(-128.0, min(127.0, a * 1.15)), max(-128.0, min(127.0, b * 1.15))))


def wrap_mft2_cmyk(clut_bytes):
    return (
        b"mft2"
        + word(0)
        + bytes([4, 3, g4, 0])
        + mat_id
        + pack(">2H", 2, 2)
        + in4_u16
        + bytes(clut_bytes)
        + out_tbl16
    )


cmyk_lut16 = build_profile(
    2,
    b"prtr",
    b"CMYK",
    b"Lab ",
    {
        b"A2B0": wrap_mft2_cmyk(clut_cmyk_perc16),
        b"A2B1": wrap_mft2_cmyk(clut_cmyk_lab16),
        b"A2B2": wrap_mft2_cmyk(clut_cmyk_sat16),
    },
    wtpt=(0.91, 0.93, 0.72),
)
(DATA / "cmyk_lut16_lab.icc").write_bytes(cmyk_lut16)
(DATA / "cmyk_lut16_perc.rgb").write_bytes(lcms_convert("CMYK", CMYK_PATCHES, cmyk_lut16, intent=0))
(DATA / "cmyk_lut16_rel.rgb").write_bytes(lcms_convert("CMYK", CMYK_PATCHES, cmyk_lut16, intent=1))
(DATA / "cmyk_lut16_sat.rgb").write_bytes(lcms_convert("CMYK", CMYK_PATCHES, cmyk_lut16, intent=2))
(DATA / "cmyk_lut16_abs.rgb").write_bytes(lcms_convert("CMYK", CMYK_PATCHES, cmyk_lut16, intent=3))

# 8. CMYK v4 mAB with XYZ PCS (5x5x5x5 u16 CLUT + A-curves + B-curves)
a4_curves = (b"para" + word(0) + word(0 << 16) + fixed(0.95)) * 4
clut_cmyk_xyz16 = bytearray([g4, g4, g4, g4] + [0] * 12 + [2, 0, 0, 0])
for ci in range(g4):
    for mi in range(g4):
        for yi in range(g4):
            for ki in range(g4):
                xyz = cmyk_model_to_xyz_d50(ci / (g4 - 1), mi / (g4 - 1), yi / (g4 - 1), ki / (g4 - 1))
                clut_cmyk_xyz16 += encode_xyz_u16(xyz)
b_off = 32
a_off = b_off + len(pad4(b_curves))
clut_off = a_off + len(pad4(a4_curves))
mab_cmyk_xyz_tag = (
    b"mAB "
    + word(0)
    + bytes([4, 3, 0, 0])
    + word(b_off)
    + word(0)
    + word(0)
    + word(clut_off)
    + word(a_off)
    + pad4(b_curves)
    + pad4(a4_curves)
    + bytes(clut_cmyk_xyz16)
)
cmyk_mab_xyz = build_profile(4, b"prtr", b"CMYK", b"XYZ ", {b"A2B1": mab_cmyk_xyz_tag})
(DATA / "cmyk_mab_xyz.icc").write_bytes(cmyk_mab_xyz)
(DATA / "cmyk_mab_xyz.rgb").write_bytes(lcms_convert("CMYK", CMYK_PATCHES, cmyk_mab_xyz, intent=1))

# 9. Lab D50 reference patches via LittleCMS built-in LAB profile
LAB_PATCHES = [
    (0, 0, 0),
    (25, 0, 0),
    (50, 0, 0),
    (75, 0, 0),
    (100, 0, 0),
    (50, 40, 0),
    (50, -40, 0),
    (50, 0, 40),
    (50, 0, -40),
    (60, 30, 50),
    (70, -35, 30),
    (40, 25, -45),
    (85, -15, 65),
]
lab_img = Image.new("LAB", (len(LAB_PATCHES), 1))
lab_img.putdata([
    (round(l * 255 / 100), round(a + 128), round(b + 128))
    for l, a, b in LAB_PATCHES
])
lab_res = ImageCms.profileToProfile(
    lab_img,
    ImageCms.createProfile("LAB"),
    ImageCms.createProfile("sRGB"),
    outputMode="RGB",
    renderingIntent=1,
    flags=ImageCms.Flags.NOOPTIMIZE,
)
(DATA / "lab_d50.rgb").write_bytes(lab_res.tobytes())
print("Generated all ICC LUT and Lab reference fixtures successfully.")
