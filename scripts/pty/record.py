"""Turns the log of a session into a GIF or a video, by playing it again."""

import subprocess

from PIL import Image, ImageChops

from emulator import Emulator
from render import Renderer


def frames(log, fps, renderer, start=0.0, end=None, fg="d8d8d8", bg="101010", graphics="", hold=2.0):
    """Yields (image, seconds). Runs of equal frames come out as one."""
    term = Emulator(*log[0][2], fg=fg, bg=bg, cell=(renderer.w, renderer.h), graphics=graphics)
    end = log[-1][0] if end is None else end
    canvas = max((e[2] for e in log if e[1] == "size"), key=lambda s: s[0] * s[1])
    canvas = (canvas[0] * renderer.w, canvas[1] * renderer.h)
    i, tick, shown, last, lasting = 0, 0, 0, None, 0.0
    while (now := tick / fps) <= end + 1 / fps:
        dirty = False
        while i < len(log) and log[i][0] <= now:
            _, kind, data = log[i]
            if kind == "out":
                term.feed(data)
                dirty = True
            elif kind == "size" and i:
                term.resize(*data)
                dirty = True
            i += 1
        # Halfway through a synchronized update there is nothing to see yet.
        if dirty and 2026 not in term.modes:
            if now >= start:
                image = draw(term, renderer)
                if image.size != canvas:
                    full = Image.new("RGB", canvas, "#" + bg)
                    full.paste(image, ((canvas[0] - image.width) // 2, (canvas[1] - image.height) // 2))
                    image = full
                if last:
                    yield last, lasting
                last, lasting, shown = image.copy(), 0.0, shown + 1
        if now >= start:
            lasting += 1 / fps
        tick += 1
    if last:
        yield last, lasting + hold


def cursor(term):
    c = term.screen.cursor
    return (min(c.x, term.size[0] - 1), c.y, term.cursor_style) if term.cursor_visible else None


def draw(term, renderer):
    return renderer.draw(term.cells(), cursor(term), term.shown(), term.bg)


def save(path, log, fps=25, size=16, width=None, longest=None, **options):
    """GIF, or anything ffmpeg knows by its extension. `longest` shortens waits in which nothing moves."""
    path, renderer = str(path), Renderer(size)
    shots = ((shrink(im, width), min(t, longest) if longest else t) for im, t in frames(log, fps, renderer, **options))
    if not path.endswith(".gif"):
        return video(path, shots, fps)
    images = list(shots)
    palette = palette_of([im for im, _ in images[:: max(1, len(images) // 24)]])
    flat = [im.quantize(palette=palette, dither=Image.Dither.NONE) for im, _ in images]
    # GIF counts in hundredths of a second, so round the running total and not each frame.
    total, marks = 0.0, [0]
    for _, t in images:
        total += t
        marks.append(round(total * 100))
    # What did not change becomes see-through, which compresses to almost nothing.
    thin = flat[:1]
    for before, now in zip(flat, flat[1:]):
        same = ImageChops.difference(before.convert("RGB"), now.convert("RGB")).convert("L").point(lambda v: 255 * (v == 0))
        now = now.copy()
        now.paste(255, mask=same)
        thin.append(now)
    flat[0].save(path, save_all=True, append_images=thin[1:], loop=0, disposal=1, optimize=False, transparency=255,
                 duration=[max(2, b - a) * 10 for a, b in zip(marks, marks[1:])])
    return len(images)


def shrink(im, width):
    if not width or width >= im.width:
        return im
    return im.resize((width // 2 * 2, round(im.height * width / im.width / 2) * 2), Image.LANCZOS)


def palette_of(images):
    """One palette for all frames, weighted by variety and not area: small bright marks must keep their colour."""
    count = {}
    for im in images:
        for n, c in im.getcolors(1 << 24):
            count[c] = count.get(c, 0) + n ** 0.4
    total = sum(count.values())
    strip = [c for c, n in count.items() for _ in range(max(1, round(n / total * 60000)))]
    im = Image.new("RGB", (len(strip), 1))
    im.putdata(strip)
    return im.quantize(255, method=Image.Quantize.MEDIANCUT)


def video(path, shots, fps):
    ff, n = None, 0
    for im, t in shots:
        if not ff:
            codec = ["-c:v", "libvpx-vp9", "-crf", "24", "-b:v", "0"] if path.endswith(".webm") else ["-crf", "16"]
            ff = subprocess.Popen(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s",
                                   f"{im.width}x{im.height}", "-r", str(fps), "-i", "-", *codec, "-pix_fmt", "yuv420p",
                                   "-movflags", "+faststart", path], stdin=subprocess.PIPE)
        for _ in range(max(1, round(t * fps))):
            ff.stdin.write(im.tobytes())
        n += 1
    if ff:
        ff.stdin.close()
        if ff.wait():
            raise RuntimeError("ffmpeg failed")
    return n
