"""Packs the lettering for leonardo.rs. The page builds it out of the font with a canvas; take its finished list first:

  uv run -q --with selenium python tools/dump.py leonardo dark 6.5 LOGO /path/logo.json
  python3 assets/leonardo.py /path/logo.json

Per dot the column, the row (0 is the top one of 28 above the baseline) and the radius over 0.8 page pixels in 1/100000, low and high
byte; each of the four as one run, then raw deflate."""
import json, sys, zlib
from pathlib import Path

logo, P = json.load(open(sys.argv[1])), 2.6
col = [round(v / P - .5) for v in logo[0::3]]
row = [round(v / P - .5) + 28 for v in logo[1::3]]
size = [round((v - .8) * 100000) for v in logo[2::3]]
raw = bytes(col + row + [v & 255 for v in size] + [v >> 8 for v in size])
z = zlib.compressobj(9, zlib.DEFLATED, -15)
out = Path(__file__).with_name('leonardo-logo.z')
out.write_bytes(z.compress(raw) + z.flush())
print(len(col), 'dots,', out.stat().st_size, 'bytes')
