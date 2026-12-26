"""Feeds our bytes to the real kitty's parser, without a window.

cargo run --release -p rw-buddy --example sheet -- DIR bytes
kitty +runpy "exec(open('crates/buddy/tests/kitty.py').read())" DIR
"""
import sys
import os
from kitty.fast_data_types import Screen, set_options
from kitty.options.types import Options, defaults

set_options(defaults)


class Child:
    def __init__(self):
        self.said = b""

    def write(self, data):
        self.said += bytes(data)

    def __getattr__(self, name):
        return lambda *a, **k: None


folder = sys.argv[-1]
for name in ("direct", "shared", "tmux"):
    child, trouble = Child(), []
    screen = Screen(child, 45, 160, 1000, 10, 20, 0, child)
    data = open(f"{folder}/{name}.bin", "rb").read()
    if name == "tmux":
        # What tmux does: pictures go through as they are, text is its own business.
        assert data.count(b"\x1bPtmux;") == data.count(b"\x1b\x1b\\\x1b\\")
        data = data.replace(b"\x1bPtmux;", b"").replace(b"\x1b\x1b\\\x1b\\", b"\x1b\\").replace(b"\x1b\x1b_G", b"\x1b_G")
    data = memoryview(data)
    while data:
        n = screen.test_commit_write_buffer(data, screen.test_create_write_buffer())
        data = data[n:]
        screen.test_parse_written_data(lambda *a: trouble.append(a) if a[1:2] == ("error",) else None)
    screen.update_only_line_graphics_data()
    g = screen.grman
    layers = g.update_layers(0, -1, 1, 2 / 160, 2 / 45, 160, 45, 10, 20)
    print(name, "images", g.image_count, "drawn", len(layers), "answers", child.said, "cursor", (screen.cursor.x, screen.cursor.y), "errors", trouble[:3])
    if name == "tmux":
        # Each row of cells is one strip of the picture; together they must cover it from top to bottom, in order.
        for d in layers[:3] + layers[-2:]:
            print("  ", d["src_rect"], d["dest_rect"], d["image_id"])
print("shared memory left:", sum(f.startswith("rw-") for f in os.listdir("/dev/shm")))
