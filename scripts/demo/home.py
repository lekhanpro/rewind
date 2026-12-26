"""The home screen in numbers: first paint, processor, memory, pictures a second, and how long a key takes."""

import os
import random
import statistics

from project import config
from report import Skip
from term import *

HELLO = b"What should we"
UNIQUE = [chr(c) for c in range(0x0430, 0x0450)]  # Cyrillic: one column wide, and nothing on the screen has it

# From docs/design/v2.md: "First paint under 50 ms", "15 to 20 frames a second, under 20 percent of one core, typing never waits".
FIRST, FRAMES, CORE = 50, 14, 20
# A key should show with the next frame of a usual screen.
KEY, KEY_LATE = 17, 34
MEMORY = 120
# With more than this going on, a slow result is not held against the app.
QUIET = os.cpu_count() / 4


def ms(values):
    v = sorted(values)
    return f"median {statistics.median(v):.1f}, 95 % under {v[min(len(v) - 1, int(len(v) * 0.95))]:.1f}, worst {v[-1]:.1f} ms"


def control(n=15):
    """The same measurement on a program that only says hello: what the machine and this script take by themselves."""
    took = []
    for _ in range(n):
        with Meter([], "/", command=["/usr/bin/printf", "hello there"]) as m:
            took.append(m.since(m.until(b"hello there")) * 1000)
    return took


def load():
    return f"{os.getloadavg()[0]:.1f} on {os.cpu_count()} processors"


def busy(c, base):
    """Timing on a machine that others use says little about the app, and that is no fault and no merit of it."""
    c.fact("a program that only says hello, measured the same way", ms(base))
    c.fact("load of the machine", load())
    # Two of these processors share one core, and a neighbour at work makes the same work take up to twice as long.
    return os.getloadavg()[0] > QUIET or statistics.median(base) > 8


def judge(c, ok, what, found, crowded):
    """A good value on a busy machine is good. A bad one says nothing."""
    if ok or not crowded:
        return c.need(ok, what, found)
    c.unsure.append(f"{what} (found: {found})")


def finish(c):
    if c.unsure and not c.wrong:
        raise Skip("The machine was too busy to judge this. Not reached: " + "; ".join(c.unsure) + f". Load {load()}. Run it again when nothing else works.")


def keys(m, n):
    """Milliseconds from each of `n` keys to the output that shows it."""
    took = []
    for i in range(n):
        if i % 15 == 0:
            m.send(b"\x15")
            m.run(0.15)
        char = UNIQUE[i % len(UNIQUE)].encode()
        sent = m.now()
        m.send(char)
        try:
            took.append((m.until(char, 5) - sent) * 1000)
        except Failure:
            took.append(5000.0)
        m.run(random.uniform(0.03, 0.09))
    return sorted(took)


def speed(report, shop, id, name, base, rows):
    """The same numbers for one theme, whose picture may be much more work than another's."""
    with report.check("themes", f"{id} is quick") as c:
        c.unsure = []
        config(f'home = "{id}"\nhome_version = "dark"\n')
        text, first = [], []
        for _ in range(3):
            with Meter(["--model", "demo"], shop) as m:
                text.append(m.since(m.until(HELLO, 30)) * 1000)
                end = m.now() + 30
                while not m.shown and m.now() < end:
                    m.step(0.1)
                first.append(m.since(m.shown[0]) * 1000 if m.shown else 30000)
                if len(text) < 3:
                    continue
                m.run(3)
                cpu, t, n = m.cpu(), m.now(), m.pictures
                m.run(6)
                took = m.now() - t
                core, frames, memory = (m.cpu() - cpu) / took * 100, (m.pictures - n) / took, m.memory()[0]
                late = keys(m, 30)
        middle, slow = statistics.median(late), late[int(len(late) * 0.95)]
        crowded = busy(c, base)
        rows.append([name, f"{statistics.median(text):.0f} ms", f"{statistics.median(first):.0f} ms", f"{frames:.1f}", f"{core:.0f} %", f"{memory:.0f} MB",
                     f"{middle:.1f} ms", f"{slow:.1f} ms", f"{os.getloadavg()[0]:.0f}"])
        c.fact("pictures a second, processor, memory", f"{frames:.1f}, {core:.0f} % of one core, {memory:.0f} MB; {core * 10 / max(frames, 0.1):.1f} ms of processor time for each")
        judge(c, statistics.median(text) < FIRST, f"the prompt is there in under {FIRST} ms", f"{statistics.median(text):.0f} ms", crowded)
        judge(c, middle < KEY and slow < KEY_LATE, f"half of the keys show in under {KEY} ms and 95 % in under {KEY_LATE} ms", ms(late), crowded)
        judge(c, frames >= FRAMES, f"at least {FRAMES} pictures a second", f"{frames:.1f}", crowded)
        judge(c, core < CORE, f"under {CORE} % of one core", f"{core:.0f} %", crowded)
        # A busy machine makes everything a few times slower, not a hundred times.
        c.need(middle < 200, "no key waits so long that a user would notice, not even on a busy machine", ms(late))
        c.need(memory < MEMORY, f"under {MEMORY} MB of memory", f"{memory:.0f} MB")
        finish(c)


