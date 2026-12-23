"""Эмблема RustyRAM — белая плата памяти на голубой плашке, как у RustyRDP.
Мелкие размеры берём из src/trayicon.rs (MARK, MARK20, MARK24, SPARK), чтобы значок в трее и значок программы не разошлись;
крупный (от 64 px) — BIG ниже, та же плата с мягкими углами.
→ ui/assets/mark.svg, mark-spark.svg, mark-20.svg (шапка окна) и mark-20-busy.svg (чипы вполовину, пока идёт очистка),
icon.svg, icon.ico, docs/icon.png."""
import re
from pathlib import Path
from PIL import Image, ImageDraw

root = Path(__file__).resolve().parent.parent
src = (root / "src" / "trayicon.rs").read_text(encoding="utf-8")
GRAD = "GRAD"
ENDS = ["#" + c for c in re.search(r"GRAD_ENDS: \(u32, u32\) = \(0x([0-9a-f]{6}), 0x([0-9a-f]{6})\)", src).groups()]

def parts(name):  # (x, y, ширина, высота, радиус, цвет)
    body = re.search(rf"const {name}: \[Part; (\d+)\] = \[(.*?)\];", src, re.S)
    found = [(*map(float, p[:5]), p[5].replace("0x", "#")) for p in re.findall(r"\(([\d.]+), ([\d.]+), ([\d.]+), ([\d.]+), ([\d.]+), (0x[0-9a-f]{6}|GRAD)\)", body[2])]
    assert len(found) == int(body[1]), name
    return found

MARK, MARK20, MARK24, SPARK = map(parts, ("MARK", "MARK20", "MARK24", "SPARK"))
WHITE, GOLD = MARK[1][5], MARK[-1][5]
BIG = [(2, 2, 60, 60, 14, GRAD), (9, 17, 46, 25, 3, WHITE), (7, 26, 5, 6, 1.5, GRAD), (52, 26, 5, 6, 1.5, GRAD),
       *((x, 22.5, 7, 14, 1.2, GRAD) for x in (17.5, 28.5, 39.5)), (13, 42, 17, 5, 1, GOLD), (34, 42, 17, 5, 1, GOLD)]
spark = BIG[:1] + [(x, y + 4, w, h, r, c) for x, y, w, h, r, c in BIG[1:]] + [(*(v * 4 for v in p[:5]), p[5]) for p in SPARK]
busy = [(x, y + h / 2, w, h / 2, r, c) if 4 <= i < 7 else (x, y, w, h, r, c) for i, (x, y, w, h, r, c) in enumerate(MARK20)]
grid = lambda ps: 64 if ps[0][2] == 60 else int(ps[0][2])

def svg(ps):
    g = grid(ps)
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {g} {g}">\n'
            f'  <defs><linearGradient id="g" gradientUnits="userSpaceOnUse" x1="0" y1="0" x2="{g}" y2="{g}"><stop offset="0" stop-color="{ENDS[0]}"/><stop offset="1" stop-color="{ENDS[1]}"/></linearGradient></defs>\n'
            + "".join(f'  <rect x="{x:g}" y="{y:g}" width="{w:g}" height="{h:g}" rx="{r:g}" fill="{"url(#g)" if c == GRAD else c}"/>\n' for x, y, w, h, r, c in ps) + "</svg>\n")

def png(n):  # рисуем в 8 раз крупнее и усредняем: края гладкие
    ps = {16: MARK, 20: MARK20, 24: MARK24, 32: MARK, 48: MARK24}.get(n, BIG)
    big, k = n * 8, n * 8 / grid(ps)
    a, b = ([int(c[i:i + 2], 16) for i in (1, 3, 5)] for c in ENDS)
    line = [Image.linear_gradient("L").resize((big, big)), Image.linear_gradient("L").rotate(90).resize((big, big))]
    t = Image.blend(line[0], line[1], 0.5)  # 0 в левом верхнем углу, 255 в правом нижнем
    plate = Image.merge("RGB", [t.point([round(p + (q - p) * i / 255) for i in range(256)]) for p, q in zip(a, b)]).convert("RGBA")
    im = Image.new("RGBA", (big, big), ENDS[1] + "00")
    for x, y, w, h, r, c in ps:
        m = Image.new("L", (big, big), 0)
        ImageDraw.Draw(m).rounded_rectangle((round(x * k), round(y * k), round((x + w) * k) - 1, round((y + h) * k) - 1), r * k, 255)
        im.paste(plate if c == GRAD else Image.new("RGBA", (big, big), c), (0, 0), m)
    return im.resize((n, n), Image.BOX)

out = root / "ui" / "assets"
for name, ps in {"mark": BIG, "mark-spark": spark, "mark-20": MARK20, "mark-20-busy": busy, "icon": BIG}.items():
    (out / f"{name}.svg").write_text(svg(ps), encoding="utf-8")
frames = [png(n) for n in (256, 64, 48, 32, 24, 20, 16)]
frames[0].save(out / "icon.ico", format="ICO", sizes=[f.size for f in frames], append_images=frames[1:])
frames[0].save(root / "docs" / "icon.png")
print("ok")
