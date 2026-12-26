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

WHITE, BLACK, SOFT, PAPER = "#FFFFFF", "#000000", "#A6A6A6", "#F2F2F2"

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
VARIANTS = {"on-dark": WHITE, "on-light": BLACK, "mono": "currentColor"}
for v, color in VARIANTS.items():
    png = v != "mono"
    save(f"mark-{v}", 16, 16, mark(0, 0, 16, color), "SharpnessVM", 1024 if png else None)
    m = 96
    size = 0.66 * m / DISPLAY.cap
    path, tw = DISPLAY.text("SharpnessVM", m + 26, m / 2 + DISPLAY.cap * size / 2, size, color)
    save(f"logo-{v}", round(m + 26 + tw + 2), m + 6, mark(0, 0, m, color) + path, "SharpnessVM",
         1600 if png else None)

# --- ícono de la app: líneas blancas sobre fondo negro -----------------------
def icon(name, margin, png=None):
    """The mark in white on a black tile; `margin` is on the 16x16 grid of the mark."""
    n = 16 + 2 * margin
    tile = f'<rect width="{n:g}" height="{n:g}" rx="{n * 0.2:g}" fill="{BLACK}"/>'
    save(name, n, n, tile + mark(margin, margin, 16, WHITE), "SharpnessVM", png)


icon("app-icon", 4, 1024)
icon("favicon", 2)
fav = (SVG / "favicon.svg").read_text(encoding="utf-8")
big = (SVG / "app-icon.svg").read_text(encoding="utf-8")
frames = []
for px in (16, 20, 24, 32, 40, 48, 64, 128, 256):
    raw = bytes(resvg_py.svg_to_bytes(svg_string=fav if px <= 32 else big, width=px))
    if px not in (20, 24, 40):  # solo para la barra de tareas
        (PNG / f"icon-{px}.png").write_bytes(raw)
    frames.append(Image.open(io.BytesIO(raw)).convert("RGBA"))
frames[-1].save(HERE / "sharpnessvm.ico", append_images=frames[:-1], bitmap_format="bmp", sizes=[f.size for f in frames])


# --- banner del README y social preview ------------------------------------
def poster(name, w, h, big, bx, by, word, tag_size, tags, left):
    """Fondo negro, líneas blancas."""
    body = f'<path fill="{BLACK}" d="M0 0H{w}V{h}H0Z"/>' + mark(bx, by, big, WHITE)
    cap = DISPLAY.cap * word
    block = cap + 0.62 * word + (len(tags) - 1) * tag_size * 1.3 + BODY.cap * tag_size
    y = (h - block) / 2 + cap
    body += DISPLAY.text("SharpnessVM", left, y, word, WHITE)[0]
    y += 0.62 * word + BODY.cap * tag_size
    for t in tags:
        body += BODY.text(t, left, y, tag_size, SOFT)[0]
        y += tag_size * 1.3
    save(name, w, h, body, "SharpnessVM: máquinas virtuales para Windows 11, escritas en Rust", w * 2)


TAGS = ["Máquinas virtuales para Windows 11,", "escritas en Rust de punta a punta."]
poster("banner", 1280, 380, 236, 960, 72, 84, 31, TAGS, 72)
poster("social-preview", 1280, 640, 320, 876, 160, 84, 33, TAGS, 72)

# --- gráfico del benchmark (bench/RESULTS.md, 16/12/2026) -------------------
ROWS = [  # etiqueta, veces más rápido que VirtualBox, detalle
    ("Lectura al azar de 4 KB", 68143 / 4063, "68.143 contra 4.063 IOPS"),
    ("Arranque hasta el login", 7.74 / 1.84, "1,84 contra 7,74 s"),
    ("Lectura secuencial", 4213 / 1912, "4.213 contra 1.912 MiB/s"),
    ("Compilar Lua", 11.1 / 9.0, "9,0 contra 11,1 s"),
    ("CPU, 4 hilos", 9768 / 9101, "9.768 contra 9.101 eventos/s"),
    ("Descarga de internet", 5.86 / 5.90, "5,90 contra 5,86 s"),
]
for theme, text, soft, bar, line in (("light", BLACK, "#595959", BLACK, "#8C8C8C"),
                                     ("dark", WHITE, SOFT, WHITE, "#7A7A7A")):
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
  --negro: {BLACK};  /* fondo */
  --blanco: {WHITE}; /* símbolo, texto y selección */
  --suave: {SOFT};  /* explicaciones sobre negro */
  --linea: #3D3D3D;  /* separadores sobre negro */
  --papel: {PAPER};  /* superficies claras */
}}
""", encoding="utf-8")
print("ok", len(list(SVG.iterdir())), "svg", len(list(PNG.iterdir())), "png")
