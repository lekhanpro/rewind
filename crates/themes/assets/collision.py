"""Packs the lettering for collision.rs. The page draws it with a canvas pen; take its finished list first:

  uv run -q --with selenium python tools/dump.py collision dark 6.5 LOGO /path/logo.json
  python3 assets/collision.py /path/logo.json

Per dot the column (0 is the page's -3), the row (0 is the page's -29) with 128 added for the golden body, and the radius over 0.6 page
pixels in 1/90000, low and high byte; each of the four as one run, then raw deflate."""
import json, sys, zlib
from pathlib import Path

logo, P = json.load(open(sys.argv[1])), 2.6
col = [round(v / P - .5) + 3 for v in logo[0::4]]
row = [round(v / P - .5) + 29 + 128 * g for v, g in zip(logo[1::4], logo[3::4])]
size = [round((v - .6) * 90000) for v in logo[2::4]]
raw = bytes(col + row + [v & 255 for v in size] + [v >> 8 for v in size])
z = zlib.compressobj(9, zlib.DEFLATED, -15)
out = Path(__file__).with_name('collision-logo.z')
out.write_bytes(z.compress(raw) + z.flush())
print(len(col), 'dots,', out.stat().st_size, 'bytes')
