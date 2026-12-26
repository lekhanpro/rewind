"""Judging pictures by numbers. None of it says whether something is beautiful."""

import numpy as np

from term import CELL


def light(rgb):
    """Luminance as WCAG defines it, 0 to 1."""
    c = np.asarray(rgb, np.float64) / 255
    c = np.where(c <= 0.04045, c / 12.92, ((c + 0.055) / 1.055) ** 2.4)
    return c @ np.array([0.2126, 0.7152, 0.0722])


def contrasts(term, rows=None, only=None):
    """How well each letter stands out from what is behind it, 1 to 21: [(ratio, char, column, row)]."""
    art, on = term.art()
    w, h = CELL
    ground = tuple(int(term.term.bg[i:i + 2], 16) for i in (0, 2, 4))
    full = np.where(on[..., None], art, np.array(ground, np.int16))
    out = []
    for y, line in enumerate(term.term.cells()):
        if rows is not None and y not in rows:
            continue
        for x, cell in enumerate(line):
            char, fg, bg = cell[:3]
            if not char.strip() or (only and not only(x, y, char)):
                continue
            ink = light([int(fg[i:i + 2], 16) for i in (0, 2, 4)])
            if bg != term.term.bg:
                behind = light([int(bg[i:i + 2], 16) for i in (0, 2, 4)])
            else:
                behind = light(full[y * h:(y + 1) * h, x * w:(x + 1) * w]).mean()
            a, b = max(ink, behind), min(ink, behind)
            out.append(((a + 0.05) / (b + 0.05), char, x, y))
    return out


def small(art):
    """A quarter of the size each way, enough to compare."""
    h, w = art.shape[0] // 4 * 4, art.shape[1] // 4 * 4
    return art[:h, :w].reshape(h // 4, 4, w // 4, 4, 3).mean((1, 3))


def apart(a, b, box=None):
    """How far two pictures are apart, 0 to 255 for each colour. `box` is columns and rows: x0, y0, x1, y1."""
    if a.shape != b.shape:
        return 255.0
    if box:
        w, h = CELL
        x0, y0, x1, y1 = box
        a, b = (p[max(y0, 0) * h:y1 * h, max(x0, 0) * w:x1 * w] for p in (a, b))
    return float(np.abs(a.astype(np.float32) - b.astype(np.float32)).mean())
