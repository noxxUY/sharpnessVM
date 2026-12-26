"""Rasterizes the font of the boot menu into fwcore/assets/font.bin (needs Pillow).

    python tools/menu_font.py <folder with IBMPlexSans-Regular.ttf and IBMPlexSans-SemiBold.ttf>

The format is read by fwcore/src/font.rs: 4-bit coverage; text and title for each size of screen.
"""
import struct, sys
from pathlib import Path
from PIL import Image, ImageDraw, ImageFont

# Latin letters of all of Europe, and the signs of the languages of the setup.
CHARS = [chr(c) for c in [*range(0x20, 0x7F), *range(0xA1, 0xAD), *range(0xAE, 0x180)]] + list("…–—‘’“”„")
SIZES = [(15, 20), (20, 28), (28, 38)]  # (text, title) in pixels, small screens first


def block(ttf, size):
    f = ImageFont.truetype(str(ttf), size)
    ascent, descent = f.getmetrics()
    glyphs, data = b"", b""
    for ch in sorted(CHARS):
        x0, y0, x1, y1 = f.getbbox(ch)
        w, h = max(x1 - x0, 1), max(y1 - y0, 1)
        img = Image.new("L", (w, h))
        ImageDraw.Draw(img).text((-x0, -y0), ch, 255, font=f)
        px = [(p + 8) // 17 for p in img.tobytes()] + [0] * (w * h % 2)
        glyphs += struct.pack("<IBBbbHHI", ord(ch), w, h, x0, y0, round(f.getlength(ch)), 0, len(data))
        data += bytes(a << 4 | b for a, b in zip(px[::2], px[1::2]))
    return struct.pack("<HHI", ascent + descent, len(CHARS), len(data)) + glyphs + data


fonts = Path(sys.argv[1])
out = b"".join(block(fonts / f"IBMPlexSans-{weight}.ttf", size) for sizes in SIZES for weight, size in zip(("Regular", "SemiBold"), sizes))
(Path(__file__).resolve().parents[1] / "fwcore/assets/font.bin").write_bytes(out)
print(len(out), "bytes")
