"""Runs inside the room that `run` builds. See there."""

import argparse
import datetime
import hashlib
import os
import shutil
import subprocess
import sys
import time
import traceback
from pathlib import Path

from PIL import Image, ImageDraw

import fake
import project
from report import Report
from term import BIN, CELL, RENDER, SIZE, environment

PARTS = ("home", "themes", "work", "commands", "hub")
EXTRA = ("film",)  # only when asked for


def leftovers(report):
    """What the app started has to end with it, however it ended: some checks left it properly, others killed it."""
    with report.check("after", "nothing is left") as c:
        time.sleep(3)
        mine, running = os.getpid(), []
        for p in Path("/proc").glob("[0-9]*"):
            try:
                line = (p / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace")
                ours = b"HOME=/home/sam" in (p / "environ").read_bytes() or "/home/sam" in line
            except OSError:
                continue
            if ours and int(p.name) != mine and "demo.py" not in line:
                running.append(f"{p.name} {line[:90]}")
        c.need(not running, "no program of the demo still runs", running or "none")
        shared = [p.name for p in Path("/dev/shm").glob("rw-*") if p.stat().st_mtime > report.began]
        c.fact("pictures in shared memory that nobody took", ", ".join(shared[:5]) or "none")


def overviews(report):
    """All pictures of a part on one sheet, to look at them quickly."""
    (report.out / "overviews").mkdir(exist_ok=True)
    for part in dict.fromkeys(c.part for c in report.checks):
        names = [p for c in report.checks if c.part == part for p in c.pictures]
        for n in range(0, len(names), 24):
            some, w = names[n:n + 24], 640
            tiles = []
            for name in some:
                im = Image.open(report.out / name).convert("RGB")
                im = im.resize((w, round(im.height * w / im.width)), Image.LANCZOS)
                tile = Image.new("RGB", (w, im.height + 18), "#202020")
                tile.paste(im, (0, 18))
                ImageDraw.Draw(tile).text((4, 3), Path(name).stem[:100], fill="#f0f0f0")
                tiles.append(tile)
            high = max(t.height for t in tiles)
            sheet = Image.new("RGB", (w * min(4, len(tiles)), high * -(-len(tiles) // 4)), "#202020")
            for i, t in enumerate(tiles):
                sheet.paste(t, (i % 4 * w, i // 4 * high))
            sheet.save(report.out / "overviews" / f"{part}-{n // 24 + 1}.png")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--only", default=",".join(PARTS))
    p.add_argument("--themes")
    a = p.parse_args()
    parts = a.only.split(",")
    if wrong := set(parts) - set(PARTS + EXTRA):
        sys.exit(f"There is no part {', '.join(wrong)}. The parts are {', '.join(PARTS)}.")
    version = subprocess.run([BIN, "--version"], capture_output=True, text=True, env=environment("/home/sam")).stdout.strip()
    data = Path(BIN).read_bytes()
    report = Report("/demo/out", {
        "Program": f"{version}, {len(data) / 1e6:.1f} MB, SHA-256 {hashlib.sha256(data).hexdigest()[:16]}",
        "When": datetime.datetime.now().astimezone().strftime("%Y-%m-%d %H:%M"),
        "Parts": ", ".join(parts) + (f", themes {a.themes}" if a.themes else ""),
        "Terminal": f"{SIZE[0]} by {SIZE[1]} cells of {CELL[0]} by {CELL[1]} pixels, {RENDER.family}, unless a check says otherwise",
        "Computer": f"{os.cpu_count()} processors, Linux {os.uname().release}, load at the start {os.getloadavg()[0]:.1f}",
    })
    import commands, film, home, hub, themes, work
    fake.serve()
    for name in PARTS + EXTRA:
        if name not in parts:
            continue
        # Every part begins as a new user, with a new copy of the project.
        for d in (".config", ".local", ".cache", "shop"):
            shutil.rmtree(project.HOME / d, ignore_errors=True)
        shop = project.make("shop", extras=name == "commands")
        try:
            {"home": lambda: home.run(report, shop), "themes": lambda: themes.run(report, shop, a.themes and a.themes.split(",")),
             "work": lambda: work.run(report, shop), "commands": lambda: commands.run(report, shop), "hub": lambda: hub.run(report, shop),
             "film": lambda: film.run(report, shop)}[name]()
        except Exception as e:
            traceback.print_exc()
            with report.check(name, "the rest of this part") as c:
                c.need(False, "the script got to the end of it", f"{type(e).__name__}: {str(e).splitlines()[0] if str(e) else ''}")
    leftovers(report)
    overviews(report)
    report.about["Load at the end"] = f"{os.getloadavg()[0]:.1f}"
    report.write(finished=True)
    print(f"\n{report.count('passed')} passed, {report.count('failed')} failed, {report.count('skipped')} skipped")
    return 1 if report.count("failed") else 0


if __name__ == "__main__":
    sys.exit(main())
