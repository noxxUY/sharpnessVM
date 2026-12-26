"""README header in the style of fastfetch: the saw in ASCII and the project's facts.

Called by build.py. Font: Cascadia Mono (OFL license, comes with Windows).
Writes svg/fetch.svg and saw.txt (the drawing in plain text).
"""
from PIL import Image, ImageDraw, ImageFilter, ImageFont

FONT = "C:/Windows/Fonts/CascadiaMono.ttf"
COLS, ROWS = 44, 22
INK = " .,:;'`-_/\\|()<>VvYTLJ7xXHNM#@"
SAW = [(0, 0), (4, 10), (8, 0), (10, 5), (12, 0), (16, 10), (16, 16), (12, 6), (10, 11), (8, 6), (4, 16), (0, 6)]

INFO = [
    ("Kind", "Virtual machines for Windows 11"),
    ("Code", "60,000 lines of Rust"),
    ("Hypervisor", "Windows Hypervisor Platform"),
    ("Firmware", "Our own UEFI, with BIOS setup"),
    ("Secure Boot", "Yes, with Microsoft's keys"),
    ("Guests", "Alpine Linux, Windows 11"),
    ("Screen", "640x480 to 2560x1440, full screen"),
    ("3D", "OpenGL for Linux on your GPU"),
    ("Disks", "Virtio, SATA, DVD, snapshots"),
    ("Network", "NAT and port forwarding"),
    ("Sound", "Yes"),
    ("Boot", "1.84 s to login (VirtualBox: 7.74 s)"),
    ("Disk reads", "68,143 IOPS (VirtualBox: 4,063)"),
    ("Memory", "66 MB with no machines on"),
    ("App", "One window per machine, light or dark"),
    ("AI agents", "Claude Code, Codex, Cursor, over MCP"),
    ("Terminal", "sharpnessvm run --disk alpine.img"),
    ("Languages", "English and five more"),
]


def ascii_saw():
    """For each cell, the character whose shape is closest to that piece of the saw."""
    cw, ch = 12, 24
    big = Image.new("L", (COLS * cw * 4, ROWS * ch * 4))
    ImageDraw.Draw(big).polygon([(x / 16 * big.width, y / 16 * big.height) for x, y in SAW], fill=255)
    big = big.resize((COLS * cw, ROWS * ch), Image.LANCZOS)
    font = ImageFont.truetype(FONT, 20)
    font.set_variation_by_axes([700])
    shapes = []
    for c in INK:
        g = Image.new("L", (cw, ch))
        ImageDraw.Draw(g).text((0, 0), c, font=font, fill=255)
        shapes.append((c, list(g.filter(ImageFilter.GaussianBlur(2.2)).resize((4, 8), Image.BOX).getdata())))
    top = max(sum(s) for _, s in shapes) / 32
    lines = []
    for r in range(ROWS):
        row = ""
        for q in range(COLS):
            cell = big.crop((q * cw, r * ch, (q + 1) * cw, (r + 1) * ch)).resize((4, 8), Image.BOX)
            want = [v / 255 * top for v in cell.getdata()]
            full = sum(want) / 32 > top * 0.97
            row += "@" if full else min(shapes, key=lambda s: sum((a - b) ** 2 for a, b in zip(s[1], want)))[0]
        lines.append(row.rstrip())
    return lines


def draw(k):
    bold, body = k.Face(FONT, wght=700), k.Face(FONT, wght=400)
    size, step, pad = 20, 25, 48
    adv = body.glyphs["a"].width / body.upm * size
    art = ascii_saw()
    (k.HERE / "saw.txt").write_text("\n".join(art) + "\n", encoding="utf-8", newline="\n")
    out = []

    def put(face, text, x, y, fill):
        # Letter by letter, so that each one stays in its column.
        out.extend(face.text(c, x + i * adv, y, size, fill)[0] for i, c in enumerate(text) if c != " ")

    top = pad + 18
    for i, line in enumerate(art):
        put(bold, line, pad, top + i * step, k.WHITE)
    x = round(pad + (COLS + 4) * adv)
    put(bold, "sharpnessvm", x, top, k.WHITE)
    put(body, "@", x + 11 * adv, top, k.SOFT)
    put(bold, "windows-11", x + 12 * adv, top, k.WHITE)
    put(body, "-" * 22, x, top + step, k.SOFT)
    for i, (label, value) in enumerate(INFO):
        y = top + (i + 2) * step
        put(bold, label, x, y, k.WHITE)
        put(body, value, x + 13 * adv, y, "#C8C8C8")
    y = top + (len(INFO) + 2) * step + 6
    for i in range(8):
        g = round(255 * (i + 1) / 8)
        out.append(f'<path fill="#{g:02X}{g:02X}{g:02X}" d="M{x + i * 36} {y}h36v26h-36z"/>')
    w, h = 1280, top + (ROWS - 1) * step + pad
    title = "SharpnessVM. " + ". ".join(f"{a}: {b}" for a, b in INFO)
    k.save("fetch", w, h, k.black(w, h) + "".join(out), title)
