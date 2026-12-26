"""Makes neurons.z for neurons.rs out of docs/design/themes/neurons.html, without loss. The page builds the lettering out of the font
with a canvas; take its finished list first:

  uv run -q --with selenium python tools/dump.py neurons dark 6.5 LOGO /path/logo.json
  uv run -q --with pillow python assets/neurons.py /path/logo.json

The two drawings, 800 x 400, a bit a pixel, highest bit first, 1 for ink; then per dot of the name the column, the row and the size,
0 to 3, each of the three as one run; then raw deflate."""
import base64, io, json, re, sys, zlib
from pathlib import Path
from PIL import Image

HERE = Path(__file__).resolve().parent
page = (HERE.parents[2] / 'docs/design/themes/neurons.html').read_text()
raw = b''
for name in ('INK64', 'TWO64'):
    img = Image.open(io.BytesIO(base64.b64decode(re.search(name + r'="([^"]+)"', page)[1]))).convert('L')
    assert img.size == (800, 400)
    raw += img.point(lambda v: 255 * (v > 127)).convert('1', dither=Image.Dither.NONE).tobytes()
assert len(raw) == 80000

logo, P, SIZES = json.load(open(sys.argv[1])), 2.6, [.25, .34, .43, .51]
col = [round((x - 768) / P + 74.5) for x in logo[0::4]]
row = [round((y - 112) / P + 35.5) for y in logo[1::4]]
size = [min(range(4), key=lambda i: abs(SIZES[i] * P - r)) for r in logo[2::4]]
assert col == logo[3::4]
raw += bytes(col + row + size)
z = zlib.compressobj(9, zlib.DEFLATED, -15)
out = HERE / 'neurons.z'
out.write_bytes(z.compress(raw) + z.flush())
print(len(col), 'dots,', out.stat().st_size, 'bytes')
