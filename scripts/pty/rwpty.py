#!/usr/bin/env -S uv run --script
# /// script
# requires-python = ">=3.11"
# dependencies = ["pyte", "pillow", "ptyprocess"]
# ///
"""Drives a full screen terminal program and takes pictures of it.

  rwpty.py play tour.json --out DIR [--gif demo.gif] [--video demo.mp4] [--cast demo.cast] [--bin PATH]
  rwpty.py check checks.json [--only idle,latency] [--json FILE] [--bin PATH]
  rwpty.py shot DIR/name.png --wait TEXT [--size 160x45] -- command ...
  rwpty.py chart FILE.png                  every hand-drawn character, to look at

In a script "{bin}" stands for --bin, by default the newest rewind under target/. The steps are listed at `do`.
--graphics says what the terminal knows of the kitty graphics protocol: shared (as in a kitty window, the default),
direct (as over SSH) or none. --light gives it dark text on a light ground.
"""

import argparse
import json
import re
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
import checks
import graphics
import record
from emulator import Emulator
from render import Renderer
from session import Failure, Session

# Text and background of the terminal itself.
DARK, LIGHT = ("d8d8d8", "101010"), ("2b2a30", "fbfaf7")
ROOT = Path(__file__).resolve().parents[2]


def newest_binary():
    found = [*ROOT.glob("target/*/release/rewind"), *ROOT.glob("target/*/debug/rewind"),
             *ROOT.glob("target/release/rewind"), *ROOT.glob("target/debug/rewind")]
    if not found:
        sys.exit("No rewind binary under target/. Build one, or pass --bin.")
    return str(max(found, key=lambda p: p.stat().st_mtime))


def command(spec, args):
    known = {"{bin}": lambda: args.bin or newest_binary(), "{here}": lambda: str(Path(__file__).resolve().parent),
             "{root}": lambda: str(ROOT), "{python}": lambda: sys.executable}
    return [re.sub("|".join(known), lambda m: known[m[0]](), c) for c in spec["command"]]


def spot(s, where):
    """A place on the screen: [x, y], or a text to find, or {"text": ..., "dx": n, "dy": n}."""
    if isinstance(where, list):
        w, h = s.term.size
        return where[0] % w, where[1] % h
    where = {"text": where} if isinstance(where, str) else where
    hit = s.find(where["text"])
    if not hit:
        raise Failure(f"nothing to click: {where['text']!r} is not on the screen:\n{s.term.text()}")
    return hit[0] + hit[2] // 2 + where.get("dx", 0), hit[1] + where.get("dy", 0)


def terminal(args, renderer=None):
    """What kind of terminal the options ask for."""
    renderer = renderer or Renderer(args.font_size)
    fg, bg = LIGHT if args.light else DARK
    return dict(fg=fg, bg=bg, cell=(renderer.w, renderer.h), graphics="" if args.graphics == "none" else args.graphics)


