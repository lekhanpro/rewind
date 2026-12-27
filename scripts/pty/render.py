"""Draws a grid of cells as an image. Lines, blocks and braille are drawn by hand so that they join."""

import functools
import re
import subprocess
import unicodedata

from PIL import Image, ImageDraw, ImageFont

from graphics import UNDER_GROUNDS

FAMILIES = ["JetBrainsMono Nerd Font Mono", "JetBrains Mono", "CaskaydiaCove NFM", "Cascadia Code", "DejaVu Sans Mono"]
SS = 8  # supersampling, for arcs and diagonals


def fc(pattern):
    out = subprocess.run(["fc-match", "-f", "%{family}\t%{file}\t%{index}", pattern], capture_output=True, text=True)
    family, file, index = out.stdout.split("\t")
    return family, file, int(index)


class Renderer:
    def __init__(self, size=20, family=None):
        want = [family] if family else FAMILIES
        self.family = next((f for f in want if fc(f)[0].split(",")[0].lower() == f.lower() or f in fc(f)[0]), "monospace")
        self.size = size
        f = self.font(False, False)
        self.w = round(f.getlength("M"))
        up, down = f.getmetrics()
        # Terminals use the font's own line height. Even, so that half blocks are really half.
        self.h = max(up + down, round(size * 1.2)) // 2 * 2
        self.base = up + (self.h - up - down) // 2
        self.light = max(1, round(self.w / 9))
        self.image, self.last = None, None

    @functools.lru_cache(None)
    def font(self, bold, italic, char=None):
        style = f":weight={200 if bold else 80}:slant={100 if italic else 0}"
        family = f"{self.family}{style}"
        if char and not self.has(family, char):
            family = f"monospace:charset={ord(char):x}"
        _, file, index = fc(family)
        return ImageFont.truetype(file, self.size, index)

    @functools.lru_cache(None)
    def has(self, family, char):
        family, _, _ = fc(f"{family}:charset={ord(char):x}")
        return self.family in family

    def draw(self, cells, cursor=None, pictures=(), ground=None):
        """Only redraws what changed since the last call. `ground` is the terminal's own background, through which
        pictures shine."""
        image = self.draw_text(cells, cursor)
        if not pictures:
            return image
        out, near, front = image.copy(), set(), set()
        cols, rows = len(cells[0]), len(cells)
        for z, x, y, im in pictures:
            if z < 0:
                out.paste(im, (x, y), im)
                xs = range(max(x // self.w, 0), min((x + im.width - 1) // self.w + 1, cols))
                here = {(i, j) for j in range(max(y // self.h, 0), min((y + im.height - 1) // self.h + 1, rows)) for i in xs}
                near |= here
                # Those between the grounds and the letters.
                front |= here if z >= UNDER_GROUNDS else set()
        for x, y in near:
            cell = self.last[y][x]
            at = (x * self.w, y * self.h)
            # The last picture under a cell decides, which is right as long as they do not overlap.
            if (x, y) not in front and (cell[2] != ground or len(cell) > 7):
                if any(z < UNDER_GROUNDS for z, *_ in pictures) and cell[0] != "":
                    out.paste(self.tile(*cell), at)
            elif cell[0].strip():
                # Text over a picture: how much ink is in each pixel.
                ink = self.tile(cell[0], "ffffff", "000000", *cell[3:]).convert("L")
                out.paste(Image.new("RGB", ink.size, "#" + cell[1]), at, ink)
        for z, x, y, im in pictures:
            if z >= 0:
                out.paste(im, (x, y), im)
        return out

    def draw_text(self, cells, cursor=None):
        size = (len(cells[0]) * self.w, len(cells) * self.h)
        if self.image is None or self.image.size != size:
            self.image, self.last = Image.new("RGB", size), None
        now = [list(row) for row in cells]
        if cursor:
            x, y, style = cursor
            now[y][x] = now[y][x] + (style,)
        for y, row in enumerate(now):
            old = self.last[y] if self.last else None
            if row == old:
                continue
            for x, cell in enumerate(row):
                if (old is None or old[x] != cell) and cell[0] != "":
                    self.image.paste(self.tile(*cell), (x * self.w, y * self.h))
        self.last = now
        return self.image

    @functools.lru_cache(50000)
    def tile(self, char, fg, bg, bold, italic, under, strike, cursor=None):
        wide = 2 if unicodedata.east_asian_width(char[0]) in "WF" else 1
        size = (self.w * wide, self.h)
        fg, bg = "#" + fg, "#" + bg
        if cursor is not None and cursor in (0, 1, 2):
            fg, bg = bg, fg
        img = Image.new("RGB", size, bg)
        d = ImageDraw.Draw(img)
        if char.strip():
            mask = self.shape(char[0]) if len(char) == 1 else None
            if mask:
                img.paste(Image.new("RGB", size, fg), (0, 0), mask)
            else:
                d.text((0, self.base), char, fill=fg, font=self.font(bold, italic, char[0]), anchor="ls")
        if under:
            d.rectangle([0, self.base + 2, size[0], self.base + 1 + self.light], fill=fg)
        if strike:
            d.rectangle([0, self.h // 2, size[0], self.h // 2 + self.light - 1], fill=fg)
        if cursor in (3, 4):
            d.rectangle([0, self.h - 2 * self.light, size[0], self.h], fill=fg)
        elif cursor in (5, 6):
            d.rectangle([0, 0, self.light, self.h], fill=fg)
        return img

    @functools.lru_cache(None)
    def shape(self, c):
        o = ord(c)
        if 0x2500 <= o <= 0x257F:
            return self.box(unicodedata.name(c)[len("BOX DRAWINGS "):])
        if 0x2580 <= o <= 0x259F:
            return self.block(o)
        if 0x2800 <= o <= 0x28FF:
            return self.braille(o - 0x2800)
        if 0x1FB00 <= o <= 0x1FB3B:
            # Sextants. The codes leave out the two half blocks and the empty and full cell.
            bits = o - 0x1FB00 + 1
            bits += (bits >= 21) + (bits + (bits >= 21) >= 42)
            return self.grid(2, 3, lambda i: bits >> i & 1)
        name = unicodedata.name(c, "")
        if name.startswith("BLOCK OCTANT-"):
            on = {int(n) - 1 for n in name.split("-")[1]}
            return self.grid(2, 4, lambda i: i in on)

    def rects(self, *rects, level=255):
        m = Image.new("L", (self.w, self.h))
        d = ImageDraw.Draw(m)
        for x0, y0, x1, y1 in rects:
            if x1 > x0 and y1 > y0:
                d.rectangle([x0, y0, x1 - 1, y1 - 1], fill=level)
        return m

    def grid(self, cols, rows, on):
        xs = [round(i * self.w / cols) for i in range(cols + 1)]
        ys = [round(i * self.h / rows) for i in range(rows + 1)]
        return self.rects(*[(xs[i % cols], ys[i // cols], xs[i % cols + 1], ys[i // cols + 1])
                            for i in range(cols * rows) if on(i)])

    def block(self, o):
        w, h = self.w, self.h
        if o == 0x2580:
            return self.rects((0, 0, w, h // 2))
        if o <= 0x2588:
            return self.rects((0, h - round(h * (o - 0x2580) / 8), w, h))
        if o <= 0x258F:
            return self.rects((0, 0, max(1, round(w * (0x2590 - o) / 8)), h))
        if o == 0x2590:
            return self.rects((w // 2, 0, w, h))
        if o <= 0x2593:
            return self.rects((0, 0, w, h), level=[64, 128, 191][o - 0x2591])
        if o == 0x2594:
            return self.rects((0, 0, w, round(h / 8)))
        if o == 0x2595:
            return self.rects((w - max(1, round(w / 8)), 0, w, h))
        name = unicodedata.name(chr(o))
        on = {2 * ("LOWER" in p) + ("RIGHT" in p) for p in name.split(" AND ")}
        return self.grid(2, 2, lambda i: i in on)

    def braille(self, bits):
        order = [0, 3, 1, 4, 2, 5, 6, 7]  # which bit is at each place, reading left to right
        big = Image.new("L", (self.w * SS, self.h * SS))
        d = ImageDraw.Draw(big)
        r = min(self.w / 4, self.h / 8) * 0.66 * SS
        for i, bit in enumerate(order):
            if bits >> bit & 1:
                x, y = (i % 2 + 0.5) * self.w / 2 * SS, (i // 2 + 0.5) * self.h / 4 * SS
                d.ellipse([x - r, y - r, x + r, y + r], fill=255)
        return big.resize((self.w, self.h), Image.BOX)

    def box(self, name):
        w, h, t = self.w, self.h, self.light
        x0, y0 = (w - t) // 2, (h - t) // 2
        if "DIAGONAL" in name or "ARC" in name:
            big = Image.new("L", (w * SS, h * SS))
            d = ImageDraw.Draw(big)
            if "DIAGONAL" in name:
                if "CROSS" in name or "UPPER RIGHT" in name:
                    d.line([w * SS, 0, 0, h * SS], fill=255, width=t * SS)
                if "CROSS" in name or "UPPER LEFT" in name:
                    d.line([0, 0, w * SS, h * SS], fill=255, width=t * SS)
                return big.resize((w, h), Image.BOX)
            right, down = "RIGHT" in name, "DOWN" in name
            r = (w - x0 - t if right else x0) + t / 2  # to the middle of the line at the cell's edge
            cx = x0 + t / 2 + (r if right else -r)
            cy = y0 + t / 2 + (r if down else -r)
            box = [(cx - r - t / 2) * SS, (cy - r - t / 2) * SS, (cx + r + t / 2) * SS - 1, (cy + r + t / 2) * SS - 1]
            start = {(True, True): 180, (False, True): 270, (False, False): 0, (True, False): 90}[right, down]
            d.arc(box, start, start + 90, fill=255, width=t * SS)
            tail = (cy, h) if down else (0, cy)
            d.rectangle([x0 * SS, tail[0] * SS, (x0 + t) * SS - 1, tail[1] * SS - 1], fill=255)
            return big.resize((w, h), Image.BOX)
        if "DASH" in name:
            n = {"DOUBLE": 2, "TRIPLE": 3, "QUADRUPLE": 4}[name.split()[1]]
            t = t * 2 if "HEAVY" in name else t
            x0, y0 = (w - t) // 2, (h - t) // 2
            size = h if "VERTICAL" in name else w
            cut = [round(i * size / n) for i in range(n + 1)]
            gap = max(1, round(size / n / 3))
            spans = [(a + gap // 2, b - gap + gap // 2) for a, b in zip(cut, cut[1:])]
            return self.rects(*[(x0, a, x0 + t, b) if "VERTICAL" in name else (a, y0, b, y0 + t) for a, b in spans])
        arms = weights(name)
        m = Image.new("L", (w, h))
        d = ImageDraw.Draw(m)

        def arm(side, thick, fill, reach):
            # From the edge of the cell to `reach` pixels past the start of the centre line.
            x, y = x0 - (thick - t) // 2, y0 - (thick - t) // 2
            far = {"LEFT": (0, y, x0 + reach, y + thick), "RIGHT": (x0 + t - reach, y, w, y + thick),
                   "UP": (x, 0, x + thick, y0 + reach), "DOWN": (x, y0 + t - reach, x + thick, h)}[side]
            if far[2] > far[0] and far[3] > far[1]:
                d.rectangle([far[0], far[1], far[2] - 1, far[3] - 1], fill=fill)

        double = [s for s, k in arms.items() if k == "DOUBLE"]
        across = lambda s: ("UP", "DOWN") if s in ("LEFT", "RIGHT") else ("LEFT", "RIGHT")
        for s in double:
            arm(s, 3 * t, 255, 2 * t if any(arms.get(a) == "DOUBLE" for a in across(s)) else t)
        for s in double:
            arm(s, t, 0, t)
        for s, k in arms.items():
            if k != "DOUBLE":
                thick = 2 * t if k == "HEAVY" else t
                meets = [arms.get(a) for a in across(s)]
                through = all(m == "DOUBLE" for m in meets)
                extra = {"HEAVY": t, "DOUBLE": 2 * t}.get(next((m for m in meets if m in ("HEAVY", "DOUBLE")), ""), 0)
                # Up to the far side of the line it meets, which sits off centre when it is one pixel wider.
                extra = extra // 2 if s in ("RIGHT", "DOWN") else extra - extra // 2
                arm(s, thick, 255, -t if through else t + extra)
        return m


def weights(name):
    """Which sides of the cell a line leaves through, and how heavy, from the character's Unicode name."""
    arms, last, waiting = {}, None, []
    for part in name.split(" AND "):
        words = part.split()
        weight = next((x for x in words if x in ("LIGHT", "HEAVY", "SINGLE", "DOUBLE")), None)
        sides = []
        for x in words:
            sides += {"HORIZONTAL": ["LEFT", "RIGHT"], "VERTICAL": ["UP", "DOWN"]}.get(x, [x] if x not in (weight,) else [])
        weight = weight or last
        if weight is None:
            waiting += sides
            continue
        for s in sides + waiting:
            arms[s] = weight
        waiting, last = [], weight
    return arms
