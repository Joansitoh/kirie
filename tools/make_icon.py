"""Regenerates assets/kirie.ico (the executable icon).

The design matches `kirie_core::icons::app_logo`: an indigo-to-coral rounded tile with a white
paper sheet, a folded corner and a dashed cut line. Requires Pillow.
"""
from pathlib import Path

from PIL import Image, ImageDraw

S = 1024  # supersampled canvas


def lerp(a, b, t):
    return tuple(round(x + (y - x) * t) for x, y in zip(a, b))


def logo():
    top, bottom = (0x4F, 0x46, 0xE5), (0xF4, 0x3F, 0x5E)
    grad = Image.new("RGBA", (S, S))
    gd = ImageDraw.Draw(grad)
    for y in range(S):
        gd.line([(0, y), (S, y)], fill=lerp(top, bottom, y / S) + (255,))
    mask = Image.new("L", (S, S), 0)
    pad = S * 0.06
    ImageDraw.Draw(mask).rounded_rectangle([pad, pad, S - pad, S - pad], radius=S * 0.22, fill=255)
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    img.paste(grad, (0, 0), mask)
    d = ImageDraw.Draw(img)
    x0, y0, x1, y1 = S * 0.27, S * 0.22, S * 0.73, S * 0.78
    f = S * 0.14
    d.polygon([(x0, y0), (x1 - f, y0), (x1, y0 + f), (x1, y1), (x0, y1)], fill=(255, 255, 255, 240))
    d.polygon([(x1 - f, y0), (x1 - f, y0 + f), (x1, y0 + f)], fill=(0xC7, 0xD2, 0xFE, 255))
    lw = S * 0.035
    cy = S * 0.55
    steps = 4
    seg = (x1 - x0 - S * 0.06) / (steps * 2 - 1)
    for i in range(steps):
        a = x0 + S * 0.03 + i * seg * 2
        d.rounded_rectangle([a - lw, cy - lw, a + seg + lw, cy + lw], radius=lw, fill=(0xF4, 0x3F, 0x5E, 255))
    return img


def main():
    out = Path(__file__).resolve().parent.parent / "assets" / "kirie.ico"
    big = logo()
    sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
    big.resize((256, 256), Image.LANCZOS).save(out, sizes=[(s, s) for s in sizes])
    big.resize((256, 256), Image.LANCZOS).save(out.with_name("kirie-256.png"))
    print("wrote", out)


if __name__ == "__main__":
    main()
