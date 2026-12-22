import struct
import sys
import zlib
from pathlib import Path


def png(size, rgba):
    raw = b"".join(b"\x00" + rgba[y * size * 4:(y + 1) * size * 4] for y in range(size))

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def ico(images):
    entries = sorted(images.items())
    header = struct.pack("<HHH", 0, 1, len(entries))
    offset = 6 + 16 * len(entries)
    dir_bytes = b""
    data = b""
    for size, blob in entries:
        dim = 0 if size >= 256 else size
        dir_bytes += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(blob), offset + len(data))
        data += blob
    return header + dir_bytes + data


def mac_body(size):
    return round(size * 824 / 1024)


def padded(size, body, rgba):
    off = (size - body) // 2
    row = b"\x00" * (size * 4)
    out = bytearray(row * size)
    for y in range(body):
        start = ((y + off) * size + off) * 4
        out[start:start + body * 4] = rgba[y * body * 4:(y + 1) * body * 4]
    return png(size, bytes(out))


def icns(images):
    kinds = [
        (b"icp4", 16), (b"icp5", 32), (b"ic07", 128), (b"ic08", 256), (b"ic09", 512),
        (b"ic10", 1024), (b"ic11", 32), (b"ic12", 64), (b"ic13", 256), (b"ic14", 512),
    ]
    body = b""
    for kind, size in kinds:
        blob = images[size]
        body += kind + struct.pack(">I", len(blob) + 8) + blob
    return b"icns" + struct.pack(">I", len(body) + 8) + body


def main():
    src = Path(sys.argv[1])
    out = Path(sys.argv[2])
    sizes = (16, 24, 32, 48, 64, 128, 256, 512, 1024)
    images = {s: png(s, (src / f"{s}.rgba").read_bytes()) for s in sizes}
    hicolor = out / "hicolor"
    for s in (16, 24, 32, 48, 64, 128, 256, 512):
        d = hicolor / f"{s}x{s}" / "apps"
        d.mkdir(parents=True, exist_ok=True)
        (d / "wherry.png").write_bytes(images[s])
    (out / "wherry-1024.png").write_bytes(images[1024])
    (out / "wherry.ico").write_bytes(ico({s: images[s] for s in (16, 24, 32, 48, 64, 128, 256)}))
    mac = {s: padded(s, mac_body(s), (src / f"{mac_body(s)}.rgba").read_bytes()) for s in (16, 32, 64, 128, 256, 512, 1024)}
    (out / "wherry.icns").write_bytes(icns(mac))


main()
