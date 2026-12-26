"""How close is a port to its original?
   uv run -q --with selenium --with pillow --with numpy python tools/compare.py ID [T...] [--version dark|light] [--again]

Differences are 0 to 255, the largest of the three channels of a pixel.
  picture  mean and worst over all pixels. "cell" is the same after each cell of 5 by 5 pixels is averaged: it does not see
           how an edge is smoothed, so it is the one to bring down. "off" counts the cells that differ by more than 6.
  logo     mean and worst over the pixels that are inked in either, then the same after averaging 5 by 5 ("soft").
           Firefox smooths tiny discs in its own way, so even a perfect logo is not at 0: see PORTING.md.
Originals are kept and used again until the page changes (--again takes them anew)."""
import argparse, subprocess
import numpy as np
from PIL import Image
from page import IDS, PAGES, WORK, build, firefox, show

TIMES = ['0.3', '0.7', '3', '6.5', '10', '13', '17.5', '21', '25']
a = argparse.ArgumentParser()
a.add_argument('id', choices=IDS)
a.add_argument('times', nargs='*', default=TIMES)
a.add_argument('--version', choices=['dark', 'light'])
a.add_argument('--again', action='store_true')
a.add_argument('--originals', action='store_true', help='only take the originals')
a = a.parse_args()
times, versions = a.times or TIMES, [a.version] if a.version else ['dark', 'light']
old, new, out = (WORK / n / a.id for n in ('original', 'ours', 'compare'))
for d in (old, new, out):
    d.mkdir(parents=True, exist_ok=True)

page = (PAGES / f'{a.id}.html').stat().st_mtime
need = [(v, t) for v in versions for t in times
        if a.again or not (f := old / f'{v}-{t}.png').exists() or f.stat().st_mtime < page]
if need:
    with firefox() as d:
        for v, t in need:
            show(d, a.id, v, t)
            d.save_screenshot(str(old / f'part-{v}-{t}.png'))
            (old / f'part-{v}-{t}.png').replace(old / f'{v}-{t}.png')
if a.originals:
    raise SystemExit

subprocess.run([build(a.id), 'shots', a.id, new, *times], check=True)
load = lambda p: np.asarray(Image.open(p).convert('RGB')).astype(np.int16)
cells = lambda p: p.reshape(-1, 5, 200, 5, 3).mean((1, 3))
rows = []
print(f'{"":14}{"picture mean":>13}{"worst":>7}{"cell mean":>11}{"worst":>7}{"off":>7}{"logo mean":>12}{"worst":>7}{"soft mean":>11}{"worst":>7}')
for v in versions:
    for t in times:
        A, B = load(old / f'{v}-{t}.png'), load(new / f'{v}-{t}.png')
        p, q = (x[140:640, 268:1268] for x in (A, B))
        l, m = (x[30:140, 268:1268] for x in (A, B))
        d, c = np.abs(p - q).max(2), np.abs(cells(p) - cells(q)).max(2)
        inked = (np.abs(l - A[5, 5]).max(2) > 2) | (np.abs(m - B[5, 5]).max(2) > 2)
        e = np.abs(l - m).max(2)
        f = np.abs(cells(l) - cells(m)).max(2)
        soft = f[inked.reshape(22, 5, 200, 5).any((1, 3))]
        row = [d.mean(), d.max(), c.mean(), c.max(), (c > 6).sum(), e[inked].mean() if inked.any() else 0, e.max(),
               soft.mean() if soft.size else 0, f.max()]
        rows.append(row)
        print(f'{v:6}{t:>6}  {row[0]:13.2f}{row[1]:7.0f}{row[2]:11.2f}{row[3]:7.1f}{row[4]:7.0f}{row[5]:12.2f}{row[6]:7.0f}'
              f'{row[7]:11.2f}{row[8]:7.1f}')
        x, y = (z[30:640, 268:1268] for z in (A, B))
        diff = np.clip(np.abs(x - y) * 4, 0, 255)
        Image.fromarray(np.hstack([x, y]).astype(np.uint8)).save(out / f'{v}-{t}-side.png')
        Image.fromarray(diff.astype(np.uint8)).save(out / f'{v}-{t}-diff.png')
r = np.array(rows)
print(f'{"all":14}{r[:, 0].mean():13.2f}{r[:, 1].max():7.0f}{r[:, 2].mean():11.2f}{r[:, 3].max():7.1f}'
      f'{r[:, 4].max():7.0f}{r[:, 5].mean():12.2f}{r[:, 6].max():7.0f}{r[:, 7].mean():11.2f}{r[:, 8].max():7.1f}')
print(f'original left, ours right: {out}/*-side.png   difference times four: {out}/*-diff.png')