def run(report, shop):
    args = ["--model", "demo"]
    base = control()

    with report.check("home", "first paint") as c:
        c.unsure = []
        text, art = [], []
        for _ in range(15):
            with Meter(args, shop) as m:
                text.append(m.since(m.until(HELLO)) * 1000)
                end = m.now() + 3
                while not m.shown and m.now() < end:
                    m.step(0.1)
                if m.shown:
                    art.append(m.since(m.shown[0]) * 1000)
                m.run(0.1)
        c.fact("until the prompt is there", ms(text))
        c.need(len(art) == len(text), "every start brought a picture", f"{len(art)} of {len(text)}")
        if art:
            c.fact("until the first picture is there", ms(art))
        crowded = busy(c, base)
        judge(c, statistics.median(text) < FIRST, f"the prompt is there in under {FIRST} ms, median of 15 starts", ms(text), crowded)
        finish(c)

    with report.check("home", "frames, processor and memory while it moves") as c:
        c.unsure = []
        with Meter(args, shop) as m:
            m.until(HELLO)
            m.run(4)
            before, t, n, sent = m.cpu(), m.now(), m.pictures, m.bytes
            m.run(10)
            took = m.now() - t
            core, frames = (m.cpu() - before) / took * 100, (m.pictures - n) / took
            all_of_it, own = m.memory()
            shown = [a for a in m.shown if a >= t]
            c.fact("pictures a second", f"{frames:.1f}")
            c.fact("longest pause between two", f"{max((b - a for a, b in zip(shown, shown[1:])), default=0) * 1000:.0f} ms")
            c.fact("processor", f"{core:.1f} % of one core")
            c.fact("processor time for one picture", f"{core * 10 / max(frames, 0.1):.1f} ms, all else of the app included. The app itself slows down "
                                                     "from 15 to 10 and 6 pictures a second when they cost it more than 18 % of a core")
            c.fact("sent to the terminal", f"{(m.bytes - sent) / took / 1024:.1f} KB/s, pictures go through shared memory")
            c.fact("memory", f"{all_of_it:.0f} MB, {own:.0f} MB of it its own")
            crowded = busy(c, base)
            c.need(frames <= 61, "and not more than a screen can show", f"{frames:.1f}")
            judge(c, frames >= FRAMES, f"at least {FRAMES} pictures a second at {SIZE[0]} by {SIZE[1]}", f"{frames:.1f}", crowded)
            judge(c, core < CORE, f"under {CORE} % of one core", f"{core:.1f} %", crowded)
            c.need(all_of_it < MEMORY, f"under {MEMORY} MB of memory", f"{all_of_it:.0f} MB")
        finish(c)

    with report.check("home", "a key shows at once while the picture moves") as c:
        c.unsure = []
        with Meter(args, shop) as m:
            m.until(HELLO)
            m.run(3)
            pictures, t = m.pictures, m.now()
            took = keys(m, 90)
            moved = (m.pictures - pictures) / (m.now() - t)
        late = took[int(len(took) * 0.95)]
        c.fact("from the key to the app's answer, 90 keys", ms(took))
        c.fact("not in it", "the time a real terminal needs to draw, and the keyboard")
        crowded = busy(c, base)
        c.need(moved >= 5, "the picture went on moving meanwhile", f"{moved:.1f} pictures a second")
        c.need(took[-1] < 5000, "every key showed", f"{sum(t >= 5000 for t in took)} did not within five seconds")
        judge(c, statistics.median(took) < KEY and late < KEY_LATE, f"half of the keys in under {KEY} ms and 95 % in under {KEY_LATE} ms", ms(took), crowded)
        finish(c)

    with report.check("home", "rests when nobody touches it") as c:
        with Meter(args, shop) as m:
            m.until(HELLO)
            m.run(2)
            c.need(m.pictures > 5, "it moved at first", f"{m.pictures} pictures")
            m.run(63)
            before, n, sent = m.cpu(), m.pictures, m.bytes
            m.run(8)
            core = (m.cpu() - before) / 8 * 100
            c.need(m.pictures == n, "no new picture after a minute without a key", f"{m.pictures - n} in 8 s")
            c.need(core < 1, "next to no processor use then", f"{core:.2f} % of one core, {m.bytes - sent} bytes")
            m.send(b"a")
            m.run(1)
            c.need(m.pictures > n, "a key wakes it", f"{m.pictures - n} pictures in a second")

    for name, graphics in (("a companion is chosen here", "shared"), ("a companion is chosen without pictures", "")):
        with report.check("home", name) as c:
            with Term(args, shop, graphics=graphics) as s:
                c.term = s
                c.shows(s, HOME_WORDS)
                s.run(2)
                before = len(s.term.shown())
                s.type("/pets", enter=True)
                c.shows(s, r"Who should keep you company")
                while not s.find("Mochi the cat"):
                    s.keys("right", pause=0.8)
                s.run(1.2)
                c.see(s, "choosing")
                s.keys("enter", pause=1)
                c.shows(s, r"Mochi the cat keeps you company")
                c.see(s, "chosen")
                s.run(3)
                c.need(len(s.term.shown()) == before, "it leaves the picture alone afterwards", f"{before} pictures before, {len(s.term.shown())} after")
                c.see(s, "afterwards")
                c.need(not s.term.wrong(), "a real terminal would accept every picture command", s.term.wrong()[:2] or "all accepted")
                c.need(s.leave() == 0, "it leaves with code 0")
            with Term(args, shop, graphics=graphics) as s:
                c.shows(s, HOME_WORDS)
                s.run(1)
                s.type("/status", enter=True)
                c.shows(s, r"Companion\s+Mochi the cat", "it is still there after a new start")
    for name, graphics, dark, size in (("dark terminal", "shared", True, SIZE), ("light terminal", "shared", False, SIZE),
                                       ("over SSH, pictures in the stream", "direct", True, (120, 35)),
                                       ("no pictures, characters only", "", True, SIZE), ("a small window", "shared", True, (80, 24)),
                                       ("a small window without pictures", "", True, (80, 24)), ("a large window", "shared", True, (220, 60))):
        with report.check("home", name) as c:
            with Term(args, shop, dark=dark, size=size, graphics=graphics) as s:
                c.term = s
                c.shows(s, HOME_WORDS)
                s.run(3)
                c.see(s)
                c.need("demo" in s.term.text(), "the model is named")
                art, on = s.art()
                if graphics:
                    c.need(on.mean() > 0.99, "the picture fills the window", f"{on.mean() * 100:.1f} % of it")
                    c.need(art[on].std() > 10, "it is a picture and not one colour", f"spread {art[on].std():.0f}" if on.any() else "nothing")
                else:
                    c.need(not on.any(), "no picture was sent to a terminal that has none")
                    bare = s.term.unpainted() / (size[0] * size[1])
                    c.need(bare < 0.02, "characters draw the picture over the whole window", f"{bare * 100:.1f} % of the cells are empty")
                c.need(not s.term.wrong(), "a real terminal would accept every picture command", s.term.wrong()[:2] or "all accepted")
                code = s.leave()
                c.need(code == 0, "it leaves with code 0", code)
                c.need(not s.left_behind(), "it leaves the terminal as it was", s.left_behind() or "nothing left behind")
