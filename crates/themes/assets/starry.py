"""Makes starry-paint.z and starry-name.z out of docs/design/themes/starry.html, without loss.
   python3 tools/dump.py starry dark 6.5 LOGO logo.json
   uv run --with pillow --with numpy python assets/starry.py logo.json

starry-paint.z  the painting as the page's WebP holds it, light 400 x 200 and two colour planes 200 x 100, then the direction
                of the strokes, 200 x 100 across and down, each byte less its guess from the neighbours; then sky and cypress
                400 x 200, as they are.
starry-name.z   the finished lettering, 8 bytes a dot: column, row, pixels of 25 inked, ink, moment of writing (f32)."""
import base64, ctypes as C, io, json, re, struct, sys, zlib
from pathlib import Path
import numpy as np
from PIL import Image

HERE = Path(__file__).resolve().parent
page = (HERE.parents[2] / 'docs/design/themes/starry.html').read_text()
webp, png = (base64.b64decode(x) for x in re.findall(r"base64,([A-Za-z0-9+/=]+)'", page))


def pack(name, raw):
    best = None
    for how in range(4):
        z = zlib.compressobj(9, zlib.DEFLATED, -15, 9, how)
        out = z.compress(raw) + z.flush()
        best = out if best is None or len(out) < len(best) else best
    (HERE / name).write_bytes(best)
    print(name, len(raw), '->', len(best))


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
plane = lambda p, w, h, s: np.ctypeslib.as_array(p, (h * s,))[: h * s].reshape(h, s)[:, :w]
paint = [plane(y, 400, 200, step.value), plane(u, 200, 100, half.value), plane(v, 200, 100, half.value)]
aux = np.asarray(Image.open(io.BytesIO(png)).convert('RGB'))
maps = [aux[200:, :200, 0], aux[200:, 200:, 0]]
pack('starry-paint.z', b''.join(map(rest, paint + maps)) + aux[:200, :, 0].tobytes() + aux[:200, :, 1].tobytes())

logo = json.load(open(sys.argv[1]))
x0, G = min(d[0] for d in logo), 2.6
print('the first column stands at', x0 - 768, 'to the last', max(d[0] for d in logo) - 768)
name = b''
for x, y, r, ink, w in sorted(logo, key=lambda d: d[3]):
    a, b, c = (x - x0) / G, (112 - y) / G - .5, (r / G / .485) ** 2 * 25
    assert max(abs(q - round(q)) for q in (a, b, c)) < 1e-6
    name += struct.pack('<4Bf', round(a), round(b), round(c), ink, w)
pack('starry-name.z', name)
