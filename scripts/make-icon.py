"""Draws the icon of RustyStudio and writes it in all formats that are needed.

    python scripts/make-icon.py

Needs nothing but Python. The results are in assets/ and are committed, so this only has to run
again when the drawing changes:

    icon.png    the icon of the window and of the website
    icon.ico    the icon of the program and the installer on Windows
    icon.icns   the icon of the application on macOS
"""

import struct
import zlib
from pathlib import Path

# The colours of the dark scheme, see theme.rs.
BACKGROUND = (0x24, 0x21, 0x2B)
RAISED = (0x37, 0x32, 0x42)
ACCENT = (0xA8, 0x55, 0xF7)
LIGHT = (0xD8, 0xB4, 0xFE)
PLAYHEAD = (0xFF, 0xFF, 0xFF)

# Three tracks with clips, and the playhead: rectangles with round corners, as left, top, right,
# bottom, radius and colour. The whole icon is 1 by 1.
SHAPES = [
    (0.04, 0.04, 0.96, 0.96, 0.20, BACKGROUND),
    (0.16, 0.20, 0.84, 0.36, 0.05, RAISED),
    (0.16, 0.42, 0.84, 0.58, 0.05, RAISED),
    (0.16, 0.64, 0.84, 0.80, 0.05, RAISED),
    (0.16, 0.20, 0.52, 0.36, 0.05, ACCENT),
    (0.34, 0.42, 0.84, 0.58, 0.05, LIGHT),
    (0.16, 0.64, 0.70, 0.80, 0.05, ACCENT),
    (0.585, 0.13, 0.625, 0.87, 0.02, PLAYHEAD),
]

# How many points of a pixel are looked at in each direction, for smooth edges.
SAMPLES = 4


def is_inside(x, y, shape):
    left, top, right, bottom, radius, _ = shape
    beyond_x = max(left + radius - x, x - (right - radius), 0.0)
    beyond_y = max(top + radius - y, y - (bottom - radius), 0.0)
    return beyond_x * beyond_x + beyond_y * beyond_y <= radius * radius


def draw(size):
    """Returns rows of pixels, each with red, green, blue and alpha."""
    offsets = [(step + 0.5) / SAMPLES for step in range(SAMPLES)]
    rows = []
    for y in range(size):
        row = []
        for x in range(size):
            total = [0, 0, 0]
            hits = 0
            for dy in offsets:
                for dx in offsets:
                    point = ((x + dx) / size, (y + dy) / size)
                    for shape in reversed(SHAPES):
                        if is_inside(*point, shape):
                            total = [a + b for a, b in zip(total, shape[-1])]
                            hits += 1
                            break
            color = [value // hits for value in total] if hits else [0, 0, 0]
            row.append((*color, hits * 255 // SAMPLES**2))
        rows.append(row)
    return rows


def png(rows):
    def chunk(kind, data):
        checksum = zlib.crc32(kind + data)
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", checksum)

    size = len(rows)
    lines = b"".join(b"\0" + bytes(value for pixel in row for value in pixel) for row in rows)
    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(lines, 9))
        + chunk(b"IEND", b"")
    )


def bitmap(rows):
    """The format of small images in .ico files, which every program understands."""
    size = len(rows)
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    pixels = b"".join(bytes((b, g, r, a)) for row in reversed(rows) for r, g, b, a in row)
    # The mask is not used with 32 bits, but has to be there.
    mask = bytes((size + 31) // 32 * 4 * size)
    return header + pixels + mask


def ico(images):
    entries = b""
    contents = b""
    offset = 6 + 16 * len(images)
    for size, rows in images.items():
        data = png(rows) if size == 256 else bitmap(rows)
        side = size % 256
        entries += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
        contents += data
        offset += len(data)
    return struct.pack("<HHH", 0, 1, len(images)) + entries + contents


def icns(images):
    kinds = {
        "ic11": 32,
        "ic12": 64,
        "ic07": 128,
        "ic13": 256,
        "ic08": 256,
        "ic14": 512,
        "ic09": 512,
        "ic10": 1024,
    }
    contents = b""
    for kind, size in kinds.items():
        data = images[size]
        contents += kind.encode() + struct.pack(">I", len(data) + 8) + data
    return b"icns" + struct.pack(">I", len(contents) + 8) + contents


def main():
    assets = Path(__file__).resolve().parent.parent / "assets"
    assets.mkdir(exist_ok=True)
    drawings = {size: draw(size) for size in (16, 24, 32, 48, 64, 128, 256, 512, 1024)}
    small = {size: rows for size, rows in drawings.items() if size <= 256}
    (assets / "icon.png").write_bytes(png(drawings[256]))
    (assets / "icon.ico").write_bytes(ico(small))
    (assets / "icon.icns").write_bytes(icns({s: png(rows) for s, rows in drawings.items()}))


if __name__ == "__main__":
    main()
