"""Packs the plates and the lettering of docs/design/themes/fuji.html into fuji.z, which src/fuji.rs unpacks.
   from crates/themes: uv run -q --with selenium --with numpy --with zopfli python assets/fuji.py

Nothing that is shown is lost. Of the sky the page reads only red, two rows at a time; of the mountain only the sum of the
four pixels in a cell; so those sums are kept, and what never comes out from behind the mountain is left out.

Layout, before raw deflate. A plane is a run of 16 bit numbers, all low bytes first, then all high bytes; each number is the
zigzag of its distance from the guess `clamp(left + up - corner)`.
  200          first row of the mountain in each column
  2 x 446x100  the sky, the plate being 46 pixels wider than the picture
  3 x 2 x N    the mountain, row by row: green, red - green, blue - green; N cells
  2, n x 18    ridge cells with see-through pixels: cell, then four times red, green, blue, opacity
  2, n x 4     the letters: column, row (upwards), size, group in the writing; then two numbers (f64): the middle of the sun"""
import base64, json, sys
from pathlib import Path
import numpy as np
import zopfli.zlib
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / 'tools'))
from page import firefox, show

JS = '''const v = window.eval(arguments[0]); let s = ''
for (let i = 0; i < v.length; i += 32768) s += String.fromCharCode(...v.subarray(i, i + 32768)); return btoa(s)'''
with firefox() as d:
    show(d, 'fuji', 'dark', '0')
    sky, mt = (np.frombuffer(base64.b64decode(d.execute_script(JS, n)), 'u1').astype(int) for n in ('sky', 'mt'))
    logo = json.loads(d.execute_script('return window.eval("JSON.stringify(LOGO)")'))
W, H, M, D = 200, 100, 46, 20
SW = 400 + M
mt = mt.reshape(200, 400, 4).reshape(H, 2, W, 2, 4).transpose(0, 2, 1, 3, 4).reshape(H, W, 4, 4)
on = np.float32(mt[..., 3].sum(-1) / 255 / 4) > .5
top = on.argmax(0)
assert all(on[top[x]:, x].all() for x in range(W))


def plane(a, used):
    """`used` says which numbers are ever read; the others cost nothing."""
    h, w = a.shape
    a, res = a.copy(), np.zeros(a.shape, int)
    lo, hi = a[used].min(), a[used].max()
    for y in range(h):
        for x in range(w):
            l = a[y, x - 1] if x else (a[y - 1, x] if y else 0)
            u = a[y - 1, x] if y else l
            c = a[y - 1, x - 1] if x and y else u
            g = min(l, u) if c >= max(l, u) else max(l, u) if c <= min(l, u) else l + u - c
            if used[y, x]:
                e = a[y, x] - g
                res[y, x] = 2 * e if e >= 0 else -2 * e - 1
            else:
                a[y, x] = g
    return res


def split(r):
    r = np.asarray(r).ravel()
    return (r & 255).astype('u1').tobytes() + (r >> 8).astype('u1').tobytes()


s = sky.reshape(200, SW, 4)[..., 0].reshape(H, 2, SW).sum(1)
seen = np.zeros((H, SW), bool)
for y in range(H):
    first = int(np.floor(M - 2 * D * (1 - .62 * y / (H - 1))))
    for x in np.flatnonzero(~on[y]):
        seen[y, 2 * x + first: 2 * x + M + 3] = True
out = top.astype('u1').tobytes() + split(plane(s, seen))

part = on & (mt[..., 3] != 255).any(-1)
rgb = mt[..., :3].sum(2)
for c in (rgb[..., 1], rgb[..., 0] - rgb[..., 1], rgb[..., 2] - rgb[..., 1]):
    out += split(plane(c, on & ~part)[on])
cells = np.argwhere(part)
out += len(cells).to_bytes(2, 'little')
for y, x in cells:
    out += int(y * W + x).to_bytes(2, 'little') + mt[y, x].astype('u1').tobytes()

SIZES = [2.5 * k for k in (.28, .37, .45, .52)]
letters, sun = [p for p in logo if not p[4]], [p for p in logo if p[4]]
left = min(p[0] for p in letters)
assert left == -146.25 and len(sun) == 37
out += len(letters).to_bytes(2, 'little')
rows = [(round((p[0] - left) / 2.5), round((1.25 - p[1]) / 2.5), SIZES.index(p[2]), min(11, int(p[3] * 12))) for p in letters]
assert all(left + 2.5 * c == p[0] and 1.25 - 2.5 * r == p[1] for (c, r, _, _), p in zip(rows, letters))
out += bytes(v for r in zip(*rows) for v in r)
xs, ys = (sorted({p[i] for p in sun}) for i in (0, 1))
assert len(xs) == len(ys) == 7
assert min(11, int(sun[0][3] * 12)) == 6
out += np.array([xs[3], ys[3]], '<f8').tobytes()

data = zopfli.zlib.compress(out, numiterations=60)[2:-4]
(HERE / 'fuji.z').write_bytes(data)
print(len(out), 'bytes, packed', len(data))
