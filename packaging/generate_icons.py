"""Generate identical pixel-art beer mug app icons for Windows (.ico/.svg/.png) and Android (mipmap + adaptive)."""
from pathlib import Path
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
ASSET_DIR = ROOT / "assets" / "icon"
ANDROID_RES = ROOT / "android" / "res"

BG_HEX = "#171411"
BG_RGBA = (0x17, 0x14, 0x11, 255)

SVG_CONTENT = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" shape-rendering="crispEdges">
  <rect width="32" height="32" rx="6" fill="#171411" />
  <g transform="translate(3.2 3.2) scale(0.8)">
    <path fill="#3c281c" d="M2 5h3V2h7V0h6v2h6v3h2v5h5v13h-3v3h-5v4H4v-3H2z" />
    <path fill="#e69426" d="M22 12h7v10h-2v2h-5z" />
    <path fill="#171411" d="M23 14h4v6h-2v2h-2z" />
    <path fill="#f3a229" d="M5 10h15v17H5z" />
    <path fill="#c36519" d="M16 11h4v15h-4zM5 24h15v3H5z" />
    <path fill="#ffda63" d="M6 10h4v13H6zM12 12h2v11h-2z" />
    <path fill="#fff3cd" d="M4 6h3V4h6V2h4v2h5v2h2v4h-5v4h-3v-4h-6v2H4z" />
    <path fill="#ffffff" d="M6 6h5v2H6zM13 4h3v2h-3z" />
  </g>
