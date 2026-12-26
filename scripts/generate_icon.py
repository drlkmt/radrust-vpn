"""Generate the RadRust neon-bolt application icon.

Requires Pillow and numpy. Outputs:
  assets/radrust-icon.png       512x512 RGBA
  assets/radrust.ico            multi-resolution Windows icon
  assets/radrust-icon-64.rgba   raw RGBA used by the native GUI/taskbar
"""

from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw, ImageFilter


ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
SIZE = 1024


def lerp(a, b, t):
    return a + (b - a) * t


def rounded_mask(radius=214, inset=42):
    mask = Image.new("L", (SIZE, SIZE), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        (inset, inset, SIZE - inset, SIZE - inset), radius=radius, fill=255
    )
    return mask


def gradient_tile():
    """Electric violet-to-Twitch-purple diagonal gradient with a soft glow."""
    y, x = np.mgrid[0:SIZE, 0:SIZE].astype(np.float32) / (SIZE - 1)
    t = np.clip(x * 0.52 + y * 0.48, 0.0, 1.0)
    # Top-left orchid highlights → Twitch purple → deep royal violet.
    c0 = np.array([188, 120, 255], dtype=np.float32)
    c1 = np.array([145, 70, 255], dtype=np.float32)
    c2 = np.array([86, 30, 204], dtype=np.float32)
    # Simpler smooth two-segment interpolation.
    low = c0 + (c1 - c0) * np.clip(t * 2, 0, 1)[..., None]
    high = c1 + (c2 - c1) * np.clip(t * 2 - 1, 0, 1)[..., None]
    colors = np.where((t < 0.5)[..., None], low, high)
    # Warm pink-violet radial highlight near the upper-left.
    d = np.sqrt((x - 0.22) ** 2 + (y - 0.16) ** 2)
    glow = np.clip(1 - d / 0.55, 0, 1) ** 2
    colors += glow[..., None] * np.array([30, 20, 32], dtype=np.float32)
    colors = np.clip(colors, 0, 255).astype(np.uint8)
    image = Image.fromarray(colors, "RGB").convert("RGBA")
    image.putalpha(rounded_mask())
    return image


# Feather-style bold lightning, shifted to optical centre and widened.
BOLT = [
    (0.5433, 0.140),
    (0.1100, 0.572),
    (0.5000, 0.572),
    (0.4567, 0.860),
    (0.8900, 0.428),
    (0.5000, 0.428),
]


def bolt_points(scale=1.0, ox=0.0, oy=0.0):
    return [
        ((0.5 + (x - 0.5) * scale + ox) * SIZE, (0.5 + (y - 0.5) * scale + oy) * SIZE)
        for x, y in BOLT
    ]


def spark_points(cx, cy, radius, inner):
    return [
        (cx, cy - radius),
        (cx + inner, cy - inner),
        (cx + radius, cy),
        (cx + inner, cy + inner),
        (cx, cy + radius),
        (cx - inner, cy + inner),
        (cx - radius, cy),
        (cx - inner, cy - inner),
    ]


def draw_icon():
    image = gradient_tile()

    # Soft diagonal glass sheen across the upper-left half, clipped to tile.
    sheen = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    sd = ImageDraw.Draw(sheen)
    sd.polygon([(0, 0), (640, 0), (170, 1024), (0, 1024)], fill=(255, 255, 255, 24))
    sd.polygon([(760, 0), (840, 0), (370, 1024), (290, 1024)], fill=(255, 255, 255, 13))
    sheen.putalpha(Image.fromarray(np.minimum(np.array(sheen.getchannel("A")), np.array(rounded_mask())).astype(np.uint8)))
    image = Image.alpha_composite(image, sheen)

    # Luminous inner rim.
    rim = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    rd = ImageDraw.Draw(rim)
    rd.rounded_rectangle((58, 58, SIZE - 58, SIZE - 58), radius=204, outline=(238, 220, 255, 132), width=10)
    rd.rounded_rectangle((74, 74, SIZE - 74, SIZE - 74), radius=190, outline=(255, 255, 255, 32), width=5)
    image = Image.alpha_composite(image, rim)

    # Soft dark drop shadow under bolt for depth.
    shadow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    shd = ImageDraw.Draw(shadow)
    pts = bolt_points(scale=0.94, oy=0.028)
    shd.polygon(pts, fill=(42, 12, 94, 125))
    shd.line(pts + [pts[0]], fill=(42, 12, 94, 125), width=26, joint="curve")
    shadow = shadow.filter(ImageFilter.GaussianBlur(18))
    image = Image.alpha_composite(image, shadow)

    # Cool mint spark in the upper-right — a neon status glint.
    glow = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    gd = ImageDraw.Draw(glow)
    star = spark_points(0.790 * SIZE, 0.225 * SIZE, 62, 15)
    gd.polygon(star, fill=(0, 245, 147, 180))
    glow = glow.filter(ImageFilter.GaussianBlur(21))
    image = Image.alpha_composite(image, glow)

    # Crisp white bolt with a faint pale-lavender inner light.
    layer = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    ld = ImageDraw.Draw(layer)
    pts = bolt_points(scale=0.94)
    ld.polygon(pts, fill=(255, 255, 255, 255))
    ld.line(pts + [pts[0]], fill=(255, 255, 255, 255), width=26, joint="curve")
    # Slight lavender tint only on lower edge by overlaying translucent shape.
    tint = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    td = ImageDraw.Draw(tint)
    # Inner highlight along the upper-left edge gives a polished bevel.
    td.line([pts[0], pts[1]], fill=(244, 232, 255, 200), width=7, joint="curve")
    layer = Image.alpha_composite(layer, tint)
    image = Image.alpha_composite(image, layer)

    # Small crisp spark core.
    core = Image.new("RGBA", (SIZE, SIZE), (0, 0, 0, 0))
    cd = ImageDraw.Draw(core)
    cd.polygon(spark_points(0.790 * SIZE, 0.225 * SIZE, 49, 12), fill=(227, 255, 244, 255))
    cd.ellipse((0.790 * SIZE - 10, 0.225 * SIZE - 10, 0.790 * SIZE + 10, 0.225 * SIZE + 10), fill=(255, 255, 255, 255))
    image = Image.alpha_composite(image, core)
    return image


def main():
    ASSETS.mkdir(exist_ok=True)
    master = draw_icon()
    master.save(ASSETS / "radrust-icon.png", optimize=True)

    icon256 = master.resize((256, 256), Image.Resampling.LANCZOS)
    icon256.save(
        ASSETS / "radrust.ico",
        format="ICO",
        sizes=[(256, 256), (128, 128), (64, 64), (48, 48), (40, 40), (32, 32), (24, 24), (20, 20), (16, 16)],
    )
    icon64 = master.resize((64, 64), Image.Resampling.LANCZOS)
    (ASSETS / "radrust-icon-64.rgba").write_bytes(icon64.tobytes())
    print("Generated", ASSETS / "radrust.ico", (ASSETS / "radrust.ico").stat().st_size, "bytes")


if __name__ == "__main__":
    main()
