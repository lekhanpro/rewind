"""The kitty graphics protocol, as far as programs here use it: https://sw.kovidgoyal.net/kitty/graphics-protocol/

Keeps the pictures a program sends and where it puts them, so that screenshots show them. A picture is only unpacked when
somebody looks. What a real terminal would refuse is refused here too, and kept in `wrong`.
"""

import base64
import binascii
import io
import itertools
import os
import re
import zlib
from dataclasses import dataclass

from PIL import Image

SHM = "/dev/shm/"
KEPT = None  # a dict here keeps what came through shared memory, for playing a recording again
UNDER_GROUNDS = -(1 << 30)  # below this a picture is also under cells that have a background colour


@dataclass
class Place:
    image: "Picture"
    col: int
    row: int
    x: int
    y: int
    crop: tuple  # x, y, w, h in pixels of the picture, w and h 0 for all of it
    cells: tuple  # columns and rows to fill, 0 for the picture's own size
    z: int
    n: int


class Picture:
    def __init__(self, data, format, size):
        self.data, self.format, self.size, self.pixels = data, format, size, None

    def image(self):
        if self.pixels is None:
            if self.format == 100:
                self.pixels = Image.open(io.BytesIO(self.data)).convert("RGBA")
            else:
                self.pixels = Image.frombytes("RGB" if self.format == 24 else "RGBA", self.size, self.data).convert("RGBA")
        return self.pixels


class Graphics:
    """One per screen: the ordinary and the alternate one do not share pictures."""

    def __init__(self, cell, shared=True):
        self.cell, self.shared = cell, shared
        self.pictures, self.places, self.wrong = {}, {}, []
        self.open = None  # keys and payload of a picture that comes in pieces
        self.count = itertools.count()
        self.bytes = 0
        self.missed = 0  # pictures whose shared memory was taken away before we came to read it

    def command(self, body, cursor):
        """Returns the answer, or None."""
        self.bytes += len(body)
        head, _, payload = body.partition(";")
        keys = dict(k.split("=", 1) for k in head.split(",") if "=" in k)
        if self.open:
            keys, parts = {**self.open[0], "m": keys.get("m", "0")}, self.open[1]
        else:
            parts = []
        if keys.get("a", "t") in "tTq":
            parts.append(payload)
            if keys.get("m") == "1":
                self.open = keys, parts
                return None
            self.open = None
        num = lambda k, default=0: int(keys.get(k, default))
        try:
            self.do(keys, "".join(parts), num, cursor)
            said = "OK"
        except (ValueError, KeyError, OSError, zlib.error, binascii.Error) as e:
            said = f"EINVAL:{e}"
            if keys.get("a") != "q":
                self.wrong.append(f"{head}: {e}")
        quiet = num("q")
        if "i" not in keys or keys.get("a") == "d" or quiet == 2 or (quiet == 1 and said == "OK"):
            return None
        return f"\x1b_Gi={keys['i']};{said}\x1b\\"

    def do(self, keys, payload, num, cursor):
        what = keys.get("a", "t")
        if what == "d":
            return self.delete(keys.get("d", "a"), num("i"), num("p"))
        if what in "tTq":
            picture = self.receive(keys, payload, num)
            if what == "q":
                return
            self.delete("I", num("i"), 0)
            self.pictures[num("i")] = picture
        if what in "Tp":
            if num("i") not in self.pictures:
                raise ValueError("ENOENT, no such picture")
            crop = tuple(num(k) for k in "xywh")
            self.places[num("i"), num("p")] = Place(self.pictures[num("i")], *cursor, num("X"), num("Y"), crop,
                                                    (num("c"), num("r")), num("z"), next(self.count))
        elif what not in "tq":
            raise ValueError(f"a={what} is not known here")

    def receive(self, keys, payload, num):
        data = base64.b64decode(payload, validate=True)
        way = keys.get("t", "d")
        if way == "s":
            if not self.shared:
                raise ValueError("EBADF, no shared memory")
            name = data.decode().lstrip("/")
            if not re.fullmatch(r"[\w.-]+", name):
                raise ValueError("EBADF, odd name")
            if KEPT is not None and name in KEPT:
                data = zlib.decompress(KEPT[name])
            else:
                try:
                    with open(SHM + name, "rb") as f:
                        data = f.read(num("S") or -1)
                except FileNotFoundError:
                    # A program that leaves takes it along, and the picture is gone a moment later anyway.
                    self.missed += 1
                    data = bytes(num("s") * num("v") * num("f") // 8)
                    return Picture(data, num("f"), (num("s"), num("v")))
                os.unlink(SHM + name)
                if KEPT is not None:
                    KEPT[name] = zlib.compress(data, 1)
        elif way != "d":
            raise ValueError(f"t={way} is not known here")
        if keys.get("o") == "z":
            data = zlib.decompress(data)
        format, size = num("f", 32), (num("s"), num("v"))
        if format == 100:
            if data[:8] != b"\x89PNG\r\n\x1a\n":
                raise ValueError("not a PNG")
        elif format not in (24, 32) or len(data) != size[0] * size[1] * format // 8:
            raise ValueError(f"{len(data)} bytes for {size[0]}x{size[1]} in format {format}")
        return Picture(data, format, size)

    def delete(self, what, image, place):
        if what in "aA":
            gone = list(self.places)
        elif what in "iI":
            gone = [k for k in self.places if k[0] == image and place in (0, k[1])]
        else:
            raise ValueError(f"d={what} is not known here")
        for k in gone:
            del self.places[k]
        if what == "A":
            self.pictures.clear()
        elif what == "I" and not any(k[0] == image for k in self.places):
            self.pictures.pop(image, None)

    def wipe(self):
        """The whole screen was erased, which takes pictures along."""
        self.delete("A", 0, 0)

    def shown(self):
        """(z, x, y, picture) in pixels, in the order they are painted."""
        out = []
        for p in sorted(self.places.values(), key=lambda p: (p.z, p.n)):
            im = p.image.image()
            x, y, w, h = p.crop
            if any(p.crop):
                im = im.crop((x, y, min(x + (w or im.width), im.width), min(y + (h or im.height), im.height)))
            if any(p.cells):
                cw, ch = self.cell
                w = p.cells[0] * cw or round(im.width * p.cells[1] * ch / im.height)
                h = p.cells[1] * ch or round(im.height * p.cells[0] * cw / im.width)
                im = im.resize((w, h), Image.BILINEAR)
            out.append((p.z, p.col * self.cell[0] + p.x, p.row * self.cell[1] + p.y, im))
        return out
