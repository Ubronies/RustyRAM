"""Иконка RustyRAM: чип памяти (синий, как у семейства Rusty) с ржавыми ножками и полосой «занято».
Одна геометрия → ui/assets/icon.svg и ui/assets/icon.ico (рисуем в 1024 px и уменьшаем — так ровнее)."""
from pathlib import Path
from PIL import Image, ImageDraw

out = Path(__file__).resolve().parent.parent / "ui" / "assets"
BLUE, RUST, LIGHT = "#2d6588", "#c8642c", "#cfe3f0"
# в единицах 512×512
body = (88, 120, 424, 392, 40)          # x0 y0 x1 y1 радиус
pins = [(x, y, x + 36, y + 64) for x in (132, 210, 288, 366) for y in (48, 400)]
bar_bg = (140, 228, 372, 284, 28)
bar = (140, 228, 300, 284, 28)          # заполнено ~70 %

def svg():
    r = lambda x0, y0, x1, y1, rr, c: f'<rect x="{x0}" y="{y0}" width="{x1-x0}" height="{y1-y0}" rx="{rr}" fill="{c}"/>'
    parts = [r(*p, 12, RUST) for p in pins] + [r(*body, BLUE), r(*bar_bg, LIGHT), r(*bar, RUST)]
    return '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512">\n  ' + "\n  ".join(parts) + "\n</svg>\n"

def png(size=1024):
    k = size / 512
    im = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(im)
    s = lambda *v: [round(x * k) for x in v]
    for p in pins: d.rounded_rectangle(s(*p), radius=12 * k, fill=RUST)
    for (x0, y0, x1, y1, rr), c in ((body, BLUE), (bar_bg, LIGHT), (bar, RUST)):
        d.rounded_rectangle(s(x0, y0, x1, y1), radius=rr * k, fill=c)
    return im

(out / "icon.svg").write_text(svg(), encoding="utf-8")
big = png()
frames = [big.resize((n, n), Image.LANCZOS) for n in (256, 48, 32, 24, 16)]
frames[0].save(out / "icon.ico", format="ICO", sizes=[f.size for f in frames], append_images=frames[1:])
big.resize((256, 256), Image.LANCZOS).save(Path(__file__).resolve().parent.parent / "target" / "icon-preview.png")
print("ok")
