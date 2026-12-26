"""Genera los archivos de marca de SharpnessVM (svg/, png/, tokens.css).

Uso: python build.py <carpeta con Anybody.ttf y SG.ttf>
Fuentes: Anybody y Special Gothic (Google Fonts, licencia OFL).
Requiere: fonttools, uharfbuzz, resvg_py, pillow.
El texto se convierte en trazos porque GitHub no carga fuentes dentro de un SVG.
"""
import io
import sys
from pathlib import Path

import resvg_py
import uharfbuzz as hb
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer
from PIL import Image

HERE = Path(__file__).parent
FONTS = Path(sys.argv[1])
SVG, PNG = HERE / "svg", HERE / "png"
SVG.mkdir(exist_ok=True)
PNG.mkdir(exist_ok=True)

GREEN, MINT, INK, PAPER = "#00513F", "#C4F7D2", "#0A1F1A", "#EEF5F0"

# Zigzag de trazo parejo: V y M comparten una pata. Todos los vértices en grilla de 16.
SAW = "M0 0L4 10L8 0L10 5L12 0L16 10V16L12 6L10 11L8 6L4 16L0 6Z"


class Face:
    def __init__(self, path, **axes):
        tt = TTFont(path)
        if axes:
            tt = instancer.instantiateVariableFont(tt, axes)
        buf = io.BytesIO()
        tt.save(buf)
        self.tt = TTFont(io.BytesIO(buf.getvalue()))
        self.glyphs = self.tt.getGlyphSet()
        self.order = self.tt.getGlyphOrder()
        self.upm = self.tt["head"].unitsPerEm
        self.cap = self.tt["OS/2"].sCapHeight / self.upm
        self.hb = hb.Font(hb.Face(buf.getvalue()))

    def text(self, s, x, y, size, fill, anchor="start", track=0.0):
        """Devuelve (path svg, ancho) con la línea de base en y."""
        b = hb.Buffer()
        b.add_str(s)
        b.guess_segment_properties()
        hb.shape(self.hb, b, {"kern": True, "liga": False})
        k = size / self.upm
        width = sum(p.x_advance * k + track * size for p in b.glyph_positions) - track * size
        x -= {"start": 0, "middle": width / 2, "end": width}[anchor]
        # Un trazo por letra: Deska Cloud no publica etiquetas de más de 16 KiB.
        out = []
        for info, pos in zip(b.glyph_infos, b.glyph_positions):
            pen = SVGPathPen(self.glyphs, ntos=lambda v: f"{v:.2f}".rstrip("0").rstrip("."))
            t = TransformPen(pen, (k, 0, 0, -k, x + pos.x_offset * k, y - pos.y_offset * k))
            self.glyphs[self.order[info.codepoint]].draw(t)
            x += pos.x_advance * k + track * size
            if pen.getCommands():
                out.append(f'<path d="{pen.getCommands()}"/>')
        return f'<g fill="{fill}">{"".join(out)}</g>', width


DISPLAY = Face(FONTS / "Anybody.ttf", wght=800, wdth=100)
BODY = Face(FONTS / "SG.ttf", wght=450, wdth=100)
BOLD = Face(FONTS / "SG.ttf", wght=700, wdth=100)


def mark(x, y, size, fill):
    return f'<path fill="{fill}" transform="translate({x:g} {y:g}) scale({size / 16:g})" d="{SAW}"/>'


def save(name, w, h, body, title, png=None):
    svg = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:g} {h:g}" width="{w:g}" height="{h:g}" '
           f'role="img" aria-label="{title}"><title>{title}</title>{body}</svg>\n')
    (SVG / f"{name}.svg").write_text(svg, encoding="utf-8")
    if png:
        # El currentColor suelto no tiene a quién heredarle: esas variantes no llevan PNG.
        data = resvg_py.svg_to_bytes(svg_string=svg, width=int(png))
        (PNG / f"{name}.png").write_bytes(bytes(data))


# --- símbolo y logo -------------------------------------------------------
VARIANTS = {"on-light": GREEN, "on-dark": MINT, "mono": "currentColor"}
for v, color in VARIANTS.items():
    png = v != "mono"
    save(f"mark-{v}", 16, 16, mark(0, 0, 16, color), "SharpnessVM", 1024 if png else None)
    m = 96
    size = 0.66 * m / DISPLAY.cap
    path, tw = DISPLAY.text("SharpnessVM", m + 26, m / 2 + DISPLAY.cap * size / 2, size, color)
    save(f"logo-{v}", round(m + 26 + tw + 2), m + 6, mark(0, 0, m, color) + path, "SharpnessVM",
         1600 if png else None)

# --- ícono de la app: 64 de lado, símbolo de 40 centrado ---------------------
for v, bg, fg in (("green", GREEN, MINT), ("mint", MINT, GREEN)):
    save(f"app-icon-{v}", 64, 64, f'<path fill="{bg}" d="M0 0H64V64H0Z"/>' + mark(12, 12, 40, fg),
         "SharpnessVM", 1024)
