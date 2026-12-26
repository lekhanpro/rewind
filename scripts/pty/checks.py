"""Measurements of a full screen program. Each check starts its own copy and returns rows for the report."""

import json
import re
import statistics
import time
from pathlib import Path

from session import Failure, Session

LIMITS = {
    "ready_ms": 250, "quit_ms": 300, "idle_bytes": 0, "idle_cpu_percent": 0.5, "resize_ms": 50, "latency_p50_ms": 12,
    "latency_p95_ms": 33, "frame_p50_ms": 20, "frame_p95_ms": 34, "kb_per_frame": 24, "stream_cpu_percent": 25,
    "memory_mb": 60,
}


class Suite:
    def __init__(self, spec, fill, do, look):
        self.look = look
        self.spec, self.fill, self.command, self.do = spec, fill, fill(spec), do
        self.limits = LIMITS | spec.get("limits", {})
        self.size = tuple(spec.get("size", (160, 45)))

    def open(self, env=None, ready=True, command=None):
        s = Session(command or self.command, self.size, (self.spec.get("env") or {}) | (env or {}), **self.look)
        try:
            if ready:
                s.wait(self.spec["ready"], 30)
                self.steps(s, "warmup")
        except BaseException:
            s.close()
            raise
        return s

    def steps(self, s, name):
        for step in self.spec.get(name, []):
            self.do(s, step)

    def under(self, name, value):
        return name, round(value, 1), self.limits[name], value <= self.limits[name]

    def startup(self):
        times, memory = [], []
        for _ in range(5):
            with self.open(ready=False) as s:
                times.append(s.wait(self.spec["ready"], 30) * 1000)
                memory.append(s.usage()[1])
        return [self.under("ready_ms", statistics.median(times)), self.under("memory_mb", max(memory))]

    def left(self, s, name):
        left = s.left_behind()
        return name, ", ".join(left) or "all restored", "all restored", not left

    def restore(self):
        rows = []
        for streaming in (False, True):
            when = "while streaming" if streaming else "while idle"
            for how in ("quit", "TERM", "HUP", "INT"):
                with self.open() as s:
                    if streaming:
                        self.steps(s, "stream")
                    began = s.now()
                    if how == "quit":
                        self.steps(s, "quit")
                    else:
                        s.signal(how)
                    try:
                        code = s.wait_exit()
                    except Failure as e:
                        # A program in raw mode may ignore SIGINT, since ctrl+c reaches it as a key.
                        rows.append((f"{how} {when}", str(e), "leaves", how == "INT"))
                        continue
                    took = (s.ended - began) * 1000
                    rows.append(self.left(s, f"{how} {when}"))
                    if how == "quit":
                        rows.append((f"exit code {when}", code, 0, code == 0))
                        name, *rest = self.under("quit_ms", took)
                        rows.append((f"{name} {when}", *rest))
        return rows

    def panic(self):
        rows = []
        for how in self.spec.get("panic", []):
            with self.open(how.get("env"), command=how.get("command") and self.fill(how)) as s:
                for step in how.get("steps", []):
                    self.do(s, step)
                s.wait_exit(10)
                rows.append(self.left(s, f"after a panic {how['where']}"))
                # On the ordinary screen, where it stays. Printed any earlier it is wiped with the app.
                shown = bool(re.search(how["says"], s.term.main_text()))
                rows.append((f"message of a panic {how['where']}", shown, True, shown))
        return rows or [("panic", "no way to cause one is configured", "-", None)]

    def resize(self):
        rows, slow = [], []
        with self.open() as s:
            self.steps(s, "stream")
            for size in [(100, 30), (80, 24), (220, 60), (60, 15), (20, 5), (1, 1), (2, 40), (300, 2), self.size]:
                s.run(0.25)
                asked = s.now()
                s.resize(*size)
                got = s.run(0.6)
                if s.closed:
                    return rows + [(f"resize to {size[0]}x{size[1]}", "the app left:\n" + s.term.text(), "lives", False)]
                if not got:
                    rows.append((f"resize to {size[0]}x{size[1]}", "drew nothing", "a frame", False))
                    continue
                slow.append((got[0][0] - asked) * 1000)
                bare = s.term.unpainted() if self.spec.get("paints") else 0
                rows.append((f"cells left bare at {size[0]}x{size[1]}", bare, 0, bare == 0))
            rows.append(self.under("resize_ms", max(slow)))
        return rows

    def idle(self):
        seconds, rows = self.spec.get("idle_seconds", 8), []
        with self.open() as s:
            for when in ("before", "after"):
                if when == "after":
                    if "finished" not in self.spec:
                        break
                    self.steps(s, "stream")
                    self.steps(s, "finished")
                try:
                    s.quiet(1.0, self.spec.get("settle", 15))
                except Failure as e:
                    rows.append((f"settles {when} work", str(e), "goes quiet", False))
                    continue
                cpu = s.usage()[0]
                got = s.run(seconds)
                name, *rest = self.under("idle_bytes", sum(len(d) for _, d in got))
                rows.append((f"{name} in {seconds} s, {when} work", *rest))
                name, *rest = self.under("idle_cpu_percent", (s.usage()[0] - cpu) / seconds * 100)
                rows.append((f"{name}, {when} work", *rest))
        return rows

    def latency(self):
        """From writing a key to the output that makes it show, while the app is busy drawing."""
        took, start = [], "~z"
        word = start + "qjxkvwbq" * 3
        with self.open() as s:
            self.steps(s, "stream")
            s.write(start)
            s.wait(re.escape(start))
            busy = len(s.log)
            for n in range(len(start) + 1, len(word) + 1):
                s.run(0.047)
                s.drain()
                sent = s.now()
                s.write(word[n - 1])
                took.append((s.wait(re.escape(word[:n]), 3) - sent) * 1000)
            busy = sum(kind == "out" for _, kind, _ in s.log[busy:])
        took.sort()
        return [self.under("latency_p50_ms", statistics.median(took)),
                self.under("latency_p95_ms", took[int(len(took) * 0.95)]),
                ("latency worst, ms", round(took[-1], 1), "-", None),
                ("was really streaming, outputs per key", round(busy / len(took), 1), 1.5, busy / len(took) >= 1.5)]

    def frames(self):
        seconds = self.spec.get("stream_seconds", 4)
        with self.open() as s:
            self.steps(s, "stream")
            cpu, before = s.usage()[0], s.term.frames
            got = s.run(seconds)
            cpu = (s.usage()[0] - cpu) / seconds * 100
            synced = s.term.frames > before
            if synced:
                marks = [at for at, data in got for _ in range(data.count(b"\x1b[?2026l"))]
            else:
                marks = [at for (at, _), before in zip(got, [None, *got]) if not before or at - before[0] > 0.003]
        gaps = sorted((b - a) * 1000 for a, b in zip(marks, marks[1:]) if b - a < 0.25)
        if len(gaps) < 10:
            return [("frames drawn while streaming", len(marks), "at least 10", False)]
        rows = [("frames drawn while streaming", len(marks), "-", None),
                ("frames per second", round(len(marks) / seconds, 1), "-", None),
                self.under("frame_p50_ms", statistics.median(gaps)),
                self.under("frame_p95_ms", gaps[int(len(gaps) * 0.95)]),
                ("pauses over 250 ms", len(marks) - 1 - len(gaps), "-", None),
                self.under("kb_per_frame", sum(len(d) for _, d in got) / len(marks) / 1024),
                self.under("stream_cpu_percent", cpu),
                ("synchronized output", synced, True, synced)]
        return rows


ALL = ("startup", "restore", "panic", "resize", "idle", "latency", "frames")


def main(args, command, do, look):
    spec = json.loads(Path(args.script).read_text())
    suite = Suite(spec, lambda s: command(s, args), do, look)
    results, bad = {}, 0
    for name in args.only.split(",") if args.only else ALL:
        began = time.time()
        try:
            rows = getattr(suite, name)()
        except Failure as e:
            rows = [(name, f"could not finish: {e}", "", False)]
        print(f"\n{name}  ({time.time() - began:.0f} s)")
        for what, value, limit, ok in rows:
            bad += ok is False
            print(f"  {'FAIL' if ok is False else 'ok  ' if ok else '    '} {what:42} {value}  (want {limit})", flush=True)
        results[name] = [dict(zip(("what", "value", "want", "ok"), r)) for r in rows]
    if args.json:
        Path(args.json).write_text(json.dumps({"command": suite.command, "results": results}, indent=1))
    raise SystemExit(f"\n{bad} failed" if bad else 0)
