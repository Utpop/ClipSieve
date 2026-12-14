"""Generate the ClipSieve application icon as a multi-resolution .ico.

The mark is a sieve: a rounded square with a funnel of descending bars, which reads
at 16 px as "filter" and at 256 px as "sorting many clips down to a few". It is drawn
procedurally so the repository stays free of binary art and the icon can be retuned
by editing numbers rather than reopening a design file.
"""
from __future__ import annotations

import math
from pathlib import Path

from PIL import Image, ImageDraw

ACCENT = (0x0F, 0x6C, 0xBD, 255)
ACCENT_LIGHT = (0x4C, 0xC2, 0xFF, 255)
INK = (0xFF, 0xFF, 0xFF, 255)
SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]


def rounded(draw: ImageDraw.ImageDraw, box, radius, fill):
    draw.rounded_rectangle(box, radius=radius, fill=fill)


def render(size: int) -> Image.Image:
    # Supersample: every size is drawn at 4x and reduced, which keeps the diagonal
    # bars of the funnel from aliasing into a staircase at 16 px.
    scale = 4
    side = size * scale
    image = Image.new("RGBA", (side, side), (0, 0, 0, 0))
    draw = ImageDraw.Draw(image)

    pad = side * 0.06
    radius = side * 0.22
    rounded(draw, (pad, pad, side - pad, side - pad), radius, ACCENT)

    # Funnel: four bars narrowing towards the bottom, the top one widest.
    bars = 4
    top = side * 0.26
    bottom = side * 0.78
    span = bottom - top
    for index in range(bars):
        t = index / (bars - 1)
        width = side * (0.50 - 0.30 * t)
        height = span / (bars * 1.9)
        y = top + span * index / bars
        x0 = (side - width) / 2
        colour = INK if index < bars - 1 else ACCENT_LIGHT
        rounded(draw, (x0, y, x0 + width, y + height), height * 0.45, colour)

    # A single dot below the funnel: the one clip that survives the sieve.
    dot_r = side * 0.055
    cx = side / 2
    cy = side * 0.845
    draw.ellipse((cx - dot_r, cy - dot_r, cx + dot_r, cy + dot_r), fill=ACCENT_LIGHT)

    return image.resize((size, size), Image.LANCZOS)


def main() -> None:
    out = Path(__file__).resolve().parent.parent / "crates" / "cs-gui" / "assets"
    out.mkdir(parents=True, exist_ok=True)
    frames = [render(size) for size in SIZES]
    ico = out / "clipsieve.ico"
    frames[-1].save(ico, format="ICO", sizes=[(s, s) for s in SIZES], append_images=frames[:-1])
    # A PNG copy is what the README and the window title bar use.
    frames[-1].save(out / "clipsieve.png", format="PNG")
    print(f"wrote {ico} ({ico.stat().st_size} bytes) and clipsieve.png")


if __name__ == "__main__":
    main()
