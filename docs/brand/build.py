"""Genera los archivos de marca de SharpnessVM (svg/, png/, tokens.css).

Uso: python build.py <carpeta con Anybody.ttf y SG.ttf>
Fuentes: Anybody y Special Gothic (Google Fonts, licencia OFL).
Requiere: fonttools, uharfbuzz, resvg_py, pillow.
El texto se convierte en trazos porque GitHub no carga fuentes dentro de un SVG.
"""
import io
import re
import sys
from pathlib import Path

import resvg_py
import uharfbuzz as hb
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont
from fontTools.varLib import instancer
from PIL import Image

import charts
import fetch

HERE = Path(__file__).parent
FONTS = Path(sys.argv[1])
SVG, PNG = HERE / "svg", HERE / "png"
SVG.mkdir(exist_ok=True)
PNG.mkdir(exist_ok=True)

WHITE, BLACK, SOFT, PAPER = "#FFFFFF", "#000000", "#A6A6A6", "#F2F2F2"

# Zigzag de trazo parejo: V y M comparten una pata. Todos los vértices en grilla de 16.
SAW = "M0 0L4 10L8 0L10 5L12 0L16 10V16L12 6L10 11L8 6L4 16L0 6Z"


GLYPHS = {}  # letra ya dibujada -> id, para no repetir el trazo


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
            t = TransformPen(pen, (k, 0, 0, -k, 0, 0))
            self.glyphs[self.order[info.codepoint]].draw(t)
            if d := pen.getCommands():
                ref = GLYPHS.setdefault(d, f"g{len(GLYPHS)}")
                out.append(f'<use href="#{ref}" x="{x + pos.x_offset * k:.1f}" y="{y - pos.y_offset * k:.1f}"/>')
            x += pos.x_advance * k + track * size
        return f'<g fill="{fill}">{"".join(out)}</g>', width


DISPLAY = Face(FONTS / "Anybody.ttf", wght=800, wdth=100)
BODY = Face(FONTS / "SG.ttf", wght=450, wdth=100)
BOLD = Face(FONTS / "SG.ttf", wght=700, wdth=100)


def mark(x, y, size, fill):
    return f'<path fill="{fill}" transform="translate({x:g} {y:g}) scale({size / 16:g})" d="{SAW}"/>'


def save(name, w, h, body, title, png=None):
    used = set(re.findall(r'href="#(g\d+)"', body))
    if used:
        body = "<defs>" + "".join(f'<path id="{i}" d="{d}"/>' for d, i in GLYPHS.items() if i in used) + "</defs>" + body
    svg = (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:g} {h:g}" width="{w:g}" height="{h:g}" '
           f'role="img" aria-label="{title}"><title>{title}</title>{body}</svg>\n')
    (SVG / f"{name}.svg").write_text(svg, encoding="utf-8")
    if png:
        data = resvg_py.svg_to_bytes(svg_string=svg, width=int(png))
        (PNG / f"{name}.png").write_bytes(bytes(data))


# --- logo: solo la sierra -------------------------------------------------------
# Siempre blanco sobre negro: el fondo es parte del archivo.
def black(w, h):
    return f'<path fill="{BLACK}" d="M0 0H{w:g}V{h:g}H0Z"/>'


save("mark", 24, 24, black(24, 24) + mark(4, 4, 16, WHITE), "SharpnessVM", 1024)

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


# --- social preview: solo la sierra --------------------
def poster(name, w, h, size):
    save(name, w, h, black(w, h) + mark((w - size) / 2, (h - size) / 2, size, WHITE), "SharpnessVM", w * 2)


poster("social-preview", 1280, 640, 320)

# --- gráficos del README ----------------------------------------------------
charts.draw(sys.modules[__name__])
fetch.draw(sys.modules[__name__])

(HERE / "tokens.css").write_text(f""":root {{
  --negro: {BLACK};  /* fondo */
  --blanco: {WHITE}; /* símbolo, texto y selección */
  --suave: {SOFT};  /* explicaciones sobre negro */
  --linea: #3D3D3D;  /* separadores sobre negro */
  --papel: {PAPER};  /* superficies claras */
}}
""", encoding="utf-8")
print("ok", len(list(SVG.iterdir())), "svg", len(list(PNG.iterdir())), "png")
