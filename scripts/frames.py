"""Turn the frames written by crates/tui/examples/record.rs into pictures.

    uv run --with pillow python scripts/frames.py FRAMES.jsonl --png 0,120,300 --out DIR [--gif FILE]

--png takes frame numbers, or times such as 4.2s. Blocks, lines and braille are drawn here and not taken from the
font, so they join up the way they do in a terminal.
"""

import argparse
import json
import subprocess
from functools import lru_cache
from pathlib import Path
from unicodedata import east_asian_width

from PIL import Image, ImageDraw, ImageFont


def find(family):
    return subprocess.run(["fc-match", "-f", "%{file}", family], capture_output=True, text=True, check=True).stdout


class Painter:
    def __init__(self, size, family):
        self.fonts = [ImageFont.truetype(find(f"{family}{s}"), size) for s in ("", ":bold", ":italic", ":bold:italic")]
        # For characters the main font lacks.
        self.wide = ImageFont.truetype(find("monospace:lang=ja"), size)
        self.other = ImageFont.truetype(find("DejaVu Sans Mono"), size)
        up, down = self.fonts[0].getmetrics()
        self.w = round(self.fonts[0].getlength("M"))
        self.h = round((up + down) * 1.02)
        self.top = (self.h - up - down) // 2

    @staticmethod
    def has(font, c):
        # A character the font lacks is drawn like any other it lacks.
        a, b = font.getmask(c), font.getmask("\U0010ffff")
        return (a.size, bytes(a)) != (b.size, bytes(b))

    @lru_cache(maxsize=60000)
    def glyph(self, symbol, fg, bg, flags):
        wide = 2 if east_asian_width(symbol[:1] or " ") in "WF" else 1
        if flags & 16:
            fg, bg = bg, fg
        if flags & 2:
            fg = tuple((a + b) // 2 for a, b in zip(fg, bg))
        img = Image.new("RGB", (self.w * wide, self.h), bg)
        d = ImageDraw.Draw(img)
        if symbol.strip() and not self.shape(d, ord(symbol[0]), fg, bg):
            font = self.fonts[(flags & 1) | (flags >> 1 & 2)]
            if not self.has(font, symbol[0]):
                font = self.wide if wide == 2 else self.other
            base = self.top + self.fonts[0].getmetrics()[0]
            x = max(0, (self.w * wide - font.getlength(symbol)) / 2) if font in (self.wide, self.other) else 0
            d.text((x, base), symbol, font=font, fill=fg, anchor="ls")
        if flags & 8:
            d.line([(0, self.h - 3), (self.w * wide, self.h - 3)], fill=fg)
        return img

    def shape(self, d, c, fg, bg):
        w, h = self.w, self.h
        box = lambda x0, y0, x1, y1: d.rectangle([round(x0), round(y0), round(x1) - 1, round(y1) - 1], fill=fg)
        thin = max(1, round(w / 8))
        mx, my = (w - thin) // 2, (h - thin) // 2
        if 0x2581 <= c <= 0x2588:
            box(0, h - h * (c - 0x2580) / 8, w, h)
        elif c == 0x2580:
            # Meets the lower half of the cell exactly, whatever the rounding.
            box(0, 0, w, h - h * 4 / 8)
        elif 0x2589 <= c <= 0x258F:
            box(0, 0, max(1, w * (0x2590 - c) / 8), h)
        elif 0x2800 <= c <= 0x28FF:
            r = max(1, round(w / 9))
            for bit, (x, y) in enumerate([(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2), (0, 3), (1, 3)]):
                if (c - 0x2800) >> bit & 1:
                    cx, cy = w * (2 * x + 1) / 4, h * (2 * y + 1) / 8
                    d.ellipse([cx - r, cy - r, cx + r, cy + r], fill=fg)
        elif c == 0x2500:
            box(0, my, w, my + thin)
        elif c == 0x2501:
            box(0, my - thin, w, my + 2 * thin)
        elif c == 0x2502:
            box(mx, 0, mx + thin, h)
        elif c == 0x251C:
            box(mx, 0, mx + thin, h)
            box(mx, my, w, my + thin)
        elif c in (0x252C, 0x253C):
            box(0, my, w, my + thin)
            box(mx, my if c == 0x252C else 0, mx + thin, h)
        elif c in (0x2575, 0x2577):
            box(mx, 0 if c == 0x2575 else my, mx + thin, my if c == 0x2575 else h)
        elif c == 0x2570:
            r = w - mx
            box(mx, 0, mx + thin, my - r + thin + 1)
            d.arc([mx, my + thin - 2 * r, mx + 2 * r, my + thin - 1], 90, 180, fill=fg, width=thin)
        else:
            return False
        return True

    def frame(self, f):
        width, height = f["width"], f["height"]
        img = Image.new("RGB", (width * self.w, height * self.h))
        rgb = lambda v: (v >> 16, v >> 8 & 255, v & 255)
        cursor = f.get("cursor")
        covered = -1
        for i, (symbol, fg, bg, flags) in enumerate(f["cells"]):
            if i == covered:
                continue
            x, y = i % width, i // width
            if cursor == [x, y]:
                flags ^= 16
            tile = self.glyph(symbol, rgb(fg), rgb(bg), flags)
            if tile.width > self.w:
                covered = i + 1
            img.paste(tile, (x * self.w, y * self.h))
        return img


def main():
    p = argparse.ArgumentParser()
    p.add_argument("frames")
    p.add_argument("--png", default="", help="frame numbers or times like 4.2s, with commas")
    p.add_argument("--out", default="target/tui/shots")
    p.add_argument("--prefix", default="frame")
    p.add_argument("--gif")
    p.add_argument("--every", type=int, default=2, help="use every Nth frame in the GIF")
    p.add_argument("--scale", type=float, default=1.0, help="size of the GIF")
    p.add_argument("--size", type=int, default=17, help="font size")
    p.add_argument("--font", default="monospace")
    a = p.parse_args()

    painter = Painter(a.size, a.font)
    wanted = set()
    for v in filter(None, a.png.split(",")):
        wanted.add(round(float(v[:-1]) * 1000 / 33) if v.endswith("s") else int(v))
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    last, pages, palette = None, [], None
    with open(a.frames) as lines:
        for n, line in enumerate(lines):
            in_gif = a.gif and n % a.every == 0
            f = json.loads(line)
            if not f.get("same"):
                last = f
            if n in wanted:
                path = out / f"{a.prefix}-{n:04}.png"
                painter.frame(last).save(path)
                print(path)
            if in_gif:
                img = painter.frame(last)
                if a.scale != 1:
                    img = img.resize((round(img.width * a.scale), round(img.height * a.scale)), Image.LANCZOS)
                # One palette for all frames keeps still areas still. The first frame is dark, so take a later one.
                pages.append(img)
    if a.gif and pages:
        sample = Image.new("RGB", (pages[0].width, pages[0].height * 4))
        for i in range(4):
            sample.paste(pages[(2 * i + 1) * len(pages) // 8], (0, i * pages[0].height))
        palette = sample.quantize(128, method=Image.Quantize.MEDIANCUT)
        pages = [p.quantize(palette=palette, dither=Image.Dither.NONE) for p in pages]
        pages[0].save(a.gif, save_all=True, append_images=pages[1:], duration=33 * a.every, loop=0, optimize=False)
        print(a.gif, f"{Path(a.gif).stat().st_size / 1e6:.1f} MB")


if __name__ == "__main__":
    main()
