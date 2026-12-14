"""Эмблема RustyRAM — пиксельная планка памяти в цветах дракона Rusty.
Рисунок берём из src/trayicon.rs (MARK, SPARK), чтобы значок в трее и значок программы не разошлись.
→ ui/assets/mark.svg, mark-spark.svg, mark-squint.svg (прищур, пока идёт очистка), icon.svg, icon.ico и target/icon-preview.png."""
import re
from pathlib import Path
from PIL import Image

root = Path(__file__).resolve().parent.parent
src = (root / "src" / "trayicon.rs").read_text(encoding="utf-8")
rows = lambda name: re.findall(r'"([.OSDWI]{16})"', re.search(rf"const {name}: \[&str; \d+\] = \[(.*?)\];", src, re.S).group(1))
MARK, SPARK = rows("MARK"), rows("SPARK")
COLORS = {"O": "#12283a", "S": "#6a92ab", "D": "#2d6588", "W": "#ffffff", "I": "#cdf4ff"}
EMPTY = "." * 16

def grid(spark):  # как mark_grid в trayicon.rs
    g = [EMPTY] * (1 if spark else 3) + (SPARK if spark else []) + MARK
    return g + [EMPTY] * (16 - len(g))

def svg(g):
    cells = [f'<rect x="{x}" y="{y}" width="1" height="1" fill="{COLORS[c]}"/>'
             for y, r in enumerate(g) for x, c in enumerate(r) if c in COLORS]
    return ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" shape-rendering="crispEdges">\n  '
            + "\n  ".join(cells) + "\n</svg>\n")

def png(g):
    im = Image.new("RGBA", (16, 16), (0, 0, 0, 0))
    for y, r in enumerate(g):
        for x, c in enumerate(r):
            if c in COLORS:
                im.putpixel((x, y), tuple(int(COLORS[c][i:i + 2], 16) for i in (1, 3, 5)) + (255,))
    return im

def squint(g):  # глаза — одна полоска: строка 4 эмблемы остаётся, строки 2, 3 и 5 без белого
    top = g.index(MARK[0])
    return [r.replace("W", "S") if i - top in (2, 3, 5) else r for i, r in enumerate(g)]

out = root / "ui" / "assets"
(out / "mark.svg").write_text(svg(grid(False)), encoding="utf-8")
(out / "mark-spark.svg").write_text(svg(grid(True)), encoding="utf-8")
(out / "mark-squint.svg").write_text(svg(squint(grid(False))), encoding="utf-8")
(out / "icon.svg").write_text(svg(grid(False)), encoding="utf-8")
small = png(grid(False))
big = {n: small.resize((n, n), Image.NEAREST) for n in (16, 32, 48, 256)}
big[24] = big[48].resize((24, 24), Image.BOX)  # 24 не кратно 16: усредняем, чем рвать клетки
frames = [big[n] for n in (256, 48, 32, 24, 16)]
frames[0].save(out / "icon.ico", format="ICO", sizes=[f.size for f in frames], append_images=frames[1:])
(root / "target").mkdir(exist_ok=True)
big[256].save(root / "target" / "icon-preview.png")
print("ok")
