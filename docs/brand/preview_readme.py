"""Arma readme.html (vista previa estilo GitHub) desde README.propuesta.md."""
import re
from pathlib import Path

import markdown

here = Path(__file__).parent
src = (here / "README.propuesta.md").read_text(encoding="utf-8").replace("<details>", '<details markdown="1">')
slug = lambda v, sep: re.sub(r"\s+", sep, re.sub(r"[^\w\s-]", "", v.lower())).strip(sep)
html = markdown.markdown(src, extensions=["md_in_html", "tables", "fenced_code", "toc"], extension_configs={"toc": {"slugify": slug}})
html = html.replace("docs/brand/", "").replace("docs/screenshots/", "../screenshots/")
html = html.replace("<table>", '<div class="t"><table>').replace("</table>", "</table></div>")
# Los enlaces a archivos del repo no existen dentro del artifact: quedan como texto.
html = re.sub(r'<a href="(?!#)[^"]*">(.*?)</a>', r'<span class="lnk">\1</span>', html)
page = (here / "readme.template.html").read_text(encoding="utf-8").replace("{{README}}", html)
(here / "readme.html").write_text(page, encoding="utf-8")
