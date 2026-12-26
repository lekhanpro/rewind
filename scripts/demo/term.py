"""The app in a pseudo terminal: `Term` keeps its screen, for looking at; `Meter` only listens, for timing."""

import fcntl
import os
import re
import select
import signal
import struct
import subprocess
import termios
import time
import types
from pathlib import Path

import numpy as np
import record
import session
from render import Renderer
from session import Failure, Session, key_bytes

BIN = "/opt/rewind/rewind"
RENDER = Renderer(16)
CELL = (RENDER.w, RENDER.h)
SIZE = (160, 45)
GROUND = {True: ("d8d8d8", "101010"), False: ("2b2a30", "fbfaf7")}  # text and background of a dark and a light terminal
STAMP = "/tmp/stamp"
HOME_WORDS = r"What should we change"


class Pty:
    """Starts a program at the pace a shell would: Python's own fork copies all its pages first, which takes much longer. The small shell in
    between makes the terminal its own and notes the time right before the program begins."""

    START = 'exec 0<>"$1" 1>&0 2>&0; shift; printf %s "$EPOCHREALTIME" >"$1"; shift; exec "$@"'

    @classmethod
    def spawn(cls, command, cwd=None, env=None, dimensions=(24, 80)):
        p = cls()
        p.fd, inner = os.openpty()
        fcntl.ioctl(inner, termios.TIOCSWINSZ, struct.pack("HHHH", *dimensions, dimensions[1] * CELL[0], dimensions[0] * CELL[1]))
        # Kept open, or the first read could find nobody at the other end.
        p.inner = inner
        Path(STAMP).unlink(missing_ok=True)
        p.proc = subprocess.Popen(["/usr/bin/bash", "--norc", "-c", cls.START, "start", os.ttyname(inner), STAMP, *command],
                                  cwd=cwd, env=env, start_new_session=True, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                  stderr=subprocess.DEVNULL)
        p.pid = p.proc.pid
        return p

    def release(self):
        if self.inner is not None:
            os.close(self.inner)
            self.inner = None

    def isalive(self):
        return self.proc.poll() is None

    @property
    def exitstatus(self):
        code = self.proc.returncode
        return code if code is not None and code >= 0 else None

    @property
    def signalstatus(self):
        code = self.proc.returncode
        return -code if code is not None and code < 0 else None

    def terminate(self, force=False):
        self.proc.kill()
        self.proc.wait()


session.ptyprocess = types.SimpleNamespace(PtyProcess=Pty)


def environment(home, **more):
    """What the app is told. Nothing comes from outside."""
    return {"HOME": str(home), "USER": "sam", "SHELL": "/bin/sh", "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "TERM": "xterm-kitty",
            "COLORTERM": "truecolor", "XDG_DATA_HOME": f"{home}/.local/share", "XDG_CONFIG_HOME": f"{home}/.config",
            "XDG_STATE_HOME": f"{home}/.local/state", "XDG_CACHE_HOME": f"{home}/.cache", "TMPDIR": "/tmp"} | more


