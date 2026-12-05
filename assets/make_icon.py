"""Draws the app icon and writes every size the project needs.

Run from the repository root: python assets/make_icon.py
"""
from PIL import Image, ImageDraw

SCALE = 4  # supersampling


def draw(size: int) -> Image.Image:
    s = size * SCALE
    image = Image.new("RGBA", (s, s), (0, 0, 0, 0))
    d = ImageDraw.Draw(image)
    d.rounded_rectangle([0, 0, s - 1, s - 1], radius=s * 0.22, fill=(59, 91, 219, 255))
    white = (255, 255, 255, 255)
    # A downward arrow...
    shaft = s * 0.085
    d.rectangle([s / 2 - shaft, s * 0.18, s / 2 + shaft, s * 0.50], fill=white)
    d.polygon([(s * 0.27, s * 0.44), (s * 0.73, s * 0.44), (s / 2, s * 0.70)], fill=white)
    # ...landing on a tray.
    d.rounded_rectangle([s * 0.22, s * 0.76, s * 0.78, s * 0.85], radius=s * 0.03, fill=white)
    return image.resize((size, size), Image.LANCZOS)


draw(256).save("assets/icon.png")
draw(256).save("assets/icon.ico", sizes=[(n, n) for n in (16, 24, 32, 48, 64, 128, 256)])
for n in (16, 32, 48, 128):
    draw(n).save(f"extension/icons/icon{n}.png")
# Raw pixels for the window icon: no image decoder needed in the app.
open("crates/dm-gui/src/icon64.rgba", "wb").write(draw(64).tobytes())
