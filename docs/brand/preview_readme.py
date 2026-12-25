"""Arma readme.html (vista previa estilo GitHub) desde README.propuesta.md."""
import re
from pathlib import Path

import markdown

here = Path(__file__).parent
src = (here / "README.propuesta.md").read_text(encoding="utf-8").replace("<details>", '<details markdown="1">')
slug = lambda v, sep: re.sub(r"\s+", sep, re.sub(r"[^\w\s-]", "", v.lower())).strip(sep)
html = markdown.markdown(src, extensions=["md_in_html", "tables", "fenced_code", "toc"], extension_configs={"toc": {"slugify": slug}})
html = html.replace("docs/brand/", "").replace("docs/screenshots/", "../screenshots/")
html = re.sub(r"<picture>\s*<source[^>]*app-dark.png[^>]*>\s*(<img src=\"\S*)app-light(\.png\")(.*?)>\s*</picture>",
              r'\1app-light\2 class="l"\3>\1app-dark\2 class="d"\3>', html, flags=re.S)
html = re.sub(r"<picture>.*?(<img src=\"svg/bench-light\.svg\")(.*?)>\s*</picture>",
              r'\1 class="l"\2><img src="svg/bench-dark.svg" class="d"\2>', html, flags=re.S)
html = html.replace("<table>", '<div class="t"><table>').replace("</table>", "</table></div>")
# Los enlaces a archivos del repo no existen dentro del artifact: quedan como texto.
html = re.sub(r'<a href="(?!#)[^"]*">(.*?)</a>', r'<span class="lnk">\1</span>', html)
page = (here / "readme.template.html").read_text(encoding="utf-8").replace("{{README}}", html)
(here / "readme.html").write_text(page, encoding="utf-8")
