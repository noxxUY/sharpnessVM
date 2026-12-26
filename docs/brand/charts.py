"""Gráficos del README, en blanco sobre negro. Los llama build.py.

Datos: bench/RESULTS.md (contra VirtualBox) y charts.json (RAM y CPU por función;
ese archivo dice de dónde sale cada medición).
"""
import json
from pathlib import Path

W, GRID, REF, SOFT, WHITE = 1040, "#2B2B2B", "#7A7A7A", "#A6A6A6", "#FFFFFF"


def num(v, dec=0):
    return f"{v:,.{dec}f}"


def size(b):
    return f"{num(b / 1e6, 1)} MB" if b >= 1e6 else f"{num(b / 1e3)} KB"


def ms(v):
    return f"{num(v / 1000, 2)} s" if v >= 1000 else f"{num(v)} ms" if v >= 10 else f"{num(v, 1)} ms"


def bar(x, y, w, h, fill=WHITE):
    """Recta en la base, con la punta apenas redondeada."""
    r = min(4, w)
    return (f'<path fill="{fill}" d="M{x:g} {y:g}H{x + w - r:.1f}q{r:g} 0 {r:g} {r:g}V{y + h - r:g}'
            f'q0 {r:g} {-r:g} {r:g}H{x:g}Z"/>')


def draw(k):
    BODY, BOLD, save, black = k.BODY, k.BOLD, k.save, k.black
    D = json.loads((Path(__file__).parent / "charts.json").read_text(encoding="utf-8"))

    def head(title, sub):
        return BOLD.text(title, 40, 58, 24, WHITE)[0] + BODY.text(sub, 40, 88, 17, SOFT)[0]

    def bars(name, title, sub, rows, fmt, x0=390, note=None):
        """rows: (etiqueta, explicación, valor). Una barra por fila, todas desde cero."""
        top, step = max(r[2] for r in rows), 54 if rows[0][1] else 40
        unit, y = (W - x0 - 130) / top, 122
        body = head(title, sub)
        for label, what, v in rows:
            mid = y + step / 2 - 6
            if what:
                body += BODY.text(label, 40, mid - 2, 17, WHITE)[0] + BODY.text(what, 40, mid + 17, 15, SOFT)[0]
            else:
                body += BODY.text(label, 40, mid + 6, 17, WHITE)[0]
            w = max(v * unit, 2)
            body += bar(x0, mid - 11, w, 22) + BOLD.text(fmt(v), x0 + w + 12, mid + 6, 17, WHITE)[0]
            y += step
        if note:
            body += BODY.text(note, 40, y + 20, 15, SOFT)[0]
            y += 28
        save(name, W, y + 22, black(W, y + 22) + body, f"{title}: " + "; ".join(f"{r[0]}, {fmt(r[2])}" for r in rows))

    # --- contra VirtualBox -------------------------------------------------
    rows = [
        ("4 KB random read", 68143 / 4063, "68,143 vs 4,063 IOPS"),
        ("Boot to login", 7.74 / 1.84, "1.84 vs 7.74 s"),
        ("Sequential read", 4213 / 1912, "4,213 vs 1,912 MiB/s"),
        ("Compile Lua", 11.1 / 9.0, "9.0 vs 11.1 s"),
        ("CPU, 4 threads", 9768 / 9101, "9,768 vs 9,101 events/s"),
        ("Internet download", 5.86 / 5.90, "5.90 vs 5.86 s"),
    ]
    x0, unit, y = 276, 24.5, 114
    body = BOLD.text("How many times faster than VirtualBox 7", 40, 62, 24, WHITE)[0]
    for label, ratio, detail in rows:
        body += BODY.text(label, 40, y + 20, 18, WHITE)[0] + bar(x0, y, ratio * unit, 28)
        end = x0 + max(ratio, 1) * unit + 12
        times, nw = BOLD.text(num(ratio, 1) + "×", end, y + 20, 18, WHITE)
        body += times + BODY.text(detail, end + nw + 12, y + 20, 16, SOFT)[0]
        y += 44
    x1 = x0 + unit
    body += f'<path stroke="{REF}" stroke-width="1.5" stroke-dasharray="4 4" d="M{x1} 102V{y - 4}"/>'
    body += BODY.text("The line marks 1×: same as VirtualBox", x1, y + 16, 15, SOFT)[0]
    save("bench", W, y + 56, black(W, y + 56) + body,
         "SharpnessVM vs VirtualBox 7: " + "; ".join(f"{l}, {d}" for l, _, d in rows))

    # --- por uso y por función ---------------------------------------------
    for c in D["barras"]:
        bars(c["archivo"], c["titulo"], c["bajada"], c["filas"], {"bytes": size, "ms": ms}[c["unidad"]], c.get("x0", 390), c.get("nota"))

    # --- RAM mientras corre una VM -------------------------------------------
    t = D["ram_en_el_tiempo"]
    pts, x0, x1, y0, y1 = t["muestras"], 96, W - 40, 420, 150
    end, top = pts[-1][0], 250
    X, Y = lambda s: x0 + s / end * (x1 - x0), lambda m: y0 - m / top * (y0 - y1)
    body = head(t["titulo"], t["bajada"])
    for m in range(0, top + 1, 50):
        body += f'<path stroke="{GRID if m else REF}" d="M{x0} {Y(m):.1f}H{x1}"/>'
        body += BODY.text(f"{m} MB" if m == top else str(m), x0 - 12, Y(m) + 5, 15, SOFT, "end")[0]
    for s in range(0, int(end) + 1, 2):
        body += BODY.text(f"{s} s", X(s), y0 + 24, 15, SOFT, "middle")[0]
    line = "".join(f"{'L' if i else 'M'}{X(s):.1f} {Y(m):.1f}" for i, (s, m) in enumerate(pts))
    body += f'<path fill="#1F1F1F" d="{line}V{y0}H{X(pts[0][0]):.1f}Z"/>'
    body += f'<path fill="none" stroke="{WHITE}" stroke-width="2" stroke-linejoin="round" d="{line}"/>'
    for s, name, anchor in t["marcas"]:
        body += f'<path stroke="{REF}" stroke-dasharray="4 4" d="M{X(s):.1f} {y1 - 14}V{y0}"/>'
        body += BODY.text(name, X(s) + (6 if anchor == "start" else -6), y1 - 4, 15, WHITE, anchor)[0]
    save("ram-tiempo", W, 470, black(W, 470) + body, t["titulo"] + ". " + t["bajada"])

    # --- antes y después ---------------------------------------------------
    rows, x0, wmax, y = D["mejoras"], 390, 330, 132
    body = head("What the optimizations changed", "Gray is before, white is after. Each row has its own scale.")
    for label, what, a, b in rows:
        fa, fb = a["texto"], b["texto"]
        body += BODY.text(label, 40, y + 11, 17, WHITE)[0] + BODY.text(what, 40, y + 30, 15, SOFT)[0]
        body += bar(x0, y, wmax, 12, "#6E6E6E") + bar(x0, y + 14, max(b["valor"] / a["valor"] * wmax, 2), 12)
        txt, tw = BODY.text(fa + "  →  ", x0 + wmax + 18, y + 19, 17, SOFT)
        body += txt + BOLD.text(fb, x0 + wmax + 18 + tw, y + 19, 17, WHITE)[0]
        y += 54
    save("mejoras", W, y + 12, black(W, y + 12) + body,
         "Before and after optimizing: " + "; ".join(f"{r[0]}, from {r[2]['texto']} to {r[3]['texto']}" for r in rows))
