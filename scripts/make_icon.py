"""Build the ClipSieve application icon from the source artwork.

The master artwork lives at assets/clipsieve-source.png. It is cropped to its
non-transparent bounds and centred on a square transparent canvas so the mark
reads evenly at 16 px and 256 px, then written as clipsieve.png (window icon)
and a multi-resolution clipsieve.ico (Windows resource icon).
"""
from __future__ import annotations

from pathlib import Path

from PIL import Image

SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
PNG_SIZE = 512
# Small breathing room around the artwork on the square canvas.
MARGIN = 0.02


def square_master() -> Image.Image:
    out = Path(__file__).resolve().parent.parent / "crates" / "cs-gui" / "assets"
    image = Image.open(out / "clipsieve-source.png").convert("RGBA")
    bbox = image.getchannel("A").getbbox()
    if bbox is not None:
        image = image.crop(bbox)
    side = int(max(image.size) * (1.0 + MARGIN * 2))
    canvas = Image.new("RGBA", (side, side), (0, 0, 0, 0))
    canvas.paste(image, ((side - image.width) // 2, (side - image.height) // 2))
    return canvas


def main() -> None:
    out = Path(__file__).resolve().parent.parent / "crates" / "cs-gui" / "assets"
    out.mkdir(parents=True, exist_ok=True)
    master = square_master()
    frames = [master.resize((size, size), Image.LANCZOS) for size in SIZES]
    ico = out / "clipsieve.ico"
    frames[-1].save(
        ico,
        format="ICO",
        sizes=[(s, s) for s in SIZES],
        append_images=frames[:-1],
    )
    png = master.resize((PNG_SIZE, PNG_SIZE), Image.LANCZOS)
    png.save(out / "clipsieve.png", format="PNG")
    print(f"wrote {ico} ({ico.stat().st_size} bytes) and clipsieve.png")
    print("source", Image.open(out / "clipsieve-source.png").size, "master", master.size)


if __name__ == "__main__":
    main()
