#!/usr/bin/env python3
"""Makes the app's icons from web/favicon.ico, the only one that is drawn.

Run it with Pillow installed after changing that file:

    python3 tool/make_icons.py
"""

from pathlib import Path

from PIL import Image, IcoImagePlugin

FRONTEND = Path(__file__).resolve().parent.parent
SOURCE = FRONTEND / "web/favicon.ico"
RES = FRONTEND / "android/app/src/main/res"

# The colour of the icon's own background: what an icon that is cut to another
# shape has to its edges. Also in res/values/colors.xml and web/manifest.json.
BACKGROUND = (27, 33, 45, 255)

# The circle around the drawing, as a part of the icon's width.
DRAWING = 0.9


def scaled(icon: Image.Image, size: int) -> Image.Image:
    return icon.resize((size, size), Image.Resampling.LANCZOS)


def padded(icon: Image.Image, size: int, safe: float) -> Image.Image:
    """The icon on a full square, with its drawing inside the circle that is
    `safe` of the width: a launcher may cut off the rest."""
    canvas = Image.new("RGBA", (size, size), BACKGROUND)
    inner = round(size * safe / DRAWING)
    at = (size - inner) // 2
    canvas.alpha_composite(scaled(icon, inner), (at, at))
    return canvas.convert("RGB")


def save(image: Image.Image, path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    image.save(path, optimize=True)
    print(path.relative_to(FRONTEND))


def main() -> None:
    with SOURCE.open("rb") as file:
        icons = IcoImagePlugin.IcoFile(file)
        drawn = {size[0]: icons.getimage(size).convert("RGBA") for size in icons.sizes()}
    largest = drawn[max(drawn)]

    def at_size(size: int) -> Image.Image:
        return drawn.get(size) or scaled(largest, size)

    save(at_size(64), FRONTEND / "web/favicon.png")
    save(at_size(256), FRONTEND / "assets/logo.png")
    for size in (192, 512):
        save(at_size(size), FRONTEND / f"web/icons/Icon-{size}.png")
        save(padded(largest, size, 0.8), FRONTEND / f"web/icons/Icon-maskable-{size}.png")
    for name, scale in (("m", 1), ("h", 1.5), ("xh", 2), ("xxh", 3), ("xxxh", 4)):
        folder = RES / f"mipmap-{name}dpi"
        save(at_size(round(48 * scale)), folder / "ic_launcher.png")
        # 108 dp, of which a circle of 66 dp is never cut.
        save(padded(largest, round(108 * scale), 66 / 108), folder / "ic_launcher_foreground.png")


if __name__ == "__main__":
    main()
