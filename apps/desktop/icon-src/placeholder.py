# Writes every icon size Tauri's bundle config lists, from the chosen icon
# (icon-src/aidrive-icon.png, picked by the owner on 2026-12-04) or, with no
# argument, the original placeholder drawing (indigo tile, three linked nodes).
# Usage: python placeholder.py [source.png] [--out ICONS_DIR]
# --out writes the icon set into another crate's icons folder
# (default: this app's src-tauri/icons).
import sys
from pathlib import Path
from PIL import Image, ImageDraw

args = sys.argv[1:]
out = Path(__file__).resolve().parent.parent / "src-tauri" / "icons"
if "--out" in args:
    i = args.index("--out")
    out = Path(args[i + 1]).resolve()
    del args[i:i + 2]
out.mkdir(parents=True, exist_ok=True)
S = 1024

def draw():
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    bg = Image.new("RGBA", (S, S))
    top, bottom = (99, 102, 241), (67, 56, 202)
    for y in range(S):
        t = y / (S - 1)
        ImageDraw.Draw(bg).line([(0, y), (S, y)], fill=tuple(round(a + (b - a) * t) for a, b in zip(top, bottom)) + (255,))
    mask = Image.new("L", (S, S), 0)
    ImageDraw.Draw(mask).rounded_rectangle([40, 40, S - 40, S - 40], radius=220, fill=255)
    img.paste(bg, (0, 0), mask)
    d = ImageDraw.Draw(img)
    nodes = [(512, 300), (320, 650), (704, 650)]
    for a in range(3):
        for b in range(a + 1, 3):
            d.line([nodes[a], nodes[b]], fill=(255, 255, 255, 200), width=44)
    for (x, y) in nodes:
        d.ellipse([x - 105, y - 105, x + 105, y + 105], fill=(255, 255, 255, 255))
    return img

# Generated icons come on a white square; the area outside the tile, reached
# from the corners, becomes transparent.
def cut_corners(img):
    img = img.convert("RGBA")
    marker = (255, 0, 255, 0)
    for corner in [(0, 0), (img.width - 1, 0), (0, img.height - 1), (img.width - 1, img.height - 1)]:
        if min(img.getpixel(corner)[:3]) > 235:
            ImageDraw.floodfill(img, corner, marker, thresh=40)
    px = img.load()
    for y in range(img.height):
        for x in range(img.width):
            if px[x, y] == marker:
                px[x, y] = (0, 0, 0, 0)
    return img

src = cut_corners(Image.open(args[0])).resize((S, S), Image.LANCZOS) if args else draw()
for name, size in [("32x32.png", 32), ("128x128.png", 128), ("128x128@2x.png", 256), ("icon.png", 512)]:
    src.resize((size, size), Image.LANCZOS).save(out / name)
# BMP frames, not Pillow's default PNG ones: GDI-based consumers (old shell
# views, System.Drawing) show PNG frames below 256 px as noise.
src.save(out / "icon.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)], bitmap_format="bmp")
print("icons written to", out)
