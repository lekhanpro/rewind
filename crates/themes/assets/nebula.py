"""Makes nebula.z out of docs/design/themes/nebula.html, without loss.
   uv run --with pillow --with numpy python assets/nebula.py

nebula.z  the photograph as the page's WebP holds it, light 400 x 200 and two colour planes 200 x 100, then the direction in which the
          gas streams, 200 x 100 across and down, then where there is dust, 400 x 200, each byte less its guess from the neighbours;
          then the lettering, a byte for every dot of its grid, row by row, 0 to 9."""
import base64, ctypes as C, io, re, zlib
from pathlib import Path
import numpy as np
from PIL import Image

HERE = Path(__file__).resolve().parent
page = (HERE.parents[2] / 'docs/design/themes/nebula.html').read_text()
webp, png = (base64.b64decode(x) for x in re.findall(r"base64,([A-Za-z0-9+/=]+)'", page))


def rest(a):
    p = np.pad(a.astype(int), ((1, 0), (1, 0)))
    w, n, nw = p[1:, :-1], p[:-1, 1:], p[:-1, :-1]
    return ((p[1:, 1:] - np.clip(w + n - nw, np.minimum(w, n), np.maximum(w, n))) & 255).astype(np.uint8).tobytes()


P = C.POINTER(C.c_uint8)
decode = C.CDLL('libwebp.so.7').WebPDecodeYUV
decode.restype = P
w, h, step, half = (C.c_int() for _ in range(4))
u, v = P(), P()
y = decode(webp, C.c_size_t(len(webp)), *map(C.byref, (w, h, u, v, step, half)))
assert (w.value, h.value) == (400, 200)
plane = lambda p, w, h, s: np.ctypeslib.as_array(p, (h * s,))[: h * s].reshape(h, s)[:, :w]
planes = [plane(y, 400, 200, step.value), plane(u, 200, 100, half.value), plane(v, 200, 100, half.value)]
aux = Image.open(io.BytesIO(png))
assert aux.mode == 'L' and aux.size == (400, 300)
aux = np.asarray(aux)
planes += [aux[200:, :200], aux[200:, 200:], aux[:200]]
rows = re.search(r"const NAME='([0-9|]+)'", page)[1].split('|')
assert len({len(r) for r in rows}) == 1
print('the name is', len(rows[0]), 'by', len(rows))
raw = b''.join(map(rest, planes)) + bytes(int(c) for r in rows for c in r)
best = None
for how in range(4):
    z = zlib.compressobj(9, zlib.DEFLATED, -15, 9, how)
    out = z.compress(raw) + z.flush()
    best = out if best is None or len(out) < len(best) else best
(HERE / 'nebula.z').write_bytes(best)
print('nebula.z', len(raw), '->', len(best))
