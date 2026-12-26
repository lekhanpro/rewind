"""A program running in a pseudo-terminal: keys and mouse in, timed output and a screen out."""

import fcntl
import json
import os
import re
import select
import signal
import struct
import sys
import tempfile
import termios
import threading
import time
from pathlib import Path

import ptyprocess

from emulator import Emulator

# The reader stamps output with the time it came in, so it must not wait long for the thread that draws.
sys.setswitchinterval(0.0005)

KEYS = {
    "enter": "\r", "tab": "\t", "shift+tab": "\x1b[Z", "esc": "\x1b", "backspace": "\x7f", "space": " ",
    "up": "\x1b[A", "down": "\x1b[B", "right": "\x1b[C", "left": "\x1b[D", "home": "\x1b[H", "end": "\x1b[F",
    "pageup": "\x1b[5~", "pagedown": "\x1b[6~", "delete": "\x1b[3~", "insert": "\x1b[2~",
}
# Left out on purpose: provider keys, and anything else that could make the app do more than the test asked for.
KEEP = ("PATH", "HOME", "LANG", "LC_ALL", "USER", "SHELL")
MODS = {"shift": 1, "alt": 2, "ctrl": 4}


def key_bytes(name, kitty=0):
    if len(name) == 1:
        return name
    *mods, key = name.split("+") if not name.endswith("++") else (name[:-2].split("+") + ["+"])
    bits = sum(MODS[m] for m in mods)
    if not mods and not (kitty & 1 and key == "esc"):
        return KEYS[key]
    if name == "shift+tab" and not kitty & 1:
        return KEYS[name]
    seq = KEYS.get(key, "")
    if len(seq) >= 3:
        if seq[-1] == "~":
            return f"{seq[:-1]};{bits + 1}~"
        return f"\x1b[1;{bits + 1}{seq[-1]}"
    code = ord(seq or key)
    if kitty & 1:
        return f"\x1b[{code};{bits + 1}u" if bits else f"\x1b[{code}u"
    char = seq or key
    if bits & 4 and char.isalpha():
        char = chr(ord(char.lower()) & 0x1F)
    return ("\x1b" if bits & 2 else "") + char


