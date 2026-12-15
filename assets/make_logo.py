"""Draws the m-files logo (a capital M) and writes logo.png, logo.ico, logo_256.rgba. Run: python assets/make_logo.py"""
from PIL import Image, ImageDraw, ImageFont, ImageFilter
from pathlib import Path

HERE = Path(__file__).parent
S = 2048                      # draw big, shrink for smooth edges


def gradient(size, top, bottom):
    w, h = size
    img = Image.new("RGBA", size)
    px = img.load()
    for y in range(h):
        t = y / max(h - 1, 1)
        c = tuple(int(top[i] + (bottom[i] - top[i]) * t) for i in range(3)) + (255,)
        for x in range(w):
            px[x, y] = c
    return img


def paste_masked(base, layer, mask, pos=(0, 0)):
    base.paste(layer, pos, mask)


def logo():
    """A bold capital M, white on a blue rounded square."""
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    m = int(S * 0.04)
    tile = Image.new("L", (S, S), 0)
    ImageDraw.Draw(tile).rounded_rectangle([m, m, S - m, S - m], int(S * 0.22), fill=255)
    blue = gradient((S, S), (44, 142, 235), (0, 84, 170))
    paste_masked(img, blue, tile)
    font = None
    for name in ("segoeuib.ttf", "arialbd.ttf"):
        try:
            font = ImageFont.truetype(f"C:/Windows/Fonts/{name}", int(S * 0.74))
            break
        except OSError:
            pass
    d = ImageDraw.Draw(img)
    d.text((S // 2, S // 2), "M", font=font, fill=(255, 255, 255, 255), anchor="mm")
    return img


def main():
    big = logo()
    png = big.resize((1024, 1024), Image.LANCZOS)
    png.save(HERE / "logo.png")
    sizes = [16, 24, 32, 48, 64, 128, 256]
    imgs = [big.resize((s, s), Image.LANCZOS) for s in sizes]
    imgs[-1].save(HERE / "logo.ico", sizes=[(s, s) for s in sizes], append_images=imgs[:-1])
    (HERE / "logo_256.rgba").write_bytes(big.resize((256, 256), Image.LANCZOS).tobytes())
    # preview sheet
    sheet = Image.new("RGBA", (700, 280), (245, 245, 248, 255))
    x = 10
    for s in (256, 96, 48, 32, 16):
        i = big.resize((s, s), Image.LANCZOS)
        sheet.paste(i, (x, 10), i)
        x += s + 14
    sheet.save(HERE / "preview.png")


main()
