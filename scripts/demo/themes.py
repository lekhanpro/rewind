"""Every theme in both versions and both layouts, the picker, clicks and dragging."""

import os
import re

import numpy as np

import home
from look import apart, contrasts, small
from project import HOME
from term import *

# docs/design/v2.md, "Home": what the finished program should have.
PLANNED = ["koi", "starry", "wave", "almond", "monet", "glass", "blackhole", "collision", "nebula", "neurons", "leonardo"]
SAID = "Make the prices round correctly"
CONFIG = HOME / ".config/rewind/config.toml"


def kept():
    """What the settings say: (theme, version, layout)."""
    text = CONFIG.read_text() if CONFIG.exists() else ""
    get = lambda k, d: (re.search(rf'^{k}\s*=\s*"(.*?)"', text, re.M) or [0, d])[1]
    return get("home", "koi"), get("home_version", "auto"), get("home_layout", "centre")


def marked(s):
    """The marked line of an open list."""
    rows = [line for line in s.term.lines() if re.match(r"\s*▸ (?!Which theme)[^/]", line)]
    return rows[-1].split("▸", 1)[1].strip().split("  ")[0].strip() if rows else ""


def moved_on(s, last, patience=10):
    """The marked line, once it is another one."""
    end = s.now() + patience
    while s.now() < end and marked(s) in (last, ""):
        s.run(0.05)
    return marked(s)


def picker(report, shop):
    """Walks through /theme the way a user would. Returns the themes there are: {id: name}."""
    names, found = [], {}
    CONFIG.unlink(missing_ok=True)
    with report.check("themes", "/theme lists them and shows each while choosing") as c:
        with Term(["--model", "demo"], shop) as s:
            c.term = s
            c.shows(s, HOME_WORDS)
            s.run(2)
            s.type("/theme", enter=True)
            c.shows(s, r"Which theme\?")
            s.run(1)
            c.see(s, "open")
            first, _ = s.art()
            last = first
            names.append(marked(s))
            still = []
            for _ in range(40):
                s.key("down")
                name = moved_on(s, names[-1])
                if name in names:
                    break
                s.run(1.0)
                end = s.now() + 8
                while apart(small(s.art()[0]), small(last)) < 4 and s.now() < end and name not in ("Surprise me", "Off"):
                    s.run(0.2)
                now, _ = s.art()
                if apart(small(now), small(last)) < 4 and name not in ("Surprise me", "Off"):
                    still.append(name)
                names.append(name)
                last = now
                if len(names) == 4:
                    c.see(s, "moving down")
            c.need(len(names) > 3, "the list has themes", ", ".join(names))
            c.need(not still, "the picture changes with every line, before anything is chosen", f"no change at {still}" if still else "all changed")
            c.need("Surprise me" in names and "Off" in names, "there are Surprise me and Off")
            s.key("esc")
            s.run(1.2)
            c.need(kept()[0] == "koi" and not CONFIG.exists(), "esc keeps nothing", kept())
            back, _ = s.art()
            c.need(apart(small(back), small(first)) < apart(small(last), small(first)) or names[-1] == "Off", "esc brings the old picture back")
    with report.check("themes", "each can be chosen and is remembered") as c:
        real = [n for n in names if n not in ("Surprise me", "Off", "", "Which theme?")]
        c.fact("in the list", ", ".join(real))
        with Term(["--model", "demo"], shop) as s:
            c.term = s
            c.shows(s, HOME_WORDS)
            slow = []
            for name in real:
                s.type("/theme", enter=True)
                s.wait(r"Which theme\?", 15)
                began = s.now()
                s.type(name, pause=0)
                s.wait(r"▸ " + re.escape(name) + r"\s*$", 30)
                slow.append((s.now() - began - 0.006 * len(name), name))
                old = CONFIG.read_text() if CONFIG.exists() else ""
                s.key("enter")
                end = s.now() + 6
                while s.now() < end and (CONFIG.read_text() if CONFIG.exists() else "") == old and name != real[0]:
                    s.run(0.05)
                s.wait(HOME_WORDS, 15)
                found[kept()[0]] = name
            c.fact("slowest name to appear while typed into the list", f"{max(slow)[0]:.1f} s late, {max(slow)[1]}, load {os.getloadavg()[0]:.0f}")
            c.need(len(found) == len(real), "each one is written into the settings", ", ".join(found))
            c.need(bool(s.leave() == 0), "it leaves with code 0")
        last = kept()[0]
        with Term(["--model", "demo"], shop) as s:
            c.term = s
            c.shows(s, HOME_WORDS)
            s.run(2)
            s.type("/theme", enter=True)
            s.wait(r"Which theme\?", 15)
            s.run(0.5)
            c.need(marked(s) == found.get(last), "the next start shows the last one chosen", marked(s))
    return found


