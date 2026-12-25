"""Records everything in a folder, to compare it later. Also runs inside an agent's own shell, so it must stay one file
without imports of ours."""

import base64
import hashlib
import json
import os
import re
import stat
import sys
import zlib

PART = 24_000  # agents cut long tool output, so it goes out in parts


def take(root):
    """{path: [type, mode, size, hash or link target, mtime]} for everything but what is in .git. Folders count too."""
    out = {}

    def add(path, rel):
        s = os.lstat(path)
        kind, size, content = "other", 0, ""
        if stat.S_ISLNK(s.st_mode):
            kind, content = "link", os.readlink(path)
        elif stat.S_ISDIR(s.st_mode):
            kind = "folder"
        elif stat.S_ISREG(s.st_mode):
            with open(path, "rb") as f:
                kind, size, content = "file", s.st_size, hashlib.blake2b(f.read(), digest_size=9).hexdigest()
        # The mode of a link means nothing on Linux.
        mode = 0 if kind == "link" else stat.S_IMODE(s.st_mode)
        # Folder times are left out: they change by themselves whenever something is looked at through a new overlay layer.
        out[rel] = [kind, mode, size, content, 0 if kind == "folder" else s.st_mtime_ns]
        if kind == "folder":
            for name in sorted(os.listdir(path)):
                if name != ".git":
                    add(os.path.join(path, name), name if rel == "." else f"{rel}/{name}")

    add(root, ".")
    return out


def compare(want, got):
    """What differs, as readable lines. Times are not looked at."""
    out = []
    for path in sorted(want.keys() | got.keys()):
        a, b = want.get(path), got.get(path)
        if b is None:
            out.append(f"missing {a[0]} {path}")
        elif a is None:
            out.append(f"extra {b[0]} {path}")
        elif a[0] != b[0]:
            out.append(f"{path} is a {b[0]}, not a {a[0]}")
        elif a[1] != b[1]:
            out.append(f"mode {b[1]:o}, not {a[1]:o}: {path}")
        elif a[2:4] != b[2:4]:
            out.append(f"other content: {path}")
    return out


def times_differ(want, got):
    """Files with the right content but another modification time. Build tools care, so it is worth reporting."""
    return [p for p, a in want.items() if a[0] == "file" and p in got and a[:4] == got[p][:4] and a[4] != got[p][4]]


def encode(snapshot, part):
    text = base64.b64encode(zlib.compress(json.dumps(snapshot).encode(), 9)).decode()
    count = -(-len(text) // PART)
    return f"@@{part}/{count}@{text[part * PART:(part + 1) * PART]}@@"


def decode_part(output):
    """(number, count, data) from the output of a tool, or None."""
    m = re.search(r"@@(\d+)/(\d+)@([A-Za-z0-9+/=]*)@@", output)
    return m and (int(m[1]), int(m[2]), m[3])


def decode(parts):
    try:
        return json.loads(zlib.decompress(base64.b64decode("".join(parts))))
    except zlib.error as e:
        raise ValueError(f"the parts of a snapshot do not fit together: {e}") from e


def command(part):
    """A shell command that prints one part of a snapshot of the current folder."""
    with open(__file__) as f:
        source = base64.b64encode(zlib.compress(f.read().encode(), 9)).decode()
    code = "import base64,sys,zlib;exec(zlib.decompress(base64.b64decode(sys.argv[2])))"
    return f"python3 -c '{code}' {part} {source}"


if __name__ == "__main__":
    print(encode(take("."), int(sys.argv[1])))
