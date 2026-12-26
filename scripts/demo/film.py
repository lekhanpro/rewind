"""Films one real session for the landing page and the README: `scripts/demo/run REWIND --only film`. Not a check, and not part of the usual run."""

import json
import subprocess

import record
import term
from render import Renderer
from term import *

TEST = "python3 -m unittest"
FPS = 20


def run(report, shop):
    marks, draw = [], Renderer(20)
    # Played again later, so the pictures have to be in the stream itself, and made for the size they are drawn at.
    term.CELL, term.RENDER = (draw.w, draw.h), draw
    with Term(["--model", "demo"], shop, size=(120, 34), graphics="direct") as s:
        with report.check("film", "one session, filmed") as c:
            c.term = s

            def scene(name, speed=1.0):
                marks.append((s.now(), name, speed))

            def typed(text):
                for ch in text:
                    s.write(ch)
                    s.run(0.045)
                s.run(0.5)

            c.shows(s, HOME_WORDS)
            s.run(2.5)
            scene("home")
            s.run(3)
            typed("Fix the failing tests")
            s.key("enter")
            scene("task", 1.6)
            c.shows(s, r"Don't\s+apply\s+this\s+attempt", timeout=90)
            scene("wrong")
            s.run(3)
            s.keys("left", pause=1.0)
            for _ in range(3):
                s.keys("left", pause=0.6)
            s.keys("home", pause=1.5)
            s.keys("enter", pause=1.5)
            scene("race")
            typed(f"/race 3 {TEST}")
            s.key("enter")
            s.run(1)
            typed("Fix the failing tests")
            s.key("enter")
            scene("lanes", 1.6)
            c.shows(s, r"Lane \d (won|wins)", "one lane wins", 120)
            scene("won")
            s.run(3)
            typed("/apply")
            s.key("enter")
            c.shows(s, r"files? would change")
            s.run(3)
            s.answer()
            s.run(3)
            scene("end")
            c.see(s, "end")
        log = list(s.log)
    (report.out / "scenes.json").write_text(json.dumps(marks))

    def shots():
        for (a, _, speed), (b, _, _) in zip(marks, marks[1:]):
            for im, t in record.frames(log, FPS / speed, draw, start=a, end=b, graphics="direct", hold=0):
                yield im, t / speed

    record.video(str(report.out / "film.mp4"), shots(), FPS)
