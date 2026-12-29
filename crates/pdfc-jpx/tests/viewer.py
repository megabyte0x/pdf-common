"""Regenerate the streams of viewer.rs with opj_compress (OpenJPEG 2.5)."""
from pathlib import Path
import struct
import subprocess
import tempfile

OUT = Path(__file__).with_name("viewer")


def sample(x, y, c, bits):
    if (x // 5 + y // 4) % 3 == 0:
        return 1 << (bits - 1)
    return ((x * 37) ^ (y * 61) ^ (x * y * 13 + c * 29)) * 257 & (1 << bits) - 1


def segment(marker, body):
    return struct.pack(">HH", marker, len(body) + 2) + body


def tile_parts(data):
    """Split a stream into its main header and tile parts."""
    i = 2
    while data[i:i + 2] != b"\xff\x90":
        i += 2 + struct.unpack(">H", data[i + 2:i + 4])[0]
    main, parts = data[:i], []
    while data[i:i + 2] == b"\xff\x90":
        tile, size, part, count = struct.unpack(">HIBB", data[i + 4:i + 12])
        sod = data.index(b"\xff\x93", i)
        parts.append((tile, part, count, data[sod + 2:i + size]))
        i += size
    return main, parts


def split_packets(body):
    """Separate headers from data, using the SOP and EPH markers."""
    headers = bodies = b""
    while body:
        assert body[:4] == b"\xff\x91\x00\x04"
        end = body.index(b"\xff\x92")
        following = body.find(b"\xff\x91\x00\x04", end)
        following = len(body) if following < 0 else following
        headers += body[6:end]
        bodies += body[end + 2:following]
        body = body[following:]
    return headers, bodies


def pack_headers(data, in_main):
    """Move the packet headers to PPM or PPT marker segments."""
    main, parts = tile_parts(data)
    tiles, packed = b"", b""
    for tile, part, count, body in parts:
        headers, body = split_packets(body)
        own = b""
        if in_main:
            packed += struct.pack(">I", len(headers)) + headers
        else:
            for i in range(0, len(headers), 40):
                own += segment(0xFF61, bytes([i // 40]) + headers[i:i + 40])
        size = 14 + len(own) + len(body)
        tiles += struct.pack(">HHHIBB", 0xFF90, 10, tile, size, part, count)
        tiles += own + b"\xff\x93" + body
    for i in range(0, len(packed), 50):
        main += segment(0xFF60, bytes([i // 50]) + packed[i:i + 50])
    return main + tiles + b"\xff\xd9"


def encode(name, w, h, n, bits, options, steps=None, change=None):
    raw = b""
    for c in range(n):
        dx, dy = steps[c] if steps else (1, 1)
        for y in range(0, h, dy):
            for x in range(0, w, dx):
                raw += sample(x // dx, y // dy, c, bits).to_bytes(1 + (bits > 8), "little")
    form = f"{w},{h},{n},{bits},u"
    if steps:
        form += "@" + ":".join(f"{x}x{y}" for x, y in steps)
    with tempfile.TemporaryDirectory() as folder:
        source, target = Path(folder, "in.rawl"), Path(folder, "out.j2k")
        source.write_bytes(raw)
        subprocess.run(["opj_compress", "-i", source, "-o", target, "-F", form, *options.split()],
            check=True, stdout=subprocess.DEVNULL)
        data = target.read_bytes()
    # Drop the comment.
    at = data.find(b"\xff\x64")
    data = data[:at] + data[at + 2 + struct.unpack(">H", data[at + 2:at + 4])[0]:]
    (OUT / f"{name}.j2k").write_bytes(change(data) if change else data)


OUT.mkdir(exist_ok=True)
encode("tiles", 26, 19, 3, 8, "-n 3 -b 8,8 -t 17,13 -d 5,3 -T 2,1 -p RPCL -c [16,16] -mct 1")
encode("parts", 33, 21, 1, 8, "-n 4 -b 16,4 -t 20,21 -p RLCP -TP R -r 6,1")
encode("styles", 31, 23, 1, 8, "-n 2 -b 16,16 -M 63 -r 9,4,1 -p PCRL")
encode("bypass", 27, 19, 2, 12, "-n 2 -b 32,8 -M 1 -p CPRL")
encode("termall", 27, 19, 1, 10, "-n 1 -b 32,32 -M 5")
encode("causal", 25, 26, 1, 8, "-n 1 -b 64,64 -M 10")
encode("changes", 24, 18, 3, 8, "-n 4 -b 16,16 -r 20,5,1 "
    "-POC T1=0,0,3,2,3,RPCL/T1=2,0,3,4,2,LRCP/T1=2,2,3,4,3,CPRL")
encode("region", 23, 17, 2, 8, "-n 2 -b 16,16 -ROI c=1,U=11")
encode("deep", 19, 21, 1, 16, "-n 3 -b 16,16")
encode("subsampled", 32, 24, 2, 8, "-n 2 -b 16,16", steps=[(1, 1), (2, 3)])
for name, in_main in [("ppm", True), ("ppt", False)]:
    encode(name, 33, 21, 2, 8, "-n 3 -b 8,8 -t 20,21 -SOP -EPH -r 5,1",
        change=lambda data: pack_headers(data, in_main))