class Term(Session):
    def __init__(self, args, cwd, home="/home/sam", dark=True, size=SIZE, graphics="shared", env=None):
        fg, bg = GROUND[dark]
        super().__init__([BIN, *args], size, environment(home, **(env or {})), str(cwd), fg, bg, CELL, graphics)

    def read(self):
        # The terminal belongs to the app once it has said something.
        select.select([self.proc.fd], [], [], 10)
        self.proc.release()
        super().read()

    def settle(self):
        """Never half a frame."""
        for _ in range(200):
            self.drain()
            if 2026 not in self.term.modes:
                return
            self.run(0.005)

    def picture(self):
        """What the terminal shows now."""
        self.settle()
        return record.draw(self.term, RENDER).copy()

    def art(self):
        """Only the pictures, without any text: rows of pixels, three numbers each, and which of them a picture covers."""
        self.settle()
        w, h = self.term.size[0] * CELL[0], self.term.size[1] * CELL[1]
        out, on = np.zeros((h, w, 3), np.int16), np.zeros((h, w), bool)
        for _, x, y, im in self.term.shown():
            a = np.asarray(im).astype(np.int16)
            x0, y0 = max(x, 0), max(y, 0)
            a = a[y0 - y:h - y, x0 - x:w - x]
            if a.size:
                seen = a[..., 3] > 127
                part = out[y0:y0 + a.shape[0], x0:x0 + a.shape[1]]
                part[seen] = a[..., :3][seen]
                on[y0:y0 + a.shape[0], x0:x0 + a.shape[1]] |= seen
        return out, on

    def type(self, text, enter=False, pause=0.12):
        """At the speed of a quick typist, so that it counts as typing and not as a paste. A command goes to the composer, so a page that lies
        over it is closed first."""
        if text[:1] in "/#":
            self.close_pages()
        for c in text:
            self.write(c)
            self.run(0.006)
        self.run(pause)
        if enter:
            self.key("enter")
            self.run(0.05)

    def send(self, text, patience=40):
        """Types a prompt and sends it. Right after the start the app may answer that the session is still opening; then again, as a user
        would. Returns how many seconds that took."""
        self.close_pages()
        self.type(text)
        first = text.split("\n")[0][:24]
        began = self.now()
        while self.now() - began < patience:
            # Everything typed has to be there, or enter would come too early on a busy machine.
            self.wait(re.escape(first), 20)
            self.key("enter")
            end = self.now() + 4
            while self.now() < end:
                self.run(0.1)
                if first not in self.term.lines()[self.term.screen.cursor.y]:
                    return self.now() - began - 0.1
                if self.find("Still opening the session"):
                    self.run(0.4)
                    break
        raise Failure(f"enter did not send the prompt within {patience} s")

    def answer(self, yes=True):
        """Answers the question on the screen. Keys right after it came or right after typing do not count, by design, so it waits first.
        A number marks an answer and enter gives it; in builds before 26 December a letter was enough."""
        self.run(1.1)
        if not self.find("enter +answer|or a number to choose"):
            return self.keys("y" if yes else "n")
        self.keys(*(["1", "enter"] if yes else ["esc"]), pause=0.25)

    def approve(self, seen=lambda s: None, patience=15):
        """Says yes to every question that comes before the first session. Returns what each of them showed."""
        out, question = [], r"Yes, now and in the future"
        while True:
            self.wait(question + "|" + HOME_WORDS, patience)
            if not self.find(question):
                return out
            # They take no key in their first moments, so that none meant for something else counts.
            self.run(0.8)
            out.append(self.term.text())
            seen(self)
            self.answer()
            end = self.now() + 5
            while self.now() < end and self.term.text() == out[-1]:
                self.run(0.05)

    def keys(self, *names, pause=0.08):
        for n in names:
            self.key(n)
            self.run(pause)

    def clear(self):
        """Nothing open and nothing typed."""
        self.close_pages()
        self.keys("esc", pause=0.2)
        if self.find("esc again goes back in time"):
            # A second one would, so it has to be forgotten first.
            self.run(1.6)
        self.keys("ctrl+u", pause=0.1)

    def close_pages(self):
        """A page over everything else says at the bottom how to leave it, and may have a page inside."""
        # Its last line may come a moment after the rest.
        self.run(0.35)
        for _ in range(5):
            if not re.search(r"\besc (back|do nothing|close)\b", self.tail(2)):
                return
            self.keys("esc", pause=0.4)

    def tail(self, n=16):
        lines = [line.rstrip() for line in self.term.lines()]
        while lines and not lines[-1]:
            lines.pop()
        return "\n".join(lines[-n:])

    def leave(self):
        self.keys("ctrl+c", "ctrl+c", pause=0.1)
        return self.wait_exit(8)


QUERY = re.compile(rb"\x1b_G([^;\x1b]*a=q[^;\x1b]*);([^\x1b]*)\x1b\\|\x1b\](1[01]);\?(?:\x1b\\|\x07)|\x1b\[(16|14|18)t|\x1b\[(\?u)|\x1b\[(0?c)"
                   rb"|\x1b\[(>0?q)")
FRAME = b"\x1b[?2026l"
STRIP_OR_FRAME = re.compile(rb"\x1b_G([^;\x1b]*t=s[^;\x1b]*);([A-Za-z0-9+/=]+)\x1b\\|\x1b\[\?2026l")
ESCAPES = re.compile(rb"\x1b_.*?\x1b\\|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b\[[0-?]*[ -/]*[@-~]|\x1b[ -/]*[0-~]", re.S)