def pull(s, x0, x1, y):
    """Moves with the button down, and holds still until the picture that belongs to that place is there."""
    for i in range(1, abs(x1 - x0) + 1):
        s.mouse(32, x0 + (i if x1 > x0 else -i), y)
        s.run(0.012)
    # A busy machine draws late. After a while two equal pictures in a row are the one.
    s.run(1.2)
    last = None
    for _ in range(20):
        s.run(0.3)
        now = small(s.art()[0])
        if last is not None and apart(now, last) < 0.05:
            break
        last = now
    return now


def run(report, shop, only=None):
    found = picker(report, shop)
    for id in PLANNED:
        if id not in found and (not only or id in only):
            report.skip("themes", id, f"/theme does not have {id} in this build. The design has it.")
    if len(found) > 1 and not only:
        extra = [i for i in found if i not in PLANNED]
        with report.check("themes", "the list is the one the design wants") as c:
            c.need(not extra, "nothing is offered that the design replaced", ", ".join(extra) or "nothing")
    rows, arts, quick, base = [], {}, [], home.control()
    for id in found:
        if not only or id in only:
            home.speed(report, shop, id, found[id], base, quick)
            arts[id] = one(report, shop, id, found[id], rows)
    report.table("Themes in numbers", ["Theme", "Version", "Layout", "Light, 0 to 100", "Typed text, lowest contrast", "All text, lowest 5 %"], rows,
                 "Contrast is the ratio of WCAG between a letter and the mean of what is behind it in its cell, from 1 to 21. 4.5 is the usual limit "
                 "for text and 3 for secondary text.")
    report.table("Themes and speed", ["Theme", "Prompt there", "First picture", "Pictures a second", "Of one core", "Memory", "Key, median",
                                      "Key, 95 %", "Load of the machine"], quick,
                 f"The design wants the prompt in {home.FIRST} ms, 15 to 20 pictures a second and less than {home.CORE} % of one core. With a load "
                 f"above {home.QUIET:.0f} on this machine the numbers are worse than they would be on a quiet one.")
    pairs = [(apart(arts[a], arts[b]), a, b) for a in arts for b in arts if a < b and arts[a] is not None and arts[b] is not None]
    if pairs:
        with report.check("themes", "no two look the same") as c:
            d, a, b = min(pairs)
            c.need(d > 8, "every two pictures differ clearly", f"the closest are {a} and {b}, {d:.0f} of 255 apart")


def one(report, shop, id, name, rows):
    art_of = {}
    with Term(["--model", "demo"], shop) as s:
        started = s.now()
        for layout in ("centre", "gallery"):
            for version in ("dark", "light"):
                with report.check("themes", f"{id} {version} {layout}") as c:
                    c.term = s
                    if s.now() - started < 10 and not art_of:
                        c.shows(s, HOME_WORDS)
                    s.keys("ctrl+u")
                    s.type(f"/theme {id} {version} {layout}")
                    s.keys("enter")
                    end = s.now() + 10
                    while s.now() < end and kept() != (id, version, layout):
                        s.run(0.05)
                    c.shows(s, HOME_WORDS)
                    s.run(2.6)
                    art, on = s.art()
                    c.see(s)
                    c.need(kept() == (id, version, layout), "the settings have it", kept())
                    c.need(on.mean() > 0.99, "it covers the window", f"{on.mean() * 100:.1f} %")
                    c.need(art.std() > 10, "it is a picture and not one colour", f"spread {art.std():.0f}")
                    typed, every = readable(s)
                    c.need(min(typed) >= 4.5, "typed text is easy to read everywhere", f"lowest contrast {min(typed):.1f}")
                    low = float(np.percentile(every, 5))
                    c.need(low >= 3, "the small text can be read as well", f"lowest 5 % under {low:.1f}")
                    small_now = small(art)
                    # Some rest for a second before they set out again.
                    for _ in range(4):
                        s.run(0.9)
                        moved = apart(small(s.art()[0]), small_now)
                        if moved > 0.15:
                            break
                    c.need(moved > 0.15, "it moves", f"{moved:.2f} of 255 within four seconds")
                    if other := art_of.get((version, "centre")) if layout == "gallery" else None:
                        c.need(apart(small_now, other[1]) > 5, "the gallery differs from the centre layout", f"{apart(small_now, other[1]):.0f} of 255")
                    bright = light_of(art)
                    if version == "light" and (dark := art_of.get(("dark", layout))):
                        c.need(bright > dark[0] + 2, "the light version is lighter than the dark one", f"{bright:.0f} and {dark[0]:.0f} of 100")
                    c.need(not s.term.wrong(), "a real terminal would accept every picture command", s.term.wrong()[:2] or "all accepted")
                    art_of[version, layout] = (bright, small_now)
                    rows.append([name, version, layout, f"{bright:.0f}", f"{min(typed):.1f}", f"{low:.1f}"])
        with report.check("themes", f"{id} answers clicks, dragging and scrolling") as c:
            c.term = s
            s.keys("ctrl+u")
            s.type(f"/theme {id} dark centre", enter=True)
            s.run(2.5)
            mouse(c, s)
            clicks(c, shop, id)
    return art_of.get(("dark", "centre"), (0, None))[1]


