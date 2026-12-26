"""Runs a program in a terminal and answers its questions.

    terminal.py ANSWERS PROGRAM [ARGUMENT...]

ANSWERS is a JSON file with a list of [text to wait for, keys to press]. Instead of keys, {"copied": FILE} writes what the
program copied last into a file. The terminal has 30 rows and 100 columns. Prints what was on the terminal, then a line of
JSON with the exit code and whether typing shows again. The answers end with the program, or with null for the keys,
which closes the terminal.
"""

import base64
import fcntl
import json
import os
import pty
import re
import select
import signal
import struct
import sys
import termios
import time

answers = json.load(open(sys.argv[1]))
command = sys.argv[2:]
child, terminal = pty.fork()
if child == 0:
    fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
    os.execvp(command[0], command)

seen = b""
start = 0


def wait(text=None, seconds=30.0):
    """Until the text is there, or without one until the program ends."""
    global seen, start
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if text is not None and text in seen[start:]:
            start = seen.index(text, start) + len(text)
            return True
        if select.select([terminal], [], [], 0.1)[0]:
            try:
                data = os.read(terminal, 65536)
            except OSError:
                data = b""
            if not data:
                return False
            seen += data
    return False


def show():
    sys.stdout.write(seen.decode(errors="replace").replace("\r\n", "\n"))


for text, keys in answers:
    if not wait(text.encode()):
        show()
        os.kill(child, signal.SIGKILL)
        sys.exit(f"\nnever seen: {text}")
    if keys is None:
        os.kill(child, signal.SIGHUP)
        break
    if isinstance(keys, dict):
        # What the program copied last goes into a file, for the test to use.
        wait(b"\x1b\\")
        copied = re.findall(rb"\x1b\]52;c;([A-Za-z0-9+/=]*)", seen)[-1]
        with open(keys["copied"] + ".new", "wb") as out:
            out.write(base64.b64decode(copied))
        os.rename(keys["copied"] + ".new", keys["copied"])
        continue
    # Not before the program has switched off that typing shows.
    time.sleep(0.1)
    os.write(terminal, keys.encode())
wait()
echo = bool(termios.tcgetattr(terminal)[3] & termios.ECHO)
_, status = os.waitpid(child, 0)
show()
print("\n" + json.dumps({"code": os.waitstatus_to_exitcode(status), "echo": echo}))