class Session:
    def __init__(self, command, size=(160, 45), env=None, cwd=None, fg="d8d8d8", bg="101010", cell=(12, 24), graphics=""):
        self.home = tempfile.TemporaryDirectory(prefix="rwpty-", ignore_cleanup_errors=True)
        root = Path(self.home.name)
        for d in ("work", "data", "config", "state", "cache", "tmp"):
            (root / d).mkdir()
        full = {k: os.environ[k] for k in KEEP if k in os.environ}
        full |= {
            "TERM": "xterm-256color", "COLORTERM": "truecolor", "LANG": full.get("LANG", "C.UTF-8"),
            "XDG_DATA_HOME": f"{root}/data", "XDG_CONFIG_HOME": f"{root}/config",
            "XDG_STATE_HOME": f"{root}/state", "XDG_CACHE_HOME": f"{root}/cache", "TMPDIR": f"{root}/tmp",
        }
        full |= env or {}
        self.term = Emulator(*size, fg=fg, bg=bg, cell=cell, graphics=graphics)
        # The first use of the parser is slow, and the program should not have to wait for it.
        Emulator(9, 9).feed(b"\x1b[1;2H\x1b[0;1;38;2;1;2;3mwarm\x1b[0m\x1b]11;?\x1b\\\x1b[?2026h\x1b[c\x1b[2J")
        self.log = [(0.0, "size", size)]  # everything that happened, for recordings
        self.inbox, self.lock = [], threading.Condition()
        self.closed, self.ended = False, 0.0
        self.start = time.perf_counter()
        self.proc = ptyprocess.PtyProcess.spawn(command, cwd=cwd or f"{root}/work", env=full, dimensions=size[::-1])
        self.pid = self.proc.pid
        self.tell_size(*size)
        self.before = termios.tcgetattr(self.proc.fd)
        threading.Thread(target=self.read, daemon=True).start()

    def now(self):
        return time.perf_counter() - self.start

    def read(self):
        while True:
            try:
                data = os.read(self.proc.fd, 1 << 16)
            except OSError:
                data = b""
            with self.lock:
                if data:
                    self.inbox.append((self.now(), data))
                else:
                    self.closed, self.ended = True, self.now()
                self.lock.notify()
            if not data:
                return

    def next(self, timeout):
        """Applies the next piece of output to the screen and returns it as (time, bytes), or None."""
        with self.lock:
            if not self.inbox and not self.closed:
                self.lock.wait(timeout)
            if not self.inbox:
                return None
            at, data = self.inbox.pop(0)
        self.log.append((at, "out", data))
        answer = self.term.feed(data)
        if answer:
            self.write(answer, note=False)
        return at, data

    def drain(self):
        while self.next(0):
            pass

    def run(self, seconds):
        end = self.now() + seconds
        got = []
        while (left := end - self.now()) > 0:
            if chunk := self.next(left):
                got.append(chunk)
            elif self.closed:
                break
        return got

    def write(self, data, note=True):
        if isinstance(data, str):
            data = data.encode()
        if note:
            self.log.append((self.now(), "in", data))
        try:
            while data:
                select.select([], [self.proc.fd], [], 1)
                data = data[os.write(self.proc.fd, data):]
        except OSError:
            pass  # it has left; the reader notices

    def key(self, name):
        self.write(key_bytes(name, self.term.keyboard[-1] if self.term.keyboard else 0))

    def mouse(self, button, x, y, down=True):
        if not self.term.modes & {1000, 1002, 1003}:
            raise Failure("the app has not asked for mouse events")
        self.write(f"\x1b[<{button};{x + 1};{y + 1}{'M' if down else 'm'}")

    def resize(self, cols, rows):
        self.drain()
        self.log.append((self.now(), "size", (cols, rows)))
        self.term.resize(cols, rows)
        self.tell_size(cols, rows)

    def tell_size(self, cols, rows):
        """In characters and in pixels, as terminals do."""
        w, h = self.term.cell
        fcntl.ioctl(self.proc.fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, cols * w, rows * h))

    def find(self, pattern):
        """Where a text is on the screen: (x, y, length)."""
        for y, line in enumerate(self.term.lines()):
            if m := re.search(pattern, line):
                return m.start(), y, len(m[0])

    def wait(self, pattern, timeout=20, gone=False):
        """Until the pattern is on the screen (or gone). Returns when the output that did it came in."""
        end, at = self.now() + timeout, self.now()
        while bool(re.search(pattern, self.term.text(), re.M)) == gone:
            chunk = self.next(max(0, min(1, end - self.now())))
            if chunk:
                at = chunk[0]
            elif self.closed or self.now() >= end:
                what = "still shows" if gone else "never showed"
                why = "the app left" if self.closed else f"{timeout} s passed"
                raise Failure(f"screen {what} {pattern!r} ({why}):\n{self.term.text()}")
        return at

    def quiet(self, seconds=0.3, timeout=20):
        """Until nothing was written for a while."""
        end = self.now() + timeout
        while self.now() < end:
            if not self.next(seconds):
                return
        raise Failure(f"output never paused for {seconds} s")

    def wait_exit(self, timeout=5):
        end = self.now() + timeout
        while self.proc.isalive():
            if self.now() > end:
                raise Failure(f"still running {timeout} s after it should have left")
            self.next(0.02)
        self.run(0.05)
        self.drain()
        return self.proc.exitstatus if self.proc.signalstatus is None else -self.proc.signalstatus

    def left_behind(self):
        out = self.term.left_behind()
        try:
            if termios.tcgetattr(self.proc.fd)[:4] != self.before[:4]:
                out.append("raw mode")
        except termios.error:
            out.append("unknown terminal settings")
        out += sorted(f"shared memory {p.name}" for p in Path("/dev/shm").glob(f"rw-*{self.pid}*"))
        return out

    def usage(self):
        """CPU seconds and resident megabytes so far, of the app itself."""
        stat = Path(f"/proc/{self.pid}/stat").read_text().rsplit(")", 1)[1].split()
        rss = int(re.search(r"VmRSS:\s+(\d+)", Path(f"/proc/{self.pid}/status").read_text())[1])
        return (int(stat[11]) + int(stat[12])) / os.sysconf("SC_CLK_TCK"), rss / 1024

    def signal(self, name):
        os.kill(self.pid, getattr(signal, "SIG" + name))

    def close(self):
        if self.proc.isalive():
            self.proc.terminate(force=True)
        self.home.cleanup()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def save_cast(self, path):
        """asciinema format, version 2."""
        import codecs
        decode = codecs.getincrementaldecoder("utf-8")("replace").decode
        (_, _, (w, h)), *rest = self.log
        with open(path, "w") as f:
            print(json.dumps({"version": 2, "width": w, "height": h}), file=f)
            for at, kind, data in rest:
                if kind == "out":
                    print(json.dumps([round(at, 4), "o", decode(data)]), file=f)
                elif kind == "size":
                    print(json.dumps([round(at, 4), "r", f"{data[0]}x{data[1]}"]), file=f)


class Failure(Exception):
    pass
