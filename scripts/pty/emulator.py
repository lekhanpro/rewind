"""Turns the bytes an app writes into a grid of cells, and answers the questions apps ask a terminal.

pyte does the grid. It misreads several modern sequences, so everything goes through a small tokenizer first: modes,
queries and strings are handled here, and only what pyte understands is passed on.
"""

import codecs
import re

import pyte

from graphics import Graphics

TOKEN = re.compile(
    r"\x1b\[(?P<lead>[<=>?]?)(?P<args>[0-9;:]*)(?P<mid>[ -/]*)(?P<end>[@-~])"
    r"|\x1b(?P<kind>[\]P_^X])(?P<body>.*?)(?:\x1b\\|\x07)"
    r"|\x1b[ -/]*[0-Z\\`-~]"
    r"|[^\x1b]+",
    re.S,
)
# Modes that must be off again once an app has left, and what the user would notice otherwise.
MUST_RESET = {
    1049: "alternate screen", 1047: "alternate screen", 47: "alternate screen",
    1000: "mouse clicks", 1002: "mouse drag", 1003: "mouse motion", 1006: "SGR mouse", 1015: "urxvt mouse",
    1004: "focus events", 2004: "bracketed paste", 2026: "synchronized output",
}
NAMED = {
    "black": "1a1a1a", "red": "cc5555", "green": "55aa55", "brown": "c4a000", "blue": "5577cc",
    "magenta": "aa66aa", "cyan": "44aaaa", "white": "cccccc", "brightblack": "666666", "brightred": "ff7777",
    "brightgreen": "88dd88", "brightbrown": "ffdd66", "brightblue": "88aaff", "brightmagenta": "dd99dd",
    "brightcyan": "77dddd", "brightwhite": "ffffff", "bfightmagenta": "dd99dd",
}