class Meter:
    """Reads as fast as a good terminal does, answers questions at once, takes every picture, and understands nothing else. Times are in
    seconds from the moment the app was started."""

    def __init__(self, args, cwd, home="/home/sam", size=SIZE, graphics="shared", command=None):
        self.size, self.graphics = size, graphics
        self.p = Pty.spawn(command or [BIN, *args], str(cwd), environment(home), size[::-1])
        self.pid, self.fd = self.p.pid, self.p.fd
        self.offset, self.started = time.time() - time.perf_counter(), None
        self.rest, self.pictures, self.strips, self.bytes = b"", 0, 0, 0
        self.marks, self.shown = [], []  # when a frame ended, when a picture came

    def now(self):
        return time.perf_counter()

    def since(self, at):
        """Seconds from the app's start to `at`."""
        if self.started is None:
            self.started = float(Path(STAMP).read_text()) - self.offset
        return at - self.started

    def step(self, timeout):
        """The next output as (time, bytes), or None."""
        if not select.select([self.fd], [], [], max(timeout, 0))[0]:
            return None
        try:
            data = os.read(self.fd, 1 << 20)
        except OSError:
            return None
        at = self.now()
        self.p.release()
        self.bytes += len(data)
        buf = self.rest + data
        # What is not complete yet waits for the next piece.
        cut = buf.rfind(b"\x1b")
        tail = buf[cut:] if cut >= 0 and not ESCAPES.match(buf[cut:]) else b""
        start = buf.rfind(b"\x1b_G")
        if start >= 0 and buf.find(b"\x1b\\", start) < 0:
            tail = buf[start:]
        whole, self.rest = buf[:len(buf) - len(tail)], tail
        for m in QUERY.finditer(whole):
            self.answer(m)
        # A new picture comes in strips, only those that changed. Together they are one, shown at the end of the update they came in.
        for m in STRIP_OR_FRAME.finditer(whole):
            if m[0] == FRAME:
                self.marks.append(at)
                if self.strips:
                    self.pictures += 1
                    self.shown.append(at)
                    self.strips = 0
            elif b"a=q" not in m[1]:
                self.strips += 1
                self.take(m[2])
        return at, whole

    def take(self, name):
        import base64
        try:
            os.unlink("/dev/shm/" + base64.b64decode(name).decode().lstrip("/"))
        except OSError:
            pass

    def answer(self, m):
        w, h = CELL
        if m[1] is not None:
            keys = dict(k.split(b"=", 1) for k in m[1].split(b",") if b"=" in k)
            shared = keys.get(b"t") == b"s"
            if shared:
                self.take(m[2])
            if self.graphics and (self.graphics == "shared" or not shared):
                self.send(b"\x1b_Gi=" + keys.get(b"i", b"0") + b";OK\x1b\\")
        elif m[3]:
            self.send(b"\x1b]" + m[3] + (b";rgb:d8d8/d8d8/d8d8" if m[3] == b"10" else b";rgb:1010/1010/1010") + b"\x1b\\")
        elif m[4]:
            cols, rows = self.size
            self.send({b"16": f"\x1b[6;{h};{w}t", b"14": f"\x1b[4;{rows * h};{cols * w}t", b"18": f"\x1b[8;{rows};{cols}t"}[m[4]].encode())
        elif m[5]:
            self.send(b"\x1b[?0u")
        elif m[6]:
            self.send(b"\x1b[?62;22c")
        elif m[7]:
            self.send(b"\x1bP>|kitty(0.45.0)\x1b\\")

    def send(self, data):
        os.write(self.fd, data)

    def key(self, name):
        self.send(key_bytes(name).encode())

    def run(self, seconds):
        end, out = self.now() + seconds, []
        while (left := end - self.now()) > 0:
            if got := self.step(left):
                out.append(got)
            elif not self.p.isalive():
                break
        return out

    def until(self, what, timeout=10):
        """When the output holding `what` came in, escapes left out."""
        end, seen = self.now() + timeout, b""
        while (left := end - self.now()) > 0:
            if got := self.step(left):
                seen = seen[-4000:] + ESCAPES.sub(b"", got[1])
                if what in seen:
                    return got[0]
            elif not self.p.isalive():
                break
        raise Failure(f"{what.decode()!r} never came out, only: {seen[-300:].decode(errors='replace')!r}")

    def cpu(self):
        """Processor seconds so far, of the app and all its threads."""
        f = Path(f"/proc/{self.pid}/stat").read_text().rsplit(")", 1)[1].split()
        return (int(f[11]) + int(f[12])) / os.sysconf("SC_CLK_TCK")

    def memory(self):
        """Megabytes: all that is in memory, and the part that is not shared with other programs."""
        text = Path(f"/proc/{self.pid}/smaps_rollup").read_text()
        kb = lambda k: sum(int(n) for n in re.findall(rf"^{k}:\s+(\d+)", text, re.M))
        return kb("Rss") / 1024, (kb("Private_Clean") + kb("Private_Dirty")) / 1024

    def close(self):
        if self.p.isalive():
            os.kill(self.pid, signal.SIGTERM)
            end = self.now() + 3
            while self.p.isalive() and self.now() < end:
                self.step(0.02)
            if self.p.isalive():
                self.p.terminate()
        self.p.release()
        os.close(self.fd)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()