# En 16 y 32 px el margen se come el símbolo: queda en 1/16 de lado.
save("favicon", 18, 18, f'<path fill="{GREEN}" d="M0 0H18V18H0Z"/>' + mark(1, 1, 16, MINT), "SharpnessVM")
fav = (SVG / "favicon.svg").read_text(encoding="utf-8")
icon = (SVG / "app-icon-green.svg").read_text(encoding="utf-8")
frames = []
for px in (16, 32, 48, 64, 128, 256):
    raw = bytes(resvg_py.svg_to_bytes(svg_string=fav if px <= 32 else icon, width=px))
    (PNG / f"icon-{px}.png").write_bytes(raw)
    frames.append(Image.open(io.BytesIO(raw)).convert("RGBA"))
frames[-1].save(HERE / "sharpnessvm.ico", append_images=frames[:-1], bitmap_format="bmp", sizes=[f.size for f in frames])


# --- banner del README y social preview ------------------------------------
def poster(name, w, h, big, bx, by, word, tag_size, tags, left, tooth=0):
    """Fondo verde. Con tooth > 0 el borde de abajo se corta en dientes, con el ángulo del símbolo."""
    floor = h - tooth * 1.25
    edge = f"V{floor:g}" + "".join(f"L{w - tooth * (i + .5):g} {h}L{w - tooth * (i + 1):g} {floor:g}"
                                   for i in range(int(w / tooth))) if tooth else f"V{h}H0"
    field = f"M0 0H{w}{edge}Z"
    body = (f'<clipPath id="f"><path d="{field}"/></clipPath><path fill="{GREEN}" d="{field}"/>'
            f'<g clip-path="url(#f)">{mark(bx, by, big, MINT)}</g>')
    cap = DISPLAY.cap * word
    block = cap + 0.62 * word + (len(tags) - 1) * tag_size * 1.3 + BODY.cap * tag_size
    y = (floor - block) / 2 + cap
    body += DISPLAY.text("SharpnessVM", left, y, word, MINT)[0]
    y += 0.62 * word + BODY.cap * tag_size
    for t in tags:
        body += BODY.text(t, left, y, tag_size, "#FFFFFF")[0]
        y += tag_size * 1.3
    save(name, w, h, body, "SharpnessVM: máquinas virtuales para Windows 11, escritas en Rust", w * 2)


TAGS = ["Máquinas virtuales para Windows 11,", "escritas en Rust de punta a punta."]
poster("banner", 1280, 420, 292, 900, 44, 84, 31, TAGS, 72, tooth=32)
poster("social-preview", 1280, 640, 392, 810, 124, 84, 33, TAGS, 72)

# --- gráfico del benchmark (bench/RESULTS.md, 16/12/2026) -------------------
ROWS = [  # etiqueta, veces más rápido que VirtualBox, detalle
    ("Lectura al azar de 4 KB", 68143 / 4063, "68.143 contra 4.063 IOPS"),
    ("Arranque hasta el login", 7.74 / 1.84, "1,84 contra 7,74 s"),
    ("Lectura secuencial", 4213 / 1912, "4.213 contra 1.912 MiB/s"),
    ("Compilar Lua", 11.1 / 9.0, "9,0 contra 11,1 s"),
    ("CPU, 4 hilos", 9768 / 9101, "9.768 contra 9.101 eventos/s"),
    ("Descarga de internet", 5.86 / 5.90, "5,90 contra 5,86 s"),
]
for theme, text, soft, bar, line in (("light", INK, "#55645E", GREEN, "#7F918A"),
                                     ("dark", "#F0F5F2", "#9DADA6", MINT, "#7D8F87")):
    W, x0, unit, y = 960, 236, 24.5, 74
    body = BOLD.text("Cuántas veces más rápido que VirtualBox 7", 0, 22, 22, text)[0]
    rows = ""
    for label, ratio, detail in ROWS:
        rows += BODY.text(label, 0, y + 20, 18, text)[0]
        rows += f'<path fill="{bar}" d="M{x0} {y}H{x0 + ratio * unit:.1f}V{y + 28}H{x0}Z"/>'
        end = x0 + max(ratio, 1) * unit + 12
        num, nw = BOLD.text(f"{ratio:.1f}".replace(".", ",") + "×", end, y + 20, 18, text)
        rows += num + BODY.text(detail, end + nw + 12, y + 20, 16, soft)[0]
        y += 44
    x1 = x0 + unit
    body += rows + f'<path stroke="{line}" stroke-width="1.5" stroke-dasharray="4 4" d="M{x1} 62V{y - 4}"/>'
    body += BODY.text("La línea marca 1×: igual que VirtualBox", x1, y + 16, 15, soft)[0]
    save(f"bench-{theme}", W, y + 26, body, "SharpnessVM contra VirtualBox 7: "
         + "; ".join(f"{l}, {d}" for l, _, d in ROWS))

(HERE / "tokens.css").write_text(f""":root {{
  --bosque: {GREEN}; /* fondos y símbolo sobre claro */
  --menta: {MINT};  /* símbolo y acentos sobre oscuro */
  --noche: {INK};  /* texto y fondo de la app */
  --papel: {PAPER};  /* superficies claras */
}}
""", encoding="utf-8")
print("ok", len(list(SVG.iterdir())), "svg", len(list(PNG.iterdir())), "png")