class Emulator:
    """`cell` is the size of a character in pixels. `graphics`: "" for a terminal without pictures, "direct" for one that
    cannot reach our shared memory, as over SSH, and "shared" for one that can."""

    def __init__(self, cols, rows, fg="d8d8d8", bg="101010", cell=(12, 24), graphics=""):
        self.cell, self.graphics = cell, graphics
        self.fg, self.bg = fg, bg
        self.main, self.alt = pyte.Screen(cols, rows), pyte.Screen(cols, rows)
        self.streams = {id(s): pyte.Stream(s) for s in (self.main, self.alt)}
        self.pictures = {id(s): Graphics(cell, graphics != "direct") for s in (self.main, self.alt)}
        self.screen = self.main
        self.decode = codecs.getincrementaldecoder("utf-8")("replace").decode
        self.rest = ""
        self.modes, self.ever = set(), set()
        self.keyboard = []  # the kitty keyboard flag stack
        self.cursor_visible, self.cursor_style = True, 0
        self.frames = 0  # synchronized updates completed
        self.queries, self.unknown, self.titles = [], [], []

    @property
    def size(self):
        return self.screen.columns, self.screen.lines

    def resize(self, cols, rows):
        for s in (self.main, self.alt):
            s.resize(rows, cols)

    def feed(self, data):
        """Returns the bytes the terminal would send back."""
        text, answers = self.rest + self.decode(data), []
        at, plain = 0, []
        while at < len(text):
            m = TOKEN.match(text, at)
            if not m:
                # Either cut off in the middle, or junk that will never be a sequence.
                if len(text) - at < 1 << 20:
                    break
                at += 1
                continue
            at = m.end()
            if m["end"]:
                out = self.csi(m, plain, answers)
            elif m["kind"]:
                if m["kind"] == "_" and m["body"][:1] == "G" and self.graphics:
                    self.flush(plain)
                    c = self.screen.cursor
                    answer = self.pictures[id(self.screen)].command(m["body"][1:], (min(c.x, self.screen.columns - 1), c.y))
                    if answer:
                        self.queries.append("pictures")
                        answers.append(answer)
                    out = None
                else:
                    out = self.string(m["kind"], m["body"], answers)
            else:
                out = m[0]
            if out:
                plain.append(out)
        self.rest = text[at:]
        self.flush(plain)
        return "".join(answers).encode()

    def flush(self, plain):
        if plain:
            self.streams[id(self.screen)].feed("".join(plain))
            plain.clear()

    def csi(self, m, plain, answers):
        lead, args, mid, end = m["lead"], m["args"], m["mid"], m["end"]
        nums = [int(n) if n else 0 for n in re.split("[;:]", args)]
        n = nums[0]
        ask = lambda reply: (self.queries.append(m[0][1:]), answers.append(reply))
        if end in "hl" and lead == "?":
            for mode in nums:
                self.mode(mode, end == "h", plain)
        elif end == "p" and mid == "$":
            known = n in MUST_RESET or n in (7, 25)
            state = (1 if n in self.modes or (n == 25 and self.cursor_visible) else 2) if known else 0
            ask(f"\x1b[?{n};{state}$y" if lead else f"\x1b[{n};0$y")
        elif end == "p" and mid == "!":
            self.keyboard.clear()
        elif end == "u" and lead:
            if lead == "?":
                ask(f"\x1b[?{self.keyboard[-1] if self.keyboard else 0}u")
            elif lead == ">":
                self.keyboard.append(n)
            elif lead == "<":
                del self.keyboard[-max(n, 1):]
            elif self.keyboard:
                self.keyboard[-1] = n
            else:
                self.keyboard.append(n)
        elif end == "q" and mid == " ":
            self.cursor_style = n
        elif end == "q" and lead == ">":
            ask("\x1bP>|rwpty 1\x1b\\")
        elif end == "c":
            ask({"": "\x1b[?62;22c", ">": "\x1b[>1;10;0c"}.get(lead, ""))
        elif end == "n" and n == 5:
            ask("\x1b[0n")
        elif end == "n" and n == 6:
            self.flush(plain)
            c = self.screen.cursor
            ask(f"\x1b[{lead}{c.y + 1};{min(c.x, self.screen.columns - 1) + 1}R")
        elif end == "t" and n in (14, 16, 18):
            (w, h), (cw, ch) = self.size, self.cell
            ask({14: f"\x1b[4;{h * ch};{w * cw}t", 16: f"\x1b[6;{ch};{cw}t", 18: f"\x1b[8;{h};{w}t"}[n])
        elif end == "m" and not lead:
            return "\x1b[" + sgr(args) + "m"
        elif end == "S" and not lead:
            self.flush(plain)
            self.scroll(max(n, 1), up=True)
        elif end == "T" and not lead:
            self.flush(plain)
            self.scroll(max(n, 1), up=False)
        elif end == "b" and not lead and plain and not plain[-1].startswith("\x1b"):
            return plain[-1][-1] * max(n, 1)
        elif not lead and not mid and end in "@ABCDEFGHJKLMPXadefgr`su":
            if end == "J" and n in (2, 3):
                self.pictures[id(self.screen)].wipe()
            return {"s": "\x1b7", "u": "\x1b8"}.get(end, m[0])
        elif end not in "mt":
            self.unknown.append(m[0][1:])

    def scroll(self, n, up):
        s = self.screen
        top, bottom = s.margins or (0, s.lines - 1)
        x, y = s.cursor.x, s.cursor.y
        s.cursor.y = bottom if up else top
        for _ in range(min(n, bottom - top + 1)):
            s.index() if up else s.reverse_index()
        s.cursor.x, s.cursor.y = x, y

    def mode(self, mode, on, plain):
        (self.modes.add if on else self.modes.discard)(mode)
        if on:
            self.ever.add(mode)
        if mode == 2026 and not on:
            self.frames += 1
        elif mode == 25:
            self.cursor_visible = on
        elif mode in (47, 1047, 1049):
            self.flush(plain)
            to = self.alt if on else self.main
            if on and self.screen is not to:
                to.reset()
                self.pictures[id(to)].wipe()
            self.screen = to
        elif mode in (6, 7):
            self.flush(plain)
            (self.screen.set_mode if on else self.screen.reset_mode)(mode, private=True)

    def string(self, kind, body, answers):
        if kind == "]":
            code, _, rest = body.partition(";")
            if code in ("0", "2"):
                self.titles.append(rest)
            elif code in ("10", "11", "12") and rest == "?":
                self.queries.append(f"OSC {body}")
                c = self.bg if code == "11" else self.fg
                answers.append(f"\x1b]{code};rgb:" + "/".join(c[i:i + 2] * 2 for i in (0, 2, 4)) + "\x1b\\")
        elif kind == "P" and body.startswith("+q"):
            self.queries.append("XTGETTCAP")
            answers.append("\x1bP0+r\x1b\\")

    def cells(self):
        """Rows of (char, fg, bg, bold, italic, underline, strike), colours as RRGGBB. '' follows a wide char."""
        s, out = self.screen, []
        for y in range(s.lines):
            line, row = s.buffer[y], []
            for x in range(s.columns):
                c = line[x]
                fg, bg = color(c.fg, self.fg), color(c.bg, self.bg)
                if c.reverse:
                    fg, bg = bg, fg
                if c.blink:
                    fg = "".join(f"{(int(fg[i:i + 2], 16) + int(bg[i:i + 2], 16)) // 2:02x}" for i in (0, 2, 4))
                row.append((c.data, fg, bg, c.bold, c.italics, c.underscore, c.strikethrough))
            out.append(row)
        return out

    def shown(self):
        """The pictures on the screen: (z, x, y, picture) in pixels."""
        return self.pictures[id(self.screen)].shown()

    def wrong(self):
        """Picture commands that a terminal would refuse."""
        return [w for g in self.pictures.values() for w in g.wrong]

    def lines(self):
        s = self.screen
        return ["".join(s.buffer[y][x].data for x in range(s.columns)) for y in range(s.lines)]

    def text(self):
        return "\n".join(line.rstrip() for line in self.lines())

    def main_text(self):
        """The ordinary screen, where the shell is."""
        return "\n".join("".join(self.main.buffer[y][x].data for x in range(self.main.columns)).rstrip()
                         for y in range(self.main.lines))

    def unpainted(self):
        """Cells that still have the terminal's own background."""
        s = self.screen
        return sum(s.buffer[y][x].bg == "default" for y in range(s.lines) for x in range(s.columns))

    def left_behind(self):
        """What is still switched on that a shell would suffer from."""
        out = sorted({MUST_RESET[m] for m in self.modes if m in MUST_RESET})
        if self.screen is self.alt and "alternate screen" not in out:
            out.append("alternate screen")
        if not self.cursor_visible:
            out.append("hidden cursor")
        if self.keyboard and self.keyboard[-1]:
            out.append("kitty keyboard mode")
        if self.pictures[id(self.main)].places:
            out.append("pictures")
        c = self.screen.cursor.attrs
        if (c.fg, c.bg, c.bold, c.reverse) != ("default", "default", False, False):
            out.append("text colour")
        return out


def color(name, default):
    return default if name == "default" else NAMED.get(name, name)


def sgr(args):
    """pyte has no dim, so dim travels as blink. It also only knows colours separated by semicolons."""
    out = []
    parts = args.split(";")
    i = 0
    while i < len(parts):
        p = parts[i]
        if ":" in p:
            sub = p.split(":")
            if sub[0] in ("38", "48") and len(sub) > 2:
                out += [sub[0], sub[1]] + ([x or "0" for x in sub[-3:]] if sub[1] == "2" else [sub[2]])
            elif sub[0] == "4":
                out.append("24" if sub[1] == "0" else "4")
        elif p in ("38", "48", "58"):
            n = {"2": 5, "5": 3}.get(parts[i + 1] if i + 1 < len(parts) else "", 1)
            if p != "58":
                out += parts[i:i + n]
            i += n
            continue
        elif p == "2":
            out.append("5")
        elif p == "22":
            out += ["22", "25"]
        elif p not in ("5", "6"):
            out.append(p)
        i += 1
    return ";".join(out)