def do(s, step, shoot=lambda name: None):
    """One of: wait TEXT, gone TEXT, quiet SECONDS, key NAME (times, every), type TEXT (cps), paste TEXT, click PLACE,
    drag [PLACE, PLACE] (seconds), scroll N (at), resize [w, h], signal NAME, exit CODE, restored, file GLOB (has, lacks).
    Any of them may also have: sleep SECONDS, shot NAME, say TEXT, optional, timeout."""
    every, times = step.get("every", 0.08), step.get("times", 1)
    timeout = step.get("timeout", 20)
    if "wait" in step:
        s.wait(step["wait"], timeout)
    elif "gone" in step:
        s.wait(step["gone"], timeout, gone=True)
    elif "quiet" in step:
        s.quiet(step["quiet"], timeout)
    elif "key" in step:
        for _ in range(times):
            s.key(step["key"])
            s.run(every)
    elif "type" in step:
        for c in step["type"]:
            s.write(c)
            s.run(1 / step.get("cps", 28))
    elif "paste" in step:
        on = 2004 in s.term.modes
        s.write(f"\x1b[200~{step['paste']}\x1b[201~" if on else step["paste"])
    elif "click" in step:
        x, y = spot(s, step["click"])
        s.mouse(0, x, y)
        s.mouse(0, x, y, down=False)
    elif "drag" in step:
        (x0, y0), (x1, y1) = (spot(s, p) for p in step["drag"])
        n = max(abs(x1 - x0), abs(y1 - y0), 1)
        s.mouse(0, x0, y0)
        for i in range(1, n + 1):
            s.mouse(32, x0 + round((x1 - x0) * i / n), y0 + round((y1 - y0) * i / n))
            s.run(step.get("seconds", 1) / n)
        s.mouse(0, x1, y1, down=False)
    elif "scroll" in step:
        x, y = spot(s, step.get("at", [s.term.size[0] // 2, s.term.size[1] // 2]))
        for _ in range(abs(step["scroll"])):
            s.mouse(64 if step["scroll"] > 0 else 65, x, y)
            s.run(every)
    elif "resize" in step:
        s.resize(*step["resize"])
    elif "signal" in step:
        s.signal(step["signal"])
    elif "exit" in step:
        code = s.wait_exit(timeout)
        if code != step["exit"]:
            raise Failure(f"left with {code}, not {step['exit']}:\n{s.term.text()}")
    elif "restored" in step:
        if left := s.left_behind():
            raise Failure("left behind: " + ", ".join(left))
    elif "file" in step:
        # Paths are inside the session's own temporary folder.
        found = list(Path(s.home.name).glob(step["file"]))
        if not found:
            raise Failure(f"no file {step['file']}")
        text = found[0].read_text()
        if step.get("has", "") not in text or ("lacks" in step and step["lacks"] in text):
            raise Failure(f"{found[0]} is not as expected:\n{text}")
    elif not {"sleep", "shot", "say"} & step.keys():
        raise Failure(f"no such step: {step}")
    if "sleep" in step:
        s.run(step["sleep"])
    if "shot" in step:
        # Never half a frame.
        for _ in range(50):
            s.drain()
            if 2026 not in s.term.modes:
                break
            s.run(0.01)
        shoot(step["shot"])


def play(args):
    spec = json.loads(Path(args.script).read_text())
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    size = parse_size(args.size) if args.size else tuple(spec.get("size", (160, 45)))
    renderer, failed, shots = Renderer(args.font_size), None, []
    look = terminal(args, renderer)
    if args.gif or args.video:
        graphics.KEPT = {}

    with Session(command(spec, args), size, spec.get("env"), **look) as s:
        def shoot(name):
            # Drawing takes a while, so it waits until the app has left.
            shots.append((name, s.now(), s.term.cells(), record.cursor(s.term), s.term.text(), s.term.shown()))

        for i, step in enumerate(spec["steps"]):
            try:
                if "say" in step:
                    print(f"{s.now():8.1f} s  {step['say']}", flush=True)
                do(s, step, shoot)
            except Failure as e:
                if step.get("optional"):
                    print(f"  skipped step {i} {step}: {str(e).splitlines()[0]}")
                    continue
                failed = f"step {i} {step}: {e}"
                shoot("failed")
                break
        s.drain()
        log = s.log
        if args.cast:
            s.save_cast(args.cast)
        if s.term.wrong():
            failed = failed or f"a terminal would refuse these pictures: {s.term.wrong()[:5]}"
        if missed := sum(g.missed for g in s.term.pictures.values()):
            print(f"{missed} pictures were taken away before they could be read")
        if s.term.unknown:
            print("sequences the emulator does not know:", sorted(set(s.term.unknown))[:10])
    for name, at, cells, cursor, text, pictures in shots:
        renderer.draw(cells, cursor, pictures, look["bg"]).save(out / f"{name}.png")
        (out / f"{name}.txt").write_text(text + "\n")
        print(f"  {at:6.1f} s  {out / name}.png")
    cut = spec.get("record", {})
    # Stop before the app gives the screen back, or the recording ends on an empty shell.
    end = next((at for at, kind, data in log if kind == "out" and b"\x1b[?1049l" in data), None)
    for path in filter(None, (args.gif, args.video)):
        n = record.save(path, log, fps=args.fps or (25 if path.endswith(".gif") else 50), size=args.font_size,
                        fg=look["fg"], bg=look["bg"], graphics=look["graphics"],
                        width=args.width, end=end and end - 0.04, longest=cut.get("longest"), start=cut.get("start", 0))
        print(f"{path}: {n} frames, {Path(path).stat().st_size / 1e6:.1f} MB")
    if failed:
        sys.exit("FAILED " + failed)


def shot(args):
    size = parse_size(args.size or "160x45")
    renderer = Renderer(args.font_size)
    with Session([args.bin or newest_binary() if c == "{bin}" else c for c in args.command], size, **terminal(args, renderer)) as s:
        if args.wait:
            s.wait(args.wait)
        s.run(args.after)
        record.draw(s.term, renderer).save(args.file)


def chart(args):
    term = Emulator(80, 21)
    rows = []
    for start, end in ((0x2500, 0x2580), (0x2580, 0x25A0), (0x2800, 0x2900)):
        chars = [chr(c) for c in range(start, end)]
        rows += ["".join(c + " " for c in chars[i:i + 32]) for i in range(0, len(chars), 32)]
    rows += ["", "╭────┬────╮ ┏━━━━┳━━━━┓ ╔════╦════╗ ┌─┲━┓ ╒══╕ ╓──╖ ╱╲ ▛▀▀▜ ▖▗ ░▒▓█",
             "│ ab │ cd │ ┃ ab ┃ cd ┃ ║ ab ║ cd ║ ├─╊━┫ ╞══╡ ╟──╢ ╲╱ ▌▚▞▐ ▘▝ ▁▂▃▄▅▆▇█",
             "├────┼────┤ ┣━━━━╋━━━━┫ ╠════╬════╣ └─┺━┛ ╘══╛ ╙──╜ ╳  ▙▄▄▟    ▏▎▍▌▋▊▉█",
             "╰────┴────╯ ┗━━━━┻━━━━┛ ╚════╩════╝ ┄┄┄ ┈┈┈ ╌╌╌ ┅┅┅ \U0001FB00\U0001FB14\U0001FB2D ●○◂▸◆ 日本",
             "\x1b[38;2;255;79;28mtrue\x1b[0m \x1b[38;5;208mindexed\x1b[0m \x1b[31mred\x1b[0m \x1b[1mbold\x1b[0m "
             "\x1b[2mdim\x1b[22m \x1b[3mitalic\x1b[0m \x1b[4munder\x1b[0m \x1b[7mreverse\x1b[0m \x1b[9mstrike\x1b[0m"]
    term.feed("\r\n".join(rows).encode())
    record.draw(term, Renderer(args.font_size)).save(args.file)


def parse_size(text):
    w, h = re.fullmatch(r"(\d+)x(\d+)", text).groups()
    return int(w), int(h)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(required=True)

    def add(name, run):
        q = sub.add_parser(name)
        q.set_defaults(run=run)
        q.add_argument("--font-size", type=int, default=20)
        q.add_argument("--size", help="columns x rows, such as 160x45")
        q.add_argument("--bin")
        q.add_argument("--graphics", choices=("shared", "direct", "none"), default="shared")
        q.add_argument("--light", action="store_true")
        return q

    q = add("play", play)
    q.add_argument("script")
    q.add_argument("--out", default="target/pty")
    q.add_argument("--width", type=int, help="scale recordings down to this many pixels")
    q.add_argument("--fps", type=int, help="by default 25 for a GIF and 50 for a video")
    for name in ("--gif", "--video", "--cast"):
        q.add_argument(name)
    q = add("check", lambda a: checks.main(a, command, do, terminal(a)))
    q.add_argument("script")
    q.add_argument("--only", help="comma separated")
    q.add_argument("--json")
    q = add("shot", shot)
    q.add_argument("file")
    q.add_argument("--wait")
    q.add_argument("--after", type=float, default=0.5)
    q.add_argument("command", nargs="+")
    add("chart", chart).add_argument("file")
    args = p.parse_args()
    try:
        args.run(args)
    except Failure as e:
        sys.exit(f"FAILED {e}")


if __name__ == "__main__":
    main()