</svg>
"""


def fill_rect(px, x0: int, y0: int, x1: int, y1: int, color):
    for y in range(y0, y1):
        for x in range(x0, x1):
            px[x, y] = color


def make_32x32_beer(handle_hole_color=(0, 0, 0, 0)) -> Image.Image:
    """Pixel-exact rasterization of the 32x32 beer mug SVG from ui/index.html."""
    img = Image.new("RGBA", (32, 32), (0, 0, 0, 0))
    px = img.load()

    # 1. Outline #3c281c: M2 5h3V2h7V0h6v2h6v3h2v5h5v13h-3v3h-5v4H4v-3H2z
    outline = (0x3C, 0x28, 0x1C, 255)
    fill_rect(px, 12, 0, 18, 2, outline)
    fill_rect(px, 5, 2, 24, 5, outline)
    fill_rect(px, 2, 5, 26, 10, outline)
    fill_rect(px, 2, 10, 31, 23, outline)
    fill_rect(px, 2, 23, 28, 26, outline)
    fill_rect(px, 2, 26, 23, 27, outline)
    fill_rect(px, 4, 27, 23, 30, outline)

    # 2. Handle #e69426: M22 12h7v10h-2v2h-5z
    handle = (0xE6, 0x94, 0x26, 255)
    fill_rect(px, 22, 12, 29, 22, handle)
    fill_rect(px, 22, 22, 27, 24, handle)

    # 3. Handle hole: M23 14h4v6h-2v2h-2z
    fill_rect(px, 23, 14, 27, 20, handle_hole_color)
    fill_rect(px, 23, 20, 25, 22, handle_hole_color)

    # 4. Mug body #f3a229: M5 10h15v17H5z
    fill_rect(px, 5, 10, 20, 27, (0xF3, 0xA2, 0x29, 255))

    # 5. Mug shadow #c36519: M16 11h4v15h-4z M5 24h15v3H5z
    shadow = (0xC3, 0x65, 0x19, 255)
    fill_rect(px, 16, 11, 20, 26, shadow)
    fill_rect(px, 5, 24, 20, 27, shadow)

    # 6. Beer highlights #ffda63: M6 10h4v13H6z M12 12h2v11h-2z
    hi = (0xFF, 0xDA, 0x63, 255)
    fill_rect(px, 6, 10, 10, 23, hi)
    fill_rect(px, 12, 12, 14, 23, hi)

    # 7. Foam #fff3cd: M4 6h3V4h6V2h4v2h5v2h2v4h-5v4h-3v-4h-6v2H4z
    foam = (0xFF, 0xF3, 0xCD, 255)
    fill_rect(px, 13, 2, 17, 4, foam)
    fill_rect(px, 7, 4, 22, 6, foam)
    fill_rect(px, 4, 6, 24, 10, foam)
    fill_rect(px, 4, 10, 10, 12, foam)
    fill_rect(px, 16, 10, 19, 14, foam)

    # 8. Foam highlights #ffffff: M6 6h5v2H6z M13 4h3v2h-3z
    white = (255, 255, 255, 255)
    fill_rect(px, 6, 6, 11, 8, white)
    fill_rect(px, 13, 4, 16, 6, white)
    return img


def render_framed_icon(size: int, mug_ratio: float = 0.78, rounded: bool = True) -> Image.Image:
    """Renders dark tavern rounded badge with crisp nearest-neighbor pixel-art beer mug."""
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    draw = ImageDraw.Draw(canvas)
    if rounded:
        r = max(2, int(round(size * 0.20)))
        draw.rounded_rectangle((0, 0, size - 1, size - 1), radius=r, fill=BG_RGBA)
    else:
        draw.rectangle((0, 0, size - 1, size - 1), fill=BG_RGBA)

    beer32 = make_32x32_beer(handle_hole_color=BG_RGBA)
    # Use integer multiple of 32 when >= 64px for ultra-sharp pixel edges
    target = int(round(size * mug_ratio))
    if target >= 32:
        step = max(1, target // 32)
        mug_size = step * 32
    else:
        mug_size = max(12, target)
    mug = beer32.resize((mug_size, mug_size), Image.Resampling.NEAREST)
    off_x = (size - mug_size) // 2
    off_y = (size - mug_size) // 2 + max(1, size // 64)
    canvas.alpha_composite(mug, (off_x, off_y))
    return canvas


def render_adaptive_foreground(size: int = 432) -> Image.Image:
    """Android adaptive icon foreground (432x432, beer mug centered cleanly within 66% safe zone)."""
    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    beer32 = make_32x32_beer(handle_hole_color=(0, 0, 0, 0))
    mug_size = 7 * 32  # 224px sits comfortably inside 288px (66%) safe zone
    mug = beer32.resize((mug_size, mug_size), Image.Resampling.NEAREST)
    off = (size - mug_size) // 2
    canvas.alpha_composite(mug, (off, off + 6))
    return canvas


def main():
    ASSET_DIR.mkdir(parents=True, exist_ok=True)
    (ASSET_DIR / "tavern-icon.svg").write_text(SVG_CONTENT, encoding="utf-8")

    # 512x512 master PNG
    master = render_framed_icon(512, mug_ratio=0.78, rounded=True)
    master.save(ASSET_DIR / "tavern-icon-512.png")

    # Multi-size Windows ICO (each size rendered crisply without downscale blur!)
    ico_sizes = [256, 128, 64, 48, 32, 24, 16]
    ico_imgs = [render_framed_icon(s, mug_ratio=0.82 if s <= 32 else 0.78, rounded=True) for s in ico_sizes]
    ico_imgs[0].save(
        ASSET_DIR / "tavern-icon.ico",
        format="ICO",
        append_images=ico_imgs[1:],
    )

    # Android mipmap legacy/fallback PNG icons (exact same artwork!)
    mipmaps = {
        "mipmap-mdpi": 48,
        "mipmap-hdpi": 72,
        "mipmap-xhdpi": 96,
        "mipmap-xxhdpi": 144,
        "mipmap-xxxhdpi": 192,
    }
    for folder, px_size in mipmaps.items():
        d = ANDROID_RES / folder
        d.mkdir(parents=True, exist_ok=True)
        render_framed_icon(px_size, mug_ratio=0.78, rounded=True).save(d / "ic_launcher.png")

    # Android Adaptive Icon (API 26+ — renders identically on Honor/MagicOS, HyperOS, Pixel)
    fg = render_adaptive_foreground(432)
    (ANDROID_RES / "mipmap-xxxhdpi").mkdir(parents=True, exist_ok=True)
    fg.save(ANDROID_RES / "mipmap-xxxhdpi" / "ic_launcher_foreground.png")

    (ANDROID_RES / "drawable").mkdir(parents=True, exist_ok=True)
    (ANDROID_RES / "drawable" / "ic_launcher_background.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<shape xmlns:android="http://schemas.android.com/apk/res/android" android:shape="rectangle">\n'
        '    <solid android:color="#171411" />\n'
        '</shape>\n',
        encoding="utf-8",
    )

    (ANDROID_RES / "mipmap-anydpi-v26").mkdir(parents=True, exist_ok=True)
    (ANDROID_RES / "mipmap-anydpi-v26" / "ic_launcher.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
        '    <background android:drawable="@drawable/ic_launcher_background" />\n'
        '    <foreground android:drawable="@mipmap/ic_launcher_foreground" />\n'
        '</adaptive-icon>\n',
        encoding="utf-8",
    )
    print("Generated Windows (.ico/.svg/.png) and Android (mipmap + adaptive) beer icons successfully.")


if __name__ == "__main__":
    main()
