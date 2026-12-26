"""Plays several terminals and prints what `kitty::ask` makes of them.

cargo build --release -p rw-buddy --example sheet && python3 crates/buddy/tests/ask.py target/release/examples/sheet
"""
import os
import pty
import re
import select
import sys
import time
import tty

BASE = {"TERM": "xterm-kitty", "PATH": os.environ["PATH"], "HOME": "/nonexistent"}


def play(name, answers, env=BASE, delay=0.0, keys=b""):
    pid, fd = pty.fork()
    if pid == 0:
        tty.setraw(0)
        os.execve(sys.argv[1], [sys.argv[1], "/tmp", "ask"], env)
    got, sent = b"", False
    while True:
        if not select.select([fd], [], [], 2)[0]:
            break
        try:
            data = os.read(fd, 4096)
        except OSError:
            break
        got += data
        if not sent and b"\x1b[c" in got:
            sent = True
            time.sleep(delay)
            os.write(fd, keys + b"".join(answers))
    os.waitpid(pid, 0)
    print(f"{name:26}", re.sub(rb"\x1b_G.*?\x1b\\|\x1b\[[0-9]*[tc]", b"", got).decode().strip())


OK, SHARED, CELL, DONE = b"\x1b_Gi=31;OK\x1b\\", b"\x1b_Gi=32;OK\x1b\\", b"\x1b[6;20;10t", b"\x1b[?62;c"
play("kitty", [OK, SHARED, CELL, DONE])
play("kitty over ssh", [OK, b"\x1b_Gi=32;EBADF:Failed to open\x1b\\", CELL, DONE], delay=0.06)
play("no pictures", [DONE])
play("silent", [])
play("keys meanwhile", [OK, b"\x1b[A", CELL, DONE], keys=b"hi")
play("dumb", [], env=BASE | {"TERM": "dumb"})
play("tmux, not installed here", [], env=BASE | {"TMUX": "/tmp/x"})
