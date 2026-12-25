"""A small full screen program to try rwpty on. Type `go` for a stream, ctrl+c to leave, `!` to crash.

SAMPLE=leaky does not clean up, SAMPLE=noisy keeps drawing while idle, SAMPLE=slow answers keys late: the checks must
catch each of these.
"""

import fcntl
import os
import select
import signal
import struct
import sys
import termios
import time
import tty

BAD = os.environ.get("SAMPLE", "")
ON = "\x1b[?1049h\x1b[?25l\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[>1u"
OFF = "\x1b[<u\x1b[?2004l\x1b[?1006l\x1b[?1002l\x1b[?25h\x1b[0m\x1b[?1049l"
fd = sys.stdin.fileno()
old = termios.tcgetattr(fd)
size, typed, began, clicks = (80, 24), "", None, 0


def out(text):
    os.write(1, text.encode())


def leave(code):
    if BAD != "leaky":
        out(OFF)
        termios.tcsetattr(fd, termios.TCSANOW, old)
    os._exit(code)


def measure(*_):
    global size
    rows, cols, _, _ = struct.unpack("HHHH", fcntl.ioctl(1, termios.TIOCGWINSZ, b"\0" * 8))
    size = cols, rows


def draw(now):
    w, h = size
    lines = [" sample  ready" if h > 1 else "", "─" * w]
    if began is not None:
        n = int((now - began) * 60)
        words = "the quick brown fox jumps over the lazy dog ".split()
        text = " ".join(words[i % 9] for i in range(n))
        lines += [" " + text[i:i + max(w - 2, 1)] for i in range(0, len(text), max(w - 2, 1))][-max(h - 5, 1):]
        lines += [" " + "█" * (n % max(w - 2, 1)), " done" if now - began > 6 else " working"]
    lines += [f" clicks {clicks}", f" > {typed}"]
    body = "".join(f"\x1b[{y + 1};1H\x1b[38;2;240;231;216;48;2;18;16;13m{line[:w]:{w}}" for y, line in
                   enumerate((lines + [""] * h)[:h]))
    out(f"\x1b[?2026h{body}\x1b[?2026l")


signal.signal(signal.SIGWINCH, measure)
for s in (signal.SIGTERM, signal.SIGHUP, signal.SIGINT):
    signal.signal(s, lambda n, _: leave(128 + n))
measure()
tty.setraw(fd)
out(ON)
last = None
try:
    while True:
        now = time.monotonic()
        moving = began is not None and now - began < 6.2
        state = (size, typed, clicks, now if moving or BAD == "noisy" else 0)
        if state != last:
            draw(now)
            last = state
        try:
            ready = select.select([fd], [], [], 1 / 60 if moving or BAD == "noisy" else 0.05)[0]
        except InterruptedError:
            continue
        if ready:
            keys = os.read(fd, 1024).decode()
            if BAD == "slow":
                time.sleep(0.08)
            if keys.startswith("\x1b[<"):
                clicks += keys.count("M")
            elif keys in ("\x03", "\x1b[99;5u"):
                leave(0)
            elif keys == "!":
                raise RuntimeError("sample panicked")
            else:
                typed += "".join(k for k in keys if k.isprintable())
                if typed.endswith("go\r") or typed.endswith("go"):
                    typed, began = "", now
except Exception as e:
    if BAD != "leaky":
        out(OFF)
        termios.tcsetattr(fd, termios.TCSANOW, old)
    print(e, end="\r\n", flush=True)
    os._exit(101)
