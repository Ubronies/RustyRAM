"""Эмблема RustyRAM — белая планка памяти с глазами на синей плашке.
Рисунок берём из src/trayicon.rs (MARK, SPARK), чтобы значок в трее и значок программы не разошлись.
→ ui/assets/mark.svg, mark-spark.svg, mark-squint.svg (прищур, пока идёт очистка), icon.svg, icon.ico и target/icon-preview.png."""
import re
from pathlib import Path
from PIL import Image, ImageDraw

root = Path(__file__).resolve().parent.parent
src = (root / "src" / "trayicon.rs").read_text(encoding="utf-8")

def parts(name):  # (x, y, ширина, высота, радиус, цвет)
    body = re.search(rf"const {name}: \[Part; (\d+)\] = \[(.*?)\];", src, re.S)
    found = [(*map(float, p[:5]), "#" + p[5]) for p in re.findall(r"\(([\d.]+), ([\d.]+), ([\d.]+), ([\d.]+), ([\d.]+), 0x([0-9a-f]{6})\)", body[2])]
    assert len(found) == int(body[1]), name
    return found

MARK, SPARK = parts("MARK"), parts("SPARK")
EYES = MARK[2:4]
spark = MARK[:1] + [(x, y + 1, w, h, r, c) for x, y, w, h, r, c in MARK[1:]] + SPARK  # как mark_parts в trayicon.rs
squint = [(x, y + 1, w, h / 2, r, c) if (x, y, w, h, r, c) in EYES else (x, y, w, h, r, c) for x, y, w, h, r, c in MARK]

def svg(ps):
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16">\n'
            + "".join(f'  <rect x="{x:g}" y="{y:g}" width="{w:g}" height="{h:g}" rx="{r:g}" fill="{c}"/>\n' for x, y, w, h, r, c in ps) + "</svg>\n")

def png(n):  # рисуем в 8 раз крупнее и усредняем: края гладкие
    im = Image.new("RGBA", (n * 8, n * 8), MARK[0][5] + "00")
    d, k = ImageDraw.Draw(im), n * 8 / 16
    for x, y, w, h, r, c in MARK:
        d.rounded_rectangle((round(x * k), round(y * k), round((x + w) * k) - 1, round((y + h) * k) - 1), r * k, c)
    return im.resize((n, n), Image.BOX)

out = root / "ui" / "assets"
for name, ps in {"mark": MARK, "mark-spark": spark, "mark-squint": squint, "icon": MARK}.items():
    (out / f"{name}.svg").write_text(svg(ps), encoding="utf-8")
frames = [png(n) for n in (256, 48, 32, 24, 20, 16)]
frames[0].save(out / "icon.ico", format="ICO", sizes=[f.size for f in frames], append_images=frames[1:])
(root / "target").mkdir(exist_ok=True)
frames[0].save(root / "target" / "icon-preview.png")
print("ok")