def light_of(art):
    from look import light
    return float((light(art.reshape(-1, 3)[::7]) ** (1 / 2.2)).mean() * 100)


def readable(s):
    """Contrast of a typed sentence, and of all text of the home screen."""
    every = [r[0] for r in contrasts(s)]
    s.type(SAID)
    s.wait(re.escape(SAID), 15)
    x, y, n = s.find(re.escape(SAID))
    typed = [r[0] for r in contrasts(s, [y], lambda cx, cy, ch: x <= cx < x + n)]
    s.keys("ctrl+u")
    return typed, every


def clicks(c, shop, id):
    """With --reduced-motion the picture stands still, so that all that moves after a click comes from the click."""
    with Term(["--model", "demo", "--reduced-motion"], shop) as s:
        s.wait(HOME_WORDS, 15)
        s.run(3)
        w, h = s.term.size
        s.mouse(35, 4, 4)
        s.run(1.5)
        best = (0, 0)
        for x, y in ((w // 7, h // 5), (w * 6 // 7, h * 4 // 5), (w // 7, h * 4 // 5)):
            box = (x - 9, y - 5, x + 10, y + 6)
            a = s.art()[0]
            s.run(0.6)
            before = s.art()[0]
            calm = apart(a, before, box)
            s.mouse(0, x, y)
            s.mouse(0, x, y, down=False)
            for _ in range(8):
                s.run(0.25)
                now = s.art()[0]
                if apart(now, before, box) > best[0]:
                    best = (apart(now, before, box), calm)
                    shown = s.picture()
        if best[0] > 0:
            c.keep(shown, "click")
        c.need(best[0] > max(0.25, 3 * best[1]), "a click does something at that place",
               f"with the picture held still, it changed there by {best[0]:.1f} of 255, and by {best[1]:.1f} without a click")


def mouse(c, s):
    w, h = s.term.size
    s.mouse(35, 4, 4)  # the pointer comes in, so that the light on the glass is where it stays
    s.run(1.2)
    # Everything the picture showed in the last seconds. Dragging back has to bring some of it again. There are moments when a picture hardly
    # moves, and then nobody can tell, so there are several tries. A drag that does nothing would fail them all.
    x, near = w * 3 // 4, []
    for tries in range(1, 5):
        s.run(1.5)
        past = []
        for _ in range(16):
            s.run(0.15)
            past.append((s.now(), small(s.art()[0])))
        begun = past[-1][0]
        s.mouse(0, x, 3)
        now = pull(s, x, x - 18, 3)
        near = [(apart(now, p), begun - t) for t, p in past]
        d, ago = min(near)
        if ago > 0.4 and d < near[-1][0] * 0.9:
            break
        if tries < 4:
            s.mouse(0, x - 18, 3, down=False)
    c.see(s, "dragged back")
    c.need(ago > 0.4 and d < near[-1][0] * 0.9, "dragging left runs the picture back",
           f"at try {tries} it looks most like {ago:.1f} s before, {d:.2f} apart, and {near[-1][0]:.2f} from where the drag began")
    # Without letting go: far to the right and back again has to end at the very same picture.
    on = pull(s, x - 18, x + 22, 3)
    c.see(s, "dragged on")
    again = pull(s, x + 22, x - 18, 3)
    s.mouse(0, x - 18, 3, down=False)
    c.need(apart(on, now) > 0.3 and apart(again, now) < apart(on, now) / 3, "dragging right runs it on, and back again brings the same picture",
           f"{apart(on, now):.2f} apart at the right, {apart(again, now):.2f} when back")
    s.run(1)
    past = []
    for _ in range(16):
        s.run(0.15)
        past.append((s.now(), small(s.art()[0])))
    begun = s.now()
    for _ in range(3):
        s.mouse(64, w // 4, 4)
        s.run(0.02)
    best = (0, 255)
    for _ in range(6):
        s.run(0.2)
        now = small(s.art()[0])
        d, ago = min((apart(now, p), begun - t) for t, p in past)
        best = max(best, (ago, d))
    c.need(best[0] > 0.3, "the wheel runs it back as well", f"it came to look most like {best[0]:.1f} s before, {best[1]:.2f} apart")
    c.need(HOME_WORDS in s.term.text(), "the prompt is still there and empty")
